// A tenant whose databases are the core's. The directories stay with the TypeScript variant for
// now; the core gets their entries and the keys.
import { BaseMindooTenantFactory as Original } from 'mindoodb/browser';
import { deleteAt, openWith, type Mindoo } from '../../web/dist/web/src/core.js';
import { asOf, inDraft, noticing, RustDB } from './db.ts';
import { RustStore } from './store.ts';
import { compared, directoryOver } from './directory.ts';
import { draftsOver, type RustDraft } from './drafts.ts';
import { bytesOf } from './keys.ts';
import { Takeover } from './takeover.ts';
import { personKeys, personOver } from './person.ts';
import { fromBase64, metaOut, pack, toBase64, unpack, type Meta } from './wire.ts';

export const DIRECTORIES = ['directory', 'userdirectory'];
const servers = new WeakMap<object, string>();
/** Its address, if the core can reach it. */
export const serverOf = (store: object): string | undefined => servers.get(store);

export class RustTenant {
  private constructor(
    public ts: any,
    readonly open: Mindoo,
    private openDB: (id: string, o?: unknown) => Promise<any>,
  ) {}
  static async of(ts: any, dir: string, keys: PersonKeys, bag: any, old: Takeover): Promise<RustTenant> {
    const id = ts.getId();
    const app = await openWith(dir, async () => JSON.stringify({ ...keys, tenant: id, keys: await keysIn(bag, id) }));
    const me = new RustTenant(ts, app, ts.openDB.bind(ts));
    me.unsubscribe = bag.onChanges?.(() => (me.keysChanged = true));
    me.bag = bag;
    me.keys = keys;
    me.old = old;
    return me;
  }
  /** What this device had before the core. */
  old?: Takeover;
  private unsubscribe?: () => void;
  /** The keys leave the memory of the worker, too. Nothing works with it afterwards. */
  async close(): Promise<void> {
    this.unsubscribe?.();
    await this.feeding.catch(() => {});
    this.open.uniffiDestroy();
  }
  private bag: any;
  /** What another tab needs to open it again. The app itself must not be asked then: some of its answers come from here. */
  private keys!: PersonKeys;
  private keysChanged = false;
  /** The document keys of the app's key bag, as the core knows them. */
  private known = new Set<string>();
  /** How far syncs with other devices got. */
  readonly cursors = new Map<string, unknown>();
  /** Gives the app the keys that the core has got or made, for `ts` as it was opened there. */
  async handOver(ts: any, removed: string[] = []): Promise<void> {
    const [tenant, { keys }] = [ts.getId(), await this.open.keysSince(0)];
    for (const id of removed) await this.bag.deleteKey('doc', tenant, id);
    const has = new Map((await keysIn(this.bag, tenant)).map((k) => [`${k.id} ${k.createdAt ?? 0}`, k.key]));
    for (const { id, key, createdAt } of keys) {
      if (has.get(`${id} ${createdAt ?? 0}`) !== key) await this.bag.set('doc', tenant, id, fromBase64(key), createdAt);
    }
    const user = ts.getCurrentPrivateUser();
    const ask = async (call: string, args: unknown[]) => JSON.parse((await this.open.person(JSON.stringify({ call, args })))!).value;
    const { userKey, selfGrant } = await ask('personKeys', []);
    if (userKey?.private) this.keys.userKey = userKey;
    if (selfGrant?.private) this.keys.selfGrant = selfGrant;
    const isNew = (key: any, pair: any) => key?.private && key.publicKey !== pair?.publicKey;
    if (!isNew(userKey, user.userKeyPair) && !isNew(selfGrant, user.deviceSelfGrantKeyPair)) return;
    const { userKeyPair, deviceSelfGrantKeyPair } = await ask('identity', [ts.getCurrentUserPassword()]);
    Object.assign(user, { userKeyPair }, deviceSelfGrantKeyPair && { deviceSelfGrantKeyPair });
    const own = ts.getUserKeyManager();
    if (userKey?.private) own.seedDecryptedUserKeyBytes(fromBase64(userKey.private));
    if (selfGrant?.private) own.seedDecryptedSelfGrantKeyBytes(fromBase64(selfGrant.private));
  }
  private stale = new Set(DIRECTORIES);
  private feeding: Promise<void> = Promise.resolve();
  private listening = false;
  /** Entries may have come in without this tenant's databases noticing, such as for another person here. */
  lookAgain(): void {
    for (const id of DIRECTORIES) this.stale.add(id);
  }
  /** After the core knows what the directories say. */
  ready(): Promise<Mindoo> {
    if (this.stale.size || this.keysChanged) this.feeding = this.feeding.catch(() => {}).then(() => this.feed());
    return this.feeding.then(() => this.open);
  }
  private async feed(): Promise<void> {
    if (this.keysChanged) {
      this.keysChanged = false;
      const all = await keysIn(this.bag, this.ts.getId());
      await this.open.takeKeys(JSON.stringify(all));
      const now = new Set(all.map((k) => k.id));
      const gone = [...this.known].filter((id) => !now.has(id));
      this.known = now;
      if (gone.length) await this.open.person(JSON.stringify({ call: 'dropKeys', args: [gone] }));
    }
    for (const id of [...this.stale]) {
      this.stale.delete(id);
      const db = await this.openDB(id);
      if (!this.listening) db.addChangeListener?.(() => this.stale.add(id));
      const store = db.getStore();
      const known = new Set(await this.open.entryIds(id, false));
      const fresh = (await store.getAllIds()).filter((e: string) => !known.has(e));
      for (let i = 0; i < fresh.length; i += 200) {
        await this.open.takeEntries(id, false, pack(await store.getEntries(fresh.slice(i, i + 200))));
      }
      const waiting = await Promise.all((await this.open.waitingIds(id, false)).map((e: string) => store.getEntryMetadata(e)));
      const pending = this.pending.get(id);
      if (pending) for (const e of fresh) pending.add(e);
      const accepted = waiting.filter((m: any) => m?.receivedAt !== undefined);
      if (accepted.length) await this.open.takeReceipts(id, false, JSON.stringify(accepted.map(metaOut)));
      if (await this.giveBack(id, db)) this.stale.delete(id);
    }
    this.listening = true;
  }
  /** What the core wrote into a directory, for the parts that still ask the other variant. */
  async giveBack(id: string, given?: any): Promise<boolean> {
    const db = given ?? (await this.openDB(id));
    const known = new Set<string>(await db.getStore().getAllIds());
    const fresh = (await this.open.entryIds(id, false)).filter((e: string) => !known.has(e));
    if (fresh.length) await db.getStore().putEntries(unpack(await this.open.entries(id, false, fresh)));
    const accepted = await this.receiptsFor(id, db.getStore(), fresh);
    if (accepted.length) await db.getStore().applyWitnessReceipts(accepted);
    // Even without anything new: people of one tenant share this store here, so it may be from somebody else.
    const all = [db];
    for (const ref of this.others) {
      const other = ref.deref();
      if (!other) this.others.delete(ref);
      else if (other !== db && other.getStore().getId() === id) all.push(other);
    }
    const done = Promise.all(all.map((d) => d.syncStoreChanges().catch((e: Error) => console.warn('[core] a directory was not read again', e))));
    // While the core is being fed nobody waits: this may ask the core for a key, which waits for the feeding.
    if (!given) await done;
    return fresh.length + accepted.length > 0;
  }
  /** Entries that the other variant has without a receipt, by directory. */
  private pending = new Map<string, Set<string>>();
  private async receiptsFor(id: string, theirs: any, fresh: string[]): Promise<Meta[]> {
    let pending = this.pending.get(id);
    if (!pending) {
      const all: Meta[] = await Promise.all((await theirs.getAllIds()).map((e: string) => theirs.getEntryMetadata(e)));
      this.pending.set(id, (pending = new Set(all.filter((m) => m && m.receivedAt === undefined).map((m) => m.id))));
    }
    for (const e of fresh) pending.add(e);
    if (!pending.size) return [];
    const waiting = new Set(await this.open.waitingIds(id, false));
    const mine = new RustStore(this.open, id, false, () => {});
    const now = await Promise.all([...pending].filter((e) => !waiting.has(e)).map((e) => mine.getEntryMetadata(e)));
    const accepted = now.filter((m): m is Meta => m?.receivedAt !== undefined);
    for (const m of accepted) pending.delete(m.id);
    return accepted;
  }
  /** The app opened the tenant again. The newest is the one to work with, so that those before can go. */
  adopt(ts: any, openDB: (id: string, o?: unknown) => Promise<any>): void {
    [this.ts, this.openDB, this.listening] = [ts, openDB, false];
    this.pending.clear();
    this.lookAgain();
  }
  /** The app may open the tenant again for the same person, and then has the directories once more. */
  private others = new Set<WeakRef<any>>();
  private seen = new WeakSet<object>();
  also(directory: object): void {
    if (this.seen.has(directory)) return;
    this.seen.add(directory);
    this.others.add(new WeakRef(directory));
  }
  private dbs = new Map<string, RustDB>();
  db(id: string): RustDB {
    let db = this.dbs.get(id);
    if (!db) this.dbs.set(id, (db = noticing(new RustDB(this, id), DIRECTORIES.includes(id) ? () => this.giveBack(id) : undefined)));
    return db;
  }
  /** The tenant as the app has it. */
  face: any;
  readonly drafts = new Map<string, RustDraft>();
  /** For what the databases borrow from the usual variant. */
  getCryptoAdapter = () => this.ts.getCryptoAdapter();
  forget = (id: string) => this.dbs.delete(id);
}

