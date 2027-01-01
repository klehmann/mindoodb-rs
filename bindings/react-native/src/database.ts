import * as core from '#core';
import { manage, type AccessOperation } from './administration.ts';
import { follow, type Stop } from './follow.ts';
import {
  agentOf, agentRuns, encodeHistoryQuery, encodeRange, encodeRuns, encodeSetup, entriesOf, groupOf, historyRows, markOf, setupOf, trendPoints,
} from './history.ts';
import type {
  Agent, AgentRuns, AgentRunsQuery, ChangesBy, ChangeStat, Entries, HistoryCoverage, HistoryQuery, HistoryRange, HistoryRows, HistorySetup,
  Transition, TrendPoint, TrendQuery, ValueDuration,
} from './history.ts';
import { LiveChannel } from './live.ts';
import { MergedList, rowOf, ViewNavigator } from './navigator.ts';
import { encodeQuery, type Query } from './query.ts';
import { Edits, encodeValues, type EditableText, type Fields, type Place } from './values.ts';

/** A document in the result of a query. */
export interface Doc<T = Fields> {
  id: string;
  fields: T;
  /** For a query with `near`: 1 has the same direction, 0 has nothing to do with it. */
  nearness?: number;
  /** For a query with `geo.around`: meters to the point. */
  distance?: number;
  /** The documents of `include`, by the names there: one, null or a list, each with `docId` and `fields`. */
  includes?: Record<string, any>;
  /** The numbers of `related`, by the names there. */
  related?: Record<string, any>;
}
export interface Hit {
  id: string;
  score: number;
}
/** Documents that changed; see {@link Database.changedDocuments}. */
export interface ChangedDocuments<T = Fields> {
  /** Without `fields` it was deleted, or its key is not here. */
  docs: { id: string; deleted: boolean; date: Date; fields?: T }[];
  /** For `since` in the next call. */
  next: string;
  /** There are more right now. */
  more: boolean;
}
/** What {@link Database.changeAll} did, by id. */
export interface BulkChange {
  changed: string[];
  /** Missing, deleted, or encrypted with a key that is not here. */
  skipped: string[];
}
/** A file of a document. */
export interface Attachment {
  id: string;
  fileName: string;
  mimeType: string;
  size: number;
}
/** A file whose words only the app can read; see {@link Database.readFiles}. */
export interface UnreadFile extends Attachment {
  docId: string;
}
/** Somebody who can read a document that not everybody can read. */
export interface Reader {
  /** The name of a person, such as `cn=Anna Smith/o=Acme`, or the key of a device. */
  id: string;
  label: string | null;
  isDevice: boolean;
  /** Whether they can read what was written before they came, see `addReadersWithoutHistory`. */
  seesHistory: boolean;
}
/** Two people set the same field without knowing of each other. */
export interface Conflict {
  /** Such as `rows[0].name` */
  field: string;
  date: Date;
  /** The one that the document shows comes first. */
  values: unknown[];
}
/** A change of a document. */
export interface Change {
  id: string;
  kind: string;
  date: Date;
  /** Empty if the device is not known here. */
  by: string;
  deleted: boolean;
  /** Who wrote it for them, see {@link Database.asAgent}. */
  agent?: Agent;
}
/** `next` is where the next page starts. */
export interface History {
  changes: Change[];
  next: number | null;
}
export interface EntryId {
  origin: string;
  id: string;
}
/** Which rows of a view. */
export interface ViewPage {
  /** The {@link ViewRow.entry} of the categories somebody opened, or with `allOpen` those they closed. */
  toggled?: EntryId[];
  allOpen?: boolean;
  /** Also open are the categories of so many levels. */
  openLevels?: number;
  /** Only what is below this category, such as `Spain\\Madrid`. No rows if there is none. */
  category?: string;
  /**
   * Of what is directly below `category`, or at the top, only those with this value: that of a category,
   * or of a document in the first sorted column. Texts compare without case and accents, dates are texts
   * such as `2026-01-31T00:00:00.000Z`.
   */
  key?: string | number | boolean;
  /** The same with all values from `from` to `to`. */
  from?: string | number | boolean;
  to?: string | number | boolean;
  /** The same with all that start so. */
  startsWith?: string;
  /** Only these documents and the categories they are in, whose totals stay those of all. */
  ids?: string[];
  /** `next` of the page before. */
  after?: string | null;
  count?: number;
  /** What the view shows already, without reading what changed since: while {@link Database.fillView} fills it. */
  asIs?: boolean;
}
/** How far a view is. */
export interface ViewProgress {
  /** Reading the fields of new and changed documents, reading their words for a search, or making the rows. */
  phase: 'summary' | 'fulltext' | 'view';
  /** Which source of the view, or while documents are read, their database. */
  source: string;
  /** Documents of this phase, over all calls until the view is complete. */
  processed: number;
  total: number;
  /** The view is complete. */
  done: boolean;
}
export interface ViewRow {
  /** For {@link ViewPage.toggled}. */
  entry: EntryId;
  /** The database of a document, unless the design has another name for it. */
  origin: string;
  /** Of the document, or of the category. */
  id: string;
  isCategory: boolean;
  isOpen: boolean;
  level: number;
  /** Such as `2.1.4` */
  place: string;
  /** Of a category. */
  value: unknown;
  values: Fields;
  totals: Record<string, number>;
  children: number;
  descendants: number;
  /** How many rows are on its level, with itself. */
  siblings: number;
  /** The values of the categories around it, and its own. */
  path: unknown[];
  /** From a {@link ViewNavigator}. */
  isSelected?: boolean;
  /** From a {@link MergedList}, for its `goToCursor`. */
  cursor?: string;
}
export interface ViewRows {
  rows: ViewRow[];
  next: string | null;
}
export interface FileName {
  fileName: string;
  mimeType: string;
}
export type Pieces = Iterable<Uint8Array> | AsyncIterable<Uint8Array>;

