// The database class of the TypeScript variant, as far as Haven uses it, over the core.
import { BaseMindooDB, DocumentDeletedError, DocumentNotFoundError, DraftNotAllowedError, MindooQueryError } from 'mindoodb/browser';
import type { Mindoo } from '../../web/dist/web/src/core.js';
import { ChangeDocDraft, type DraftOp } from '#draft';
import { RustDoc, type State } from './doc.ts';
import { RustStore } from './store.ts';
import type { RustTenant } from './tenant.ts';
import { Carrier, wayTo, type Way } from './ways.ts';
import { fromBase64, hasEnded, pack, packFiles, toBase64, typed, unpackFiles, type Meta } from './wire.ts';

type Fields = Record<string, any>;
interface Cursor {
  changeSeq?: number;
  feedEpoch?: string;
  lastModified: number;
  docId: string;
}
interface Listed {
  docId: string;
  lastModified: number;
  isDeleted: boolean;
  isReadable: boolean;
  at: number;
}
/** Cursors of the other variant mean nothing here. */
const EPOCH = 'core';
const PAGE = 200;
const prefixes = (o?: { idPrefix?: string | readonly string[] }): readonly string[] | undefined =>
  o?.idPrefix === undefined ? undefined : typeof o.idPrefix === 'string' ? [o.idPrefix] : o.idPrefix;
/** `task` stands for `task` and `task_…`, not for `tasks`. */
const fits = (id: string, p?: readonly string[]) => !p || p.map((x) => x.replace(/_+$/, '')).some((x) => !x || id === x || id.startsWith(`${x}_`));

const original = BaseMindooDB.prototype as any;
const COPIES = 20;
/** The files an archive was read from. */
const archives = new WeakMap<object, Record<string, Uint8Array>>();
let count = crypto.getRandomValues(new Uint32Array(1))[0]!;
const process = [...crypto.getRandomValues(new Uint8Array(5))].map((b) => b.toString(16).padStart(2, '0')).join('');
/** Like `ids::object_id` in the core. */
const objectId = () => Math.floor(Date.now() / 1000).toString(16).padStart(8, '0') + process + (count++ & 0xffffff).toString(16).padStart(6, '0');
const innermost = new WeakMap<object, RustDB>();
const inner = (db: any): RustDB => innermost.get(db) ?? db;

function steps(ops: DraftOp[]): Fields[] {
  return ops.flatMap((op): Fields[] => {
    const field = op.path;
    if (op.kind === 'set') return [{ do: 'set', field, value: typed(op.value) }];
    if (op.kind === 'delete') return [{ do: 'remove', field }];
    if (op.kind === 'text') return [{ do: 'write', field, text: op.value }];
    if (op.kind === 'counter') return [{ do: 'add', field, amount: op.delta }];
    const take = { do: 'take', field, at: op.index, count: op.deleteCount };
    const insert = { do: 'insert', field, at: op.index, values: op.items.map(typed) };
    return [...(op.deleteCount ? [take] : []), ...(op.items.length ? [insert] : [])];
  });
}

const DRAFT = /^draft:([^/]+)\//;
const PAST = /^past(?:\.(trusted|kept))?:(\d+)\//;
/** The core's name of a database in a draft. */
export const inDraft = (draft: string, db: string) => `draft:${draft}/${db}`;
/** The core's name of a database as it was. */
export const asOf = (at: number, db: string, how?: 'trusted' | 'kept') => `past${how ? `.${how}` : ''}:${at}/${db}`;
/** What reaches beyond a draft. */
const NOT_IN_DRAFT = new Set(
  ('addRecipients removeRecipients setRecipients repairRecipients revealHistory createDepositKey purgeDocumentHistory ' +
    'requestPurgeOfDeletedDocuments pullChangesFrom pushChangesTo').split(' '),
);
/** What changes a database, by the name that the other variant gives in its refusal. */
const WRITES: Record<string, string> = Object.fromEntries(
  ('createDocument createDocuments changeDoc changeDocs applyDocumentUpdates restoreDocumentToEntry deleteDocumentWithChange applyAutomergeChanges ' +
    'purgeDocumentHistory requestPurgeOfDeletedDocuments importDocumentArchive pullChangesFrom pushChangesTo').split(' ').map((n) => [n, n]),
);
for (const n of ['deleteDocument', 'undeleteDocument', 'undeleteDocuments']) WRITES[n] = 'document lifecycle mutation';
for (const n of ['addRecipients', 'removeRecipients', 'setRecipients', 'repairRecipients', 'revealHistory']) WRITES[n] = 'changeDoc';

export interface BulkChangeResult {
  changed: string[];
  /** Missing, deleted, or not readable here. */
  skipped: string[];
}
/** Like in the other variant: a later part failed, and `changed` is written. */
export class BulkChangeError extends Error {
  constructor(readonly cause: unknown, readonly changed: string[], readonly skipped: string[]) {
    super(`Changed ${changed.length} documents, then failed: ${cause instanceof Error ? cause.message : String(cause)}`);
    this.name = 'BulkChangeError';
  }
}
const isMissing = (e: any, id: string) => ['DocumentNotFoundError', 'DocumentDeletedError'].includes(e?.name) && e.docId === id;
class Bulk {
  changed = new Set<string>();
  skipped = new Set<string>();
  constructor(private ids: string[]) {}
  take({ changed, skipped, failed }: Fields): void {
    for (const id of changed) this.changed.add(id);
    for (const id of skipped) this.skipped.add(id);
    if (failed) throw new Error(failed);
  }
  result(): BulkChangeResult {
    const ids = [...new Set(this.ids)];
    return { changed: ids.filter((id) => this.changed.has(id)), skipped: ids.filter((id) => this.skipped.has(id) && !this.changed.has(id)) };
  }
  stopped(e: unknown): unknown {
    const { changed, skipped } = this.result();
    return changed.length ? new BulkChangeError(e, changed, skipped) : e;
  }
}

