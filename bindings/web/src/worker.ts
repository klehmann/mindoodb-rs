// Runs the core. It does one thing after the other; a sync in parts, so that queries get their turn.
// A request to the server is waited for here: until it is answered, nothing else happens.
import init, * as wasm from '../wasm/mindoodb_wasm.js';
import { MindooError, type ErrorDetails } from '../../react-native/src/mindooError.ts';
import type { SyncProgress } from './core.ts';
import { Direct, type Question } from './direct.ts';
import type { FromHelper, ToHelper } from './helper.ts';
import type { ToOwn } from './line.ts';
import { CORE, DIRECTORY, isWrite, PAGE } from './names.ts';

export interface Call {
  id: number;
  call: string;
  args: unknown[];
  /** Of the tenant, the file or the walk. */
  on?: number;
  /** The page. */
  from: string;
}
/** An error, for the way to the page. */
export interface Problem extends ErrorDetails {
  message: string;
}
export interface Answer {
  id: number;
  value?: unknown;
  error?: Problem;
  /** There is no answer yet, but from now on something may have happened. */
  isBegun?: true;
}
/** Lines to the helpers that `hire` asked for. None after one of them broke. */
export interface Crew {
  crew: MessagePort[];
}
export interface News {
  watch: number;
  progress?: SyncProgress;
  /** Of `liveMessages`. */
  message?: string;
  /** The page brings the answer itself, and says `carried` with this number. */
  carry?: { id: number; question: Question };
}

/** Milliseconds for a part of a sync. One batch is the least. */
const PART = 100;
/** For a page before to let go of the files. Its lock may go first. */
const PATIENCE = 5000;
/** Of this core. */
const NAME = Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, '0')).join('');

const own = (message: Answer | News | ToOwn, transfer: Transferable[] = []) =>
  (self as unknown as { postMessage(m: unknown, t: Transferable[]): void }).postMessage(message, transfer);
let ownPage = '';
/** The pages of other tabs. They get it from here, so that they know what was begun when this page is gone already. */
const pages = new Map<string, BroadcastChannel>();
function post(to: string, message: Answer | News, transfer: Transferable[] = []): void {
  const page = pages.get(to);
  if (page) page.postMessage(message);
  else own(message, transfer);
}

/** Open once, however many use it. */
interface Shared {
  app: wasm.WebApp;
  dir: string;
  /** Whoever knows it can use it, too. */
  secret: string;
  handles: Set<number>;
  /** Its endpoint, from when it was first needed. */
  direct?: Promise<Direct>;
  /** Those that want others to connect. */
  open: Set<number>;
  isServed?: true;
}
const shared = new Map<string, Shared>();
const apps = new Map<number, Shared>();
/** The page that has it, and of which tenant it is. */
const owners = new Map<number, { from: string; of: Shared }>();
const files = new Map<number, wasm.WebFile>();
const walks = new Map<number, wasm.WebWalk>();
interface Watch {
  from: string;
  of: Shared;
  /** What the page calls it. */
  number: number;
  end?: () => void;
}
const watches = new Map<number, Watch>();
let handles = 0;
let progressOf: { from: string; number: number } | undefined;
/** The syncs that run or wait for their turn. */
const running = new Set<{ on: number; cancel: () => void }>();
function handle(from: string, of: Shared): number {
  owners.set(++handles, { from, of });
  return handles;
}
function forgetHandle(on: number): void {
  owners.delete(on);
  files.get(on)?.free();
  files.delete(on);
  walks.get(on)?.free();
  walks.delete(on);
  const s = apps.get(on);
  if (!s) return;
  apps.delete(on);
  s.handles.delete(on);
  stopDirect(on, s);
  if (s.handles.size) return;
  if (shared.get(s.dir) === s) shared.delete(s.dir);
  void s.direct?.then((d) => d.close()).catch(() => {});
  s.app.free();
}
function unwatch(from: string, number?: number): void {
  for (const [n, w] of watches) {
    if (w.from !== from || (number !== undefined && w.number !== number)) continue;
    watches.delete(n);
    w.end?.();
  }
}
/** A page is not there any more. */
function forget(from: string): void {
  pages.get(from)?.close();
  pages.delete(from);
  unwatch(from);
  for (const sync of running) if (owners.get(sync.on)?.from === from) sync.cancel();
  for (const [on, owner] of [...owners]) if (owner.from === from) forgetHandle(on);
}
/** Whoever has it open. */
function forgetTenant(s: Shared): void {
  for (const [n, w] of watches) if (w.of === s) (watches.delete(n), w.end?.());
  for (const [on, owner] of [...owners]) if (owner.of === s) forgetHandle(on);
}

