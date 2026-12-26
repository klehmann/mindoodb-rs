import type * as core from '#core';
import type { EntryId, ViewRow, ViewRows } from './database.ts';

/** What is open or selected: all rows, or none, but for these exceptions. */
export interface RowMarks {
  all: boolean;
  others: EntryId[];
}
/** How many documents are different after an update. */
export interface ViewUpdate {
  added: number;
  removed: number;
}
type Key = string | number | boolean | null;
/** The value `key`, one from `from` to `to`, where an end can be left out, or a text that starts so. */
export type RowKeys = { key: Key } | { from?: Key; to?: Key } | { startsWith: string };

export const rowOf = ({ origin, id, totals, ...r }: any): ViewRow => ({ ...r, id, origin, entry: { origin, id }, totals: totals ?? {} });
const below = (row?: ViewRow) => row && { origin: row.origin, path: row.path };

class Walk {
  /** @internal */
  constructor(core: core.ViewWalkLike) {
    this.core = core;
  }
  private core: core.ViewWalkLike;
  protected async ask(op: string, what: object = {}): Promise<any> {
    return JSON.parse(await this.core.ask(JSON.stringify({ op, ...what })));
  }
  protected async row(op: string, what?: object): Promise<ViewRow | undefined> {
    const row = await this.ask(op, what);
    return row ? rowOf(row) : undefined;
  }
  protected async many(op: string, what?: object): Promise<ViewRow[]> {
    return (await this.ask(op, what)).map(rowOf);
  }

  /**
   * Brings the rows up to date. Until then everything stays as it was, unless somebody else looks at the same
   * view. It stays at its row, also if others came before it.
   */
  update(): Promise<ViewUpdate> {
    return this.ask('update');
  }
  /** When nobody needs it any more. */
  close(): void {
    (this.core as core.ViewWalk).uniffiDestroy();
  }

  /** The row it is at. Undefined at the beginning, before the first step. */
  current(): Promise<ViewRow | undefined> {
    return this.row('current');
  }
  first(): Promise<ViewRow | undefined> {
    return this.row('first');
  }
  last(): Promise<ViewRow | undefined> {
    return this.row('last');
  }
  next(): Promise<ViewRow | undefined> {
    return this.row('next');
  }
  previous(): Promise<ViewRow | undefined> {
    return this.row('prev');
  }
  /** To the `place` of a row such as `2.1.4`, also below closed categories. */
  goTo(place: string): Promise<ViewRow | undefined> {
    return this.row('goTo', { place });
  }
  /** The row there, without going to it. */
  rowAt(place: string): Promise<ViewRow | undefined> {
    return this.row('at', { place });
  }
}

/**
 * Goes through a view step by step, up and down, and remembers where it is, which categories are open and
 * what is selected. Make one with `navigate` of a database.
 *
 * Steps go to rows that are open, as somebody sees them on the screen. They return the row it is at then, or
 * undefined if there is none: in that case it stays where it was.
 */
export class ViewNavigator extends Walk {
  // ---- steps

  /** On the same level, also if the category is open. */
  nextSibling(): Promise<ViewRow | undefined> {
    return this.row('nextSibling');
  }
  previousSibling(): Promise<ViewRow | undefined> {
    return this.row('prevSibling');
  }
  parent(): Promise<ViewRow | undefined> {
    return this.row('parent');
  }
  /** Also if the category is closed. */
  firstChild(): Promise<ViewRow | undefined> {
    return this.row('firstChild');
  }
  lastChild(): Promise<ViewRow | undefined> {
    return this.row('lastChild');
  }
  nextSelected(): Promise<ViewRow | undefined> {
    return this.row('nextSelected');
  }
  previousSelected(): Promise<ViewRow | undefined> {
    return this.row('prevSelected');
  }

  // ---- rows, without going there

