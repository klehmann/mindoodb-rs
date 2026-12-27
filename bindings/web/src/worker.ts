// Runs the core. It does one thing after the other; a sync in parts, so that queries get their turn.
// A request to the server is waited for here: until it is answered, nothing else happens.
import init, * as wasm from '../wasm/mindoodb_wasm.js';
import type { SyncProgress } from './core.ts';
import type { FromHelper, ToHelper } from './helper.ts';

export interface Call {
  id: number;
  call: string;
  args: unknown[];
  /** Of the tenant, the file or the walk. */
  on?: number;
}
export interface Answer {
  id: number;
  value?: unknown;
  error?: string;
  /** There is no going on after this. */
  isBroken?: boolean;
}
/** Lines to the helpers that `hire` asked for. None after one of them broke. */
export interface Crew {
  crew: MessagePort[];
}
export interface News {
  watch: number;
  progress?: SyncProgress;
}

/** Of the files in the browser's private storage. */
const DIRECTORY = 'mindoodb';
/** Milliseconds for a part of a sync. One batch is the least. */
const PART = 100;
/** Files that a call may need at most, and how many are made in one go. */
const ROOM = 48;
const MORE = 128;
/** For another tab, or this page before it was loaded again, to let go of the files. */
const PATIENCE = 5000;

const post = (message: Answer | News | { hire: number }, transfer: Transferable[] = []) =>
  (self as unknown as { postMessage(m: unknown, t: Transferable[]): void }).postMessage(message, transfer);

const apps = new Map<number, wasm.WebApp>();
const files = new Map<number, wasm.WebFile>();
const walks = new Map<number, wasm.WebWalk>();
/** What ends each watch. */
const watches = new Map<number, () => void>();
let handles = 0;
let progressOf = 0;
/** The syncs that run or wait for their turn. */
const running = new Set<{ on: number; isCancelled: boolean }>();

async function start(): Promise<void> {
  if (!navigator.storage?.getDirectory) throw new Error('This browser has no private files for MindooDB.');
  // As long as this worker lives.
  await new Promise<void>((ok, failed) => {
    const isBusy = () => failed(new Error('MindooDB is open in another tab or window of this browser.'));
    navigator.locks
      .request(DIRECTORY, { signal: AbortSignal.timeout(PATIENCE) }, () => (ok(), new Promise(() => {})))
      .catch(isBusy);
  });
  code = (await init(), (init as unknown as { __wbindgen_wasm_module?: WebAssembly.Module }).__wbindgen_wasm_module);
  wasm.check_ahead(HELPERS > 0);
  wasm.listen(
    (watch: number) => post({ watch }),
    (progress: SyncProgress) => post({ watch: progressOf, progress }),
  );
  // The browser itself only says that it was a "transient reason".
  await navigator.storage.getDirectory().catch(() => {
    throw new Error('This browser keeps no files here. It may be a private window.');
  });
  await wasm.use_opfs(DIRECTORY);
}
let started: Promise<void> | undefined;
/** Compiled, for the helpers. */
let code: WebAssembly.Module | undefined;

function opened(app: wasm.WebApp | undefined) {
  if (!app) return undefined;
  const [id, isAdmin, code] = app.about();
  apps.set(++handles, app);
  return { handle: handles, id, isAdmin, code };
}
const without: Record<string, (...args: any[]) => unknown> = {
  hasTenant: (dir: string) => wasm.has_tenant(dir),
  deleteAt: (dir: string) => wasm.delete_at(dir),
  askToJoin: (dir: string, link: string, name: string, password: string, device: string) =>
    wasm.ask_to_join(dir, link, name, password, device),
  requestToJoin: (dir: string, name: string, password: string, device: string) => wasm.request_to_join(dir, name, password, device),
  waitingRequest: (dir: string) => wasm.waiting_request(dir),
  waitingCode: (dir: string) => wasm.waiting_code(dir),
  secondsToWait: (dir: string) => wasm.seconds_to_wait(dir),
  createTenant: (dir: string, label: string, name: string, password: string) => opened(wasm.create_tenant(dir, label, name, password)),
  openTenant: (dir: string, password: string) => opened(wasm.open_tenant(dir, password)),
  openWith: (dir: string, keys: string) => opened(wasm.open_with(dir, keys)),
  enter: (dir: string, password: string, server?: string) => opened(wasm.enter(dir, password, server)),
  unwatch(number: number) {
    watches.get(number)?.();
    watches.delete(number);
  },
};
const WATCHES = ['changes', 'queryChanges', 'viewChanges'];

function run({ call, args, on }: Call): unknown {
  if (on === undefined) return without[call]!(...args);
  const file = files.get(on);
  if (file) {
    if (call === 'close') return files.delete(on), file.free();
    return file.read(args[0] as number, args[1] as number).buffer;
  }
  const walk = walks.get(on);
  if (walk) {
    if (call === 'close') return walks.delete(on), walk.free();
    return walk.ask(args[0] as string);
  }
  const app = apps.get(on);
  if (!app) {
    if (call === 'close') return;
    throw new Error('This tenant is closed.');
  }
  switch (call) {
    case 'close':
      apps.delete(on);
      return app.free();
    case 'serverChanges':
      watches.set(args[0] as number, listen(on, args[0] as number));
      return;
    case 'walk':
      walks.set(++handles, app.call(call, args));
      return handles;
    case 'openFile': {
      const opened: wasm.WebFile = app.call(call, args);
      files.set(++handles, opened);
      return { handle: handles, size: opened.size() };
    }
  }
  const value = app.call(call, args);
  if (!WATCHES.includes(call)) return value;
  watches.set(args.at(-1) as number, () => value.free());
}

