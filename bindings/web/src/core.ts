// What the other bindings generate for their platform, for browsers: every call goes to a worker, see line.ts, which is the
// only place where files can be used without waiting, see worker.ts.
import { ask, Held, type Core, nextNumber, type Watcher, watchers } from './line.ts';
import type { Connected, OnePart, With } from './worker.ts';
import { MindooError } from '../../react-native/src/mindooError.ts';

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
export interface FetchResult {
  /** Those with something new. */
  databases: FetchedDatabase[];
  /** False if it was ended early. The next one goes on from there. */
  complete: boolean;
}
export interface FetchedDatabase {
  name: string;
  /** New versions of documents, among them deletions. */
  changes: number;
  /** Parts of files. */
  files: number;
}
/** As the original has them. */
export interface Refusal {
  id: string;
  reason: string;
  rejectionClass: string;
}
/** Another device of the tenant that can be reached directly. */
export interface Device {
  id: string;
  name: string;
  label: string;
  isMine: boolean;
  /** Never true in a browser, which knows nothing of its network. */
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
/** The worker says so with the kind of the error. */
export const isPanic = (_: unknown): boolean => false;

// ---- before there is a tenant

export const newPassword = (): string =>
  Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, '0')).join('');
export const hasTenant = (dir: string): Promise<boolean> => ask('hasTenant', [dir]);
export async function setStorage(_: string, storage: Storage): Promise<void> {
  if (storage !== Storage.Encrypted) throw new MindooError('In browsers everything is encrypted.', { kind: 'invalid' });
}
export const askToJoin = (dir: string, link: string, name: string, password: string, device: string): Promise<string> =>
  ask('askToJoin', [dir, link, name, password, device]);
export const requestToJoin = (dir: string, name: string, password: string, device: string): Promise<string> =>
  ask('requestToJoin', [dir, name, password, device]);
export const guest = (request: string): Promise<string> => ask('guest', [request]);
export const waitingRequest = (dir: string): Promise<string | undefined> => ask('waitingRequest', [dir]);
export const waitingCode = (dir: string): Promise<string | undefined> => ask('waitingCode', [dir]);
export const secondsToWait = (dir: string): Promise<number | undefined> => ask('secondsToWait', [dir]);

const noBackground = 'A browser does not run the core while no page is open. In one, sync does the same.';
export const fetchInBackground = (_dir: string, _key: string, _files: boolean, _seconds?: number): Promise<FetchResult> =>
  Promise.reject(new MindooError(noBackground, { kind: 'invalid' }));
export const cancelFetching = (_dir: string): void => {};

/** What the worker says about an open tenant. */
interface About {
  handle: number;
  id: string;
  isAdmin: boolean;
  code: string;
}
/** `secret` opens it again. */
async function opened(call: string, args: unknown[], dir: string, secret: { password: string }): Promise<Mindoo | undefined> {
  const [held, about] = await Held.of<About | undefined>(
    call !== 'openTenant',
    (core) => core.send(call, args),
    (core) => core.send('openTenant', [dir, secret.password]),
  );
  return about && new Mindoo(about, held!, secret);
}
export const createTenant = async (dir: string, label: string, name: string, password: string): Promise<Mindoo> =>
  (await opened('createTenant', [dir, label, name, password], dir, { password }))!;
export const openTenant = async (dir: string, password: string): Promise<Mindoo> => (await opened('openTenant', [dir, password], dir, { password }))!;
export const enter = (dir: string, password: string, server?: string): Promise<Mindoo | undefined> =>
  opened('enter', [dir, password, server], dir, { password });
export const recover = (dir: string, password: string, device: string, help: string, server?: string): Promise<Mindoo | undefined> =>
  opened('recover', [dir, password, device, help, server], dir, { password });
