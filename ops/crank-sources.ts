/**
 * Which of the crank's failures stop it and which stay with one source. The
 * crank stops (and its supervisor starts it afresh) only on its own faults,
 * which a restart may mend: a rollup read that failed, a socket that missed a
 * change, a round that overran its deadline. A source's own trouble, a market
 * in a price incident, a sync the program refuses, an account that cannot be
 * read or a send that never answers, stays with that source: it holds the ping
 * and is in the health file, and every other source is synced every round, so
 * one market never holds the others' marks or the USDC guard.
 */
import type { SyncOutcome } from "./upkeep";

/** The crank's own faults, each counted under its own name. */
export const ROLLUP_READ = "Rollup read";
export const SOCKET = "Rollup websocket";
export const ROUND = "Round deadline";

const CRANK_FAULTS: ReadonlySet<string> = new Set([ROLLUP_READ, SOCKET, ROUND]);

/**
 * The sources that are still live once the wound-down markets' are taken out,
 * the names taken out, and the streaks with those names back at zero. A market
 * wound down is final and its feed is meant to be dead, so nothing of it is
 * synced, alerted or counted for the ping.
 */
export function withoutWoundDown<
  S extends { name: string; marketId: number | null },
>(
  found: S[],
  woundDown: ReadonlySet<number>,
  streaks: ReadonlyMap<string, number>,
): { live: S[]; cleared: string[]; streaks: Map<string, number> } {
  const gone = (source: S) =>
    source.marketId !== null && woundDown.has(source.marketId);
  const cleared = found.filter(gone).map(({ name }) => name);
  const next = new Map(streaks);
  for (const name of cleared) next.set(name, 0);
  return {
    live: found.filter((source) => !gone(source)),
    cleared,
    streaks: next,
  };
}

/** The streaks the crank gives up on: its own faults alone. */
export const crankFaults = (
  streaks: ReadonlyMap<string, number>,
): Map<string, number> =>
  new Map([...streaks].filter(([name]) => CRANK_FAULTS.has(name)));

/**
 * The longest a failing source waits for its next try: the launch markets'
 * max price age, so a source that mends is synced again before its mark has
 * been stale for a second age.
 */
export const SOURCE_MAX_BACKOFF_MS = 10_000;

/** A source that failed: how many of its tries in a row, and when it may be tried again. */
export type SourceBackoff = { failures: number; retryAtMs: number };

/**
 * A source's backoff after one of its tries: a refusal, or a source that could
 * not be read or did not answer within its deadline, waits twice as long as
 * last time, from `everyMs` up to `SOURCE_MAX_BACKOFF_MS`; anything else,
 * a price incident included, clears it, since only a sync can settle one.
 */
export function sourceBackoff(
  before: SourceBackoff | null,
  outcome: SyncOutcome,
  everyMs: number,
  now: number,
): SourceBackoff | null {
  if (outcome !== "refused" && outcome !== "unreadable") return null;
  const failures = (before?.failures ?? 0) + 1;
  const waitMs = Math.min(
    SOURCE_MAX_BACKOFF_MS,
    everyMs * 2 ** Math.min(failures - 1, 30),
  );
  return { failures, retryAtMs: now + waitMs };
}

/** Whether a source is tried this round: it is not backing off, or its wait is over. */
export const sourceDue = (
  backoff: SourceBackoff | null | undefined,
  now: number,
): boolean => !backoff || now >= backoff.retryAtMs;

/**
 * How long one source's sync may take: two thirds of the round's deadline,
 * so a source that never answers ends as its own failure before the round's
 * deadline, which is the crank's.
 */
export const sourceDeadlineSeconds = (roundSeconds: number): number =>
  Math.max(1, Math.floor((roundSeconds * 2) / 3));
