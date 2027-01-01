import type * as core from '#core';
import { manage } from './administration.ts';

/** Documents that are created with it can only be read by these people. */
export interface NamedKey {
  id: string;
  title: string;
  comment?: string;
  /** Who has it. */
  people: string[];
  /** Whether this device has it. */
  isHere: boolean;
  /**
   * Whether administrators give it to people. Otherwise it was made or imported on this device, and `people` is empty.
   */
  isShared: boolean;
}

/**
 * Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
 * database, or for single documents. Administrators give them to people; `createLocal` and a file need none.
 *
 * ```ts
 * await team.keys.create('board', { title: 'The board', people: ['Ben Miller/Acme'] });
 * await team.database('decisions').create({ title: 'New office' }, { key: 'board' });
 * await team.sync(['decisions']);
 * ```
 */
export class Keys {
  /** Use `Tenant.keys`. */
  constructor(core: core.MindooLike) {
    this.core = core;
  }
  private core: core.MindooLike;

  /** Also those that this device does not have, and those that only this device knows of. */
  async all(): Promise<NamedKey[]> {
    const all: any[] = await manage(this.core, { do: 'keys' });
    return all.map((k) => ({ ...k, comment: k.comment ?? undefined }));
  }
  /** Makes a key for these people and the one at this device. The others get it with the next `sync` on both sides. */
  async create(id: string, { title, comment, people = [] }: { title?: string; comment?: string; people?: string[] } = {}): Promise<void> {
    await manage(this.core, { do: 'createKey', id, title, comment, members: people });
  }
  /**
   * Makes a key that only this device has. Nobody has to be an administrator for it. Others get it in a file of
   * `exportKeys`, or with `share` from an administrator who has it.
   */
  async createLocal(id: string): Promise<void> {
    await manage(this.core, { do: 'createLocalKey', id });
  }
  /**
   * What is written from now on has a new key, and the old one still opens what is there. If administrators give the
   * key to people, only administrators can do it, and the people get it with the next `sync`. Otherwise they need a new
   * file of `exportKeys`.
   */
  async renew(id: string): Promise<void> {
    await manage(this.core, { do: 'renewKey', id });
  }
  /**
   * Takes a key from this device that no administrator gives to people. Here, what was written with it can only be read
   * again after `importKeys`, and if nobody else has the key and there is no file, by nobody ever.
   */
  async removeLocal(id: string): Promise<void> {
    await manage(this.core, { do: 'removeLocalKey', id });
  }
  /**
   * The text of a file with these keys, encrypted with a password: for `importKeys` on another device, for a backup,
   * and for Haven. Whoever has the file and the password can read what was written with the keys.
   */
  exportKeys(ids: string[], password: string): Promise<string> {
    return manage(this.core, { do: 'exportKeys', ids, password });
  }
  /**
   * Takes over the keys from a file of `exportKeys` or of Haven and returns their ids. Keys that are here already stay,
   * so an app can bring its keys along and do this at every start. All or none: a wrong password changes nothing.
   */
  importKeys(file: string, password: string): Promise<string[]> {
    return manage(this.core, { do: 'importKeys', file, password });
  }
  /**
   * They can read all that was written with it, also before. Also for a key that was made or imported on this device.
   */
  async share(id: string, people: string[]): Promise<void> {
    await manage(this.core, { do: 'shareKey', id, members: people });
  }
  /**
   * Their devices delete the key, and the others get a new one: what is written from then on stays closed even to somebody
   * who kept a copy of the old one.
   */
  async unshare(id: string, people: string[]): Promise<void> {
    await manage(this.core, { do: 'unshareKey', id, members: people });
  }
  /** Administrators do not give it to anybody any more. Whoever has it keeps it, and with it the documents. */
  async delete(id: string): Promise<void> {
    await manage(this.core, { do: 'deleteKey', id });
  }
  /** The key of new documents in a database. Undefined: everybody in the tenant can read them. */
  async ofDatabase(database: string): Promise<string | undefined> {
    return (await manage(this.core, { do: 'databaseKey', database })) ?? undefined;
  }
  /**
   * From the next `sync` on, all devices create documents in this database with the key, unless they name another one or
   * readers. Those that are there stay as they are. It needs limits, see `Administration.setAccess`.
   */
  async setForDatabase(database: string, id: string | undefined): Promise<void> {
    await manage(this.core, { do: 'setDatabaseKey', database, id });
  }
}
