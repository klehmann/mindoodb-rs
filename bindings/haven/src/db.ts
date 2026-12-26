// The database class of the TypeScript variant, as far as Haven uses it, over the core.
import { BaseMindooDB, DocumentDeletedError, DocumentNotFoundError } from 'mindoodb/browser';
import type { Mindoo } from '../../web/dist/web/src/core.js';
import { ChangeDocDraft, type DraftOp } from '#draft';
import { RustDoc, type State } from './doc.ts';
import { RustStore } from './store.ts';
import type { RustTenant } from './tenant.ts';
import { serverOf } from './tenant.ts';
import { pack, typed, type Meta } from './wire.ts';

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
const cursorOf = (c: Listed): Cursor => ({ changeSeq: c.at, feedEpoch: EPOCH, lastModified: c.lastModified, docId: c.docId });
const placeOf = (c: Cursor | null | undefined): number => (c?.feedEpoch === EPOCH ? (c.changeSeq ?? 0) : 0);
const prefixes = (o?: { idPrefix?: string | readonly string[] }): readonly string[] | undefined =>
  o?.idPrefix === undefined ? undefined : typeof o.idPrefix === 'string' ? [o.idPrefix] : o.idPrefix;
/** `task` stands for `task` and `task_…`, not for `tasks`. */
const fits = (id: string, p?: readonly string[]) => !p || p.map((x) => x.replace(/_+$/, '')).some((x) => !x || id === x || id.startsWith(`${x}_`));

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

