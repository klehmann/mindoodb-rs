// What the other bindings generate for their platform, for browsers: every call goes to a worker,
// which is the only place where files can be used without waiting, see worker.ts.
import type { Answer, Call, Crew, News, OnePart } from './worker.ts';

export interface SyncProgress {
  /** Of all databases, from 0 to 1. */
  fraction: number;
  /** Which one it is at. */
  database: string;
  /** Its files, not its documents. */
  isFiles: boolean;
  isSending: boolean;
  /** Transferred so far. */
  entries: number;
  bytes: number;
}
export interface SyncResult {
  received: number;
  sent: number;
  /** The server did not take them, because of the rights there. They stay on this device. */
  refused: number;
  /** What came goes on being there, and the next sync goes on from here. */
  cancelled: boolean;
}
/** Browsers cannot reach other devices directly, so there are none. */
export interface Device {
  id: string;
  name: string;
  label: string;
  isMine: boolean;
  isNearby: boolean;
}
/** A database of which there is something on this device. */
export interface LocalDatabase {
  name: string;
  /** So many changes of documents and files are not on the server, also those in drafts. */
  unsent: number;
}
export interface OwnDevice {
  id: string;
  label: string;
  /** What `deviceCode` says there. */
  code: string;
}
export interface JoinRequest {
  id: string;
  name: string;
  device: string;
  /** To compare with what their device shows, unless `isProven`. */
  code: string;
  /** It came through the link of this very person. */
  isProven: boolean;
  /** It names the person at this device, who can add it without an administrator: `addOwnDevice`. */
  isOwnName: boolean;
  /** Why it cannot be accepted. Empty if it can. */
  problems: string[];
}
export enum Storage { Encrypted, Plain, Files }
export enum Reach { Everywhere, Network, Machine }
export const takesBlobs: boolean = true;

// ---- the worker

type Watcher = { changed: () => void } | { progressed: (p: SyncProgress) => void };
let worker: Worker | undefined;
let broken: Error | undefined;
let count = 0;
const waiting = new Map<number, { done: (value: any) => void; failed: (e: Error) => void }>();
const watchers = new Map<number, Watcher>();

/** Only this side can start them in every browser, and bundlers find them here. */
let helpers: Worker[] = [];
function hire(core: Worker, many: number): void {
  helpers.forEach((h) => h.terminate());
  helpers = Array.from({ length: many }, () => {
    const helper = new Worker(new URL('./helper.js', import.meta.url), { type: 'module', name: 'mindoodb-helper' });
    // Then the core does it alone.
    helper.onerror = (e) => (e.preventDefault(), core.postMessage({ crew: [] } satisfies Crew));
    return helper;
  });
  if (!many) return;
  const crew = helpers.map((helper) => {
    const { port1, port2 } = new MessageChannel();
    helper.postMessage(undefined, [port1]);
    return port2;
  });
  core.postMessage({ crew } satisfies Crew, crew);
}

function start(): Worker {
  // Bundlers know this form.
  const w = new Worker(new URL('./worker.js', import.meta.url), { type: 'module', name: 'mindoodb' });
  const end = (e: Error) => {
    broken = e;
    waiting.forEach((w) => w.failed(e));
    waiting.clear();
  };
  w.onerror = (e) => end(new Error(e.message || 'The worker of MindooDB could not be started.'));
  w.onmessage = ({ data }: MessageEvent<Answer | News | { hire: number }>) => {
    if ('hire' in data) return hire(w, data.hire);
    if ('watch' in data) {
      const watcher = watchers.get(data.watch);
      if (watcher && 'changed' in watcher) watcher.changed();
      else if (watcher && data.progress) watcher.progressed(data.progress);
      return;
    }
    const asked = waiting.get(data.id);
    waiting.delete(data.id);
    if (data.error === undefined) asked?.done(data.value);
    else {
      const e = new Error(data.error);
      asked?.failed(e);
      // Nothing works after the core itself broke off.
      if (data.isBroken) end(e);
    }
  };
  return w;
}
function ask<T>(call: string, args: unknown[] = [], on?: number, transfer: Transferable[] = []): Promise<T> {
  if (broken) return Promise.reject(broken);
  worker ??= start();
  const id = ++count;
  return new Promise((done, failed) => {
    waiting.set(id, { done, failed });
    worker!.postMessage({ id, call, args, on } satisfies Call, transfer);
  });
}

// ---- before there is a tenant