type PersonKeys = Record<string, unknown>;
type Key = { id: string; key: string; createdAt?: number };
async function keysIn(bag: any, tenant: string): Promise<Key[]> {
  const start = `doc:${tenant}:`;
  const ids = new Set<string>((await bag.listKeys()).filter((k: string) => k.startsWith(start)).map((k: string) => k.slice(start.length)));
  const of = async (id: string) =>
    (await bag.getAllKeyVersions('doc', tenant, id)).map((v: any) => ({ id, key: toBase64(v.key), createdAt: v.createdAt }));
  return (await Promise.all([...ids].map(of))).flat();
}

/** The same person on the same tenant has one place. */
const open = new Map<string, Promise<RustTenant>>();
/** The tenant objects of the app that use it, by its place. It is closed with the last one, so the app has to close all. */
const users = new Map<string, Set<symbol>>();
function leave(dir: string, mine: symbol): Promise<void> {
  const all = users.get(dir);
  return all?.delete(mine) && !all.size ? close(dir) : Promise.resolve();
}
const closing = new Map<string, Promise<void>>();
function close(dir: string): Promise<void> {
  const rust = open.get(dir);
  if (!rust) return closing.get(dir) ?? Promise.resolve();
  open.delete(dir);
  users.delete(dir);
  const done = rust.then((t) => t.close()).catch(() => {}).finally(() => closing.delete(dir));
  closing.set(dir, done);
  return done;
}
/** Where the core has what the app keeps under this name, also for one that nobody has open. */
const PLACES = 'mindoodb-core-places';
const places = (): Record<string, string[]> => JSON.parse(globalThis.localStorage?.getItem(PLACES) ?? '{}');
function setPlaces(name: string, dirs: string[]): void {
  const { [name]: _, ...all } = places();
  globalThis.localStorage?.setItem(PLACES, JSON.stringify(dirs.length ? { ...all, [name]: dirs } : all));
}
async function deletePlace(dir: string): Promise<void> {
  await close(dir);
  await deleteAt(dir);
}
/** Deletes what the core keeps for the stores of this name (`basePath` of their factory), without opening it. */
export async function deleteLocalTenant(name: string): Promise<void> {
  for (const dir of places()[name] ?? []) await deletePlace(dir);
  setPlaces(name, []);
}
/** The names of all that the core keeps something for. */
export const localTenantNames = (): string[] => Object.keys(places());
/** Before a backup: brings the stores of the app up to date, of which the core has newer ones. This takes open tenants.
    `names` are those of the browser's databases, and `closed` what could not be done. */
