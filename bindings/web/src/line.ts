// The way from this page to the core. Only one worker can have the files, so the core runs in one tab, and the others ask it
// there. Each has a worker that waits: when the tab with the core goes away, the next one starts it, and everybody opens again
// what they had open.
import { CORE, DIRECTORY, EVERYBODY, isWrite, PAGE } from './names.ts';
import type { SyncProgress } from './core.ts';
import type { Answer, Call, Crew, News, Problem } from './worker.ts';
import { MindooError } from '../../react-native/src/mindooError.ts';

const told = ({ message, ...about }: Problem): Error => new MindooError(message, about);

/** For somebody who has the files to say so. An app with a version from before does not. */
const PATIENCE = 5000;
export const page = Array.from(crypto.getRandomValues(new Uint8Array(12)), (b) => b.toString(16).padStart(2, '0')).join('');

/** The core that was asked is not there any more. */
class Gone extends Error {
  constructor(isBegun: boolean) {
    super('The tab in which MindooDB ran was closed. It is not known whether this change was stored.');
    this.isBegun = isBegun;
  }
  isBegun: boolean;
}
/** The one that runs now, here or in another tab. */
export class Core {
  constructor(name: string, post: (call: Call, transfer: Transferable[]) => void) {
    this.name = name;
    this.post = post;
  }
  readonly name: string;
  private post: (call: Call, transfer: Transferable[]) => void;
  private isGone = false;
  private waiting = new Map<number, { done: (value: any) => void; failed: (e: Error) => void; isBegun: boolean }>();
  send<T>(call: string, args: unknown[], on?: number, transfer: Transferable[] = []): Promise<T> {
    if (this.isGone) return Promise.reject(new Gone(false));
    const id = ++count;
    return new Promise((done, failed) => {
      this.waiting.set(id, { done, failed, isBegun: false });
      this.post({ id, call, args, on, from: page }, transfer);
    });
  }
  heard({ id, value, error, isBegun }: Answer): void {
    const asked = this.waiting.get(id);
    if (!asked) return;
    if (isBegun) return void (asked.isBegun = true);
    this.waiting.delete(id);
    if (error === undefined) asked.done(value);
    else asked.failed(told(error));
  }
  end(e?: Error): void {
    this.isGone = true;
    this.waiting.forEach((w) => w.failed(e ?? new Gone(w.isBegun)));
    this.waiting.clear();
  }
}

export interface Watcher {
  changed?: () => void;
  heard?: (message: string) => void;
  progressed?: (p: SyncProgress) => void;
  /** Brings what comes back for a frame. */
  carry?: (address: string, frame: Uint8Array<ArrayBuffer>) => Promise<Uint8Array>;
  /** Tells another core, too, that it wants to know. */
  again?: () => Promise<unknown>;
}
export const watchers = new Map<number, Watcher>();
let count = 0;
export const nextNumber = (): number => ++count;

let broken: Error | undefined;
let worker: Worker | undefined;
let core: Core | undefined;
/** Whoever waits for one. */
let hoping: { done: (core: Core) => void; failed: (e: Error) => void }[] = [];
let giveUp: ReturnType<typeof setTimeout> | undefined;

function found(next: Core): void {
  if (core?.name === next.name) return;
  const isAnother = !!core || wasThere;
  core?.end();
  [core, wasThere] = [next, true];
  clearTimeout(giveUp);
  hoping.forEach((h) => h.done(next));
  hoping = [];
  if (!isAnother) return;
  // Whatever happened meanwhile: everybody looks again.
  for (const w of watchers.values()) void w.again?.().then(w.changed, () => {});
}
let wasThere = false;
function lost(): void {
  core?.end();
  core = undefined;
}
function failed(e: Error): void {
  clearTimeout(giveUp);
  hoping.forEach((h) => h.failed(e));
  hoping = [];
}
function end(e: Error): void {
  broken = e;
  failed(e);
  core?.end(e);
}

// ---- the worker of this page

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
/** What a worker says to its own page only. */
export type ToOwn = { leads: string } | { isOpen: true } | { hire: number } | { over: true; broken?: Problem; failed?: Problem };
let isMine = false;
/** For other tabs, as long as the core runs here. */
let calls: BroadcastChannel | undefined;

function start(): void {
  // Bundlers know this form.
  const w = new Worker(new URL('./worker.js', import.meta.url), { type: 'module', name: 'mindoodb' });
  worker = w;
  w.onerror = (e) => end(new Error(e.message || 'The worker of MindooDB could not be started.'));
  w.onmessage = ({ data }: MessageEvent<Answer | News | ToOwn>) => {
    if ('hire' in data) return hire(w, data.hire);
    if ('leads' in data) {
      isMine = true;
      found(new Core(data.leads, (call, transfer) => w.postMessage(call, transfer)));
      // Not in the worker: WebKit crashes when one ends that has got something this way.
      calls = new BroadcastChannel(CORE + data.leads);
      calls.onmessage = ({ data }: MessageEvent<Call>) => w.postMessage(data);
      return w.postMessage({ page });
    }
    if ('isOpen' in data) return everybody!.postMessage(core!.name);
    if (!('over' in data)) return heard(data);
    hire(w, 0);
    worker = undefined;
    calls?.close();
    if (isMine) lost();
    isMine = false;
    // Nothing works after the core itself broke off, unless it was for another tab.
    if (data.broken) end(told(data.broken));
    else if (data.failed) failed(told(data.failed));
    else if (isNeeded()) begin();
  };
}
function heard(data: Answer | News): void {
  if ('id' in data) return core?.heard(data);
  const watcher = watchers.get(data.watch);
  if (data.carry) {
    const { id, question } = data.carry;
    const say = (...answer: unknown[]) => void core?.send('carried', [id, ...answer]).catch(() => {});
    if (!watcher?.carry) say(undefined, 'nobody is there to connect');
    else watcher.carry(...question).then(say, (e) => say(undefined, e instanceof Error ? e.message : String(e)));
  } else if (data.progress) watcher?.progressed?.(data.progress);
  else if (data.message !== undefined) watcher?.heard?.(data.message);
  else watcher?.changed?.();
}