export const newPassword = (): string =>
  Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, '0')).join('');
export const hasTenant = (dir: string): Promise<boolean> => ask('hasTenant', [dir]);
export async function setStorage(_: string, storage: Storage): Promise<void> {
  if (storage !== Storage.Encrypted) throw new Error('In browsers everything is encrypted.');
}
export const askToJoin = (dir: string, link: string, name: string, password: string, device: string): Promise<string> =>
  ask('askToJoin', [dir, link, name, password, device]);
export const requestToJoin = (dir: string, name: string, password: string, device: string): Promise<string> =>
  ask('requestToJoin', [dir, name, password, device]);
export const waitingRequest = (dir: string): Promise<string | undefined> => ask('waitingRequest', [dir]);
export const waitingCode = (dir: string): Promise<string | undefined> => ask('waitingCode', [dir]);
export const secondsToWait = (dir: string): Promise<number | undefined> => ask('secondsToWait', [dir]);

/** What the worker says about an open tenant. */
interface About {
  handle: number;
  id: string;
  isAdmin: boolean;
  code: string;
}
export const createTenant = async (dir: string, label: string, name: string, password: string): Promise<Mindoo> =>
  new Mindoo(await ask<About>('createTenant', [dir, label, name, password]));
export const openTenant = async (dir: string, password: string): Promise<Mindoo> =>
  new Mindoo(await ask<About>('openTenant', [dir, password]));
/** For an app that keeps the keys itself, see `App::open_with` of the core. */
/** What a tenant left in `dir`, without its password. Nobody may have it open. */
export const deleteAt = (dir: string): Promise<void> => ask('deleteAt', [dir]);
export const openWith = async (dir: string, keys: string): Promise<Mindoo> => new Mindoo(await ask<About>('openWith', [dir, keys]));
export async function enter(dir: string, password: string, server?: string): Promise<Mindoo | undefined> {
  const about = await ask<About | undefined>('enter', [dir, password, server]);
  return about && new Mindoo(about);
}

// ---- with one

export class Mindoo {
  constructor(about: About) {
    this.about = about;
  }
  private about: About;
  private syncing = new Set<SyncRun>();
  private ask<T>(call: string, ...args: unknown[]): Promise<T> {
    return ask(call, args, this.about.handle);
  }
  tenantId = (): string => this.about.id;
  isAdmin = (): boolean => this.about.isAdmin;
  deviceCode = (): string => this.about.code;
  uniffiDestroy(): void {
    void this.ask('close');
  }

  label = (): Promise<string> => this.ask('label');
  createDoc = (db: string, fields: string): Promise<string> => this.ask('createDoc', db, fields);
  doc = (db: string, id: string): Promise<string | undefined> => this.ask('doc', db, id);
  updateDoc = (db: string, id: string, fields: string): Promise<void> => this.ask('updateDoc', db, id, fields);
  changeDoc = (db: string, id: string, update: string): Promise<void> => this.ask('changeDoc', db, id, update);
  editDoc = (db: string, id: string, steps: string, since?: string): Promise<void> => this.ask('editDoc', db, id, steps, since);
  text = (db: string, id: string, field: string): Promise<string | undefined> => this.ask('text', db, id, field);
  deleteDoc = (db: string, id: string): Promise<void> => this.ask('deleteDoc', db, id);
  undeleteDoc = (db: string, id: string): Promise<void> => this.ask('undeleteDoc', db, id);

  createDraft = (label?: string): Promise<string> => this.ask('createDraft', label);
  drafts = (): Promise<string> => this.ask('drafts');
  draftChanges = (draft: string, db?: string): Promise<string> => this.ask('draftChanges', draft, db);
  draftDiff = (draft: string, db: string, id: string): Promise<string> => this.ask('draftDiff', draft, db, id);
  commitDraft = (draft: string, db?: string, docs?: string[]): Promise<string> => this.ask('commitDraft', draft, db, docs);
  forgetPast = (db: string, at: number): Promise<void> => this.ask('forgetPast', db, at);
  discardDraft = (draft: string, db?: string, docs?: string[]): Promise<void> => this.ask('discardDraft', draft, db, docs);