const wrongQuery = (e: Error): never => {
  if (!/^(Query|Aggregat)/.test(e.message)) throw e;
  // Only the text of an error gets here. By this code an app turns the index on or searches on its own.
  throw new MindooQueryError(e.message, /full-text indexing is not enabled|is not one of the vectors/.test(e.message) ? 'fulltext-not-enabled' : undefined);
};

export class RustDB {
  constructor(
    private tenant: RustTenant,
    /** What the core calls it. */
    readonly dbId: string,
  ) {}
  /** The core, when it knows what the directories say now. */
  app = (): Promise<Mindoo> => this.tenant.ready();
  getTenant = () => this.tenant.face ?? this.tenant.ts;
  isAdminOnlyDb = () => false;
  isTimeTravelMode = () => PAST.test(this.dbId);
  isReadOnly = () => this.isTimeTravelMode();
  getTimeTravelDate = (): number | null => Number(PAST.exec(this.dbId)?.[2] ?? 0) || null;
  getTimeBasis = () => (PAST.exec(this.dbId)?.[1] === 'trusted' ? 'trusted' : 'author');
  /** What people call it. */
  getName = () => this.dbId.replace(DRAFT, '').replace(PAST, '');
  getDraftId = (): string | null => DRAFT.exec(this.dbId)?.[1] ?? null;
  /** A draft counts on its own: a place in it says nothing about the live data, and an app keeps its cursor when Haven moves it from one to the other. */
  private epoch = () => (this.dbId === this.getName() ? EPOCH : `${EPOCH}:${this.dbId.slice(0, -this.getName().length - 1)}`);
  private cursorOf = (c: Listed): Cursor => ({ changeSeq: c.at, feedEpoch: this.epoch(), lastModified: c.lastModified, docId: c.docId });
  private placeOf = (c: Cursor | null | undefined): number => (c?.feedEpoch === this.epoch() ? (c.changeSeq ?? 0) : 0);
  getStore = () => new RustStore(this.tenant.open, this.dbId, false, this.told);
  getAttachmentStore = () => new RustStore(this.tenant.open, this.dbId, true, this.told);

  /** Where files may be that are not here: the store that the app would read from. */
  farFiles = (): any => (this.getDraftId() ? undefined : this.tenant.ts.storeFactory.createStore(this.getName()).attachmentStore);

  // ---- reading

  private async read(id: string): Promise<State | undefined> {
    return (await (await this.app()).docState(this.dbId, id)) ?? undefined;
  }
  async getDocument(id: string): Promise<RustDoc> {
    const state = await this.read(id);
    if (!state) throw new DocumentNotFoundError(id);
    if (state.deleted) throw new DocumentDeletedError(id);
    return new RustDoc(this, state);
  }
  async getAllDocumentIds(o?: { idPrefix?: string | readonly string[] }): Promise<string[]> {
    const p = prefixes(o);
    return (await (await this.app()).docIds(this.dbId, false)).filter((id: string) => fits(id, p));
  }
  async getDeletedDocumentIds(o?: { idPrefix?: string | readonly string[] }): Promise<string[]> {
    const p = prefixes(o);
    return (await (await this.app()).docIds(this.dbId, true)).filter((id: string) => fits(id, p));
  }
  async getDocumentAtTimestamp(id: string, at: number): Promise<RustDoc | null> {
    const state = await (await this.app()).docStateAt(this.dbId, id, at);
    return state ? new RustDoc(this, state) : null;
  }
  async *iterateDocumentHistory(id: string) {
    const [app, limit] = [await this.app(), 50];
    for (let from = 0; ; from += limit) {
      const all = await app.revisions(this.dbId, id, from, limit);
      for (const r of all) {
        const by = r.attribution ? { attribution: r.attribution } : {};
        const change = { changeEntryId: r.entryId, changeCreatedAt: r.createdAt, changeCreatedByPublicKey: r.author };
        yield { doc: new RustDoc(this, r.state), ...change, changeDependencyIds: r.dependencyIds, ...by };
      }
      if (all.length < limit) return;
    }
  }
  async listDocumentCreationDates(o?: Fields): Promise<{ docId: string; createdAt: number }[]> {
    const [all, p, include] = [await (await this.app()).created(this.dbId), prefixes(o), o?.include ?? 'existing'];
    const isWanted = (d: any) => fits(d.docId, p) && (include === 'all' || d.isDeleted === (include === 'deleted'));
    return all.filter(isWanted).map(({ docId, createdAt }) => ({ docId, createdAt }));
  }
  listInaccessibleDocuments = async (): Promise<any[]> => (await this.app()).unreadable(this.dbId);
  canCreate = async (o: Fields = {}) => (await this.app()).may(this.dbId, 'create', undefined, JSON.stringify(typed(o.initialValues ?? {})));
  canChange = async (doc: RustDoc, after: Fields) => (await this.app()).may(this.dbId, 'change', doc.getId(), JSON.stringify(after));
  canDelete = async (doc: RustDoc) => (await this.app()).may(this.dbId, 'delete', doc.getId());
  canUndelete = async (doc: RustDoc) => (await this.app()).may(this.dbId, 'undelete', doc.getId());
  async query(query: Fields, _?: unknown): Promise<any> {
    if (query.text) await this.readFiles();
    return JSON.parse(await (await this.app()).query(this.dbId, JSON.stringify(query)).catch(wrongQuery));
  }
  async aggregate(query: Fields): Promise<any> {
    if (query.text) await this.readFiles();
    return JSON.parse(await (await this.app()).aggregate(this.dbId, JSON.stringify(query)).catch(wrongQuery));
  }
  queryLive(query: Fields, onResult: (r: any) => void, o?: { onError?: (e: unknown) => void }) {
    let [seen, isOver, isRunning, again] = [undefined as string | undefined, false, false, false];
    const run = async (always = false): Promise<void> => {
      if (isRunning) return void (again = true);
      isRunning = true;
      try {
        if (query.text) await this.readFiles();
        const result = await (await this.app()).query(this.dbId, JSON.stringify(query));
        if (!isOver && (always || result !== seen)) onResult(JSON.parse(result));
        seen = result;
      } catch (e) {
        // There is nothing more to say about a draft that is gone. Only who asks for the first time hears that.
        if (hasEnded(e) && seen !== undefined) isOver = true;
        if (!isOver) o?.onError?.(e);
      }
      isRunning = false;
      if (again && !isOver) {
        again = false;
        await run();
      }
    };
    const watch = this.app().then((app) => app.queryChanges(this.dbId, JSON.stringify(query)));
    void watch.then(
      async (w) => {
        while (await w.next()) await run();
      },
      (e) => o?.onError?.(e),
    );
    void run();
    const unsubscribe = () => {
      isOver = true;
      void watch.then((w) => w.stop(), () => {});
    };
    return { unsubscribe, refresh: () => run(true) };
  }