// ---- the workers of others

let everybody: BroadcastChannel | undefined;
let theirs: BroadcastChannel | undefined;
/** The cleaning up of a closed page waits for this lock. */
let isHere: Promise<void> | undefined;
async function join(name: string): Promise<void> {
  await isHere;
  if (isMine || core?.name === name) return;
  theirs?.close();
  const channel = (theirs = new BroadcastChannel(CORE + name));
  found(new Core(name, (call) => channel.postMessage(call)));
}
async function look(): Promise<void> {
  const { held = [] } = await navigator.locks.query();
  const name = held.find((l) => l.name?.startsWith(CORE))?.name;
  if (name && !core) await join(name.slice(CORE.length));
}
function begin(): void {
  if (!everybody) {
    everybody = new BroadcastChannel(EVERYBODY);
    everybody.onmessage = ({ data }: MessageEvent<string>) => void join(data);
    new BroadcastChannel(PAGE + page).onmessage = ({ data }: MessageEvent<Answer | News>) => heard(data);
    isHere = new Promise((ok) => void navigator.locks.request(PAGE + page, () => (ok(), new Promise(() => {}))));
    if (SLEEPS) document.addEventListener('visibilitychange', () => (document.hidden ? rest() : isNeeded() && !worker && begin()));
  }
  if (!worker) start();
  void look();
}

// ---- phones that stop hidden tabs

/** Such a tab would keep the files from the others, so it lets them go. An iPad says it is a Mac. */
const SLEEPS = /iPhone|iPad/.test(navigator.userAgent) || (/Macintosh/.test(navigator.userAgent) && navigator.maxTouchPoints > 1);
let under = 0;
const isNeeded = () => under > 0 || !SLEEPS || !document.hidden;
/** What an app does before it is stopped has this much time. */
const LAST = 5000;
function rest(since = Date.now()): void {
  if (!document.hidden || !worker) return;
  if (under && Date.now() - since < LAST) return void setTimeout(rest, 200, since);
  if (isMine) return worker.postMessage({ leave: true });
  worker.terminate();
  worker = undefined;
}

// ---- asking

function here(): Promise<Core> {
  if (broken) return Promise.reject(broken);
  if (!worker) begin();
  if (core) return Promise.resolve(core);
  if (!hoping.length)
    giveUp = setTimeout(() => failed(new Error('MindooDB is open in another tab or window of this browser, with another version.')), PATIENCE);
  return new Promise((done, failed) => hoping.push({ done, failed }));
}
/** Until a core did it. */
async function reach<T>(work: (core: Core) => Promise<T>, isOnce: boolean): Promise<T> {
  under++;
  try {
    for (;;) {
      const core = await here();
      try {
        return await work(core);
      } catch (e) {
        if (!(e instanceof Gone) || (e.isBegun && isOnce)) throw e;
        // The next one is found with a message, so there is no waiting in circles.
        await new Promise((ok) => setTimeout(ok));
      }
    }
  } finally {
    if (!--under && SLEEPS) setTimeout(rest, 500);
  }
}
export const ask = <T>(call: string, args: unknown[] = [], on?: Held, transfer: Transferable[] = []): Promise<T> =>
  reach(async (core) => core.send<T>(call, args, on && (await on.at(core)), transfer), isWrite(call));

/** An open tenant, file or walk. Each core has another handle for it. */
export class Held {
  private constructor(open: (core: Core) => Promise<number>) {
    this.open = open;
  }
  private open: (core: Core) => Promise<number>;
  private core?: Core;
  private handle?: Promise<number>;
  private isClosed = false;
  /** `first` opens it now and `again` later, with another core. Both return a handle, or an object with it. */
  static async of<T>(isOnce: boolean, first: (core: Core) => Promise<T>, again: (core: Core) => Promise<unknown>): Promise<[Held | undefined, T]> {
    const handle = (v: unknown) => (typeof v === 'number' ? v : (v as { handle: number }).handle);
    const held = new Held(async (core) => handle(await again(core)));
    const got = await reach(async (core) => {
      const got = await first(core);
      if (got !== undefined && got !== null) [held.core, held.handle] = [core, Promise.resolve(handle(got))];
      return got;
    }, isOnce);
    return [held.handle && held, got];
  }
  at(core: Core): Promise<number> {
    if (this.isClosed) return Promise.reject(new Error('This tenant is closed.'));
    if (this.core !== core) {
      this.core = core;
      const handle = (this.handle = this.open(core));
      // It is tried again.
      handle.catch(() => this.handle === handle && (this.core = undefined));
    }
    return this.handle!;
  }
  close(): void {
    if (this.isClosed) return;
    this.isClosed = true;
    const { core, handle } = this;
    void handle?.then((h) => core!.send('close', [], h)).catch(() => {});
  }
}