const buffer = (b: Uint8Array): ArrayBuffer =>
  (b.byteLength === b.buffer.byteLength ? b.buffer : b.slice().buffer) as ArrayBuffer;
const bytes = (b: ArrayBuffer): Uint8Array => new Uint8Array(b);

/** A file that is open. It stays as it is now, whatever happens to its document. */
export class ReadableFile {
  /** @internal */
  constructor(core: core.FileReaderLike) {
    this.core = core;
    this.size = core.size();
  }
  private core: core.FileReaderLike;
  readonly size: number;

  /** At most `count` bytes from `start` on: fewer at the end of the file, none behind it. */
  async read(start: number, count: number): Promise<Uint8Array> {
    return bytes(await this.core.read(start, count));
  }
  /** The rest of the file, read as fast as somebody takes the pieces. */
  async *pieces(start = 0): AsyncGenerator<Uint8Array> {
    for (let at = start; at < this.size; ) {
      const piece = await this.read(at, 256 * 1024);
      at += piece.length;
      yield piece;
    }
  }
  close(): void {
    (this.core as core.FileReader).uniffiDestroy();
  }
}

/** One database of a tenant. `T` is what its documents look like, if they are all alike. */
export class Database<T extends object = Fields> {
  /** @internal */
  constructor(core: core.MindooLike, name: string) {
    this.core = core;
    this.name = name;
  }
  private core: core.MindooLike;
  readonly name: string;

  // ---- documents