  query = (db: string, query: string): Promise<string> => this.ask('query', db, query);
  changesSince = (db: string, after: string | undefined, limit: number): Promise<string> => this.ask('changesSince', db, after, limit);
  aggregate = (db: string, query: string): Promise<string> => this.ask('aggregate', db, query);
  view = (db: string, design: string, page: string): Promise<string> => this.ask('view', db, design, page);
  walk = async (db: string, design: string, options: string): Promise<ViewWalk> =>
    new ViewWalk(await this.ask('walk', db, design, options));
  setFields = (db: string, config: string): Promise<void> => this.ask('setFields', db, config);
  setSearch = (db: string, config: string): Promise<void> => this.ask('setSearch', db, config);
  search = (db: string, words: string, limit: number): Promise<string> => this.ask('search', db, words, limit);
  history = (db: string, id: string, from: number, limit: number): Promise<string> => this.ask('history', db, id, from, limit);
  docAfter = (db: string, id: string, change: string): Promise<string | undefined> => this.ask('docAfter', db, id, change);
  restoreDoc = (db: string, id: string, change: string): Promise<void> => this.ask('restoreDoc', db, id, change);

  files = (db: string, id: string): Promise<string> => this.ask('files', db, id);
  addFile = (db: string, id: string, name: string, mimeType: string, content: ArrayBuffer | Blob): Promise<string> =>
    this.ask('addFile', db, id, name, mimeType, content instanceof Blob ? content : new Blob([content]));
  addFileFrom = (..._: string[]): Promise<string> => noPaths();
  file = (db: string, id: string, file: string): Promise<ArrayBuffer> => this.ask('file', db, id, file);
  fileRange = (db: string, id: string, file: string, start: number, end: number): Promise<ArrayBuffer> =>
    this.ask('fileRange', db, id, file, start, end);
  saveFile = (..._: string[]): Promise<void> => noPaths();
  openFile = async (db: string, id: string, file: string): Promise<FileReader> => new FileReader(await this.ask('openFile', db, id, file));
  writeFile = async (db: string, id: string, name: string, mimeType: string): Promise<FileWriter> =>
    new FileWriter((all) => this.addFile(db, id, name, mimeType, all));
  appendFile = async (db: string, id: string, file: string): Promise<FileWriter> =>
    new FileWriter((all) => this.ask<void>('appendFile', db, id, file, all).then(() => file));
  removeFile = (db: string, id: string, file: string): Promise<void> => this.ask('removeFile', db, id, file);

  server = (): Promise<string | undefined> => this.ask('server');
  changePassword = (old: string, next: string): Promise<void> => this.ask('changePassword', old, next);
  publish = (url: string, user?: string, password?: string): Promise<void> => this.ask('publish', url, user, password);
  invite = (label: string | undefined, days: number, person?: string): Promise<string> => this.ask('invite', label, days, person);
  joinRequests = (): Promise<JoinRequest[]> => this.ask('joinRequests');
  readRequest = (text: string): Promise<JoinRequest> => this.ask('readRequest', text);
  decideJoinRequest = (id: string, accept: boolean): Promise<void> => this.ask('decideJoinRequest', id, accept);
  isApproved = (): Promise<boolean> => this.ask('isApproved');
  waitingDevices = (): Promise<OwnDevice[]> => this.ask('waitingDevices');
  decideDevice = (id: string, approve: boolean): Promise<void> => this.ask('decideDevice', id, approve);
  databases = (): Promise<LocalDatabase[]> => this.ask('databases');
  deleteDatabase = (db: string, unsentToo: boolean): Promise<void> => this.ask('deleteDatabase', db, unsentToo);
  deleteTenant = (anyway: boolean): Promise<void> => this.ask('deleteTenant', anyway);
  canAddDevices = (): Promise<boolean> => this.ask('canAddDevices');
  addOwnDevice = (request: string): Promise<void> => this.ask('addOwnDevice', request);
  ownDevices = (): Promise<OwnDevice[]> => this.ask('ownDevices');
  removeOwnDevice = (id: string): Promise<void> => this.ask('removeOwnDevice', id);
  documents = (db: string, request: string): Promise<string> => this.ask('documents', db, request);
  exportDocs = (db: string, docs: string[]): Promise<ArrayBuffer> => this.ask('exportDocs', db, docs);
  importDocs = (db: string, archive: ArrayBuffer): Promise<string[]> => this.ask('importDocs', db, new Uint8Array(archive));
  manage = (request: string): Promise<string> => this.ask('manage', request);
  /** The calls of `MindooTenantDirectory`, for a client that uses those. Nothing: there is no such call. */
  directory = (request: string): Promise<string | undefined> => this.ask('directory', request);
  person = (request: string): Promise<string | undefined> => this.ask('person', request);
  pause = (): Promise<void> => this.ask('pause');

