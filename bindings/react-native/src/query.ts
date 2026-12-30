// The names of `createViewLanguage` in mindoodb for Node.js and browsers, whose expressions work here
// as well.

/** Part of a filter: `and(gt(field('likes'), 10), eq(field('state'), 'open'))`. */
export type Expression = { readonly kind: string };
export type Operand = Expression | string | number | boolean | Date | null;

const operand = (value: Operand): Expression => {
  if (value instanceof Date) return { kind: 'literal', value: value.toISOString() } as Expression;
  return typeof value === 'object' && value !== null ? value : ({ kind: 'literal', value } as Expression);
};
const operation = (op: string, args: Operand[]): Expression => ({ kind: 'operation', op, args: args.map(operand) }) as Expression;

/** Of the document, also inside of others: `address.city`; see {@link Database.enableQueries}. */
export const field = (path: string): Expression => ({ kind: 'field', path }) as Expression;

export const eq = (left: Operand, right: Operand): Expression => operation('eq', [left, right]);
export const neq = (left: Operand, right: Operand): Expression => operation('neq', [left, right]);
export const lt = (left: Operand, right: Operand): Expression => operation('lt', [left, right]);
export const lte = (left: Operand, right: Operand): Expression => operation('lte', [left, right]);
export const gt = (left: Operand, right: Operand): Expression => operation('gt', [left, right]);
export const gte = (left: Operand, right: Operand): Expression => operation('gte', [left, right]);
export const and = (...all: Operand[]): Expression => operation('and', all);
export const or = (...any: Operand[]): Expression => operation('or', any);
export const not = (value: Operand): Expression => operation('not', [value]);
/** Upper and lower case are the same. */
export const contains = (text: Operand, part: Operand): Expression => operation('contains', [text, part]);
export const startsWith = (text: Operand, start: Operand): Expression => operation('startsWith', [text, start]);
export const endsWith = (text: Operand, end: Operand): Expression => operation('endsWith', [text, end]);
export const isOneOf = (value: Operand, values: Operand[]): Expression => operation('or', [false, ...values.map((v) => eq(value, v))]);
export const exists = (value: Operand): Expression => operation('exists', [value]);
export const notExists = (value: Operand): Expression => operation('notExists', [value]);
export const lowercase = (value: Operand): Expression => operation('lower', [value]);

/** `special: 'textScore'` has the best first, for a query with `text`, `nearness` the nearest for one with `near`, and `distance` the closest for one with `geo.around`. */
export type Sort =
  | { field: string; direction?: 'ascending' | 'descending' }
  | { special: 'textScore' | 'nearness' | 'distance'; direction?: 'ascending' | 'descending' };

/**
 * The documents with the most similar vectors, of those that everything else in a query allows, the
 * nearest first if it has no other order. What makes the vectors is up to the app, such as a model on the
 * device or on a server.
 */
export interface Near {
  /** Has a `Float32Array` with as many numbers. */
  field: string;
  vector: Float32Array | number[];
  /** 100 if not given. */
  limit?: number;
}

/**
 * Documents by their place: in a circle, on a part of the map, or both. They have it as two numbers in
 * degrees.
 */
export interface Geo {
  /**
   * `radius` in meters. Without one all documents with a place are found. Documents get their `distance`,
   * and the closest come first if there is no other order.
   */
  around?: { lat: number; lng: number; radius?: number };
  /** May go across the 180th meridian. */
  within?: { south: number; west: number; north: number; east: number };
  /** `lat` and `lng` if not given. For fields inside of others see `enableQueries`. */
  fields?: { lat: string; lng: string };
}

export interface Query {
  /** See {@link and} and its neighbours. */
  filter?: Expression;
  sortBy?: Sort[];
  /** Searches for words; see {@link Database.enableSearch}. */
  text?: string;
  near?: Near;
  geo?: Geo;
  /** Only documents whose ids start so, or with one of these; see `idPrefix` of {@link Database.create}. */
  idPrefix?: string | string[];
  limit?: number;
  offset?: number;
  /** What else queries of MindooDB can do, such as `include` and `related`. */
  [more: string]: unknown;
}
export const encodeQuery = ({ text, near, ...query }: Query): string =>
  JSON.stringify({
    ...query,
    ...(text === undefined ? {} : { text: { query: text } }),
    ...(near === undefined ? {} : { near: { ...near, vector: Array.from(near.vector) } }),
    sortBy: query.sortBy?.map((s) => ({ direction: 'special' in s && s.special !== 'distance' ? 'descending' : 'ascending', ...s })),
  });