  /**
   * Returns the id of the new document. With `readers` only they and the person at this device can read it, not even
   * the administrator. They are people of the tenant, by their names. Or with a `key`, all who have that one: see
   * `Tenant.keys`. With `idPrefix` the id starts with it and `_`: small letters and digits, a letter first, at most ten.
   * For databases with several kinds of documents, see `idPrefix` of {@link Query}.
   *
   * Or with `readersOf` the readers of that document can read it, now and later: who comes there can read this one,
   * too, and who is taken from there cannot read what comes. So the members of a chat are the readers of one document,
   * and every message is a document with them. Only for those who can read `readersOf` themselves.
   */
  create(
    fields: { [F in keyof T]: unknown },
    { readers, key, readersOf, idPrefix }: { readers?: string[]; key?: string; readersOf?: string; idPrefix?: string } = {},
  ): Promise<string> {
    if (readers || key !== undefined || readersOf !== undefined || idPrefix !== undefined)
      return this.ask('create', { fields: JSON.parse(encodeValues(fields)), readers, key, readersOf, idPrefix });
    return this.core.createDoc(this.name, encodeValues(fields));
  }
  /** Undefined if there is no such document. */
  async document(id: string): Promise<T | undefined> {
    return parsed(await this.core.doc(this.name, id));
  }
  /** Sets these fields and leaves the others alone. `null` takes one away. */
  update(id: string, fields: { [F in keyof T]?: unknown }): Promise<void> {
    return this.core.updateDoc(this.name, id, encodeValues(fields));
  }
  /**
   * Several changes as one, all or nothing:
   *
   * ```ts
   * await films.edit(id, (film) => film.set('title', 'The Sea').add('likes').append('tags', 'blue'));
   * ```
   * `since` is the text that was on the screen: what others wrote in the meantime stays.
   */
  async edit(id: string, change: (edits: Edits) => void, since?: EditableText): Promise<void> {
    const edits = new Edits();
    change(edits);
    await this.core.editDoc(this.name, id, encodeValues(edits.steps), since?.version);
  }
  /** A text to be edited. Undefined if there is no such document. */
  async text(id: string, field: Place): Promise<EditableText | undefined> {
    return parsed(await this.core.text(this.name, id, JSON.stringify(field)));
  }
  /** `applyDocumentUpdate` of mindoodb for Node.js and browsers. {@link edit} is easier. */
  change(id: string, update: object): Promise<void> {
    return this.core.changeDoc(this.name, id, JSON.stringify(update));
  }
  /**
   * The same for many documents, by id, much faster than one by one. They are written in parts, in this order; of a part
   * where one fails nothing is written.
   */
  async changeAll(updates: { id: string; update: object }[]): Promise<BulkChange> {
    return JSON.parse(await this.core.changeDocs(this.name, JSON.stringify(updates)));
  }
  delete(id: string): Promise<void> {
    return this.core.deleteDoc(this.name, id);
  }
  undelete(id: string): Promise<void> {
    return this.core.undeleteDoc(this.name, id);
  }
  /** The same for many documents, written like in {@link changeAll}. Skipped are also those that are not deleted. */
  async undeleteAll(ids: string[]): Promise<BulkChange> {
    return JSON.parse(await this.core.undeleteDocs(this.name, JSON.stringify(ids)));
  }
  /**
   * Whether the person at this device may do it, without doing it: for a button that is missing otherwise. `create`
   * with the fields, others with the id of the document, `change` also with the fields that change. Without them it is
   * about any document, and rules with conditions are left out.
   */
  can(what: AccessOperation, { id, fields }: { id?: string; fields?: { [F in keyof T]?: unknown } } = {}): Promise<boolean> {
    return manage(this.core, { do: 'can', operation: what, database: this.name, id, fields: fields && JSON.parse(encodeValues(fields)) });
  }

  private async ask(what: string, more: object): Promise<any> {
    return JSON.parse(await this.core.documents(this.name, JSON.stringify({ do: what, ...more })));
  }

  // ---- who may read

  /** Undefined if everybody can read it who can read the database. */
  async readers(id: string): Promise<Reader[] | undefined> {
    return (await this.ask('readers', { id })) ?? undefined;
  }
  /** The document that it has its readers from, see `create`. Undefined if it has none. */
  async readersOf(id: string): Promise<string | undefined> {
    return (await this.ask('readersOf', { id })) ?? undefined;
  }
  /** They can read all of it from now on, with its history and files. Only for documents that have readers. */
  async addReaders(id: string, ...readers: string[]): Promise<void> {
    await this.ask('addReaders', { id, readers });
  }
  /**
   * They can read what is written from now on. For a document that others have their readers from, such as that of a
   * chat: they cannot open the older messages. Of `id` itself they can read everything, as it is a part of how
   * documents are kept, so this does not hide what a single document said before. `revealHistory` shows them the rest.
   */
  async addReadersWithoutHistory(id: string, ...readers: string[]): Promise<void> {
    await this.ask('addReaders', { id, readers, withoutHistory: true });
  }
  /**
   * For those who came with `addReadersWithoutHistory`: they can read what was written before, too. That cannot be
   * taken back.
   */
  async revealHistory(id: string, ...readers: string[]): Promise<void> {
    await this.ask('revealHistory', { id, readers });
  }
  /** What is written from now on has a new key, for the same readers. `removeReaders` does that by itself. */
  async renewReadersKey(id: string): Promise<void> {
    await this.ask('renewReadersKey', { id });
  }
  /**
   * After several people changed the readers at the same time, offline for example: makes sure that exactly those on
   * the list can read what comes. Returns whether there was something to do. Any reader can call it, as often as they
   * like.
   */
  repairReaders(id: string): Promise<boolean> {
    return this.ask('repairReaders', { id });
  }
  /** They keep what they have, but cannot read what is written from now on. */
  async removeReaders(id: string, ...readers: string[]): Promise<void> {
    await this.ask('removeReaders', { id, readers });
  }