  changes = (db: string): Promise<Changes> => Changes.of(this.about.handle, 'changes', db);
  queryChanges = (db: string, query: string): Promise<Changes> => Changes.of(this.about.handle, 'queryChanges', db, query);
  viewChanges = (db: string, design: string): Promise<Changes> => Changes.of(this.about.handle, 'viewChanges', db, design);
  serverChanges = (): Promise<Changes> => Changes.of(this.about.handle, 'serverChanges');

  sync(device: string | undefined, dbs: string[]): SyncRun {
    if (device !== undefined) throw new Error(NOT_DIRECT);
    const run = new SyncRun(this.about.handle, dbs, () => this.syncing.delete(run));
    this.syncing.add(run);
    return run;
  }
  syncOf(db: string, only: OnePart): SyncRun {
    const run = new SyncRun(this.about.handle, [db], () => this.syncing.delete(run), only);
    this.syncing.add(run);
    return run;
  }
  takeKeys = (keys: string): Promise<void> => this.ask('takeKeys', keys);
  keysSince = (cursor: number): Promise<any> => this.ask('keysSince', cursor);
  entryMetas = (db: string, files: boolean, doc?: string): Promise<any[]> => this.ask('entryMetas', db, files, doc);
  entryIds = (db: string, files: boolean): Promise<string[]> => this.ask('entryIds', db, files);
  entries = (db: string, files: boolean, ids: string[]): Promise<ArrayBuffer> => this.ask('entries', db, files, ids);
  waitingIds = (db: string, files: boolean): Promise<string[]> => this.ask('waitingIds', db, files);
  takeReceipts = (db: string, files: boolean, metas: string): Promise<void> => this.ask('takeReceipts', db, files, metas);
  askStore = (db: string, files: boolean, method: string, args: string): Promise<string> => this.ask('askStore', db, files, method, args);
  isGenuine = (db: string | undefined, entry: Uint8Array): Promise<boolean> => this.ask('isGenuine', db, entry);
  refusesFromDevice = (db: string, entries: Uint8Array): Promise<string | undefined> => this.ask('refusesFromDevice', db, entries);
  database = (db: string, request: string): Promise<string | undefined> => this.ask('database', db, request);
  /** Fields and files as one change. `data` has the content of the files, one after the other. */
  writeDoc = (db: string, id: string, change: string, how: string, data: Blob): Promise<void> => this.ask('writeDoc', db, id, change, how, data);
  exportArchive = (db: string, docs: string[], options: string): Promise<ArrayBuffer> => this.ask('exportArchive', db, docs, options);
  importArchive = (db: string, files: Uint8Array, options: string, check: boolean): Promise<any> => this.ask('importArchive', db, files, options, check);
  takeEntries = (db: string, files: boolean, entries: Uint8Array): Promise<number> => this.ask('takeEntries', db, files, entries);
  readChunks = (db: string, id: string, file: string, entries: Uint8Array): Promise<ArrayBuffer> => this.ask('readChunks', db, id, file, entries);
  takeDraft = (info: string): Promise<void> => this.ask('takeDraft', info);
  taken = (what: string, place?: string): Promise<string | undefined> => this.ask('taken', what, place);
  changedDocs = (db: string, after: number, limit: number): Promise<any> => this.ask('changedDocs', db, after, limit);
  docIds = (db: string, deleted: boolean): Promise<string[]> => this.ask('docIds', db, deleted);
  docState = (db: string, id: string): Promise<any> => this.ask('docState', db, id);
  docStateAt = (db: string, id: string, at: number): Promise<any> => this.ask('docStateAt', db, id, at);
  revisions = (db: string, id: string, from: number, limit: number): Promise<any[]> => this.ask('revisions', db, id, from, limit);
  created = (db: string): Promise<any[]> => this.ask('created', db);
  unreadable = (db: string): Promise<any[]> => this.ask('unreadable', db);
  may = (db: string, what: 'create' | 'change' | 'delete' | 'undelete', id?: string, fields?: string): Promise<any> =>
    this.ask('may', db, what, id, fields);
  createDocWith = (db: string, options: string): Promise<string> => this.ask('createDocWith', db, options);
  cancelSync(): void {
    void this.ask('cancelSync');
  }