  // ---- what changed

  private newest: Cursor | null = null;
  getLatestChangeCursor = () => this.newest;
  private async *feed(cursor: Cursor | null, o?: { idPrefix?: string | readonly string[]; docFilter?: (id: string) => boolean }) {
    const [app, p] = [await this.app(), prefixes(o)];
    for (let at = this.placeOf(cursor); ; ) {
      const { docs, next, more } = (await app.changedDocs(this.dbId, at, PAGE)) as { docs: Listed[]; next: number; more: boolean };
      for (const c of docs) if (fits(c.docId, p) && (o?.docFilter?.(c.docId) ?? true)) yield c;
      const last = docs.at(-1);
      if (last && last.at >= this.placeOf(this.newest)) this.newest = this.cursorOf(last);
      if (!more) return;
      at = next;
    }
  }
  async *iterateChangeMetadataSince(cursor: Cursor | null, o?: Fields) {
    for await (const c of this.feed(cursor, o)) {
      yield { docId: c.docId, lastModified: c.lastModified, isDeleted: c.isDeleted || !c.isReadable, cursor: this.cursorOf(c) };
    }
  }
  async *iterateChangesSince(cursor: Cursor | null, o?: Fields) {
    for await (const c of this.feed(cursor, o)) {
      const state = c.isReadable ? await this.read(c.docId) : undefined;
      const none = { id: c.docId, deleted: true, createdAt: c.lastModified, lastModified: c.lastModified, keyId: '', heads: [], data: {} };
      const gone: State = { ...none, isAwaitingWitness: false, isWitnessed: false, isUnreadable: !c.isReadable };
      yield { doc: new RustDoc(this, state?.deleted ? { ...state, data: {} } : (state ?? gone)), cursor: this.cursorOf(c) };
    }
  }

  private listeners = new Set<(e: Fields) => void>();
  private watching = false;
  private isIngest = 0;
  private told = () => void this.tell();
  addChangeListener(f: (e: Fields) => void): () => void {
    this.listeners.add(f);
    if (!this.watching) {
      this.watching = true;
      void this.follow();
    }
    return () => this.listeners.delete(f);
  }
  private follow = async () => {
    const watch = await (await this.app()).changes(this.dbId);
    // Only what comes from now on.
    for await (const _ of this.feed(this.newest));
    while (await watch.next()) await this.tell();
  };
  private telling: Promise<void> = Promise.resolve();
  private tell(): Promise<void> {
    const origin = this.isIngest ? 'ingest' : 'local';
    const next = this.telling.then(async () => {
      if (!this.watching) return;
      const changes: Fields[] = [];
      for await (const c of this.feed(this.newest)) {
        changes.push({ docId: c.docId, isDeleted: c.isDeleted || !c.isReadable, lastModified: c.lastModified });
      }
      if (changes.length) for (const f of [...this.listeners]) f({ changes, cursor: this.newest, origin });
    });
    this.telling = next.catch((e) => {
      if (hasEnded(e)) this.watching = false;
      else console.error('[core] the listeners of', this.dbId, e);
    });
    return this.telling;
  }

  // ---- writing