  // ---- copies

  /**
   * Copies a document into this or another database, also one of another tenant that is open. Returns the id of the
   * copy. `keepId`: if it is there already, both are merged. `history`: with all changes, and not only as it is now.
   * `readers`: as in {@link create}.
   */
  copy(id: string, to: Database<any>, options: { keepId?: boolean; history?: boolean; readers?: string[] } = {}): Promise<string> {
    const { keepId = false, history = false, readers } = options;
    return this.ask('copy', { id, to: to.name, tenant: to.core.tenantId(), sameId: keepId, history, readers });
  }
  /** Documents with their history and files, for a file of your own. It is not encrypted: whoever has it can read them. */
  async exportDocuments(ids: string[]): Promise<Uint8Array> {
    return bytes(await this.core.exportDocs(this.name, ids));
  }
  /** Takes in what {@link exportDocuments} returned and returns the ids. What is there already is merged with it. */
  importDocuments(archive: Uint8Array): Promise<string[]> {
    return this.core.importDocs(this.name, buffer(archive));
  }

  // ---- earlier, and at the same time

  /**
   * The database as it was, only for reading. Dates are what the devices said when they wrote; with `confirmed` only
   * what a server had received by then counts.
   */
  asOf(date: Date, { confirmed = false } = {}): Database<T> {
    return new Database(this.core, `past${confirmed ? '.trusted' : ''}:${date.getTime()}/${this.name}`);
  }
  /** Fields that nobody has decided about yet. Setting such a field decides. Texts and counters merge and have none. */
  async conflicts(id: string): Promise<Conflict[]> {
    const all: any[] = await this.ask('conflicts', { id });
    return all.map(({ field, at, values }) => ({ field, date: new Date(at), values }));
  }

  // ---- words in files

  /**
   * Asks the app for the words in files it has not read yet, such as PDFs, so that {@link search} finds them. For
   * databases with `enableSearch([], { files: true })`, before searching or after a sync. `text` returns undefined if
   * there is nothing to read. If it fails, the file comes again the next time; returns how many those are.
   */
  async readFiles(text: (file: UnreadFile) => Promise<string | undefined>): Promise<number> {
    for (let after = '', left = 0; ; ) {
      const files: any[] = await this.ask('unreadFiles', { after, limit: 50 });
      if (!files.length) return left;
      for (const { attachmentId: id, ...file } of files) {
        after = id;
        try {
          await this.ask('takeFileText', { file: id, text: await text({ ...file, id }) });
        } catch {
          left++;
        }
      }
    }
  }

  // ---- queries

