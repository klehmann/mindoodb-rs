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
}

/**
 * Keys for some people of the tenant. What is written with one, only they can read, not even the administrator. For a whole
 * database, or for single documents. Only administrators can make them.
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

  /** Also those that this device does not have. */
  async all(): Promise<NamedKey[]> {
    const all: any[] = await manage(this.core, { do: 'keys' });
    return all.map((k) => ({ ...k, comment: k.comment ?? undefined }));
  }
  /** Makes a key for these people and the one at this device. The others get it with the next `sync` on both sides. */
  async create(id: string, { title, comment, people = [] }: { title?: string; comment?: string; people?: string[] } = {}): Promise<void> {
    await manage(this.core, { do: 'createKey', id, title, comment, members: people });
  }
  /** They can read all that was written with it, also before. */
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
  /** Nobody gets it any more. Whoever has it keeps it, and with it the documents. */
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
