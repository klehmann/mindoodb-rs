// Drafts of a tenant: changes that stay on this device until somebody has looked at them.
import { DraftNotAllowedError } from 'mindoodb/browser';
import { inDraft, type RustDB } from './db.ts';
import { DIRECTORIES, type RustTenant } from './tenant.ts';

interface Info {
  id: string;
  createdAt: number;
  label?: string;
  databases: string[];
}
type Part = { dbId?: string; docIds?: readonly string[] };
type Fields = Record<string, any>;

export class RustDraft {
  constructor(
    private tenant: RustTenant,
    private info: Info,
  ) {}
  get id(): string {
    return this.info.id;
  }
  getInfo = (): Info => ({ ...this.info, databases: [...this.info.databases] });
  /** What the core says now: another tab of the program may have opened more databases in it. */
  now = (info: Info): this => ((this.info = info), this);

  async openDB(id: string): Promise<RustDB> {
    if (DIRECTORIES.includes(id)) throw new DraftNotAllowedError(`Opening the database "${id}"`);
    const name = inDraft(this.id, id);
    const app = await this.tenant.ready();
    await this.tenant.old?.database(app, id);
    // Notes the database in the draft, and fails if the draft has ended.
    await app.docIds(name, false);
    if (!this.info.databases.includes(id)) this.info.databases.push(id);
    return this.tenant.db(name);
  }
  listChanges = async (db?: string): Promise<Fields[]> => JSON.parse(await (await this.tenant.ready()).draftChanges(this.id, db));
  async diff(db: string, doc: string): Promise<Fields> {
    return JSON.parse(await (await this.tenant.ready()).draftDiff(this.id, db, doc));
  }
  async commit(o: Part = {}): Promise<{ databases: Fields[]; finished: boolean }> {
    if (o.docIds && o.dbId === undefined) throw new Error('commit with docIds needs the dbId of the documents');
    const done = JSON.parse(await (await this.tenant.ready()).commitDraft(this.id, o.dbId, o.docIds && [...o.docIds]));
    if (done.finished) this.end();
    return done;
  }
  async discard(o: Part = {}): Promise<void> {
    if (o.docIds && o.dbId === undefined) throw new Error('discard with docIds needs the dbId of the documents');
    const app = await this.tenant.ready();
    await app.discardDraft(this.id, o.dbId, o.docIds && [...o.docIds]);
    if (!(await list(this.tenant)).some((d) => d.id === this.id)) this.end();
  }
  private end(): void {
    for (const db of this.info.databases) this.tenant.forget(inDraft(this.id, db));
    this.tenant.drafts.delete(this.id);
  }
}

const list = async (t: RustTenant): Promise<Info[]> => {
  const app = await t.ready();
  await t.old?.drafts(app);
  return JSON.parse(await app.drafts());
};
/** The same draft is the same object for everybody. */
function objectOf(t: RustTenant, info: Info): RustDraft {
  const known = t.drafts.get(info.id);
  if (known) return known.now(info);
  const draft = new RustDraft(t, info);
  t.drafts.set(info.id, draft);
  return draft;
}
/** Gives a tenant the drafts of the core. */
export function draftsOver(ts: Fields, rust: Promise<RustTenant>): void {
  const open = async (id: string) => {
    const t = await rust;
    const info = (await list(t)).find((d) => d.id === id);
    return info ? objectOf(t, info) : null;
  };
  const newest = async () => {
    const t = await rust;
    const info = (await list(t)).at(-1);
    return info ? objectOf(t, info) : null;
  };
  const create = async (o?: { label?: string }) => (await open(await (await (await rust).ready()).createDraft(o?.label || undefined)))!;
  ts.listDrafts = async () => list(await rust);
  ts.openDraft = open;
  ts.createDraft = create;
  ts.getActiveDraft = newest;
  ts.startDraft = async (o?: { label?: string }) => (await newest()) ?? create(o);
}