async function start(): Promise<void> {
  if (!navigator.storage?.getDirectory) throw new MindooError('This browser has no private files for MindooDB.', { kind: 'storage' });
  code = (await init(), (init as unknown as { __wbindgen_wasm_module?: WebAssembly.Module }).__wbindgen_wasm_module);
  wasm.check_ahead(HELPERS > 0);
  wasm.listen(
    (watch: number) => {
      const w = watches.get(watch);
      if (w) post(w.from, { watch: w.number });
    },
    (progress: SyncProgress) => progressOf && post(progressOf.from, { watch: progressOf.number, progress }),
  );
  // The browser itself only says that it was a "transient reason".
  await navigator.storage.getDirectory().catch(() => {
    throw new MindooError('This browser keeps no files here. It may be a private window.', { kind: 'storage' });
  });
  for (const began = Date.now(); ; ) {
    try {
      return await wasm.use_opfs(DIRECTORY);
    } catch (e) {
      if (Date.now() - began > PATIENCE) throw e;
      await new Promise((ok) => setTimeout(ok, 50));
    }
  }
}
/** The core's errors have the fields, see `err` in `crates/wasm`. */
function problem(e: unknown): Problem {
  if (e instanceof WebAssembly.RuntimeError) return { message: wasm.last_panic() ?? e.message, kind: 'bug' };
  if (!(e instanceof Error)) return { message: String(e), kind: 'other' };
  const { message, kind = 'other', retryAfter, attemptsLeft, isLocked } = e as Error & Partial<ErrorDetails>;
  return { message, kind, retryAfter, attemptsLeft, isLocked };
}
/** The files go with it. */
function leave(why: { broken?: Problem; failed?: Problem } = {}): void {
  own({ over: true, ...why });
  self.close();
}
let tellKnown = (_: string) => {};
/** To its own page, which must not take it for another one. */
const known = new Promise<string>((ok) => (tellKnown = ok));
/** As long as this worker lives. When it is the first of all, it runs the core. */
void navigator.locks.request(DIRECTORY, async () => {
  try {
    await start();
  } catch (e) {
    return leave({ failed: problem(e) });
  }
  own({ leads: NAME });
  ownPage = await known;
  await new Promise<void>((ok) => void navigator.locks.request(CORE + NAME, () => (ok(), new Promise(() => {}))));
  own({ isOpen: true });
  return new Promise(() => {});
});
/** Compiled, for the helpers. */
let code: WebAssembly.Module | undefined;

/** What the page gets of an open tenant. */
function use(s: Shared, from: string) {
  const [id, isAdmin, code] = s.app.about();
  const on = handle(from, s);
  s.handles.add(on);
  apps.set(on, s);
  return { handle: on, id, isAdmin, code };
}
function opened(from: string, dir: string, secret: string, open: () => wasm.WebApp | undefined) {
  const there = shared.get(dir);
  if (there?.secret === secret) return use(there, from);
  const app = open();
  if (!app) return undefined;
  const s: Shared = { app, dir, secret, handles: new Set(), open: new Set() };
  shared.set(dir, s);
  return use(s, from);
}
const without: Record<string, (from: string, ...args: any[]) => unknown> = {
  hasTenant: (_, dir: string) => wasm.has_tenant(dir),
  deleteAt(_, dir: string) {
    const there = shared.get(dir);
    if (there) forgetTenant(there);
    return wasm.delete_at(dir);
  },
  askToJoin: (_, dir: string, link: string, name: string, password: string, device: string) =>
    wasm.ask_to_join(dir, link, name, password, device),
  requestToJoin: (_, dir: string, name: string, password: string, device: string) => wasm.request_to_join(dir, name, password, device),
  guest: (_, request: string) => wasm.guest(request),
  waitingRequest: (_, dir: string) => wasm.waiting_request(dir),
  waitingCode: (_, dir: string) => wasm.waiting_code(dir),
  secondsToWait: (_, dir: string) => wasm.seconds_to_wait(dir),
  createTenant(from, dir: string, label: string, name: string, password: string) {
    const app = wasm.create_tenant(dir, label, name, password);
    return opened(from, dir, password, () => app);
  },
  openTenant: (from, dir: string, password: string) => opened(from, dir, password, () => wasm.open_tenant(dir, password)),
  openWith(from, dir: string, text: string) {
    // One tab may know more keys of this person than another one.
    const { keys, userKey: _, selfGrant: __, ...who } = JSON.parse(text);
    const there = shared.get(dir);
    const got = opened(from, dir, JSON.stringify(who), () => wasm.open_with(dir, text));
    // The other tab may not know all of them.
    if (there && shared.get(dir) === there) there.app.call('takeKeys', [JSON.stringify(keys)]);
    return got;
  },
  enter: (from, dir: string, password: string, server?: string) => opened(from, dir, password, () => wasm.enter(dir, password, server)),
  recover: (from, dir: string, password: string, device: string, help: string, server?: string) =>
    opened(from, dir, password, () => wasm.recover(dir, password, device, help, server)),
  unwatch: (from, number: number) => unwatch(from, number),
};
const WATCHES = ['changes', 'queryChanges', 'viewChanges'];

