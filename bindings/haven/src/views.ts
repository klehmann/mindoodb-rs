// Views that the core keeps, behind the classes of the TypeScript variant. What the core cannot do,
// such as columns with functions, stays with those.
import { VirtualView, VirtualViewBuilder, VirtualViewFactory as Original, VirtualViewNavigatorBuilder } from 'mindoodb/browser';
import type { ViewWalk } from '../../web/dist/web/src/core.js';
import { RustDB } from './db.ts';
import type { RustTenant } from './tenant.ts';
import { hasEnded, typed } from './wire.ts';

interface Row {
  origin: string;
  id: string;
  isCategory: boolean;
  level: number;
  place: string;
  value?: unknown;
  values: Record<string, unknown>;
  totals?: Record<string, number>;
  children: number;
  descendants: number;
  siblings: number;
  path: unknown[];
  childCategories?: number;
  descendantCategories?: number;
  keyId?: string;
}
type Source = { origin: string; db: any; filter?: any; options?: any };
/** Folders that expressions ask for by `name`. */
type Filing = { name: string; store: string; db: any; decryptionKeyId?: string };
type Marks = { all: boolean; others: Set<string> };

/** Nobody closes views and navigators, so this is for when they are gone. */
/** As `VirtualViewUpdateOptions` of the TypeScript variant. */
interface UpdateOptions {
  applyBatchSize?: number;
  onProgress?: (progress: { processed: number; total: number; origin: string; phase: 'summary' | 'fulltext' | 'view' }) => boolean | void;
  signal?: AbortSignal;
}
/** So long the core works before others have a turn. */
const STEP = 50;

const forgotten = new FinalizationRegistry<ViewWalk>((walk) => walk.uniffiDestroy());

const listOf = (v: unknown) => (Array.isArray(v) ? v : [v]);

class CoreEntry {
  readonly origin: string;
  readonly docId: string;
  constructor(private row: Row) {
    this.origin = row.origin;
    this.docId = row.id;
  }
  isCategory = () => this.row.isCategory;
  isDocument = () => !this.row.isCategory;
  getLevel = () => this.row.level;
  getPosition = () => this.row.place.split('.').map(Number);
  getPositionStr = () => this.row.place;
  getParentPositionStr = () => (this.row.level ? this.row.place.slice(0, this.row.place.lastIndexOf('.')) : null);
  getSiblingIndex = () => this.getPosition().at(-1)!;
  getSiblingCount = () => this.row.siblings;
  getCategoryPath = () => [...this.row.path];
  getCategoryValue = () => (this.row.isCategory ? (this.row.value ?? null) : null);
  getColumnValue = (name: string) => (Object.hasOwn(this.row.values, name) ? this.row.values[name] : undefined);
  getColumnValues = () => ({ ...this.row.values });
  getAsString = (name: string, otherwise: string) => String(this.getColumnValue(name) ?? otherwise);
  getAsNumber(name: string, otherwise: number | null): number | null {
    const value = this.getColumnValue(name) ?? null;
    if (value === null || typeof value === 'number') return value ?? otherwise;
    const parsed = parseFloat(String(value));
    return Number.isNaN(parsed) ? otherwise : parsed;
  }
  getAsStringList(name: string, otherwise: string[] | null): string[] | null {
    const value = this.getColumnValue(name) ?? null;
    return value === null ? otherwise : listOf(value).map(String);
  }
  getTotalValues = (): Record<string, number> => Object.fromEntries(Object.entries(this.row.totals ?? {}).map(([k, v]) => [k.toLowerCase(), v]));
  getTotalValue = (name: string): number | null => this.getTotalValues()[name.toLowerCase()] ?? null;
  getDecryptionKeyId = () => this.row.keyId;
  getChildCount = () => this.row.children;
  getChildCategoryCount = () => this.row.childCategories ?? 0;
  getChildDocumentCount = () => this.row.children - this.getChildCategoryCount();
  getDescendantCount = () => this.row.descendants;
  getDescendantCategoryCount = () => this.row.descendantCategories ?? 0;
  getDescendantDocumentCount = () => this.row.descendants - this.getDescendantCategoryCount();
}