  /**
   * ```ts
   * await db.query({ filter: gt(field('likes'), 10), sortBy: [{ field: 'title' }], limit: 20 });
   * ```
   */
  async query(query: Query = {}): Promise<Doc<T>[]> {
    const { rows } = JSON.parse(await this.core.query(this.name, encodeQuery(query)));
    return rows.map(({ docId, fields, nearness, distance, includes, related }: any) => ({
      id: docId,
      fields,
      ...(nearness === undefined ? {} : { nearness }),
      ...(distance === undefined ? {} : { distance }),
      ...(includes === undefined ? {} : { includes }),
      ...(related === undefined ? {} : { related }),
    }));
  }
  /**
   * The result now and after every change, until somebody calls what this returns. In a component
   * `useQuery` is easier.
   */
  observe(query: Query, show: (rows: Doc<T>[]) => void, failed?: (e: unknown) => void): Stop {
    return follow(
      () => this.core.queryChanges(this.name, encodeQuery(query)),
      async (stopped) => {
        const rows = await this.query(query);
        if (!stopped()) show(rows);
      },
      { now: true, failed },
    );
  }
  /** Something changed, here or by a sync. */
  onChange(changed: () => void, failed?: (e: unknown) => void): Stop {
    return follow(() => this.core.changes(this.name), changed, { failed });
  }
  /**
   * Messages to whoever uses this database right now, such as "is typing" or who looks at what. The server passes them on
   * encrypted, and nobody keeps them: what has to last belongs in a document. With `key`, one of `Tenant.keys`, only
   * those get them who listen with the same one. With `readersOf` only the readers of this document, see {@link create}.
   *
   * ```ts
   * const live = team.database('chat').live();
   * const stop = live.onMessage(({ from, kind, data }) => console.log(from, kind, data));
   * await live.send('typing', { room: 'lobby' });
   * ```
   */
  live({ key, readersOf }: { key?: string; readersOf?: string } = {}): LiveChannel {
    return new LiveChannel(this.core, this.name, readersOf === undefined ? key : `$sealed:${readersOf}`);
  }
  /**
   * The documents that changed since the last time, each once and as it is now, to keep something else up
   * to date, such as a search index of the system or a server of your own. Keep `next` for the next time;
   * it is only good for the database on this device. Without `since` all documents come.
   */
  async changedDocuments({ since, limit = 200 }: { since?: string; limit?: number } = {}): Promise<ChangedDocuments<T>> {
    const { docs, next, more } = JSON.parse(await this.core.changesSince(this.name, since, limit));
    return { docs: docs.map(({ docId, at, ...d }: any) => ({ ...d, id: docId, date: new Date(at) })), next, more };
  }
  /** Totals by groups. `total` is how many documents there are in all of them. */
  async aggregate(query: object): Promise<{ groups: { key: unknown[]; count: number; totals: Record<string, number> }[]; total: number }> {
    return JSON.parse(await this.core.aggregate(this.name, JSON.stringify(query)));
  }
  /**
   * A page of documents below categories. `design` is as in `queryView` of mindoodb. The rows stay on
   * this device, so the next time only reads what changed. Views that nobody asks for any more go by
   * themselves.
   */
  async view(design: object, page: ViewPage = {}): Promise<ViewRows> {
    const asked = { toggled: [], allOpen: false, category: null, after: null, count: 50, ...page };
    const { rows, next } = JSON.parse(await this.core.view(this.name, JSON.stringify(design), JSON.stringify(asked)));
    return { rows: rows.map(rowOf), next };
  }
  /**
   * To go through a view step by step. `category`: only what is below it; it may also come later. `ids`: only
   * these documents and the categories they are in.
   */
  async navigate(design: object, options: { category?: string; only?: 'categories' | 'documents'; ids?: string[] } = {}): Promise<ViewNavigator> {
    return new ViewNavigator(await this.core.walk(this.name, JSON.stringify(design), JSON.stringify(options)));
  }
  /** The documents of several categories as one list, sorted as in the view: `[['Spain'], ['France', 'Paris']]`. */
  async merge(design: object, categories: unknown[][], { ids }: { ids?: string[] } = {}): Promise<MergedList> {
    return new MergedList(await this.core.walk(this.name, JSON.stringify(design), JSON.stringify({ merge: categories, ids })));
  }
  /**
   * Brings a view up to date for about so many milliseconds and tells how far it is. The next call goes on from
   * there, also after a restart, so an app can fill a large view in between other things. Each call does
   * something, even with no time at all, and it looks at the clock after every 8 documents. It cannot stop while
   * it scores the hits of a search, reads the folders, copies the rows for a draft or writes down what it did.
   * `view` completes the view, unless its page says `asIs`.
   */
  async updateView(design: object, milliseconds = 50): Promise<ViewProgress> {
    return JSON.parse(await this.core.updateView(this.name, JSON.stringify(design), Math.max(0, Math.round(milliseconds))));
  }
  /**
   * The same until the view is complete, or until `signal` ends it. Then the last result is not `done`, and the
   * next time goes on from there.
   */
  async fillView(
    design: object,
    { onProgress, signal, milliseconds }: { onProgress?: (step: ViewProgress) => void; signal?: AbortSignal; milliseconds?: number } = {},
  ): Promise<ViewProgress | undefined> {
    let step: ViewProgress | undefined;
    while (!step?.done && !signal?.aborted) {
      step = await this.updateView(design, milliseconds);
      onProgress?.(step);
    }
    return step;
  }
  /** The page now and after every change, until somebody calls what this returns. Easier: `useView`. */
  observeView(design: object, page: ViewPage, show: (page: ViewRows) => void, failed?: (e: unknown) => void): Stop {
    return follow(
      () => this.core.viewChanges(this.name, JSON.stringify(design)),
      async (stopped) => {
        const rows = await this.view(design, page);
        if (!stopped()) show(rows);
      },
      { now: true, failed },
    );
  }
  /**
   * `fields` inside of others that queries can ask for on this device, such as `address.city`; the others are
   * always there. `indexes` make queries fast in databases with very many documents, each for an order or for
   * places: `[['state', 'date'], ['lat', 'lng']]`. To be said at each start.
   */
  enableQueries(fields: string[] = [], { indexes = [] }: { indexes?: string[][] } = {}): Promise<void> {
    return this.core.setFields(this.name, JSON.stringify({ include: fields, indexes }));
  }
  /**
   * Which fields can be searched on this device; none stands for all. To be said at each start. `vectors` are fields for
   * {@link Near}. Without others only these are searched. `files`: also the words in files, which the app reads with
   * {@link readFiles}.
   */
  enableSearch(fields: string[] = [], { vectors = [], files = false }: { vectors?: string[]; files?: boolean } = {}): Promise<void> {
    return this.core.setSearch(this.name, JSON.stringify({ include: fields, vectors, attachments: files, enabled: files }));
  }
  /** The best documents first. */
  async search(words: string, limit = 50): Promise<Hit[]> {
    const hits = JSON.parse(await this.core.search(this.name, words, limit));
    return hits.map((h: any) => ({ id: h.docId, score: h.score }));
  }