/** What a tenant left in `dir`, without its password. Whoever has it open loses it. */
export const deleteAt = (dir: string): Promise<void> => ask('deleteAt', [dir]);
/** For an app that keeps the keys itself, see `App::open_with` of the core. It is asked for them again when another tab runs it. */
export async function openWith(dir: string, keys: () => Promise<string>): Promise<Mindoo> {
  const open = async (core: Core) => core.send<About>('openWith', [dir, await keys()]);
  const [held, about] = await Held.of(false, open, open);
  return new Mindoo(about, held!);
}

// ---- with one

export class Mindoo {
  constructor(about: About, held: Held, secret?: { password: string }) {
    this.about = about;
    this.held = held;
    this.secret = secret;
  }
  private about: About;
  private held: Held;
  private secret?: { password: string };
  private syncing = new Set<SyncRun>();
  private ask<T>(call: string, ...args: unknown[]): Promise<T> {
    return ask(call, args, this.held);
  }
  tenantId = (): string => this.about.id;
  isAdmin = (): boolean => this.about.isAdmin;
  deviceCode = (): string => this.about.code;
  uniffiDestroy(): void {
    this.forgetDirect();
    this.held.close();
  }

  label = (): Promise<string> => this.ask('label');
  createDoc = (db: string, fields: string): Promise<string> => this.ask('createDoc', db, fields);
  doc = (db: string, id: string): Promise<string | undefined> => this.ask('doc', db, id);
  updateDoc = (db: string, id: string, fields: string): Promise<void> => this.ask('updateDoc', db, id, fields);
  changeDoc = (db: string, id: string, update: string): Promise<void> => this.ask('changeDoc', db, id, update);
  changeDocs = (db: string, updates: string): Promise<string> => this.ask('changeDocs', db, updates);
  editDoc = (db: string, id: string, steps: string, since?: string): Promise<void> => this.ask('editDoc', db, id, steps, since);
  text = (db: string, id: string, field: string): Promise<string | undefined> => this.ask('text', db, id, field);
  deleteDoc = (db: string, id: string): Promise<void> => this.ask('deleteDoc', db, id);
  undeleteDoc = (db: string, id: string): Promise<void> => this.ask('undeleteDoc', db, id);
  undeleteDocs = (db: string, ids: string): Promise<string> => this.ask('undeleteDocs', db, ids);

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
  updateView = (db: string, design: string, milliseconds: number): Promise<string> => this.ask('updateView', db, design, milliseconds);
  walk = (db: string, design: string, options: string): Promise<ViewWalk> => ViewWalk.of(this.held, [db, design, options]);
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
  openFile = async (db: string, id: string, file: string): Promise<FileReader> => {
    const open = async (core: Core) => core.send<{ handle: number; size: number }>('openFile', [db, id, file], await this.held.at(core));
    const [held, { size }] = await Held.of(false, open, open);
    return new FileReader(held!, size);
  };
  writeFile = async (db: string, id: string, name: string, mimeType: string): Promise<FileWriter> =>
    new FileWriter((all) => this.addFile(db, id, name, mimeType, all));
  appendFile = async (db: string, id: string, file: string): Promise<FileWriter> =>
    new FileWriter((all) => this.ask<void>('appendFile', db, id, file, all).then(() => file));
  removeFile = (db: string, id: string, file: string): Promise<void> => this.ask('removeFile', db, id, file);

  server = (): Promise<string | undefined> => this.ask('server');
  changePassword = async (old: string, next: string): Promise<void> => {
    await this.ask('changePassword', old, next);
    if (this.secret) this.secret.password = next;
  };
  publish = (url: string, user?: string, password?: string): Promise<void> => this.ask('publish', url, user, password);
  invite = (label: string | undefined, days: number, person?: string): Promise<string> => this.ask('invite', label, days, person);
  joinRequests = (): Promise<JoinRequest[]> => this.ask('joinRequests');
  readRequest = (text: string): Promise<JoinRequest> => this.ask('readRequest', text);
  decideJoinRequest = (id: string, accept: boolean): Promise<void> => this.ask('decideJoinRequest', id, accept);
  isApproved = (): Promise<boolean> => this.ask('isApproved');
  waitingDevices = (): Promise<OwnDevice[]> => this.ask('waitingDevices');
  decideDevice = (id: string, approve: boolean): Promise<void> => this.ask('decideDevice', id, approve);
  databases = (): Promise<LocalDatabase[]> => this.ask('databases');
  fetchKey = (_old?: string): Promise<string> => Promise.reject(new MindooError(noBackground, { kind: 'invalid' }));
  stopFetching = async (): Promise<void> => {};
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

