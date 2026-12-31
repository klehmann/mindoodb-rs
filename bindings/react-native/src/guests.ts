import * as core from '#core';
import { manage } from './administration.ts';
import { MindooError } from './mindooError.ts';

/** What links for guests may do at most. */
export interface GuestAccess {
  maxDays: number;
  /** Of all files and documents of one link. */
  maxBytes: number;
}
export interface GuestLinkOptions {
  /** What the guest sees before the PIN, such as who sent the link. */
  name: string;
  /** At least 4 characters. Send it another way than the link. */
  pin: string;
  days: number;
  /** How often a guest can open it, or how many documents can be handed in. Once if it is missing. */
  limit?: number;
}
export interface CreatedGuestLink {
  id: string;
  /** Put it after the `#` of the address of a page of yours, which never gets to a server. Nobody can show it again. */
  link: string;
}
/** A link that this person made. */
export interface GuestLink {
  id: string;
  name: string;
  isUpload: boolean;
  /** Where the copy is, or where documents get to: their ids start with `memo_t` and the id of the link. */
  database: string;
  until: Date;
  isRevoked: boolean;
}
/** What the server knows about a link. */
export interface GuestLinkUsage {
  /** How often a guest came in. */
  signIns: number;
  /** What was handed in. */
  documents: number;
  bytes: number;
  /** After too many wrong PINs, until there is a new one. */
  isLocked: boolean;
}
/** What a link says before the PIN. */
export interface GuestLinkInfo {
  name: string;
  isUpload: boolean;
  server: string;
}
export interface GuestFile {
  fileName: string;
  mimeType?: string;
  data: Uint8Array;
}
export interface GuestContent {
  fields: Record<string, unknown>;
  files: Required<GuestFile>[];
}
/** The PIN was wrong, or the link does not work any more. */
export class GuestRefused extends MindooError {
  constructor(message: string, isLocked: boolean, attemptsLeft?: number) {
    super(message, { kind: 'linkRefused', attemptsLeft });
    this.name = 'GuestRefused';
    this.isLocked = isLocked;
  }
  readonly isLocked: boolean;
}

/**
 * Links for people who are not in the tenant: to read one document, or to hand some in. Everything stays encrypted on the
 * server, for the key is in the link.
 *
 * ```ts
 * await team.guests.setAccess({ maxDays: 90, maxBytes: 25_000_000 }); // once, by an administrator
 * const { link } = await team.guests.createReadLink('reports', id, { name: 'Anna Smith', pin: '4711', days: 14, limit: 5 });
 *
 * // The guest, who needs no tenant.
 * const content = await Guests.open(link, { pin: '4711' });
 * ```
 */
export class Guests {
  /** Use `Tenant.guests`. */
  constructor(core: core.MindooLike) {
    this.core = core;
  }
  private core: core.MindooLike;

  /** Undefined: there are no links for guests. A tenant begins like that. */
  async access(): Promise<GuestAccess | undefined> {
    return (await manage(this.core, { do: 'guestAccess' })) ?? undefined;
  }
  /**
   * Whether members of the tenant can make links for guests, and with which limits. Undefined ends all links that there are.
   * For administrators.
   */
  async setAccess(access: GuestAccess | undefined): Promise<void> {
    await manage(this.core, { do: 'setGuestAccess', access });
  }
  /**
   * To read one document as it is now, with its files. Later changes do not get into the copy. This syncs, so the guest can
   * use the link at once.
   */
  createReadLink(database: string, id: string, options: GuestLinkOptions): Promise<CreatedGuestLink> {
    return this.create({ kind: 'read', database, id }, options);
  }
  /**
   * To hand in documents with files, which get into this database. Its name starts with `gfolders_`. Besides the person at
   * this device, `readers` can read them.
   */
  createUploadLink(database: string, { readers = [], ...options }: GuestLinkOptions & { readers?: string[] }): Promise<CreatedGuestLink> {
    return this.create({ kind: 'upload', database, readers }, options);
  }
  private create(about: Record<string, unknown>, { name, pin, days, limit = 1 }: GuestLinkOptions): Promise<CreatedGuestLink> {
    return manage(this.core, { do: 'createGuestLink', new: { about, name, pin, days, limit } });
  }
  /** Those that this person made, the latest first. */
  async links(): Promise<GuestLink[]> {
    const all: any[] = await manage(this.core, { do: 'guestLinks' });
    return all.map((l) => ({ ...l, until: new Date(l.until) }));
  }
  /** Asks the server. Undefined if it does not know the link. */
  async usage(link: GuestLink): Promise<GuestLinkUsage | undefined> {
    return (await manage(this.core, { do: 'guestLinkUse', id: link.id })) ?? undefined;
  }
  /** The link does not work any more, also for somebody who has it open. What was handed in stays. This syncs. */
  async revoke(link: GuestLink): Promise<void> {
    await manage(this.core, { do: 'revokeGuestLink', id: link.id });
  }
  /** Also opens a link again that is locked after wrong ones. This syncs. */
  async setPin(link: GuestLink, pin: string): Promise<void> {
    await manage(this.core, { do: 'setGuestLinkPin', id: link.id, pin });
  }

  // ---- for a guest

  /**
   * What a link says before the PIN. `link` is what {@link createReadLink} returned, or a whole address with it after the
   * `#`.
   */
  static read(link: string): Promise<GuestLinkInfo> {
    return ask({ do: 'read', link });
  }
  /** The document with its files. Each time counts. Fails with {@link GuestRefused} if the PIN is wrong. */
  static async open(link: string, { pin }: { pin: string }): Promise<GuestContent> {
    const { fields, files } = await ask({ do: 'open', link, pin });
    return { fields, files: files.map((f: any) => ({ ...f, data: fromBase64(f.data) })) };
  }
  /**
   * Hands in a document, which only the readers of the link can open, and returns its id. It has `type` in the field of this
   * name, and in `delivery` which link it came by.
   */
  static send(
    link: string,
    { pin, type, fields, files = [] }: { pin: string; type: string; fields: Record<string, unknown>; files?: GuestFile[] },
  ): Promise<string> {
    return ask({ do: 'send', link, pin, kind: type, fields, files: files.map((f) => ({ ...f, data: toBase64(f.data) })) });
  }
}
async function ask(request: Record<string, unknown>): Promise<any> {
  const answer = JSON.parse(await core.guest(JSON.stringify(request)));
  const { refused } = answer;
  if (refused) throw new GuestRefused(refused.message, refused.isLocked, refused.attemptsLeft ?? undefined);
  return answer;
}
const PIECE = 0x8000;
function toBase64(data: Uint8Array): string {
  let text = '';
  for (let i = 0; i < data.length; i += PIECE) text += String.fromCharCode(...data.subarray(i, i + PIECE));
  return btoa(text);
}
const fromBase64 = (text: string): Uint8Array => Uint8Array.from(atob(text), (c) => c.charCodeAt(0));