  startDirect = async (_: Reach, __: string): Promise<void> => Promise.reject(new Error(NOT_DIRECT));
  stopDirect = async (): Promise<void> => {};
  isDirect = (): boolean => false;
  devices = async (): Promise<Device[]> => [];
}
const NOT_DIRECT = 'Browsers cannot reach other devices directly, only a server.';
const noPaths = (): Promise<never> =>
  Promise.reject(new Error('Browsers have no paths. Use addFile, which takes a File, and openFile or fileAsBlob.'));

/** Room for one: whoever is told once looks at everything that changed so far. */
class Latest<T> {
  private value?: { it: T };
  private wake?: () => void;
  private isOver = false;
  put(it: T): void {
    this.value = { it };
    this.wake?.();
  }
  end(): void {
    this.isOver = true;
    this.wake?.();
  }
  /** Undefined at the end. What was put before comes first. */
  async next(): Promise<{ it: T } | undefined> {
    while (!this.value && !this.isOver) await new Promise<void>((ok) => (this.wake = ok));
    const value = this.value;
    this.value = undefined;
    return value;
  }
}

export class Changes {
  private constructor(number: number) {
    this.number = number;
  }
  private number: number;
  private news = new Latest<true>();
  static async of(handle: number, call: string, ...args: string[]): Promise<Changes> {
    const number = ++count;
    const changes = new Changes(number);
    watchers.set(number, { changed: () => changes.news.put(true) });
    try {
      await ask(call, [...args, number], handle);
    } catch (e) {
      watchers.delete(number);
      throw e;
    }
    return changes;
  }
  private isStopped = false;
  async next(): Promise<boolean> {
    return !this.isStopped && !!(await this.news.next()) && !this.isStopped;
  }
  async stop(): Promise<void> {
    if (this.isStopped) return;
    this.isStopped = true;
    watchers.delete(this.number);
    this.news.end();
    await ask('unwatch', [this.number]);
  }
  uniffiDestroy(): void {}
}

export class SyncRun {
  constructor(handle: number, dbs: string[], over: () => void, only?: OnePart) {
    const number = ++count;
    watchers.set(number, { progressed: (p) => this.steps.put(p) });
    this.end = ask<SyncResult>('sync', [dbs, number, only], handle).finally(() => {
      watchers.delete(number);
      this.steps.end();
      over();
    });
    // Whoever asks for the result hears of it.
    this.end.catch(() => {});
  }
  private steps = new Latest<SyncProgress>();
  private end: Promise<SyncResult>;
  async next(): Promise<SyncProgress | undefined> {
    return (await this.steps.next())?.it;
  }
  result(): Promise<SyncResult> {
    return this.end;
  }
  uniffiDestroy(): void {}
}

export class FileReader {
  constructor({ handle, size }: { handle: number; size: number }) {
    this.handle = handle;
    this.length = size;
  }
  private handle: number;
  private length: number;
  size = (): number => this.length;
  read = (start: number, length: number): Promise<ArrayBuffer> => ask('readFile', [start, length], this.handle);
  uniffiDestroy(): void {
    void ask('close', [], this.handle);
  }
}

export class ViewWalk {
  constructor(handle: number) {
    this.handle = handle;
  }
  private handle: number;
  ask = (request: string): Promise<string> => ask('askWalk', [request], this.handle);
  uniffiDestroy(): void {
    void ask('close', [], this.handle);
  }
}

/** Collects the pieces first: the browser keeps large blobs on the disk. */
const PART = 16 * 2 ** 20;
export class FileWriter {
  constructor(add: (all: Blob) => Promise<string>) {
    this.add = add;
  }
  private add: (all: Blob) => Promise<string>;
  private parts: Blob[] = [];
  private pieces: ArrayBuffer[] = [];
  private size = 0;
  private collect(): void {
    this.parts.push(new Blob(this.pieces));
    [this.pieces, this.size] = [[], 0];
  }
  async write(bytes: ArrayBuffer): Promise<void> {
    this.pieces.push(bytes);
    this.size += bytes.byteLength;
    if (this.size >= PART) this.collect();
  }
  finish(): Promise<string> {
    this.collect();
    return this.add(new Blob(this.parts));
  }
  async cancel(): Promise<void> {
    this.parts = [];
    this.pieces = [];
  }
  uniffiDestroy(): void {}
}

export type MindooLike = Mindoo;
export type ChangesLike = Changes;
export type FileReaderLike = FileReader;
export type FileWriterLike = FileWriter;
export type ViewWalkLike = ViewWalk;