// ---- syncing

/** One database with one server: 0 fetches documents, 1 sends them, 2 and 3 the same for files. */
export interface OnePart {
  url: string;
  first: number;
  last: number;
}
const turn = () => new Promise<void>((ok) => setTimeout(ok));
/** One at a time, and `calls` in between. */
let syncs: Promise<unknown> = Promise.resolve();
function sync(on: number, dbs: string[], number: number, only?: OnePart): Promise<unknown> {
  const mine = { on, isCancelled: false };
  running.add(mine);
  const all = async () => {
    const app = apps.get(on);
    if (!app) throw new Error('This tenant is closed.');
    await inTurn(() => (only ? app.start_sync_of(only.url, dbs[0]!, only.first, only.last) : app.start_sync(dbs)));
    for (;;) {
      // For calls that came meanwhile, and for answers of the server.
      await turn();
      if (apps.has(on)) await app.sync_waits();
      const result = await inTurn(() => {
        if (!apps.has(on)) throw new Error('This tenant was closed.');
        progressOf = number;
        const result = app.sync_part(PART, mine.isCancelled);
        if (HELPERS > 0) checkAhead();
        return result;
      });
      if (result) return result;
    }
  };
  const done = syncs.then(all, all).finally(() => running.delete(mine));
  syncs = done.catch(() => {});
  return done;
}

// ---- news of the server

/** The server says something twice a minute. */
const SILENCE = 75_000;
function listen(on: number, number: number): () => void {
  const over = new AbortController();
  const wait = (ms: number) => new Promise((ok) => setTimeout(ok, ms));
  void (async () => {
    let refused: string | undefined;
    for (let pause = 1000; !over.signal.aborted; pause = Math.min(pause * 2, 60_000)) {
      try {
        const address = await inTurn(() => apps.get(on)?.call('newsAddress', [refused]) as [string, string] | null | undefined);
        // The server cannot do it, or the tenant was closed.
        if (!address) return;
        const [url, token] = address;
        const quiet = new AbortController();
        const headers = { authorization: `Bearer ${token}`, accept: 'text/event-stream' };
        const answer = await fetch(url, { headers, cache: 'no-store', signal: AbortSignal.any([over.signal, quiet.signal]) });
        refused = answer.status === 401 ? token : undefined;
        if (!answer.ok || !answer.body) throw new Error(`HTTP ${answer.status}`);
        const reader = answer.body.pipeThrough(new TextDecoderStream()).getReader();
        for (let line = ''; ; ) {
          const timer = setTimeout(() => quiet.abort(), SILENCE);
          const { value, done } = await reader.read().finally(() => clearTimeout(timer));
          if (done) break;
          const lines = (line + value).split(/\r?\n/);
          line = lines.pop()!;
          // Also at the beginning: something may have happened before.
          if (lines.some((l) => /^event:\s*(hello|change)\s*$/.test(l))) {
            pause = 500;
            if (!over.signal.aborted) post({ watch: number });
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
/** After what was asked for before. There is room for new files whenever something runs. */
function inTurn<T>(work: () => T): Promise<T> {
  const next = last.then(async () => {
    await (started ??= start());
    if (wasm.free_opfs() < ROOM) await wasm.reserve_opfs(MORE);
    return work();
  });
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
  crew ??= new Promise((ok) => ((arrived = ok), post({ hire: HELPERS })));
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
async function readAhead(on: number, db: string): Promise<void> {
  const under: { part: wasm.WebAhead; answer: Promise<Uint8Array | undefined> }[] = [];
  hands++;
  try {
    for (let after: number | undefined, more = true; more || under.length; ) {
      if (more) {
        const part = await inTurn(() => apps.get(on)?.ahead(db, after));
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
      await inTurn(() => (apps.has(on) ? apps.get(on)!.take_in(db, part, found) : part.free()));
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
    post({ hire: 0 });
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

self.onmessage = async ({ data }: MessageEvent<Call | Crew>) => {
  if ('crew' in data) return hired(data);
  const { id, call, args, on } = data;
  try {
    let value: unknown;
    if (HELPERS > 0 && on !== undefined && READS.includes(call)) await prepare(on, args[0] as string);
    if (call === 'cancelSync') {
      for (const sync of running) if (sync.on === on) sync.isCancelled = true;
    } else if (call === 'sync') value = await sync(on!, args[0] as string[], args[1] as number, args[2] as OnePart | undefined);
    else value = await inTurn(() => run(data));
    post({ id, value }, value instanceof ArrayBuffer ? [value] : []);
  } catch (e) {
    const isBroken = e instanceof WebAssembly.RuntimeError;
    post({ id, error: e instanceof Error ? e.message : String(e), isBroken });
    // It can be tried again: another tab may be closed by then.
    if (apps.size === 0 && !isBroken) await started?.catch(() => (started = undefined));
  }
};
