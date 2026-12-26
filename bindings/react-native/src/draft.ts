import type * as core from '#core';
import type { Database } from './database.ts';
import type { Fields } from './values.ts';

export type DraftKind = 'created' | 'changed' | 'deleted' | 'unchanged';
export interface DraftChanges {
  /** Of the database. */
  name: string;
  docs: { id: string; kind: DraftKind }[];
  created: number;
  changed: number;
  deleted: number;
}
export interface DraftDifference {
  kind: DraftKind;
  /** `before` and `after` are missing where there is no such field. */
  fields: { field: string; before?: unknown; after?: unknown }[];
}

/**
 * Changes that stay on this device until somebody has looked at them. Its databases show the live
 * documents with those changes, and work like any other one.
 *
 * ```ts
 * const draft = await team.createDraft('New prices');
 * await draft.database('products').update(id, { price: 12 });
 * for (const db of await draft.changes()) console.log(db.name, db.changed);
 * await draft.commit(); // or discard()
 * ```
 */
export class Draft {
  /** Use `Tenant.createDraft`. */
  constructor(core: core.MindooLike, open: (name: string) => Database<any>, info: { id: string; label?: string; createdAt: number }) {
    this.core = core;
    this.open = open;
    this.id = info.id;
    this.label = info.label;
    this.created = new Date(info.createdAt);
  }
  private core: core.MindooLike;
  private open: (name: string) => Database<any>;
  readonly id: string;
  readonly label?: string;
  readonly created: Date;

  database<T extends object = Fields>(name: string): Database<T> {
    return this.open(`draft:${this.id}/${name}`);
  }
  /** What it changed, by database. */
  async changes(database?: string): Promise<DraftChanges[]> {
    const all = JSON.parse(await this.core.draftChanges(this.id, database));
    return all.map(({ dbId, docs, created, changed, deleted }: any) => ({
      name: dbId,
      docs: docs.map((d: any) => ({ id: d.docId, kind: d.kind })),
      created,
      changed,
      deleted,
    }));
  }
  /** The fields of a document that differ from the live one. */
  async difference(database: string, document: string): Promise<DraftDifference> {
    const { kind, fields } = JSON.parse(await this.core.draftDiff(this.id, database, document));
    return { kind, fields: fields.map(({ kind: _, ...f }: any) => f) };
  }
  /**
   * Moves the changes into the live databases: all, those of a database or of some documents in it. The
   * next sync sends them. Returns whether nothing is left, and with that the draft has ended.
   */
  async commit(database?: string, documents?: string[]): Promise<boolean> {
    return JSON.parse(await this.core.commitDraft(this.id, database, documents)).finished;
  }
  /** Drops the changes. Without a database the draft ends. */
  discard(database?: string, documents?: string[]): Promise<void> {
    return this.core.discardDraft(this.id, database, documents);
  }
}