  // ---- history

  /** Changes of a document, the oldest first. */
  async history(id: string, from = 0, limit = 50): Promise<History> {
    const { changes, next } = JSON.parse(await this.core.history(this.name, id, from, limit));
    const one = ({ at, attribution, ...c }: any) => ({ ...c, date: new Date(at), ...(attribution ? { agent: agentOf(attribution) } : {}) });
    return { changes: changes.map(one), next };
  }
  /** The document as it was after a change. */
  async documentAfter(id: string, change: Change): Promise<T | undefined> {
    return parsed(await this.core.docAfter(this.name, id, change.id));
  }
  /** The document reads as it did after a change. What came in between stays in its history. */
  restore(id: string, change: Change): Promise<void> {
    return this.core.restoreDoc(this.name, id, change.id);
  }

  /**
   * The same database for an agent that acts for the person at this device: all that is written with it says so, also
   * files and what is deleted. Others see it in the {@link history}. Works with a database of a draft, too. It says what
   * your program claims; the signature is still that of this device.
   *
   * ```ts
   * await deals.asAgent({ via: 'mcp', model: 'large-1', runId }).update(id, { state: 'won' });
   * ```
   */
  asAgent(agent: Agent): Database<T> {
    return new Database(this.core, `agent:${markOf(agent)}/${this.name}`);
  }

  // ---- history of all documents

  /** Undefined if there is no history index. */
  async historySetup(): Promise<HistorySetup | undefined> {
    return setupOf(await this.ask('historySetup', {}));
  }
  /**
   * Says which fields have a history index, for everybody and also for what was written before: each device builds its
   * own when somebody asks. What follows here needs it. `null` removes it.
   */
  async setHistorySetup(setup: HistorySetup | null): Promise<void> {
    await this.ask('setHistorySetup', { setup: setup && encodeSetup(setup) });
  }
  /** The values that fields had, with who set them and how long they were there. */
  async queryHistory(query: HistoryQuery = {}): Promise<HistoryRows> {
    return historyRows(await this.ask('queryHistory', { query: encodeHistoryQuery(query) }));
  }
  /** What agents did, one entry for each request. Finds those that were marked with {@link asAgent}. */
  async agentRuns(query: AgentRunsQuery = {}): Promise<AgentRuns> {
    return agentRuns(await this.ask('agentRuns', { query: encodeRuns(query) }));
  }
  /** For how long the field had each of its values. */
  durations(field: string, range: HistoryRange): Promise<{ values: ValueDuration[]; coverage: HistoryCoverage }> {
    return this.ask('durations', { query: { ...encodeRange(range), field } });
  }
  /** From which value to which others the field went. */
  transitions(field: string, range: HistoryRange): Promise<{ transitions: Transition[]; coverage: HistoryCoverage }> {
    return this.ask('transitions', { query: { ...encodeRange(range), field } });
  }
  /** How many documents there were at the end of each day, week or longer. None for times and groups without documents. */
  async trend(query: TrendQuery): Promise<{ points: TrendPoint[]; coverage: HistoryCoverage }> {
    return trendPoints(await this.ask('trend', { query: encodeRange(query) }));
  }
  /** How often fields were changed, the most changed first. Without `fields` all of the setup. */
  async changeStats(
    by: ChangesBy,
    { fields, limit, ...range }: HistoryRange & { fields?: string[]; limit?: number },
  ): Promise<{ stats: ChangeStat[]; coverage: HistoryCoverage }> {
    return this.ask('changeStats', { query: { ...encodeRange(range), groupBy: groupOf(by), fields, limit } });
  }
  /**
   * The signed changes that came to this device since the last time, in the order they came, for a log or a check of
   * your own. Keep `next` for the next time; it is only good for the database on this device. One comes again when a
   * server has confirmed it, now with `receivedAt`.
   */
  async scanEntries({ since, limit = 200 }: { since?: string; limit?: number } = {}): Promise<Entries> {
    return entriesOf(await this.ask('scanEntries', { since, limit }));
  }