/** The tree it inherits stays empty. */
class CoreView extends VirtualView {
  /** How often rows changed; navigators look again then. */
  version = 0;
  private walk?: Promise<ViewWalk>;
  constructor(
    columns: any[],
    private sources: Source[],
    private filing: Filing[],
    private design: string,
  ) {
    super(columns);
  }
  async walkWith(options: object): Promise<ViewWalk> {
    const [first, ...others] = [...this.sources, ...this.filing].map((s) => (s.db as { tenant: RustTenant }).tenant);
    for (const t of others) if (t !== first) await t.ready();
    return (await first!.ready()).walk(this.sources[0]!.db.dbId, this.design, JSON.stringify(options));
  }
  /** In steps, so that others can ask the core meanwhile. Whoever stops it can go on with the next call. */
  override async update({ applyBatchSize, onProgress, signal }: UpdateOptions = {}): Promise<void> {
    if (signal?.aborted) return;
    this.walk ??= this.walkWith({ asIs: true }).then((walk) => {
      forgotten.register(this, walk);
      return walk;
    });
    const walk = await this.walk.catch((e) => {
      this.walk = undefined;
      throw e;
    });
    for (const s of [...this.sources, ...this.filing]) await (s.db as { app(): Promise<unknown> }).app();
    // All at once, or in steps.
    const documents = Number.isFinite(applyBatchSize) ? applyBatchSize : undefined;
    const request = JSON.stringify({ op: 'update', ...(applyBatchSize === Infinity ? {} : { milliseconds: STEP, documents }) });
    let [added, removed] = [0, 0];
    try {
      for (let isOver = false; !isOver; ) {
        const step = JSON.parse(await walk.ask(request));
        added += step.added;
        removed += step.removed;
        const { processed = 0, total = 0, source: origin = '', phase = 'view', done = true } = step;
        const isStopped = onProgress?.({ processed, total, origin, phase }) === false || signal?.aborted;
        isOver = done || isStopped;
      }
    } finally {
      if (added || removed) this.changed(added, removed);
    }
  }
  private changed(added: number, removed: number): void {
    this.version++;
    const listeners = (this as unknown as { updateListeners: Set<(s: object) => void> }).updateListeners;
    for (const f of [...listeners]) f({ addedCount: added, removedCount: removed });
  }
  override updateOrigin = (_: string) => this.update();
  override getChangeGeneration = () => this.version;
  // The core stores it.
  override isSqlBacked = () => true;
  override getSqlIndex = () => null;
  override useSqlStorage = async () => this;
  override setCacheManager = async () => {};
  override sqlSettled = async () => {};
  override hasDirtyState = () => false;
  override flushToCache = async () => 0;
}

const keyOf = (origin: string, id: string) => `${origin}:${id}`;

class Asking {
  private opened?: Promise<ViewWalk>;
  private seen = -1;
  private turn: Promise<unknown> = Promise.resolve();
  constructor(
    protected view: CoreView,
    private options: object,
  ) {}
  getView = () => this.view;
  protected async before(_: (request: object) => Promise<any>): Promise<void> {}
  /** One after the other: each starts where the last one stopped. */
  protected ask(request: object): Promise<any> {
    const next = this.turn.then(async () => {
      this.opened ??= this.view.walkWith({ ...this.options, detail: true, asIs: true }).then((walk) => {
        forgotten.register(this, walk);
        this.seen = this.view.version;
        return walk;
      });
      const walk = await this.opened;
      const say = async (r: object) => JSON.parse(await walk.ask(JSON.stringify(r)));
      if (this.seen !== this.view.version) {
        this.seen = this.view.version;
        await say({ op: 'update', asIs: true });
      }
      await this.before(say);
      return say(request);
    });
    this.turn = next.catch(() => {});
    return next;
  }
  protected one = async (request: object): Promise<any> => {
    const row = await this.ask(request);
    return row ? new CoreEntry(row) : null;
  };
  protected rows = async (request: object): Promise<any[]> => (await this.ask(request)).map((r: Row) => new CoreEntry(r));
  protected go = async (op: string, more: object = {}): Promise<boolean> => (await this.ask({ op, ...more })) !== null;
  /** Haven asks for it to go on at the same place, also when the draft has just ended: then it starts anew. */
  getCurrentEntry = () =>
    this.one({ op: 'current' }).catch((e) => {
      if (hasEnded(e)) return null;
      throw e;
    });
  gotoFirst = () => this.go('first');
  gotoLast = () => this.go('last');
  gotoNext = () => this.go('next');
  gotoPrev = () => this.go('prev');
  getPos = (place: string) => this.one({ op: 'at', place });
  gotoPos = (place: string) => this.go('goTo', { place });
}

