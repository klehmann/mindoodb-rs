import type * as core from '#core';

/** Ends what it came from. More than once does no harm. */
export type Stop = () => void;

export const report = (e: unknown): void => console.error('MindooDB:', e);

/**
 * Calls `tell` after changes, one call after the other, and with `now` also at the beginning. Whatever
 * changes while `tell` is working is told once afterwards.
 */
export function follow(
  start: () => Promise<core.ChangesLike>,
  tell: (stopped: () => boolean) => unknown,
  { now = false, failed = report }: { now?: boolean; failed?: (e: unknown) => void } = {},
): Stop {
  let stopped = false;
  let changes: core.ChangesLike | undefined;
  const isStopped = () => stopped;
  const run = async () => {
    changes = await start();
    try {
      for (let due = now; !stopped; due = true) {
        // A query can fail and the next one work.
        if (due) await Promise.resolve(tell(isStopped)).catch((e) => stopped || failed(e));
        if (stopped || !(await changes.next())) break;
      }
    } finally {
      await changes.stop();
      (changes as core.Changes).uniffiDestroy();
      changes = undefined;
    }
  };
  run().catch((e) => stopped || failed(e));
  return () => {
    stopped = true;
    changes?.stop().catch(report);
  };
}