function run({ call, args, on, from }: Call): unknown {
  if (on === undefined) return without[call]!(from, ...args);
  if (call === 'close') return forgetHandle(on);
  const file = files.get(on);
  if (file) return file.read(args[0] as number, args[1] as number).buffer;
  const walk = walks.get(on);
  if (walk) return walk.ask(args[0] as string);
  const s = apps.get(on);
  if (!s) throw new Error('This tenant is closed.');
  const { app } = s;
  switch (call) {
    case 'stopDirect':
      return stopDirect(on, s);
    case 'changePassword':
      app.call(call, args);
      s.secret = args[1] as string;
      return;
    case 'deleteTenant':
      app.call(call, args);
      // Whoever opens it now gets another one.
      shared.delete(s.dir);
      return;
    case 'walk': {
      const walk: wasm.WebWalk = app.call(call, args);
      const mine = handle(from, s);
      walks.set(mine, walk);
      return mine;
    }
    case 'openFile': {
      const file: wasm.WebFile = app.call(call, args);
      const mine = handle(from, s);
      files.set(mine, file);
      return { handle: mine, size: file.size() };
    }
  }
  const isServer = call === 'serverChanges' || call === 'liveMessages';
  if (!isServer && !WATCHES.includes(call)) return app.call(call, args);
  const number = args.at(-1) as number;
  const watch: Watch = { from, number, of: s };
  const mine = ++handles;
  watches.set(mine, watch);
  try {
    if (isServer) watch.end = listen(on, watch, call === 'liveMessages' ? { db: args[0] as string, key: args[1] as string | undefined } : undefined);
    else {
      const guard = app.call(call, [...args.slice(0, -1), mine]);
      watch.end = () => guard.free();
    }
  } catch (e) {
    watches.delete(mine);
    throw e;
  }
}

// ---- syncing

