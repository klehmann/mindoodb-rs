import type { Expression } from './query.ts';
import { MindooError } from './mindooError.ts';

/** Acts for the person at this device, see {@link Database.asAgent}. Short labels, never prompts or contents. */
export interface Agent {
  /** Its way in, such as `mcp`, or the name of your program. */
  via: string;
  /** The app whose tool it used. */
  app?: string;
  tool?: string;
  model?: string;
  /** The same for all changes of one request, for {@link Database.agentRuns}. */
  runId?: string;
  /** The person agreed to this step before. */
  confirmed?: boolean;
}

/** What the history index of a database knows, see {@link Database.setHistorySetup}. */
export interface HistorySetup {
  /** At most 32, such as `state` or `address.city`. */
  fields: string[];
  /** Only what a server has received counts, at the time when it did. Otherwise it is what the devices said when they wrote. */
  confirmed?: boolean;
  /** Changes of one person that are not further apart are one. */
  coalesceSeconds?: number;
  /** The changes of one run of an agent are one. */
  coalesceAgentRuns?: boolean;
  /** What ended before is left out. */
  retentionDays?: number;
  /** Only documents whose ids start so, see `idPrefix` of {@link Database.create}. */
  idPrefixes?: string[];
}
/**
 * Whether the index knows the whole time that was asked for: not if it began later, see `retentionDays`, or if a server
 * has not received all yet.
 */
export type HistoryCoverage = 'full' | 'partial' | 'building';

/**
 * When a value has to have been there: right before a time, at some time from the first on and before the second, the
 * same with the second, or from beginning to end.
 */
export type HistoryTime = { asOf: Date } | { fromTo: [Date, Date] } | { between: [Date, Date] } | { containedIn: [Date, Date] };
export interface HistoryQuery {
  /** All if not given. */
  time?: HistoryTime;
  /** All of the setup if not given. */
  fields?: string[];
  /** About the document when the value was set. Knows only the fields of the setup. */
  filter?: Expression;
  docId?: string;
  idPrefix?: string;
  /** Only what an agent set, or only the rest. */
  byAgent?: boolean;
  newestFirst?: boolean;
  limit?: number;
  offset?: number;
}
/** A value of a field, and how long it was there. */
export interface HistoryRow {
  docId: string;
  field: string;
  value: unknown;
  validFrom: Date;
  /** Undefined: it is still there. */
  validTo?: Date;
  /** Who set it. Empty if the device is not known here. */
  by: string;
  /** The key that the device signs with. */
  author: string;
  agent?: Agent;
}
export interface HistoryRows {
  rows: HistoryRow[];
  /** On all pages. */
  total: number;
  coverage: HistoryCoverage;
}

/** A time, and which documents: from the first moment on, before the second. */
export interface HistoryRange {
  from: Date;
  to: Date;
  /** About the document at that time. Knows only the fields of the setup. */
  filter?: Expression;
  idPrefix?: string;
}
/** For how long a field had a value, over all documents. */
export interface ValueDuration {
  value: unknown;
  /** How often. */
  count: number;
  /** In how many documents. */
  docs: number;
  totalMs: number;
  avgMs: number;
  minMs: number;
  maxMs: number;
  medianMs: number;
  /** Nine of ten were not longer. */
  p90Ms: number;
}
/** How often a field went from one value to another. */
export interface Transition {
  /** Null: it had no value before. */
  from: unknown;
  to: unknown;
  count: number;
  /** How long the value before had been there. */
  avgAfterMs: number | null;
}
export interface TrendQuery extends HistoryRange {
  /** Weeks begin on Monday. Or a number of milliseconds. */
  bucket: 'day' | 'week' | 'month' | 'quarter' | 'year' | number;
  /** Where days begin: 60 for one hour ahead of UTC. */
  utcOffsetMinutes?: number;
  groupBy?: string;
  /** Totals by name, as in {@link Database.aggregate}, such as `{ sum: { op: 'sum', field: 'amount' } }`. */
  totals?: Record<string, object>;
}
export interface TrendPoint {
  start: Date;
  end: Date;
  /** Such as `2026-01`. */
  label: string;
  /** The value of `groupBy`. */
  key: unknown;
  /** How many documents there were at the end. */
  count: number;
  totals: Record<string, any>;
}
/** `author` has the names of people, `agent` is `agent` or `user`. */
export type ChangesBy = 'author' | 'document' | 'field' | 'agent' | 'app' | 'tool' | 'run';
export interface ChangeStat {
  key: string;
  /** How often a field got another value. */
  changes: number;
  /** The same with the first value of a field. */
  sets: number;
}