const PAGE = 200;
class CoreNavigator extends Asking {
  private selected: Marks = { all: false, others: new Set() };
  private expanded: Marks = { all: false, others: new Set() };
  private level = 0;
  private isTold = true;
  private withParents: { origin: string; id: string }[] = [];
  protected override async before(say: (request: object) => Promise<any>): Promise<void> {
    if (this.isTold) return;
    this.isTold = true;
    const marks = ({ all, others }: Marks) => ({
      all,
      others: [...others].map((k) => ({ origin: k.slice(0, this.cut(k)), id: k.slice(this.cut(k) + 1) })),
    });
    await say({ op: 'setExpansion', marks: marks(this.expanded) });
    await say({ op: 'expandToLevel', level: this.level });
    await say({ op: 'setSelection', marks: marks(this.selected) });
    const entries = this.withParents.splice(0);
    if (!entries.length) return;
    await say({ op: 'select', entries, on: true, withCategories: true });
    const now = await say({ op: 'selection' });
    this.selected = { all: now.all, others: new Set(now.others.map((e: any) => keyOf(e.origin, e.id))) };
  }
  /** Where the id starts: origins may have colons, ids of documents have none. */
  private cut = (key: string) => key.lastIndexOf(':');
  private mark(what: 'selected' | 'expanded', key: string, on: boolean): this {
    this.isTold = false;
    if (this[what].all === on) this[what].others.delete(key);
    else this[what].others.add(key);
    return this;
  }
  private markAll(what: 'selected' | 'expanded', all: boolean): this {
    this.isTold = false;
    this[what] = { all, others: new Set() };
    return this;
  }
  gotoNextSibling = () => this.go('nextSibling');
  gotoPrevSibling = () => this.go('prevSibling');
  gotoParent = () => this.go('parent');
  gotoFirstChild = () => this.go('firstChild');
  gotoLastChild = () => this.go('lastChild');
  gotoNextSelected = () => this.go('nextSelected');
  gotoPrevSelected = () => this.go('prevSelected');
  gotoPosArray = (at: number[]) => this.gotoPos(at.join('.'));
  getPosArray = (at: number[]) => this.getPos(at.join('.'));
  findCategoryEntryByParts = (path: unknown[]) => this.one({ op: 'findCategory', path: typed(path) });
  findCategoryEntry = (path: string) => this.findCategoryEntryByParts(path.split('\\'));
  readEntries = async (o: { count: number; backwards?: boolean; selectedOnly?: boolean; includeCurrent?: boolean }): Promise<any[]> => {
    const { count, backwards = false, selectedOnly = false } = o;
    const all: any[] = [];
    let withCurrent = o.includeCurrent ?? false;
    while (all.length < count) {
      const wanted = Math.min(count - all.length, 1000);
      const some = await this.rows({ op: 'read', count: wanted, backwards, selectedOnly, withCurrent });
      all.push(...some);
      if (some.length < wanted) break;
      withCurrent = false;
    }
    return all;
  };
  private async *entries(backwards: boolean, selectedOnly: boolean): AsyncGenerator<any> {
    if (!(await (backwards ? this.gotoLast() : this.gotoFirst()))) return;
    for (let includeCurrent = true; ; includeCurrent = false) {
      const some = await this.readEntries({ count: PAGE, backwards, selectedOnly, includeCurrent });
      yield* some;
      if (some.length < PAGE) return;
    }
  }
  entriesForward = (only?: string) => this.entries(false, only === 'yes');
  entriesBackward = (only?: string) => this.entries(true, only === 'yes');