  async createDocument(o: Fields = {}): Promise<RustDoc> {
    const { attachments, initialValues, signingKeyPair: _, signingKeyPassword: __, ...rest } = o;
    const app = await this.app();
    const id = await app.createDocWith(this.dbId, JSON.stringify({ ...rest, ...this.how(o), initialValues: typed(initialValues ?? {}) }));
    for (const a of attachments ?? []) await app.addFile(this.dbId, id, a.fileName, a.mimeType, a.data);
    return new RustDoc(this, (await this.read(id))!);
  }
  async createDocuments(all: Fields[]): Promise<RustDoc[]> {
    const out: RustDoc[] = [];
    for (const o of all) out.push(await this.createDocument(o));
    return out;
  }
  /** What the core needs to know about a change, from the options of any writing call. */
  private how(o: Fields = {}): Fields {
    const { signingKeyPair: key, signingKeyPassword: password, attribution, bypassAccessControlPrecheck } = o;
    return { attribution, bypassAccessControlPrecheck: !!bypassAccessControlPrecheck, ...(key ? { signer: { key: key.privateKey ?? key, password } } : {}) };
  }
  async changeDoc(doc: RustDoc, change: (d: any) => void | Promise<void>, o?: Fields): Promise<void> {
    const [app, id] = [await this.app(), doc.getId()];
    const { ops, files, contents } = await this.record(id, change);
    if (ops.length || files.length) {
      const whole = JSON.stringify({ steps: ops, files });
      await app.writeDoc(this.dbId, id, whole, JSON.stringify(this.how(o)), new Blob(contents));
    }
    doc.state = (await this.read(id))!;
  }
  /** What a callback does to a document, without writing it. */
  private async record(id: string, change: (d: any) => void | Promise<void>): Promise<{ ops: any[]; files: Fields[]; contents: Blob[] }> {
    const now = (await this.getDocument(id)).state;
    let isActive = true;
    const active = (what: string) => {
      if (!isActive) throw new Error(`${what}() cannot be called after changeDoc() callback has completed.`);
    };
    const draft = new ChangeDocDraft(now.data, {
      scalarKind: () => null,
      readScalar: (v) => v,
      makeCounter: (v) => v,
      isRichTextInBase: () => false,
      assertActive: active,
    });
    const path = (p: string | (string | number)[]) => (typeof p === 'string' ? [p] : [...p]);
    // Fields and files are one change: it holds, or nothing does.
    const [files, contents] = [[] as Fields[], [] as Blob[]];
    let refs: Fields[] = [...(now.data._attachments ?? [])];
    const find = (file: string) => {
      const found = refs.find((a) => a.attachmentId === file);
      if (!found) throw new Error(`Attachment ${file} not found in document ${id}`);
      return found;
    };
    const add = async (parts: BlobPart[], name: string, mimeType: string, keyId?: string) => {
      active('addAttachment');
      const content = new Blob(parts);
      const ref: Fields = { attachmentId: objectId(), fileName: name, mimeType, size: content.size, createdAt: Date.now() };
      ref.decryptionKeyId = keyId ?? now.keyId;
      refs.push(ref);
      contents.push(content);
      files.push({ do: 'add', id: ref.attachmentId, name, mimeType, size: content.size, keyId });
      return ref;
    };
    const edited = Object.assign(new RustDoc(this, now), {
      getData: () => draft.getRoot(),
      updateText: (p: string | (string | number)[], v: string) => draft.updateText(path(p), v),
      incrementCounter: (p: string | (string | number)[], n: number) => draft.incrementCounter(path(p), n),
      getFieldType: (p: string | (string | number)[]) => draft.getFieldType(path(p)),
      getAttachments: () => refs,
      addAttachment: (data: Uint8Array, name: string, type: string, keyId?: string) => add([data as BlobPart], name, type, keyId),
      addAttachmentStream: async (data: AsyncIterable<Uint8Array>, name: string, type: string, keyId?: string) => {
        const parts: BlobPart[] = [];
        for await (const p of data) parts.push(p as BlobPart);
        return add(parts, name, type, keyId);
      },
      appendToAttachment: async (file: string, data: Uint8Array) => {
        active('appendToAttachment');
        const content = new Blob([data as BlobPart]);
        refs = refs.map((a) => (a === find(file) ? { ...a, size: a.size + content.size } : a));
        contents.push(content);
        files.push({ do: 'append', id: file, size: content.size });
      },
      removeAttachment: async (file: string) => {
        active('removeAttachment');
        const gone = find(file);
        refs = refs.filter((a) => a !== gone);
        files.push({ do: 'remove', id: file });
      },
      setAttachmentExtractedText: (file: string, result: Fields) => {
        active('setAttachmentExtractedText');
        find(file);
        files.push({ do: 'text', id: file, result });
      },
    });
    await change(edited);
    isActive = false;
    return { ops: steps(draft.ops), files, contents };
  }
  /**
   * Written in parts of up to `batchSize` documents. A part where a callback adds or removes files is written document by
   * document, after all callbacks of the part have run.
   */
  async changeDocs(ids: string[], change: (d: any, index: number) => void | Promise<void>, o: Fields = {}): Promise<BulkChangeResult> {
    const [done, size] = [new Bulk(ids), Math.max(1, Math.floor(o.batchSize ?? 200))];
    for (let next = 0; next < ids.length; ) {
      const part = new Map<string, Awaited<ReturnType<RustDB['record']>>>();
      try {
        // An id that comes again has to see its first change.
        for (; next < ids.length && part.size < size && !part.has(ids[next]); next++) {
          const [id, index] = [ids[next], next];
          try {
            part.set(id, await this.record(id, (d) => change(d, index)));
          } catch (e) {
            if (!isMissing(e, id)) throw e;
            done.skipped.add(id);
          }
        }
        const all = [...part].filter(([, c]) => c.ops.length || c.files.length);
        if (all.some(([, c]) => c.files.length)) {
          const app = await this.app();
          for (const [id, { ops, files, contents }] of all) {
            await app.writeDoc(this.dbId, id, JSON.stringify({ steps: ops, files }), JSON.stringify(this.how(o)), new Blob(contents));
            done.changed.add(id);
          }
        } else if (all.length) {
          done.take(await this.ask('changeDocuments', all.map(([id, c]) => [id, c.ops]), this.how(o)));
        }
        for (const id of part.keys()) if (!done.skipped.has(id)) done.changed.add(id);
      } catch (e) {
        throw done.stopped(e);
      }
    }
    return done.result();
  }
  async applyDocumentUpdates(updates: { docId: string; update: Fields }[], o: Fields = {}): Promise<BulkChangeResult> {
    const done = new Bulk(updates.map((u) => u.docId));
    try {
      done.take(await this.ask('applyDocumentUpdates', updates.map((u) => [u.docId, u.update]), this.how(o)));
    } catch (e) {
      throw done.stopped(e);
    }
    return done.result();
  }
  changeDocWithSigningKey = (doc: RustDoc, change: (d: any) => void | Promise<void>, signingKeyPair: any, signingKeyPassword: string) =>
    this.changeDoc(doc, change, { signingKeyPair, signingKeyPassword });
  async applyDocumentUpdate(doc: RustDoc, update: Fields, _?: Fields): Promise<Fields> {
    await (await this.app()).changeDoc(this.dbId, doc.getId(), JSON.stringify(typed(update)));
    doc.state = (await this.read(doc.getId()))!;
    return { doc, heads: doc.getHeads(), data: doc.getData() };
  }
  applyTextPatch = (doc: RustDoc, patch: Fields, o?: Fields) => this.applyDocumentUpdate(doc, { text: [patch] }, o);
  applyJsonPatch = (doc: RustDoc, patch: Fields, o?: Fields) => this.applyDocumentUpdate(doc, { json: patch }, o);
  applyRichTextPatch = (doc: RustDoc, patch: Fields, o?: Fields) => this.applyDocumentUpdate(doc, { richText: [patch] }, o);
  applyRichTextStepsPatch = (doc: RustDoc, patch: Fields, o?: Fields) => this.applyDocumentUpdate(doc, { richTextSteps: [patch] }, o);
  async getRichTextSnapshot(doc: RustDoc, path: (string | number)[]): Promise<Fields> {
    const text = await (await this.app()).text(this.dbId, doc.getId(), JSON.stringify(path));
    if (!text) throw new DocumentNotFoundError(doc.getId());
    const { spans, version } = JSON.parse(text);
    return { path, spans, heads: version.split(',') };
  }
  async deleteDocument(id: string, o?: Fields): Promise<void> {
    await this.ask('deleteDocument', id, this.how(o));
  }
  async deleteDocuments(ids: string[], o?: Fields): Promise<void> {
    for (const id of ids) await this.deleteDocument(id, o);
  }
  async undeleteDocuments(ids: string[], o: Fields = {}): Promise<BulkChangeResult> {
    const done = new Bulk(ids);
    try {
      done.take(await this.ask('undeleteDocuments', ids, Math.max(1, Math.floor(o.batchSize ?? 200)), this.how(o)));
    } catch (e) {
      throw done.stopped(e);
    }
    return done.result();
  }
  async undeleteDocument(id: string, o?: Fields): Promise<void> {
    await this.ask('undeleteDocument', id, this.how(o));
  }
  createEncryptedDocument = (decryptionKeyId?: string) => this.createDocument({ decryptionKeyId });