/** One database with one other: 0 fetches documents, 1 sends them, 2 and 3 the same for files. */
export interface OnePart {
  url?: string;
  /** Somebody else than the person of the tenant. */
  who?: string;
  /** Instead of `url`: the id of its endpoint. */
  device?: string;
  first: number;
  last: number;
  /** The page connects, also for an address with `iroh:`. */
  isCarried?: boolean;
}
/** Another device, or one database. */
export type With = { device: string; direct: Connected } | OnePart;
/** What `startDirect` was told. */
export type Connected = [label: string, relay?: string];
const turn = () => new Promise<void>((ok) => setTimeout(ok));
/** One at a time, and `calls` in between. */
let syncs: Promise<unknown> = Promise.resolve();
function sync(from: string, on: number, dbs: string[], number: number, only?: With): Promise<unknown> {
  let [isCancelled, cancel] = [false, () => {}];
  const cancelled = new Promise<void>((ok) => (cancel = () => ((isCancelled = true), ok())));
  const mine = { on, cancel };
  running.add(mine);
  const all = async () => {
    const of = apps.get(on);
    if (!of) throw new Error('This tenant is closed.');
    const { app } = of;
    // This core may be a new one.
    if (only && 'direct' in only && !of.open.has(on)) await startDirect(on, ...only.direct);
    await inTurn(() => {
      if (!only) return app.start_sync(dbs);
      if ('direct' in only) return app.start_sync_device(only.device, dbs);
      app.start_sync_of(only.url, only.who, only.device, dbs[0]!, only.first, only.last);
    });
    const bring = (q: Question) => (only && 'isCarried' in only && only.isCarried ? carry(from, number, q) : endpoint(of).then((d) => d.ask(q)));
    for (;;) {
      // For calls that came meanwhile, and for answers of the server.
      await turn();
      if (apps.has(on)) await app.sync_waits();
      const result = await inTurn(() => {
        if (!apps.has(on)) throw new Error('This tenant was closed.');
        progressOf = { from, number };
        const result = app.sync_part(PART, isCancelled);
        if (HELPERS > 0) checkAhead();
        return result;
      });
      if (result) return result;
      const question = apps.has(on) && (app.question() as Question | undefined);
      if (!question) continue;
      // Others get their turn until it is there.
      const [answer, error] = await Promise.race([
        cancelled.then(() => [undefined, 'cancelled'] as const),
        bring(question).then((a) => [a, undefined] as const, (e) => [undefined, e instanceof Error ? e.message : String(e)] as const),
      ]);
      await inTurn(() => apps.has(on) && app.take_answer(answer, error));
    }
  };
  const done = syncs.then(all, all).finally(() => running.delete(mine));
  syncs = done.catch(() => {});
  return done;
}

// ---- direct connections

function endpoint(s: Shared, relay?: string): Promise<Direct> {
  if (!s.direct) {
    const direct = (s.direct = inTurn(() => s.app.endpoint_key()).then((key) => Direct.start(key, relay)));
    direct.catch(() => s.direct === direct && (s.direct = undefined));
  }
  return s.direct;
}
async function startDirect(on: number, label: string, relay?: string): Promise<void> {
  const s = apps.get(on);
  if (!s) throw new Error('This tenant is closed.');
  const direct = await endpoint(s, relay);
  await inTurn(() => {
    if (!apps.has(on)) throw new Error('This tenant was closed.');
    s.app.start_direct(direct.id(), label);
    s.open.add(on);
    if (s.isServed) return;
    s.isServed = true;
    direct.serve((peer, frame) =>
      inTurn(() => {
        if (!s.open.size) throw new MindooError('This device is not connected directly.', { kind: 'network' });
        return s.app.reply(peer, frame);
      }),
    );
  });
}
/** When nobody wants it any more. The endpoint stays for syncs, but answers nobody. */
function stopDirect(on: number, s: Shared): void {
  if (s.open.delete(on) && !s.open.size) s.app.stop_direct();
}
const carried = new Map<number, { done: (frame: Uint8Array) => void; failed: (e: Error) => void }>();
let carries = 0;
function carry(from: string, watch: number, question: Question): Promise<Uint8Array> {
  const id = ++carries;
  const answer = new Promise<Uint8Array>((done, failed) => carried.set(id, { done, failed }));
  post(from, { watch, carry: { id, question } });
  return answer.finally(() => carried.delete(id));
}

// ---- news of the server