  private of = (e: any) => (e ? { origin: e.origin, path: typed(e.getCategoryPath()) } : null);
  private below = async (request: object, descending: boolean): Promise<any[]> => {
    const all = await this.rows(request);
    return descending ? all.reverse() : all;
  };
  childEntries = (e: any, descending = false) => this.below({ op: 'children', of: this.of(e) }, descending);
  childDocuments = async (e: any, descending = false) => (await this.childEntries(e, descending)).filter((c) => c.isDocument());
  childCategories = async (e: any, descending = false) => (await this.childEntries(e, descending)).filter((c) => c.isCategory());
  private between = async (e: any, categories: boolean, from: unknown, to: unknown, descending: boolean): Promise<any[]> => {
    // Nothing is after everything here, so it is an open end but no open beginning.
    if ((from ?? null) === null) return [];
    return this.below({ op: 'childrenBetween', of: this.of(e), categories, from: typed(from), to: typed(to ?? null) }, descending);
  };
  private byKey = (e: any, categories: boolean, text: string, isExact: boolean, descending: boolean) =>
    isExact ? this.between(e, categories, text, text, descending) : this.below({ op: 'childrenStarting', of: this.of(e), categories, text }, descending);
  childDocumentsBetween = (e: any, from: unknown, to: unknown, descending = false) => this.between(e, false, from, to, descending);
  childCategoriesBetween = (e: any, from: unknown, to: unknown, descending = false) => this.between(e, true, from, to, descending);
  childDocumentsByKey = (e: any, key: string, isExact: boolean, descending = false) => this.byKey(e, false, key, isExact, descending);
  childCategoriesByKey = (e: any, key: string, isExact: boolean, descending = false) => this.byKey(e, true, key, isExact, descending);
  getSortedDocIds = async (origin: string, ids: Set<string>) =>
    (await this.getSortedDocIdsScoped(new Set([...ids].map((docId) => ({ origin, docId }))))).map((e) => e.docId);
  getSortedDocIdsScoped = async (all: Set<{ origin: string; docId: string }>): Promise<{ origin: string; docId: string }[]> => {
    const documents = [...all].map((e) => ({ origin: e.origin, id: e.docId }));
    return (await this.ask({ op: 'sorted', documents })).map((e: any) => ({ origin: e.origin, docId: e.id }));
  };

  select(origin: string, id: string, withParents = false): this {
    if (withParents) this.withParents.push({ origin, id });
    return this.mark('selected', keyOf(origin, id), true);
  }
  deselect = (origin: string, id: string) => this.mark('selected', keyOf(origin, id), false);
  selectAllEntries = () => this.markAll('selected', true);
  deselectAllEntries = () => this.markAll('selected', false);
  isSelected = (origin: string, id: string) => this.selected.all !== this.selected.others.has(keyOf(origin, id));
  isSelectAllByDefault = () => this.selected.all;
  isDeselectAllByDefault = () => !this.selected.all;
  getSelectedOrDeselectedEntries = () => new Set(this.selected.others);
  setSelectedOrDeselectedEntries(others: Set<string>): this {
    this.isTold = false;
    this.selected.others = new Set(others);
    return this;
  }
  expand = (origin: string, id: string) => this.mark('expanded', keyOf(origin, id), true);
  collapse = (origin: string, id: string) => this.mark('expanded', keyOf(origin, id), false);
  expandAll = () => this.markAll('expanded', true);
  collapseAll = () => this.markAll('expanded', false);
  expandToLevel(level: number): this {
    this.isTold = false;
    this.level = level;
    return this;
  }
  isExpanded = (e: any) => (this.level > 0 && e.getLevel() <= this.level) || this.isExpandedByDocId(e.origin, e.docId);
  isExpandedByDocId = (origin: string, id: string) => this.expanded.all !== this.expanded.others.has(keyOf(origin, id));
  isExpandAllByDefault = () => this.expanded.all;
  isCollapseAllByDefault = () => !this.expanded.all;
  getExpandLevel = () => this.level;
  getExpandedOrCollapsedEntries = () => new Set(this.expanded.others);
  setExpandedOrCollapsedEntries(others: Set<string>): this {
    this.isTold = false;
    this.expanded.others = new Set(others);
    return this;
  }
}

/** The documents of several categories as one list. */
class CoreMerged extends Asking {
  getRootEntries = () => this.rows({ op: 'roots' });
  getDocumentCountUpperBound = (): Promise<number> => this.ask({ op: 'count', atMost: true });
  countDocuments = (): Promise<number> => this.ask({ op: 'count' });
  private async *entries(backwards: boolean): AsyncGenerator<any> {
    for (let after: string | null = null; ; ) {
      const page: { rows: Row[]; next: string | null } = await this.ask({ op: 'page', backwards, after, count: PAGE });
      yield* page.rows.map((r) => new CoreEntry(r));
      if (!(after = page.next)) return;
    }
  }
  entriesForward = () => this.entries(false);
  entriesBackward = () => this.entries(true);
}