  /** See `app/database.rs`. */
  private async ask(call: string, ...args: any[]): Promise<any> {
    const given = args.map((a) => (a === undefined ? null : typed(a)));
    const answer = await (await this.app()).database(this.dbId, JSON.stringify({ call, args: given }));
    if (answer === undefined) throw new Error(`the core does not know ${call}`);
    return JSON.parse(answer);
  }

  // ---- who can read a document

  private async readers(call: string, doc: RustDoc, who: any[], o: Fields = {}): Promise<Fields> {
    const { change, includeSelf, strict, history } = o;
    const result = await this.ask(call, doc.getId(), who, { includeSelf: includeSelf ?? true, strict: !!strict, history: history ?? 'all', ...this.how(o) });
    doc.state = (await this.read(doc.getId()))!;
    // With the new key, so that nobody who was removed reads it.
    if (change) await this.changeDoc(doc, change, o);
    return result;
  }
  addRecipients = (doc: RustDoc, who: any[], o?: Fields) => this.readers('addRecipients', doc, who, o);
  removeRecipients = (doc: RustDoc, who: any[], o?: Fields) => this.readers('removeRecipients', doc, who, o);
  setRecipients = (doc: RustDoc, who: any[], o?: Fields) => this.readers('setRecipients', doc, who, o);
  revealHistory = (doc: RustDoc, who: any[], o?: Fields) => this.readers('revealHistory', doc, who, o);
  repairRecipients = (doc: RustDoc, o?: Fields) => this.readers('repairRecipients', doc, [], o);
  recipientsNeedRepair = (doc: RustDoc) => this.ask('recipientsNeedRepair', doc.getId());
  canChangeRecipients = (doc: RustDoc, _: any[]) => this.canChange(doc, doc.getData());
  createDepositKey = (group: string) => this.ask('createDepositKey', group);
  listDepositKeys = (group?: string) => this.ask('listDepositKeys', group);

  // ---- what was before

  getDocumentHistoryPage = (id: string, o?: Fields) => this.ask('getDocumentHistoryPage', id, o);
  restoreDocumentToEntry = (id: string, entry: string, o?: Fields) => this.ask('restoreDocumentToEntry', id, entry, this.how(o));
  getAllDocumentIdsAtTimestamp = (at: number) => this.ask('getAllDocumentIdsAtTimestamp', at);
  analyzeDocumentDagAtTimestamp = (id: string, at: number | 'now') => this.ask('analyzeDocumentDagAtTimestamp', id, at === 'now' ? undefined : at);
  describeDocumentDagEntry = (id: string, entry: string) => this.ask('describeDocumentDagEntry', id, entry);
  private async branch(id: string, heads: string[], at?: number): Promise<Fields | null> {
    const found = await this.ask('materialize', id, heads, at);
    if (!found) return null;
    const { state, ...rest } = found;
    return { ...rest, doc: new RustDoc(this, state) };
  }
  materializeDocumentAtHeads = (id: string, heads: string[]) => this.branch(id, heads);
  async materializeDocumentBranchAtEntry(id: string, entry: string): Promise<Fields | null> {
    const { headEntryIds: _, ...found } = (await this.branch(id, [entry])) ?? {};
    return found.docId ? found : null;
  }
  async materializeDocumentBranchAtTimestamp(id: string, at: number | 'now', entry: string): Promise<Fields | null> {
    const { headEntryIds: _, ...found } = (await this.branch(id, [entry], at === 'now' ? undefined : at)) ?? {};
    return found.docId ? found : null;
  }
  async *iterateChangeRevisionsSince(cursor: Fields | null) {
    const { docIds, next } = await this.ask('revisedSince', cursor?.receiptOrder);
    for (const id of docIds) yield* this.revisions(id, cursor, next);
  }
  iterateDocRevisionsSince = (id: string, cursor: Fields | null) => this.revisions(id, cursor);
  private async *revisions(id: string, cursor: Fields | null, end?: number) {
    const { revisions, next } = await this.ask('docRevisionsSince', id, cursor?.receiptOrder);
    for (const { state, ...r } of revisions) yield { ...r, doc: new RustDoc(this, state), cursor: { receiptOrder: end ?? next, id: '' } };
  }