/** The server says something twice a minute. */
const SILENCE = 75_000;
/** With `live` for the messages of a database, otherwise for what is new. */
function listen(on: number, { from, number, of }: Watch, live?: { db: string; key?: string }): () => void {
  if (of.app.call('server', []) == null) throw new MindooError('no server is set', { kind: 'noServer' });
  const over = new AbortController();
  const wait = (ms: number) => new Promise((ok) => setTimeout(ok, ms));
  void (async () => {
    let refused: string | undefined;
    for (let pause = 1000; !over.signal.aborted; pause = Math.min(pause * 2, 60_000)) {
      try {
        const address = await inTurn(() => {
          const [what, args] = live ? ['liveAddress', [live.db, refused]] : ['newsAddress', [refused]];
          return apps.get(on)?.app.call(what as string, args as unknown[]) as [string, string] | null | undefined;
        });
        // The server cannot do it, or the tenant was closed.
        if (!address) return;
        const [url, token] = address;
        const quiet = new AbortController();
        const headers = { authorization: `Bearer ${token}`, accept: 'text/event-stream' };
        const answer = await fetch(url, { headers, cache: 'no-store', signal: AbortSignal.any([over.signal, quiet.signal]) });
        refused = answer.status === 401 ? token : undefined;
        if (!answer.ok || !answer.body) throw new Error(`HTTP ${answer.status}`);
        const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
        let kind = '';
        for (let line = ''; ; ) {
          const timer = setTimeout(() => quiet.abort(), SILENCE);
          const { value, done } = await reader.read().finally(() => clearTimeout(timer));
          if (done) break;
          const lines = (line + value).split(/\r?\n/);
          line = lines.pop()!;
          const events = lines.flatMap((l) => /^event:\s*(\w+)\s*$/.exec(l)?.[1] ?? []);
          if (events.includes('hello')) pause = 500;
          if (live) {
            for (const l of lines) {
              if (l === '') kind = '';
              else if (l.startsWith('event:')) kind = l.slice(6).trim();
              else if (kind === 'live' && l.startsWith('data:')) {
                const message = await inTurn(() => apps.get(on)?.app.call('openLive', [live.db, live.key, l.slice(5).trim()]) as string | null | undefined);
                if (message && !over.signal.aborted) post(from, { watch: number, message });
              }
            }
            // Also at the beginning: something may have happened before.
          } else if (events.some((e) => e === 'hello' || e === 'change')) {
            if (!over.signal.aborted) post(from, { watch: number });
          }
        }
      } catch {
        // It comes back some time.
      }
      if (!over.signal.aborted) await wait(pause);
    }
  })();
  return () => over.abort();
}

// ---- one after the other

let last: Promise<unknown> = Promise.resolve();
/** After what was asked for before. */
function inTurn<T>(work: () => T): Promise<T> {
  const next = last.then(work);
  last = next.catch(() => {});
  return next;
}

// ---- helpers

/** Calls that need the fields of all documents of the database they name first. */
const READS = ['query', 'aggregate', 'view', 'walk', 'queryChanges', 'viewChanges'];
/** Phones end a page that takes too much memory. Only Chromium says how much there is; an iPad says it is a Mac. */
const isSmall = ((navigator as { deviceMemory?: number }).deviceMemory ?? 8) <= 4 || /Android|iPhone|iPad|Mobile/.test(navigator.userAgent);
const HELPERS = Math.min(isSmall ? 2 : 4, (navigator.hardwareConcurrency || 2) - 1);
/** They need memory, so they go after so many milliseconds without work. */
const IDLE = 10_000;
let crew: Promise<MessagePort[]> | undefined;
let arrived: ((ports: MessagePort[]) => void) | undefined;
let asked = 0;
let hands = 0;
let leaving: ReturnType<typeof setTimeout> | undefined;
/** Whoever waits for a packet. */
const packets = new Map<number, (answer?: Uint8Array) => void>();