class CoreNavigatorBuilder extends VirtualViewNavigatorBuilder {
  private asked: Record<string, unknown> = {};
  constructor(private core: CoreView) {
    super(core);
  }
  override categoriesOnly(): this {
    this.asked.only = 'categories';
    return this;
  }
  override documentsOnly(): this {
    this.asked.only = 'documents';
    return this;
  }
  /** There are none. */
  override hideEmptyCategories(): this {
    return this;
  }
  override withAccessCheck(): this {
    throw new Error('a view of the core cannot ask a function about its entries');
  }
  override withAccessCallback(): this {
    return this.withAccessCheck();
  }
  override fromCategory(path: string): this {
    [this.asked.category, this.asked.nearest] = [path, true];
    return this;
  }
  override fromEntry(e: any): this {
    this.asked.category = typed(e.getCategoryPath());
    return this;
  }
  override buildNavigator(): any {
    return new CoreNavigator(this.core, this.asked);
  }
}

class CoreBuilder extends VirtualViewBuilder {
  private asked: Source[] = [];
  private filing: Filing[] = [];
  private isOther = false;
  override withDB(origin: string, db: any, filter?: any, options?: any): this {
    this.asked.push({ origin, db, filter, options });
    return super.withDB(origin, db, filter, options);
  }
  // The core does not know these.
  override withDataProvider(p: any): this {
    this.isOther = true;
    return super.withDataProvider(p);
  }
  override withMindooDB(o: any): this {
    this.isOther = true;
    return super.withMindooDB(o);
  }
  override withFilingStore(name: string, source: any): this {
    const { db, store, decryptionKeyId } = source.getIndex
      ? { db: source.getDatabase(), store: source.getName(), decryptionKeyId: source.getDecryptionKeyId() }
      : source;
    this.filing.push({ name, store, db, decryptionKeyId });
    return super.withFilingStore(name, source);
  }
  override async build(): Promise<any> {
    return (await this.inCore()) ?? super.build();
  }
  private async inCore(): Promise<CoreView | undefined> {
    const own = this as unknown as { columns: any[]; categorizationStyle: any; filingJoin: any };
    const { asked, filing } = this;
    if (this.isOther || !asked.length || own.columns.some((c) => c.valueFunction && !c.expression)) return;
    if (filing.some((f) => !(f.db instanceof RustDB))) return;
    if (asked.some((s) => !(s.db instanceof RustDB) || typeof s.filter === 'function' || s.options?.includeAllDocumentFields)) return;
    const [here, tenants] = [(asked[0]!.db as any).tenant, new Map<string, unknown>()];
    for (const s of [...asked, ...filing]) {
      const t = (s.db as any).tenant;
      // The core finds others by the id. Two people in one tenant would be the same to it.
      if ((tenants.get(t.ts.getId()) ?? t) !== t) return;
      tenants.set(t.ts.getId(), t);
    }
    const elsewhere = (db: any) => (db.tenant === here ? undefined : db.tenant.ts.getId());
    const design = {
      columns: own.columns.map((c) => ({
        name: c.name,
        title: c.title,
        isCategory: c.isCategory,
        isHidden: c.isHidden,
        sorting: c.sorting,
        totalMode: c.totalMode,
        expression: c.expression,
      })),
      categorizationStyle: own.categorizationStyle,
      sources: asked.map((s) => ({
        db: s.db.dbId,
        tenant: elsewhere(s.db),
        origin: s.origin,
        filter: s.filter,
        idPrefix: s.options?.idPrefix,
      })),
      filing: filing.map(({ db, ...f }) => ({ ...f, db: db.dbId, tenant: elsewhere(db) })),
    };
    const view = new CoreView(own.columns, asked, filing, JSON.stringify(design));
    view.setCategorizationStyle(own.categorizationStyle);
    // So that it notices changes there, too.
    view.setFilingJoin(own.filingJoin);
    for (const s of asked) view.setDataSourceInfo(s.origin, { source: 'summary', fallbackReasons: [] });
    try {
      (await view.walkWith({})).uniffiDestroy();
    } catch (e) {
      console.warn('[core] this view stays with the usual variant:', String(e));
      return;
    }
    return view;
  }
}

export class VirtualViewFactory extends Original {
  static override createView(): VirtualViewBuilder {
    return new CoreBuilder();
  }
  static override createNavigator(view: VirtualView): VirtualViewNavigatorBuilder {
    return view instanceof CoreView ? new CoreNavigatorBuilder(view) : Original.createNavigator(view);
  }
  static override createMergedViewNavigator(view: VirtualView, paths: unknown[][], o?: any): any {
    if (!(view instanceof CoreView)) return Original.createMergedViewNavigator(view, paths, o);
    if (o?.accessCheck) throw new Error('a view of the core cannot ask a function about its entries');
    return new CoreMerged(view, { merge: typed(paths) });
  }
}