  // ---- conflicts

  getConflictScanCheckpoint = () => this.ask('latestChange');
  async *analyzeDocumentConflicts(ids: string[], o: Fields = {}): AsyncGenerator<Fields, void, unknown> {
    const { signal, maxConflictsPerDoc, ...options } = o;
    const checkpoint = await this.getConflictScanCheckpoint();
    let wanted = ids;
    if (o.since && !o.includeUnresolvedFromBefore) {
      const moved = new Set<string>();
      for await (const c of this.feed({ changeSeq: o.since.changeSeqAsOf, feedEpoch: this.epoch(), lastModified: 0, docId: '' })) moved.add(c.docId);
      wanted = ids.filter((id) => moved.has(id));
    }
    const [mode, totalDocs] = [o.mode ?? 'quick', wanted.length];
    let scannedDocs = 0;
    for (const docId of wanted) {
      signal?.throwIfAborted();
      yield { type: 'docStart', docId };
      try {
        const all = await this.ask('conflicts', docId, { ...options, mode });
        const about = { scannedDocs, totalDocs, docId, scannedEntries: all.entries };
        yield { type: 'progress', ...about, message: `Scanned conflict metadata for document ${docId}` };
        const byConflict = (path: Fields) => path.values?.sort((a: Fields, b: Fields) => a.conflictId.localeCompare(b.conflictId));
        let [found, left] = [0, maxConflictsPerDoc ?? (mode === 'quick' ? 1 : Infinity)];
        for (const { open: _, ...conflict } of all.conflicts) {
          const byName = (a: Fields, b: Fields) => a.pathString.localeCompare(b.pathString);
          const paths = conflict.paths.sort(byName).slice(0, left - found);
          if (!paths.length) break;
          for (const p of paths) byConflict(p);
          found += paths.length;
          yield { type: 'conflictDetected', conflict: { ...conflict, paths }, quick: mode === 'quick' };
          signal?.throwIfAborted();
        }
        // The search ends where enough was found.
        if (mode === 'full' && found < left)
          for (const r of all.resolutions) {
            byConflict(r.path);
            yield r;
          }
        scannedDocs++;
        yield { type: 'docDone', docId, hadConflicts: found > 0, conflictsFound: found, entriesScanned: all.entries };
      } catch (error) {
        if (signal?.aborted) throw error;
        yield { type: 'error', docId, error };
        scannedDocs++;
      }
      yield { type: 'progress', scannedDocs, totalDocs, docId, message: `Completed conflict analysis for document ${docId}` };
    }
    yield { type: 'scanCheckpoint', checkpoint };
  }
  getDocumentConflictReport = original.getDocumentConflictReport;
  getDocumentConflictBaseValues = (id: string, queries: Fields[]) => this.ask('getDocumentConflictBaseValues', id, queries);

  // ---- for editors

  getTextCursors = (doc: RustDoc, path: (string | number)[], at: any[], o?: Fields) => this.ask('getTextCursors', doc.getId(), path, at, o);
  resolveTextCursors = (doc: RustDoc, path: (string | number)[], cursors: string[], o?: Fields) =>
    this.ask('resolveTextCursors', doc.getId(), path, cursors, o);
  async exportAutomergeSnapshot(doc: RustDoc): Promise<Fields> {
    const { binary, heads } = await this.ask('exportAutomergeSnapshot', doc.getId());
    return { binary: fromBase64(binary), heads };
  }
  async applyAutomergeChanges(doc: RustDoc, patch: Fields): Promise<Fields> {
    const changes = patch.changes.map(toBase64);
    const { changesSince: since } = await this.ask('applyAutomergeChanges', doc.getId(), { changes, replicaHeads: patch.replicaHeads });
    doc.state = (await this.read(doc.getId()))!;
    const all = since ? { changesSince: { ...since, changes: since.changes.map(fromBase64) } } : {};
    return { doc, heads: doc.getHeads(), data: doc.getData(), ...all };
  }

  // ---- how a database is set up, folders: as in the other variant, on top of this one

  private assertNotDraft(operation: string): void {
    if (this.getDraftId()) throw new DraftNotAllowedError(operation);
  }
  private assertWritable(operation: string): void {
    if (this.isReadOnly()) throw new Error(`${operation} is not allowed because database "${this.getName()}" is opened in time travel read-only mode.`);
  }
  getSummarySetup = original.getSummarySetup;
  setSummarySetup = original.setSummarySetup;
  getFulltextSetup = original.getFulltextSetup;
  setFulltextSetup = original.setFulltextSetup;
  getExtractionSetup = original.getExtractionSetup;
  setExtractionSetup = original.setExtractionSetup;
  getHistorySetup = original.getHistorySetup;
  setHistorySetup = original.setHistorySetup;
  private filingStores = new Map();
  private filingIndexes = new Set();
  private attachFilingIndexCache = () => {};
  filing = original.filing;

  // ---- searching. The core keeps its tables up to date by itself.

