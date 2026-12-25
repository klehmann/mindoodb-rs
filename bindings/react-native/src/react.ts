import { useEffect, useState } from 'react';
import type { Database, Doc } from './database.ts';
import type { Query } from './query.ts';
import type { Fields } from './values.ts';

export interface QueryResult<T> {
  /** Those before stay until the first ones of a new query are there. */
  rows: Doc<T>[];
  /** Until there are the first ones. */
  loading: boolean;
  error: unknown;
}

/**
 * The rows of a query, which follow every change of the database:
 *
 * ```tsx
 * const { rows } = useQuery(notes, { filter: contains(field('title'), search), sortBy: [{ field: 'title' }] });
 * ```
 * The query may be a new object each time, only its content counts. Without a database there are no
 * rows.
 */
export function useQuery<T extends object = Fields>(database: Database<T> | undefined, query: Query = {}): QueryResult<T> {
  const [result, set] = useState<QueryResult<T>>({ rows: [], loading: true, error: undefined });
  const content = JSON.stringify(query);
  useEffect(
    () =>
      database?.observe(
        JSON.parse(content) as Query,
        (rows) => set({ rows, loading: false, error: undefined }),
        (error) => set((before) => ({ ...before, loading: false, error })),
      ),
    [database, content],
  );
  return result;
}
