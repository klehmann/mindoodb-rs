// Runs the core. It does one thing after the other; a sync in parts, so that queries get their turn.
// A request to the server is waited for here: until it is answered, nothing else happens.
import init, * as wasm from '../wasm/mindoodb_wasm.js';
import type { SyncProgress } from './core.ts';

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

const post = (message: Answer | News, transfer: Transferable[] = []) =>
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
  await init();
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

function opened(app: wasm.WebApp | undefined) {
  if (!app) return undefined;
  const [id, isAdmin, code] = app.about();
  apps.set(++handles, app);
  return { handle: handles, id, isAdmin, code };
}
const without: Record<string, (...args: any[]) => unknown> = {
  hasTenant: (dir: string) => wasm.has_tenant(dir),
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
      // For calls that came meanwhile.
      await turn();
      const result = await inTurn(() => {
        if (!apps.has(on)) throw new Error('This tenant was closed.');
        progressOf = number;
        return app.sync_part(PART, mine.isCancelled);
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

self.onmessage = async ({ data }: MessageEvent<Call>) => {
  const { id, call, args, on } = data;
  try {
    let value: unknown;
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