  async searchText(query: string, o?: Fields): Promise<any> {
    await this.readFiles();
    return this.ask('searchText', query, o);
  }
  private extractors: any[] = [];
  registerAttachmentTextExtractor = (extractor: any): (() => void) => {
    this.extractors.push(extractor);
    return () => void (this.extractors = this.extractors.filter((e) => e !== extractor));
  };
  private reading: Promise<void> | null = null;
  /** Only the app can read the text of most files. It does before a search, each file once. */
  private async readFiles(): Promise<void> {
    if (!this.extractors.length) return;
    this.reading ??= this.readAll().finally(() => (this.reading = null));
    await this.reading;
  }
  private async readAll(): Promise<void> {
    for (let after = ''; ; ) {
      const files: Fields[] = await this.ask('unreadFiles', after, 100);
      for (const { docId, attachmentId, mimeType, fileName } of files) {
        after = attachmentId;
        const by = this.extractors.find((e) => e.supports(mimeType, fileName));
        let text: string | null = null;
        if (by) {
          const bytes = await this.getDocument(docId).then((d) => d.getAttachment(attachmentId)).catch(() => null);
          // Not here yet. It may be the next time.
          if (!bytes) continue;
          text = await Promise.resolve(by.extract(bytes, { mimeType, fileName })).catch(() => null);
        }
        await this.ask('takeFileText', attachmentId, text);
      }
      if (files.length < 100) return;
    }
  }
  getSummaryStore = () => ({ update: async () => {}, isReady: () => true });
  setSummaryAutoUpdateEnabled = (_: boolean) => {};
  setFulltextAutoUpdateEnabled = (_: boolean) => {};
  startBackgroundWarmer = async (_?: Fields) => {};
  stopBackgroundWarmer = async () => {};
  isWarmerRunning = () => false;
  getBackgroundWarmerProgress = () => null;

  // ---- copies

  private async place(target: any): Promise<[string, string]> {
    if (!(target instanceof RustDB)) throw new Error('the target is not a database of the core');
    await target.app();
    return [target.tenant.ts.getId(), target.dbId];
  }
  private copying = ({ onProgress: _, signal: __, signingKeyPair: ___, signingKeyPassword: ____, ...rest }: Fields = {}, o?: Fields) => ({ ...rest, ...this.how(o) });
  canCopyDocumentTo = async (id: string, target: any, o?: Fields) => this.ask('canCopyDocumentTo', id, ...(await this.place(inner(target))), this.copying(o, o));
  async copyDocumentTo(id: string, target: any, o?: Fields): Promise<Fields> {
    const to = inner(target);
    const done = await this.ask('copyDocumentTo', id, ...(await this.place(to)), this.copying(o, o));
    await to.tell();
    return done;
  }
  async copyDocumentsTo(which: Fields, target: any, o: Fields = {}): Promise<Fields> {
    const [to, sum] = [inner(target), { documents: [], copiedDocIds: [], failed: [], copiedEntries: 0, copiedBytes: 0, copiedAttachments: 0, cancelled: false } as Fields];
    const place = await this.place(to);
    const ids: string[] = which.docIds ?? (await this.getAllDocumentIds({ idPrefix: which.idPrefix }));
    const tell = (phase: string) =>
      o.onProgress?.({
        phase, message: '', copiedEntries: sum.copiedEntries, copiedBytes: sum.copiedBytes, scannedEntries: sum.copiedEntries,
        documentsCompleted: sum.documents.length + sum.failed.length, totalDocuments: ids.length,
      });
    for (let i = 0; i < ids.length && !sum.cancelled; i += COPIES) {
      if (o.signal?.aborted) {
        sum.cancelled = true;
        break;
      }
      const r = await this.ask('copyDocumentsTo', { docIds: ids.slice(i, i + COPIES) }, ...place, this.copying(o, o));
      for (const k of ['documents', 'copiedDocIds', 'failed']) sum[k].push(...r[k]);
      for (const k of ['copiedEntries', 'copiedBytes', 'copiedAttachments']) sum[k] += r[k];
      sum.cancelled = r.cancelled;
      tell('transferring');
    }
    await to.tell();
    tell('complete');
    return sum;
  }

  // ---- archives

  async exportDocumentArchive(ids: string[], o: Fields = {}): Promise<Fields> {
    const { signal, ...options } = o;
    signal?.throwIfAborted();
    return Object.fromEntries(unpackFiles(await (await this.app()).exportArchive(this.dbId, ids, JSON.stringify(options))));
  }
  async readDocumentArchive(files: Record<string, Uint8Array>): Promise<Fields> {
    const archive = await original.readDocumentArchive.call(this, files);
    archives.set(archive, files);
    return archive;
  }
  private async archive(archive: Fields, o: Fields, check: boolean): Promise<Fields> {
    const files = archives.get(archive);
    if (!files) throw new Error('This archive was not read by readDocumentArchive');
    return (await this.app()).importArchive(this.dbId, packFiles(files), JSON.stringify(o), check);
  }
  checkDocumentArchiveImport = (archive: Fields) => this.archive(archive, {}, true);
  async importDocumentArchive(archive: Fields, o: Fields = {}): Promise<Fields> {
    const { signal, ...options } = o;
    signal?.throwIfAborted();
    const done = await this.archive(archive, options, false);
    await this.tell();
    return done;
  }

  // ---- taking care

  private quarantined: any[] = [];
  private hidden = 0;
  /** These two answer at once, with what was known when they were asked last. */
  getQuarantineLog = () => {
    void this.ask('getQuarantineLog').then((l) => (this.quarantined = l), () => {});
    return this.quarantined;
  };
  getInaccessibleDocumentCount = () => {
    void this.ask('getInaccessibleDocumentCount').then((n) => (this.hidden = n), () => {});
    return this.hidden;
  };
  async purgeDocumentHistory(id: string): Promise<any> {
    const done = await this.ask('purgeDocumentHistory', id);
    await this.tenant.old?.purge(this.getName(), id);
    return done;
  }
  requestPurgeOfDeletedDocuments = (ids: string[]) => this.ask('requestPurgeOfDeletedDocuments', ids);
  reclaimIncompleteAttachmentUploads = (o?: Fields) => this.ask('reclaimIncompleteAttachmentUploads', o ?? {});

  getPurgeRequestedDocIds = async (o?: Fields): Promise<Set<string>> => new Set(await this.ask('getPurgeRequestedDocIds', { onlyAccepted: !!o?.onlyAccepted }));

  // ---- documents that are too large to be read here