export class RustDB {
  constructor(
    private tenant: RustTenant,
    readonly dbId: string,
  ) {}
  /** The core, when it knows what the directories say now. */
  app = (): Promise<Mindoo> => this.tenant.ready();
  getTenant = () => this.tenant.ts;
  isAdminOnlyDb = () => false;
  isTimeTravelMode = () => false;
  isReadOnly = () => false;
  getTimeTravelDate = () => null;
  getDraftId = () => null;
  getStore = () => new RustStore(this.tenant.open, this.dbId, false, this.told);
  getAttachmentStore = () => new RustStore(this.tenant.open, this.dbId, true, this.told);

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
    return JSON.parse(await (await this.app()).query(this.dbId, JSON.stringify(query)));
  }
  async aggregate(query: Fields): Promise<any> {
    return JSON.parse(await (await this.app()).aggregate(this.dbId, JSON.stringify(query)));
  }
  queryLive(query: Fields, onResult: (r: any) => void, o?: { onError?: (e: unknown) => void }) {
    let [seen, isOver, isRunning, again] = [undefined as string | undefined, false, false, false];
    const run = async (always = false): Promise<void> => {
      if (isRunning) return void (again = true);
      isRunning = true;
      try {
        const result = await (await this.app()).query(this.dbId, JSON.stringify(query));
        if (!isOver && (always || result !== seen)) onResult(JSON.parse(result));
        seen = result;
      } catch (e) {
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
    for (let at = placeOf(cursor); ; ) {
      const { docs, next, more } = (await app.changedDocs(this.dbId, at, PAGE)) as { docs: Listed[]; next: number; more: boolean };
      for (const c of docs) if (fits(c.docId, p) && (o?.docFilter?.(c.docId) ?? true)) yield c;
      const last = docs.at(-1);
      if (last && last.at >= placeOf(this.newest)) this.newest = cursorOf(last);
      if (!more) return;
      at = next;
    }
  }
  async *iterateChangeMetadataSince(cursor: Cursor | null, o?: Fields) {
    for await (const c of this.feed(cursor, o)) {
      yield { docId: c.docId, lastModified: c.lastModified, isDeleted: c.isDeleted || !c.isReadable, cursor: cursorOf(c) };
    }
  }
  async *iterateChangesSince(cursor: Cursor | null, o?: Fields) {
    for await (const c of this.feed(cursor, o)) {
      const state = c.isReadable ? await this.read(c.docId) : undefined;
      const none = { id: c.docId, deleted: true, createdAt: c.lastModified, lastModified: c.lastModified, keyId: '', heads: [], data: {} };
      const gone: State = { ...none, isAwaitingWitness: false, isWitnessed: false, isUnreadable: !c.isReadable };
      yield { doc: new RustDoc(this, state?.deleted ? { ...state, data: {} } : (state ?? gone)), cursor: cursorOf(c) };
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
    this.telling = next.catch((e) => console.error('[core] the listeners of', this.dbId, e));
    return this.telling;
  }

  // ---- writing

  async createDocument(o: Fields = {}): Promise<RustDoc> {
    const { attachments, initialValues, recipients, recipientOptions: _, ...rest } = o;
    const names = recipients?.map((r: any) => (typeof r === 'string' ? r : r.username));
    const options = { ...rest, recipients: names, initialValues: typed(initialValues ?? {}) };
    const app = await this.app();
    const id = await app.createDocWith(this.dbId, JSON.stringify(options));
    for (const a of attachments ?? []) await app.addFile(this.dbId, id, a.fileName, a.mimeType, a.data);
    return new RustDoc(this, (await this.read(id))!);
  }
  async createDocuments(all: Fields[]): Promise<RustDoc[]> {
    const out: RustDoc[] = [];
    for (const o of all) out.push(await this.createDocument(o));
    return out;
  }
  async changeDoc(doc: RustDoc, change: (d: any) => void | Promise<void>, _?: Fields): Promise<void> {
    const [app, id] = [await this.app(), doc.getId()];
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
    const files: (() => Promise<unknown>)[] = [];
    const [gone, added] = [new Set<string>(), [] as Fields[]];
    const add = async (parts: BlobPart[], fileName: string, mimeType: string) => {
      active('addAttachment');
      const file = new Blob(parts);
      const ref: Fields = { attachmentId: '', fileName, mimeType, size: file.size, createdAt: Date.now() };
      added.push(ref);
      files.push(async () => (ref.attachmentId = await app.addFile(this.dbId, id, fileName, mimeType, file)));
      return ref;
    };
    const edited = Object.assign(new RustDoc(this, now), {
      getData: () => draft.getRoot(),
      updateText: (p: string | (string | number)[], v: string) => draft.updateText(path(p), v),
      incrementCounter: (p: string | (string | number)[], n: number) => draft.incrementCounter(path(p), n),
      getFieldType: (p: string | (string | number)[]) => draft.getFieldType(path(p)),
      getAttachments: () => [...(now.data._attachments ?? []).filter((a: Fields) => !gone.has(a.attachmentId)), ...added],
      addAttachment: (data: Uint8Array, name: string, type: string) => add([data as BlobPart], name, type),
      addAttachmentStream: async (data: AsyncIterable<Uint8Array>, name: string, type: string) => {
        const parts: BlobPart[] = [];
        for await (const p of data) parts.push(p as BlobPart);
        return add(parts, name, type);
      },
      removeAttachment: async (file: string) => {
        active('removeAttachment');
        gone.add(file);
        files.push(() => app.removeFile(this.dbId, id, file));
      },
    });
    await change(edited);
    isActive = false;
    if (draft.ops.length) await app.editDoc(this.dbId, id, JSON.stringify(steps(draft.ops)));
    // One change each, so far.
    for (const f of files) await f();
    doc.state = (await this.read(id))!;
  }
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
  async deleteDocument(id: string): Promise<void> {
    await (await this.app()).deleteDoc(this.dbId, id);
  }
  async deleteDocuments(ids: string[]): Promise<void> {
    for (const id of ids) await this.deleteDocument(id);
  }
  async undeleteDocument(id: string): Promise<void> {
    await (await this.app()).undeleteDoc(this.dbId, id);
  }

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
      const url = o.networkAuthOverride ? undefined : serverOf(remote);
      return await (url ? this.withServer(app, url, files, sending, o) : this.withStore(app, remote, files, sending, o));
    } finally {
      await this.tell();
      this.isIngest--;
    }
  }
  private async withServer(app: Mindoo, url: string, files: boolean, sending: boolean, o: Fields): Promise<Fields> {
    const part = (files ? 2 : 0) + (sending ? 1 : 0);
    const run = app.syncOf(this.dbId, { url, first: part, last: part });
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
      return { transferredEntries: n, transferredBytes: bytes, scannedEntries: n, cancelled: r.cancelled, rejectedEntries: [] };
    } finally {
      o.signal?.removeEventListener('abort', stop);
    }
  }
  /** Any other store, for example of a device or in memory. */
  /** Another device, a server that is reached another way, or a database here. How two stores are compared stays with the original. */
  private async withStore(app: Mindoo, remote: any, files: boolean, sending: boolean, o: Fields): Promise<Fields> {
    const mine = new RustStore(app, this.dbId, files, () => {});
    const original = BaseMindooDB.prototype as any;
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
export function noticing(db: RustDB): RustDB {
  return new Proxy(db, {
    get(target, name, me) {
      const there = name in target;
      if (!there && typeof name === 'string' && name !== 'then' && !missed.has(name)) {
        missed.add(name);
        console.warn(`[core] MindooDB.${name} is not there yet`);
      }
      const value = Reflect.get(target, name, me) as unknown;
      return typeof value === 'function' && there ? value.bind(target) : value;
    },
  });
}