  changes = (db: string): Promise<Changes> => Changes.of(this.held, 'changes', db);
  queryChanges = (db: string, query: string): Promise<Changes> => Changes.of(this.held, 'queryChanges', db, query);
  viewChanges = (db: string, design: string): Promise<Changes> => Changes.of(this.held, 'viewChanges', db, design);
  serverChanges = (): Promise<Changes> => Changes.of(this.held, 'serverChanges');
  liveMessages = (db: string, key?: string): Promise<Messages> => Messages.of(this.held, db, key);

  sync(device: string | undefined, dbs: string[]): SyncRun {
    const direct = this.direct?.with;
    if (device !== undefined && !direct) throw new MindooError('This device is not connected directly.', { kind: 'network' });
    const run = new SyncRun(this.held, dbs, () => this.syncing.delete(run), device === undefined ? undefined : { device, direct: direct! });
    this.syncing.add(run);
    return run;
  }
  /** With `carry` the program connects to an address with `iroh:` itself: it gets the address and a frame for a stream of its own. */
  syncOf(db: string, only: OnePart, carry?: Watcher['carry']): SyncRun {
    const run = new SyncRun(this.held, [db], () => this.syncing.delete(run), { ...only, isCarried: !!carry }, carry);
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

  /** The watcher starts it again when the core runs in another tab. */
  private direct?: { watcher: number; with: Connected };
  startDirect = async (reach: Reach, label: string): Promise<void> => {
    if (reach !== Reach.Everywhere) throw new MindooError('A browser reaches other devices only over the internet, with a relay.', { kind: 'invalid' });
    const how: Connected = [label, relay];
    const again = () => this.ask<void>('startDirect', ...how);
    await again();
    this.forgetDirect();
    this.direct = { watcher: nextNumber(), with: how };
    watchers.set(this.direct.watcher, { again });
  };
  stopDirect = async (): Promise<void> => {
    if (this.forgetDirect()) await this.ask('stopDirect');
  };
  private forgetDirect(): boolean {
    const was = this.direct;
    if (was) watchers.delete(was.watcher);
    this.direct = undefined;
    return !!was;
  }
  isDirect = (): boolean => this.direct !== undefined;
  devices = (): Promise<Device[]> => this.ask('devices');
}
let relay: string | undefined;
/**
 * From now on `startDirect` uses this relay, such as `https://relay.example.com`, instead of those of n0. Only devices with
 * the same one reach each other.
 */
export const useRelay = (address: string | undefined): void => void (relay = address);
const noPaths = (): Promise<never> =>
  Promise.reject(new MindooError('Browsers have no paths. Use addFile, which takes a File, and openFile or fileAsBlob.', { kind: 'invalid' }));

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
  static async of(on: Held, call: string, ...args: string[]): Promise<Changes> {
    const number = nextNumber();
    const changes = new Changes(number);
    const again = () => ask(call, [...args, number], on);
    watchers.set(number, { changed: () => changes.news.put(true), again });
    try {
      await again();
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

/** What others send. */
export class Messages {
  private constructor(number: number) {
    this.number = number;
  }
  private number: number;
  private waiting: string[] = [];
  private news = new Latest<true>();
  static async of(on: Held, db: string, key?: string): Promise<Messages> {
    const number = nextNumber();
    const messages = new Messages(number);
    const again = () => ask('liveMessages', [db, key, number], on);
    const heard = (message: string) => {
      // Whoever does not even fetch those does not need more.
      if (messages.waiting.length < 1000) messages.waiting.push(message);
      messages.news.put(true);
    };
    watchers.set(number, { heard, again });
    try {
      await again();
    } catch (e) {
      watchers.delete(number);
      throw e;
    }
    return messages;
  }
  private isStopped = false;
  async next(): Promise<string | undefined> {
    while (!this.isStopped) {
      if (this.waiting.length > 0) return this.waiting.shift();
      if (!(await this.news.next())) break;
    }
    return undefined;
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
  constructor(on: Held, dbs: string[], over: () => void, only?: With, carry?: Watcher['carry']) {
    const number = nextNumber();
    watchers.set(number, { progressed: (p) => this.steps.put(p), carry });
    this.end = ask<SyncResult & { refusals?: Refusal[] }>('sync', [dbs, number, only], on).finally(() => {
      watchers.delete(number);
      this.steps.end();
      over();
    });
    // Whoever asks for the result hears of it.
    this.end.catch(() => {});
  }
  private steps = new Latest<SyncProgress>();
  private end: Promise<SyncResult & { refusals?: Refusal[] }>;
  async next(): Promise<SyncProgress | undefined> {
    return (await this.steps.next())?.it;
  }
  result(): Promise<SyncResult & { refusals?: Refusal[] }> {
    return this.end;
  }
  uniffiDestroy(): void {}
}

export class FileReader {
  constructor(held: Held, size: number) {
    this.held = held;
    this.length = size;
  }
  private held: Held;
  private length: number;
  size = (): number => this.length;
  read = (start: number, length: number): Promise<ArrayBuffer> => ask('readFile', [start, length], this.held);
  uniffiDestroy(): void {
    this.held.close();
  }
}

type Step = { op: string } & Record<string, unknown>;
interface Row {
  place: string;
  cursor?: string;
}
const MOVES = 'first last next prev nextSibling prevSibling parent firstChild lastChild nextSelected prevSelected goTo goToCursor read'.split(' ');
/** What an operation replaces. The others that mark something add to it. */
const MARKS: Record<string, string[] | undefined> = {
  select: [],
  expand: [],
  expandToLevel: [],
  selectAll: ['select', 'selectAll', 'setSelection'],
  setSelection: ['select', 'selectAll', 'setSelection'],
  expandAll: ['expand', 'expandToLevel', 'expandAll', 'setExpansion'],
  setExpansion: ['expand', 'expandToLevel', 'expandAll', 'setExpansion'],
};
/** It remembers what it needs to be at the same place with another core. */
export class ViewWalk {
  private constructor() {}
  private held!: Held;
  private marks: Step[] = [];
  private at?: Step;
  static async of(on: Held, args: string[]): Promise<ViewWalk> {
    const walk = new ViewWalk();
    const open = async (core: Core) => core.send<number>('walk', args, await on.at(core));
    const [held] = await Held.of(false, open, async (core) => {
      const handle = await open(core);
      for (const step of [...walk.marks, ...(walk.at ? [walk.at] : [])]) await core.send('askWalk', [JSON.stringify(step)], handle);
      return handle;
    });
    walk.held = held!;
    return walk;
  }
  async ask(request: string): Promise<string> {
    const answer = await ask<string>('askWalk', [request], this.held);
    const step: Step = JSON.parse(request);
    const replaced = MARKS[step.op];
    if (replaced) this.marks = [...this.marks.filter((m) => !replaced.includes(m.op)), step];
    if (!MOVES.includes(step.op)) return answer;
    // After it read rows it is at the last one.
    const row: Row | null | undefined = [JSON.parse(answer)].flat().at(-1);
    if (row) this.at = row.cursor ? { op: 'goToCursor', cursor: row.cursor } : { op: 'goTo', place: row.place };
    return answer;
  }
  uniffiDestroy(): void {
    this.held.close();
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
export type MessagesLike = Messages;
export type FileReaderLike = FileReader;
export type FileWriterLike = FileWriter;
export type ViewWalkLike = ViewWalk;