  async getDocumentPayloads(id: string): Promise<Fields | null> {
    const found = await this.ask('getDocumentPayloads', id);
    return found && { ...found, changes: found.changes.map(fromBase64) };
  }
  deleteDocumentWithChange = (id: string, change: Uint8Array, o: Fields = {}): Promise<void> =>
    this.ask('deleteDocumentWithChange', id, toBase64(change), o.documentUsernameHash ?? null, this.how(o));

  // ---- syncing

  /** The core notices by itself. */
  async syncStoreChanges(): Promise<void> {
    await this.app();
  }
  pullChangesFrom = (remote: any, o?: Fields) => this.transfer(remote, false, o);
  pushChangesTo = (remote: any, o?: Fields) => this.transfer(remote, true, o);
  private async transfer(other: any, sending: boolean, o: Fields = {}): Promise<Fields> {
    const isDb = typeof other.getStore === 'function';
    const files = (isDb ? o.storeKind : other.getStoreKind?.()) === 'attachments';
    const remote = isDb ? (files ? other.getAttachmentStore() : other.getStore()) : other;
    const app = await this.app();
    this.isIngest++;
    try {
      const way = o.networkAuthOverride ? undefined : wayTo(remote, this.tenant.ts.getId(), this.dbId);
      const done = await (way ? this.withOther(app, way, files, sending, o) : this.withStore(app, remote, files, sending, o));
      if (!sending && !files) await this.forget();
      return done;
    } finally {
      await this.tell();
      this.isIngest--;
    }
  }
  /** What the core erased because somebody asked for it. */
  private async forget(): Promise<void> {
    const { old } = this.tenant;
    for (const id of old ? await this.getPurgeRequestedDocIds({ onlyAccepted: true }) : []) {
      if (this.forgotten.has(id)) continue;
      await old!.purge(this.getName(), id);
      this.forgotten.add(id);
    }
  }
  private forgotten = new Set<string>();
  private async withOther(app: Mindoo, { iroh, ...way }: Way, files: boolean, sending: boolean, o: Fields): Promise<Fields> {
    const part = (files ? 2 : 0) + (sending ? 1 : 0);
    const carrier = iroh && new Carrier(iroh);
    const run = app.syncOf(this.dbId, { ...way, first: part, last: part }, carrier?.carry);
    const stop = () => app.cancelSync();
    o.signal?.addEventListener('abort', stop);
    let bytes = 0;
    try {
      for (let p; (p = await run.next()); ) {
        bytes = p.bytes;
        const total = p.fraction > 0 ? Math.round(p.entries / p.fraction) : undefined;
        o.onProgress?.({ phase: 'transferring', message: '', transferredEntries: p.entries, transferredBytes: p.bytes, scannedEntries: p.entries, totalSourceEntries: total });
      }
      const r = await run.result();
      const n = sending ? r.sent : r.received;
      o.onProgress?.({ phase: 'complete', message: '', transferredEntries: n, transferredBytes: bytes, scannedEntries: n });
      return { transferredEntries: n, transferredBytes: bytes, scannedEntries: n, cancelled: r.cancelled, rejectedEntries: sending ? (r.refusals ?? []) : [] };
    } finally {
      o.signal?.removeEventListener('abort', stop);
      carrier?.end();
    }
  }
  /** Any other store, for example in memory or of a database here. How two stores are compared stays with the original. */
  private async withStore(app: Mindoo, remote: any, files: boolean, sending: boolean, o: Fields): Promise<Fields> {
    const mine = new RustStore(app, this.dbId, files, () => {});
    const { cursors } = this.tenant;
    const host = {
      logger: this.tenant.ts.logger,
      syncCursorStore: () => ({ get: (k: string) => cursors.get(k) ?? null, save: (k: string, v: unknown) => cursors.set(k, v), delete: (k: string) => cursors.delete(k) }),
      syncEntriesFromStoreDense: original.syncEntriesFromStoreDense,
    };
    const [from, to] = sending ? [mine, remote] : [remote, mine];
    const r = await original.syncEntriesFromStore.call(host, from, to, o, sending || files ? undefined : () => this.tell());
    const out = { transferredEntries: r.transferred, transferredBytes: r.transferredBytes ?? 0, scannedEntries: r.scanned, cancelled: r.cancelled };
    if (!r.cancelled) o.onProgress?.({ ...out, phase: 'complete', message: '' });
    return { ...out, rejectedEntries: r.rejected ?? [] };
  }
  async violatesBuiltinWriteInvariant(entry: Fields, batch: readonly Fields[] = []): Promise<boolean> {
    const given = [entry, ...batch.filter((e) => e.id !== entry.id)].map((e) => ({ ...e, encryptedData: e.encryptedData ?? new Uint8Array() }));
    return !!(await (await this.app()).refusesFromDevice(this.dbId, pack(given)));
  }
}

const missed = new Set<string>();
/** Says once what somebody looked for and is not there yet. */
export function noticing(db: RustDB, written?: () => Promise<unknown>): RustDB {
  const seen = new Proxy(db, {
    get(target, name, me) {
      const there = name in target;
      if (!there && typeof name === 'string' && name !== 'then' && !missed.has(name)) {
        missed.add(name);
        console.warn(`[core] MindooDB.${name} is not there yet`);
      }
      if (Object.hasOwn(WRITES, name) && target.isReadOnly()) return async () => target['assertWritable'](WRITES[name as string]!);
      if (target.getDraftId() && NOT_IN_DRAFT.has(name as string)) {
        return async () => {
          throw new DraftNotAllowedError(name as string);
        };
      }
      const value = Reflect.get(target, name, me) as unknown;
      if (written && Object.hasOwn(WRITES, name)) {
        return async (...args: unknown[]) => {
          const result = await (value as (...args: unknown[]) => unknown).apply(target, args);
          await written();
          return result;
        };
      }
      return typeof value === 'function' && there ? value.bind(target) : value;
    },
  });
  innermost.set(seen, db);
  return seen;
}
