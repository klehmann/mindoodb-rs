// What this device had before the core: the entries of all databases, sent or not, and the drafts. They stay
// where they are, too. Each database comes over when it is opened, and after that only what is new there.
import type { Mindoo } from '../../web/dist/web/src/core.js';
import { inDraft } from './db.ts';
import { RustStore } from './store.ts';
import { DIRECTORIES } from './tenant.ts';
import { pack, type Meta } from './wire.ts';

const PAGE = 500;
/** Files come in pieces of 256 KB. */
const BYTES = 8 << 20;
const KINDS = [false, true];
type Info = { id: string; databases: string[] };
type Stores = { docStore: any; attachmentStore: any };

export class Takeover {
  private listDrafts: () => Promise<Info[]>;
  /** `dir` is the same in all tabs. */
  constructor(
    private ts: any,
    private dir: string,
  ) {
    // Before the core's own come in its place.
    this.listDrafts = ts.listDrafts.bind(ts);
  }
  private running = new Map<string, Promise<void>>();
  /** Once for as long as the tenant is open, and again if it did not work. Not in two tabs at once: one may already end a draft
      while the other still brings it. */
  private once(what: string, work: () => Promise<void>): Promise<void> {
    let run = this.running.get(what);
    if (!run) {
      this.running.set(what, (run = navigator.locks.request(`mindoodb-takeover/${this.dir}/${what}`, work)));
      run.catch(() => this.running.delete(what));
    }
    return run;
  }
  database(app: Mindoo, db: string): Promise<void> {
    // Those of the directories go back and forth all the time.
    if (DIRECTORIES.includes(db)) return Promise.resolve();
    return this.once(`db:${db}`, async () => {
      const stores: Stores = this.ts.storeFactory.createStore(db);
      if (await isThere(stores)) await this.copy(app, db, stores);
    });
  }
  drafts(app: Mindoo): Promise<void> {
    return this.once('drafts', async () => {
      for (const info of await this.listDrafts()) {
        if (await app.taken(`draft:${info.id}`)) continue;
        await app.takeDraft(JSON.stringify(info));
        for (const db of info.databases) {
          await this.database(app, db);
          const stores: Stores = this.ts.draftOverlay(info.id, db);
          if (await isThere(stores)) await this.copy(app, `draft:${info.id}/${db}`, stores);
        }
        // It may end here now, and must not come back then.
        await app.taken(`draft:${info.id}`, 'all');
      }
    });
  }
  /** What is deleted for good has to go there, too. */
  async purge(db: string, doc: string): Promise<void> {
    if (DIRECTORIES.includes(db)) return;
    const stores: Stores = this.ts.storeFactory.createStore(db);
    if (!(await isThere(stores))) return;
    await stores.docStore.purgeDocHistory(doc);
    await stores.attachmentStore.purgeDocHistory(doc);
  }
  /** The other way, for a backup, which only knows the stores of before: then they have what the core has.
      The names of the browser's databases come back. */
  async giveBack(app: Mindoo): Promise<string[]> {
    await this.drafts(app);
    const names: string[] = [];
    // These are up to date, but the app may not know of them.
    for (const id of DIRECTORIES) {
      const stores: Stores = this.ts.storeFactory.createStore(id);
      if (await isThere(stores)) names.push(nameOf(stores.docStore)!);
    }
    for (const { name } of await app.databases()) {
      await this.database(app, name);
      await mirror(app, name, () => this.ts.storeFactory.createStore(name), names);
    }
    const drafts: Info[] = JSON.parse(await app.drafts());
    for (const { id } of await this.listDrafts()) if (!drafts.some((d) => d.id === id)) await this.ts.saveDraftInfo(id, null);
    for (const info of drafts) {
      await this.ts.saveDraftInfo(info.id, info);
      await app.taken(`draft:${info.id}`, 'all');
      for (const db of info.databases) await mirror(app, inDraft(info.id, db), () => this.ts.draftOverlay(info.id, db), names, db);
    }
    return names;
  }
  private async copy(app: Mindoo, to: string, stores: Stores): Promise<void> {
    // Files first: a document must not name what is not there.
    for (const files of [...KINDS].reverse()) {
      const [store, what] = [files ? stores.attachmentStore : stores.docStore, `${files ? 'files' : 'docs'}:${to}`];
      const { epoch } = await store.getStoreHead();
      const known = JSON.parse((await app.taken(what)) ?? 'null');
      let [cursor, count, refused] = [known?.epoch === epoch ? known.cursor : null, 0, 0];
      for (let more = true; more; ) {
        const page = await store.scanEntriesSince(cursor, PAGE);
        const there = new Set<string>(JSON.parse(await app.askStore(to, files, 'hasEntries', JSON.stringify([page.entries.map((m: Meta) => m.id)]))));
        const fresh: Meta[] = page.entries.filter((m: Meta) => !there.has(m.id));
        while (fresh.length) {
          let [n, bytes] = [0, 0];
          while (n < fresh.length && (!n || bytes + (fresh[n]!.encryptedSize ?? 0) <= BYTES)) bytes += fresh[n++]!.encryptedSize ?? 0;
          const entries: Meta[] = await store.getEntries(fresh.splice(0, n).map((m) => m.id));
          refused += await app.takeEntries(to, files, pack(entries));
          count += entries.length;
        }
        if (page.entries.length) await app.taken(what, JSON.stringify({ epoch, cursor: page.nextCursor }));
        [cursor, more] = [page.nextCursor, page.hasMore];
      }
      if (count) console.info(`[core] ${count} entries came over (${what})${refused ? `, ${refused} are not valid` : ''}`);
    }
  }
}

/** `behind` is the live database of one in a draft: what it has does not count. */
async function mirror(app: Mindoo, from: string, open: () => Stores, names: string[], behind?: string): Promise<void> {
  for (const files of KINDS) {
    const store = () => (files ? open().attachmentStore : open().docStore);
    const live = new Set(behind === undefined ? [] : await app.entryIds(behind, files));
    const ids = (await app.entryIds(from, files)).filter((id) => !live.has(id));
    const name = nameOf(store());
    if (!ids.length && !(await isThere(open()))) continue;
    if (name) names.push(name);
    let there = new Set<string>(await store().getAllIds());
    // It cannot delete single ones, and what is gone must not come back.
    const here = new Set(ids);
    if ([...there].some((id) => !here.has(id))) {
      await store().clearAllLocalData();
      there = new Set();
    }
    const missing = ids.filter((id) => !there.has(id));
    const source = new RustStore(app, from, files, () => {});
    while (missing.length) await store().putEntries(await source.getEntries(missing.splice(0, files ? 30 : PAGE)));
  }
}
/** Whether there is anything: looking into a store would create it. */
async function isThere({ docStore }: Stores): Promise<boolean> {
  const name = nameOf(docStore);
  if (!name || !globalThis.indexedDB?.databases) return true;
  return (await indexedDB.databases()).some((d) => d.name === name);
}
const nameOf = (store: any): string | undefined => String(store.getCacheIdentity?.() ?? '').split('idb:')[1];
