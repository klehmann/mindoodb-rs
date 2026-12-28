// How the core itself reaches what a store of the original stands for: a server or another device.
import { bytesOf } from './keys.ts';
import { toBase64 } from './wire.ts';

type Fields = Record<string, any>;
/** What the core needs for `syncOf`. */
export interface Way {
  url?: string;
  /** Somebody else than the person of the tenant. */
  who?: string;
  /** Its endpoint. */
  device?: string;
  /** For Iroh the program has the connection. */
  iroh?: { io: any; ticket: string };
}
const ALPN = 'mindoodb/sync-v5';
const ways = new WeakMap<object, Way>();

/** As a store with `authAs` or an override signs in. Nothing if the core cannot have the keys. */
function as(who: Fields): string | undefined {
  const [signing, encryption] = [bytesOf(who.signingKey), bytesOf(who.encryptionKey ?? who.privateEncryptionKey)];
  const isSomewhere = who.encryptionKey ?? who.privateEncryptionKey;
  if (!signing || !who.signingPublicKey || (isSomewhere && !encryption)) return undefined;
  const username = who.username ?? `$adminkey:${who.signingPublicKey.replace(/\s+/g, '')}`;
  const encryptionKey = encryption && toBase64(encryption);
  return JSON.stringify({ username, signingPublicKey: who.signingPublicKey, signingKey: toBase64(signing), encryptionKey });
}

/** Notes it for a store that `connectToServer` made with these arguments. */
export function noteWay(store: any, url: string, o: Fields = {}): void {
  let way: Way | undefined;
  if (/^https?:/.test(url) && !o.irohTicket) way = { url };
  else {
    const ticket: string = (o.irohTicket ?? url).trim().replace(/^iroh:/i, '');
    if (o.irohStreamIO && ticket.startsWith('endpoint')) way = { url: `iroh:${ticket}`, iroh: { io: o.irohStreamIO, ticket } };
  }
  if (!way) return;
  const usual = way;
  const set = (who?: Fields | null) => {
    const name = who ? as(who) : undefined;
    // The original does it then.
    if (who && !name) ways.delete(store);
    else ways.set(store, { ...usual, who: name });
  };
  set(o.authAs);
  const override = store.setSyncAuthOverride?.bind(store);
  if (!override) return;
  store.setSyncAuthOverride = (who: Fields | null) => {
    set(who ?? o.authAs);
    override(who);
  };
  store.clearSyncAuthOverride = () => store.setSyncAuthOverride(null);
}

/** Nothing for other stores, for example in memory, and for those of other databases. */
export function wayTo(store: any, tenant: string, db: string): Way | undefined {
  const known = ways.get(store);
  if (known) return known;
  // `IrohPeerStore`. Its name is another one in a build.
  if (!store.io?.connect || typeof store.peerTicket !== 'string' || store.tenantId !== tenant || store.dbId !== db) return undefined;
  const device = /^[0-9a-f]{64}$/.test(store.peerKey) ? store.peerKey : undefined;
  return device && { device, iroh: { io: store.io, ticket: store.peerTicket } };
}

/** For one sync: all calls go over the same stream, one after the other. */
export class Carrier {
  constructor(private iroh: NonNullable<Way['iroh']>) {}
  private stream?: Promise<any>;
  private isOver = false;
  carry = async (_: string, frame: Uint8Array): Promise<Uint8Array> => {
    const stream = (this.stream ??= this.iroh.io.connect(this.iroh.ticket, ALPN));
    try {
      const s = await stream;
      if (this.isOver) throw new Error('cancelled');
      await s.send(frame);
      const answer = await s.recv();
      if (!answer) throw new Error('Iroh stream closed');
      return answer;
    } catch (e) {
      if (this.stream === stream) this.stream = undefined;
      void stream.then((s: any) => s.close()).catch(() => {});
      throw e;
    }
  };
  end(): void {
    this.isOver = true;
    void this.stream?.then((s) => s.close()).catch(() => {});
  }
}