  /** By the values on the way to it, such as `['Spain', 'Madrid']`, or `[2026, 1]`. */
  category(path: unknown[]): Promise<ViewRow | undefined> {
    return this.row('findCategory', { path });
  }
  /** What all rows together are: its `totals` and `descendants` are those of the view. */
  async root(): Promise<ViewRow> {
    return rowOf(await this.ask('root'));
  }
  /**
   * What is directly below a category, or at the top, whether it is open or not. All at once: for very many use
   * {@link read}.
   */
  children(of?: ViewRow): Promise<ViewRow[]> {
    return this.many('children', { of: below(of) });
  }
  /** Those of the categories directly below `of`, or at the top, that have these values. */
  categories(keys: RowKeys, of?: ViewRow): Promise<ViewRow[]> {
    return this.with(keys, true, of);
  }
  /** The same for documents, by the first sorted column. */
  documents(keys: RowKeys, of?: ViewRow): Promise<ViewRow[]> {
    return this.with(keys, false, of);
  }
  private with(keys: RowKeys, categories: boolean, of?: ViewRow): Promise<ViewRow[]> {
    const where = { of: below(of), categories };
    if ('startsWith' in keys) return this.many('childrenStarting', { ...where, text: keys.startsWith });
    const { from, to } = 'key' in keys ? { from: keys.key, to: keys.key } : keys;
    return this.many('childrenBetween', { ...where, from, to });
  }
  /** Everywhere a document is in the view. */
  rowsOf(document: EntryId): Promise<ViewRow[]> {
    return this.many('places', { document });
  }

  // ---- many rows

  /** Goes on by so many rows, 1,000 at most, and returns them. Fewer: that was the end. */
  read(count: number, options: { backwards?: boolean; selectedOnly?: boolean; withCurrent?: boolean } = {}): Promise<ViewRow[]> {
    return this.many('read', { ...options, count });
  }
  /** All open rows from the first one down, or from the last one up. It moves along, a page ahead. */
  async *rows({ backwards = false, selectedOnly = false } = {}): AsyncGenerator<ViewRow> {
    if (!(await (backwards ? this.last() : this.first()))) return;
    for (let withCurrent = true, more = true; more; withCurrent = false) {
      const page = await this.read(200, { backwards, selectedOnly, withCurrent });
      yield* page;
      more = page.length === 200;
    }
  }

  // ---- ids

  /** These documents in the order of the view, each once. Those that are not in it are left out. */
  sorted(documents: EntryId[]): Promise<EntryId[]> {
    return this.ask('sorted', { documents });
  }
  /** Of all documents that the view has from there. */
  documentIds(origin: string): Promise<string[]> {
    return this.ask('docIds', { origin });
  }
  origins(): Promise<string[]> {
    return this.ask('origins');
  }

  // ---- open categories

  async expand(...entries: EntryId[]): Promise<void> {
    await this.ask('expand', { entries, on: true });
  }
  async collapse(...entries: EntryId[]): Promise<void> {
    await this.ask('expand', { entries, on: false });
  }
  async expandAll(): Promise<void> {
    await this.ask('expandAll', { on: true });
  }
  async collapseAll(): Promise<void> {
    await this.ask('expandAll', { on: false });
  }
  /** So many levels are open, whatever else is closed. 0 is none. */
  async expandLevels(level: number): Promise<void> {
    await this.ask('expandToLevel', { level });
  }
  expansion(): Promise<RowMarks> {
    return this.ask('expansion');
  }
  async setExpansion(marks: RowMarks): Promise<void> {
    await this.ask('setExpansion', { marks });
  }

  // ---- selected rows

  /** `withCategories` also selects those the documents are in. */
  async select(entries: EntryId[], { withCategories = false } = {}): Promise<void> {
    await this.ask('select', { entries, on: true, withCategories });
  }
  async deselect(entries: EntryId[]): Promise<void> {
    await this.ask('select', { entries, on: false });
  }
  async selectAll(): Promise<void> {
    await this.ask('selectAll', { on: true });
  }
  async deselectAll(): Promise<void> {
    await this.ask('selectAll', { on: false });
  }
  selection(): Promise<RowMarks> {
    return this.ask('selection');
  }
  async setSelection(marks: RowMarks): Promise<void> {
    await this.ask('setSelection', { marks });
  }
}

/**
 * The documents of several categories of a view as one sorted list. A document that is in more than one comes
 * once. Make one with `merge` of a database.
 */
export class MergedList extends Walk {
  /** To the `cursor` of a row, or the next one if that is gone. */
  goToCursor(cursor: string): Promise<ViewRow | undefined> {
    return this.row('goToCursor', { cursor });
  }
  /** A page, wherever the list is. `after` is `next` of the one before. */
  async page({ after = null, count = 50, backwards = false }: { after?: string | null; count?: number; backwards?: boolean } = {}): Promise<ViewRows> {
    const { rows, next } = await this.ask('page', { after, count, backwards });
    return { rows: rows.map(rowOf), next };
  }
  /** The categories that are there. */
  categories(): Promise<ViewRow[]> {
    return this.many('roots');
  }
  /** Has to go through the list. `atMost` is quick, but counts documents that are in several categories several times. */
  count({ atMost = false } = {}): Promise<number> {
    return this.ask('count', { atMost });
  }
}