export async function giveBackLocalTenants(which: (name: string) => boolean): Promise<{ names: string[]; closed: string[] }> {
  const [names, closed]: [string[], string[]] = [[], []];
  for (const [name, dirs] of Object.entries(places())) {
    if (!which(name)) continue;
    for (const dir of dirs) {
      const t = await open.get(dir);
      if (t?.old) names.push(...(await t.old.giveBack(await t.ready())));
      else closed.push(name);
    }
  }
  return { names, closed };
}
/** The databases of a tenant that is open on this device. */
export async function localDatabasesOf(tenant: string): Promise<string[]> {
  const found = new Set<string>();
  for (const [dir, t] of open) {
    if (!dir.startsWith(`haven/${tenant}-`)) continue;
    for (const db of await (await t).open.databases()) found.add(db.name);
  }
  return [...found];
}
async function digest(text: string): Promise<string> {
  const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash).slice(0, 8), (b) => b.toString(16).padStart(2, '0')).join('');
}

export class BaseMindooTenantFactory extends Original {
  private isLocal: boolean;
  private place?: string;
  constructor(...args: ConstructorParameters<typeof Original>) {
    super(...args);
    const name = (args[0] as object).constructor.name;
    this.isLocal = !/Remote|InMemory/.test(name);
    this.place = (args[0] as any).defaultBasePath;
  }
  async openTenant(...args: any[]): Promise<any> {
    const ts: any = await (Original.prototype.openTenant as any).apply(this, args);
    const [id, adminKey, , user, , bag, options] = args;
    const keys = options?.preDecryptedUserKeys;
    const [signing, encryption] = [bytesOf(keys?.signingKey), bytesOf(keys?.encryptionKey)];
    if (!this.isLocal || !signing || !encryption) return ts;
    const pair = (publicKey: string, b: Uint8Array) => ({ publicKey, private: toBase64(b) });
    const own = pair(user.userSigningKeyPair.publicKey, signing);
    const given = {
      adminKey,
      username: user.username,
      signing: own,
      encryption: pair(user.userEncryptionKeyPair.publicKey, encryption),
      ...(await personKeys(ts, user, keys)),
    };
    const dir = `haven/${id}-${await digest(own.publicKey)}`;
    const openDB = ts.openDB.bind(ts);
    await closing.get(dir);
    if (this.place && !places()[this.place]?.includes(dir)) setPlaces(this.place, [...(places()[this.place] ?? []), dir]);
    let rust = open.get(dir);
    const isAgain = !!rust;
    if (!rust) {
      rust = RustTenant.of(ts, dir, given, bag, new Takeover(ts, dir));
      open.set(dir, rust);
      rust.catch((e) => {
        open.delete(dir);
        console.error('[core] the tenant could not be opened', e);
      });
    }
    const mine = Symbol();
    users.set(dir, (users.get(dir) ?? new Set()).add(mine));
    const dispose = ts.disposeCacheManager.bind(ts);
    ts.disposeCacheManager = async () => {
      await dispose();
      await leave(dir, mine);
    };
    const wipe = ts.wipeLocalTenant.bind(ts);
    ts.wipeLocalTenant = async (dbs?: string[]) => {
      await wipe(dbs);
      await deletePlace(dir);
    };
    personOver(ts, rust);
    draftsOver(ts, rust);
    /** `isOwn`: the other variant asks, for what it still answers itself. */
    const openAs = async (isOwn: boolean, db: string, o?: Record<string, unknown>) => {
      if (o?.ephemeral || (isOwn && DIRECTORIES.includes(db))) {
        const found = await openDB(db, o);
        // Not waited for: the core may be asking for this very directory.
        if (!o?.ephemeral && timeOf(o?.timeTravelDate) === null) void rust!.then((t) => t.also(found)).catch(() => {});
        return found;
      }
      const at = timeOf(o?.timeTravelDate);
      if (at !== null) {
        const t = await rust!;
        await t.old?.database(await t.ready(), db);
        await ts.assertCurrentUserCanOpenDB(db);
        const how = o!.timeBasis === 'trusted' ? 'trusted' : o!.persistTimeTravelCache ? 'kept' : undefined;
        return t.db(asOf(at, db, how));
      }
      if (o?.draftId) {
        const draft = await ts.openDraft(o.draftId);
        if (!draft) throw new Error(`Draft ${String(o.draftId)} has ended (committed or discarded)`);
        return draft.openDB(db);
      }
      const t = await rust!;
      await t.old?.database(await t.ready(), db);
      // It says why not, such as for a revoked device. It asks the core for all it needs.
      await ts.assertCurrentUserCanOpenDB(db);
      return t.db(db);
    };
    ts.openDB = (db: string, o?: Record<string, unknown>) => openAs(true, db, o);
    ts.purgeTimeTravelCache = async (db: string, date: unknown) => {
      const [t, at] = [await rust!, timeOf(date)];
      if (at === null) throw new Error('purgeTimeTravelCache requires a valid timeTravelDate');
      t.forget(asOf(at, db, 'kept'));
      await t.open.forgetPast(db, at);
    };
    ts.verifyEntrySignature = async (meta: Meta, encryptedData: Uint8Array, o?: { dbId?: string }) => {
      const t = await rust!;
      await t.ready();
      return t.open.isGenuine(o?.dbId, pack([{ ...meta, encryptedData }]));
    };
    const openDirectory = ts.openDirectory.bind(ts);
    ts.openDirectory = async () => directoryOver(await openDirectory(), await rust!);
    const closeDB = ts.closeDB?.bind(ts);
    ts.closeDB = async (db: string, o?: Record<string, unknown>) => {
      if (o?.ephemeral || (db === 'directory' && !o?.timeTravelDate)) return closeDB(db, o);
      const [t, at] = [await rust!, timeOf(o?.timeTravelDate)];
      if (o?.draftId) return t.forget(inDraft(String(o.draftId), db));
      if (at === null) return t.forget(db);
      return [undefined, 'trusted' as const, 'kept' as const].map((how) => t.forget(asOf(at, db, how))).some(Boolean);
    };
    const connect = ts.connectToServer.bind(ts);
    ts.connectToServer = async (url: string, db: string, kind?: unknown, o?: Record<string, unknown>) => {
      const store = await connect(url, db, kind, o);
      if (!/^https?:/.test(url) || o?.authAs || o?.irohTicket) return store;
      servers.set(store, url);
      // The core signs in as the person of the tenant. For anybody else, such as an administrator, the original does it.
      const as = store.setSyncAuthOverride?.bind(store);
      if (as) {
        store.setSyncAuthOverride = (who: unknown) => {
          if (who) servers.delete(store);
          else servers.set(store, url);
          as(who);
        };
        store.clearSyncAuthOverride = () => store.setSyncAuthOverride(null);
      }
      return store;
    };
    const face = faceOf(ts, { openDB: (db: string, o?: Record<string, unknown>) => openAs(false, db, o) });
    compared.behind.set(face, ts);
    void rust
      .then((t) => {
        t.face = face;
        if (isAgain) t.adopt(ts, openDB);
      })
      .catch(() => {});
    return face;
  }
}

const timeOf = (date: unknown): number | null => {
  if (date === undefined || date === null || date === '') return null;
  const at = date instanceof Date ? date.getTime() : typeof date === 'number' ? date : Date.parse(String(date));
  if (!Number.isFinite(at)) throw new Error(`Invalid timeTravelDate: ${String(date)}`);
  return Math.ceil(at);
};
/**
 * What the app gets. The other variant goes on with `ts`, and so with its own directories; the app
 * has those of the core.
 */
function faceOf(ts: any, own: Record<string, unknown>): any {
  const bound = new Map<PropertyKey, [unknown, unknown]>();
  return new Proxy(ts, {
    get(target, name) {
      if (typeof name === 'string' && Object.hasOwn(own, name)) return own[name];
      const value = Reflect.get(target, name) as unknown;
      if (typeof value !== 'function' || name === 'constructor') return value;
      const known = bound.get(name);
      if (known?.[0] === value) return known[1];
      const f = value.bind(target);
      bound.set(name, [value, f]);
      return f;
    },
    set(target, name, value) {
      if (typeof name === 'string' && Object.hasOwn(own, name)) own[name] = value;
      else target[name] = value;
      return true;
    },
  });
}