function hired({ crew: ports }: Crew): void {
  if (!ports.length) {
    // One broke. Nobody is asked again.
    crew = Promise.resolve([]);
    packets.forEach((done) => done());
    packets.clear();
  }
  for (const port of ports) {
    port.onmessage = ({ data }: MessageEvent<FromHelper>) => {
      packets.get(data.id)?.(data.answer);
      packets.delete(data.id);
    };
    port.postMessage({ module: code } satisfies ToHelper);
  }
  arrived?.(ports);
}
/** What a helper makes of it, or nothing. */
async function handOver(packet: Uint8Array, isChecks = false): Promise<Uint8Array | undefined> {
  crew ??= new Promise((ok) => ((arrived = ok), own({ hire: HELPERS })));
  const ports = await crew;
  if (!ports.length) return undefined;
  const id = ++asked;
  return new Promise((ok) => {
    packets.set(id, ok);
    ports[id % ports.length]!.postMessage({ id, packet, isChecks } satisfies ToHelper, [packet.buffer]);
  });
}
const preparing = new Map<string, Promise<void>>();
/** The first query of a large database, or the one after a large sync, reads documents. Helpers do most of that. */
function prepare(on: number, db: string): Promise<void> {
  const name = `${on} ${db}`;
  let work = preparing.get(name);
  if (!work) preparing.set(name, (work = readAhead(on, db).finally(() => preparing.delete(name))));
  return work;
}
/** Waits at most so many milliseconds, and tells how many are left. */
async function prepareFor(on: number, db: string, ms: number): Promise<number> {
  const end = performance.now() + ms;
  await Promise.race([prepare(on, db), new Promise((ok) => setTimeout(ok, ms))]);
  return Math.max(0, Math.round(end - performance.now()));
}
async function readAhead(on: number, db: string): Promise<void> {
  const under: { part: wasm.WebAhead; answer: Promise<Uint8Array | undefined> }[] = [];
  hands++;
  try {
    for (let after: number | undefined, more = true; more || under.length; ) {
      if (more) {
        const part = await inTurn(() => apps.get(on)?.app.ahead(db, after));
        if (!part) more = false;
        else {
          under.push({ part, answer: handOver(part.packet()) });
          after = part.next;
          more = after !== undefined;
        }
      }
      if (!under.length || (more && under.length < 2 * HELPERS)) continue;
      const { part, answer } = under[0]!;
      const found = await answer;
      under.shift();
      await inTurn(() => (apps.has(on) ? apps.get(on)!.app.take_in(db, part, found) : part.free()));
    }
  } catch {
    // Whatever it is, the call itself runs into it, too.
    under.forEach(({ part }) => part.free());
  }
  release();
}
function release(): void {
  clearTimeout(leaving);
  if (--hands) return;
  leaving = setTimeout(async () => {
    if (hands || !(await crew)?.length) return;
    crew = undefined;
    own({ hire: 0 });
  }, IDLE);
}
/** So many signatures at a time. For fewer nobody is asked. */
const CHECKS = 250;
/** The sync goes on meanwhile. What has no answer when it is needed, the core checks itself. */
function checkAhead(): void {
  for (let checks = wasm.to_check(CHECKS); checks; checks = wasm.to_check(CHECKS)) {
    const mine = checks;
    hands++;
    void handOver(mine.packet(), true)
      .then((answer) => inTurn(() => (answer ? mine.checked(answer) : mine.free())))
      .finally(release);
  }
}

async function answer(data: Call): Promise<void> {
  const { id, call, args, on, from } = data;
  try {
    let value: unknown;
    if (HELPERS > 0 && on !== undefined && READS.includes(call)) await prepare(on, args[0] as string);
    // The helpers go on between the steps.
    if (HELPERS > 0 && on !== undefined && call === 'updateView') args[2] = await prepareFor(on, args[0] as string, args[2] as number);
    if (isLeaving) return;
    if (call === 'cancelSync') {
      for (const sync of running) if (sync.on === on) sync.cancel();
    } else if (call === 'sync') value = await sync(from, on!, args[0] as string[], args[1] as number, args[2] as With | undefined);
    else if (call === 'startDirect') await startDirect(on!, ...(args as Connected));
    else if (call === 'carried') {
      const [id, frame, error] = args as [number, Uint8Array | undefined, string | undefined];
      if (frame) carried.get(id)?.done(frame);
      else carried.get(id)?.failed(new Error(error ?? 'no answer'));
    }
    else {
      const isIgnored = await inTurn(() => {
        if (isLeaving) return true;
        if (isWrite(call)) post(from, { id, isBegun: true });
        value = run(data);
      });
      if (isIgnored) return;
    }
    post(from, { id, value }, value instanceof ArrayBuffer ? [value] : []);
  } catch (e) {
    const error = problem(e);
    post(from, { id, error });
    // Nothing works any more. Another tab can start again.
    if (e instanceof WebAssembly.RuntimeError) leave(pages.has(from) ? {} : { broken: error });
  }
}
/** Nothing new is begun. Whoever asked asks the next one. */
let isLeaving = false;
self.onmessage = ({ data }: MessageEvent<Call | Crew | { leave: true } | { page: string }>) => {
  if ('crew' in data) return hired(data);
  if ('page' in data) return tellKnown(data.page);
  if (!('leave' in data)) {
    if (data.from !== ownPage && !pages.has(data.from)) {
      pages.set(data.from, new BroadcastChannel(PAGE + data.from));
      void navigator.locks.request(PAGE + data.from, () => void inTurn(() => forget(data.from)));
    }
    return void answer(data);
  }
  isLeaving = true;
  void last.then(() => leave());
};