  // ---- files

  async files(id: string): Promise<Attachment[]> {
    const files = JSON.parse(await this.core.files(this.name, id));
    return files.map((f: any) => ({ id: f.attachmentId, fileName: f.fileName, mimeType: f.mimeType, size: f.size }));
  }
  /** Of any size, by its path or `file://` address. Returns the id of the file. */
  addFileFrom(id: string, path: string, { fileName, mimeType }: FileName): Promise<string> {
    return this.core.addFileFrom(this.name, id, fileName, mimeType, toPath(path));
  }
  /** In a browser also a `File` of any size. */
  async addFile(id: string, content: Uint8Array | Blob, { fileName, mimeType }: FileName): Promise<string> {
    const isBlob = !(content instanceof Uint8Array);
    const data = isBlob ? (core.takesBlobs ? (content as unknown as ArrayBuffer) : await content.arrayBuffer()) : buffer(content);
    return this.core.addFile(this.name, id, fileName, mimeType, data);
  }
  async readFile(id: string, file: string): Promise<Uint8Array> {
    return bytes(await this.core.file(this.name, id, file));
  }
  /** Bytes `start` until `end`. */
  async readFileRange(id: string, file: string, start: number, end: number): Promise<Uint8Array> {
    return bytes(await this.core.fileRange(this.name, id, file, start, end));
  }
  /** For reading here and there, or piece by piece. */
  async openFile(id: string, file: string): Promise<ReadableFile> {
    return new ReadableFile(await this.core.openFile(this.name, id, file));
  }
  /**
   * Adds a file that comes piece by piece, from a camera or the network. If `pieces` breaks off,
   * nothing of it stays.
   */
  async addFileStream(id: string, pieces: Pieces, { fileName, mimeType }: FileName): Promise<string> {
    return upload(pieces, await this.core.writeFile(this.name, id, fileName, mimeType));
  }
  /**
   * More at the end of a file. There is no other way to change one: add the new version and remove the
   * old.
   */
  async appendToFile(id: string, file: string, pieces: Pieces): Promise<void> {
    await upload(pieces, await this.core.appendFile(this.name, id, file));
  }
  saveFile(id: string, file: string, path: string): Promise<void> {
    return this.core.saveFile(this.name, id, file, toPath(path));
  }
  removeFile(id: string, file: string): Promise<void> {
    return this.core.removeFile(this.name, id, file);
  }
}

const parsed = <R>(json: string | undefined): R | undefined => (json === undefined ? undefined : JSON.parse(json));

/** Libraries of React Native name files `file:///var/a%20b`. */
export const toPath = (path: string): string => (path.startsWith('file://') ? decodeURIComponent(path.slice(7)) : path);

async function upload(pieces: Pieces, writer: core.FileWriterLike): Promise<string> {
  try {
    // Waits for the disk, so nothing piles up.
    for await (const piece of pieces) await writer.write(buffer(piece));
    return await writer.finish();
  } catch (e) {
    await writer.cancel();
    throw e;
  } finally {
    (writer as core.FileWriter).uniffiDestroy();
  }
}