export interface AgentRunsQuery {
  /** From this moment on. */
  from?: Date;
  /** Before this one. */
  to?: Date;
  docId?: string;
  idPrefix?: string;
  via?: string;
  app?: string;
  /** At most 1000, and 100 if none is given. */
  limit?: number;
  /** `next` of the page before. */
  after?: string;
}
/** What an agent did on one request. */
export interface AgentRun {
  /** Undefined for a change without one, which is a run of its own. */
  runId?: string;
  from: Date;
  to: Date;
  /** For whom it did it. */
  by: string;
  /** The key that the device signs with. */
  author: string;
  via: string;
  app?: string;
  model?: string;
  tools: string[];
  /** How many changes. */
  entries: number;
  /** The person agreed to each of them. */
  confirmed: boolean;
  /** `fields` are all that it changed, also those that are not in the setup. */
  docs: { docId: string; from: Date; to: Date; fields: string[]; tools: string[]; entries: number }[];
}
export interface AgentRuns {
  /** The last one first. */
  runs: AgentRun[];
  /** For `after`, if there are more. */
  next?: string;
  coverage: HistoryCoverage;
}

/** A signed change as it is kept, without its content. */
export interface Entry {
  id: string;
  docId: string;
  /** Such as `doc_create`, `doc_change` or `doc_delete`. */
  kind: string;
  /** What the device said when it wrote. */
  date: Date;
  /** When a server received it, with its signature. Undefined: no server has it yet, as far as is known here. */
  receivedAt?: Date;
  /** Empty if the device is not known here. */
  by: string;
  /** The key that the device signed with. */
  author: string;
  /** The entries it builds on. */
  dependsOn: string[];
  /** Bytes of the content. */
  size: number;
}
export interface Entries {
  entries: Entry[];
  /** For `since` in the next call. */
  next: string;
  /** There are more right now. */
  more: boolean;
}

/** From and into what the core speaks. */
type Raw = any;
const date = (ms: number | null | undefined): Date | undefined => (ms == null ? undefined : new Date(ms));

export const markOf = ({ via, app, tool, model, runId, confirmed }: Agent): string =>
  JSON.stringify({ kind: 'agent', via, app, tool, model, runId, confirmed });
export function agentOf(mark: Raw): Agent | undefined {
  if (!mark) return undefined;
  const { v: _, kind: _kind, ...agent } = mark;
  return agent;
}
export const encodeSetup = ({ confirmed, ...setup }: HistorySetup): Raw => ({
  ...setup,
  timeBasis: confirmed ? 'trusted' : 'author',
});
export function setupOf(setup: Raw): HistorySetup | undefined {
  if (!setup) return undefined;
  const { enabled: _, timeBasis, ...rest } = setup;
  return { fields: [], ...rest, confirmed: timeBasis === 'trusted' };
}
export const encodeHistoryQuery = ({ time = { all: true } as never, byAgent, newestFirst, ...query }: HistoryQuery): Raw => ({
  ...query,
  time,
  agent: byAgent,
  direction: newestFirst ? 'descending' : 'ascending',
});
export const encodeRange = ({ from, to, ...rest }: HistoryRange): Raw => ({ ...rest, range: [from, to] });
export const encodeRuns = ({ from, to, ...query }: AgentRunsQuery): Raw => ({
  ...query,
  // The first and the last moment that dates have.
  range: from || to ? [from?.getTime() ?? -8.64e15, to?.getTime() ?? 8.64e15] : undefined,
});
const GROUPS: Record<ChangesBy, string> = {
  author: '_author', document: 'docId', field: 'field', agent: '_agent', app: '_app', tool: '_tool', run: '_runId',
};
export function groupOf(by: ChangesBy): string {
  if (!Object.hasOwn(GROUPS, by)) throw new MindooError(`changes cannot be counted by ${by}`, { kind: 'invalid' });
  return GROUPS[by];
}

export const historyRows = ({ rows, total, coverage }: Raw): HistoryRows => ({
  rows: rows.map(({ validFrom, validTo, agent, ...r }: Raw) => ({
    ...r,
    validFrom: new Date(validFrom),
    validTo: date(validTo),
    ...(agent ? { agent: agentOf(agent) } : {}),
  })),
  total,
  coverage,
});
export const agentRuns = ({ runs, nextCursor, coverage }: Raw): AgentRuns => {
  const times = ({ from, to, ...r }: Raw) => ({ ...r, from: new Date(from), to: new Date(to) });
  const one = ({ run: _, runId, docs, ...r }: Raw) => ({ ...times(r), runId: runId ?? undefined, docs: docs.map(times) });
  return { runs: runs.map(one), next: nextCursor, coverage };
};
export const trendPoints = ({ points, coverage }: Raw): { points: TrendPoint[]; coverage: HistoryCoverage } => ({
  points: points.map(({ start, end, ...p }: Raw) => ({ ...p, start: new Date(start), end: new Date(end) })),
  coverage,
});
export const entriesOf = ({ entries, next, more }: Raw): Entries => ({
  entries: entries.map(({ at, receivedAt, ...e }: Raw) => ({ ...e, date: new Date(at), receivedAt: date(receivedAt) })),
  next,
  more,
});
