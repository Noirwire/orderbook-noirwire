/**
 * The keeper's settlement of wound-down markets on the next layout, as plain
 * functions (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9).
 * Once a market's extension holds a settlement price, anyone may settle each
 * seat's position and resting orders on it at that price
 * (`settle_wound_down_range_v4`), and nothing trades the market again. So the
 * keeper walks its own run of the table (`shardSeats`) once, a range of seats a
 * call and one call a market a pass, from a cursor kept between passes: a call
 * that lands moves the cursor past its range, so a walk that reaches the end of
 * the run has settled every seat of it, orders included, which no public
 * account shows. A call that runs out of compute is sent again at half its
 * seats, won back after clean calls; a failure the next call would only repeat
 * waits before the same range is sent again, the pause doubling with each
 * failure in a row.
 */
import {
  afterSweepCall,
  backoffMs,
  initialSweepWindow,
  isComputeFailure,
  type SeatRange,
  type SweepWindow,
} from "./upkeep";

/** The seats a settlement call asks for until one runs out of compute. */
export const SETTLE_RANGE_SEATS = 64;

/** One keeper's walk over its run of the table on one wound-down market. */
export type SettleWalk = {
  marketId: number;
  /** The seat the next call starts at; the end of the run once the walk is done. */
  next: number;
  /** The seats the next call asks for. */
  window: SweepWindow;
  /** Calls in a row that failed. */
  failures: number;
  /** No call is sent before this time, in Unix milliseconds. */
  retryAtMs: number;
};

/**
 * The walks once a read found the markets `windingDown` wound down: each walk
 * goes on, and a market new to the list starts one at `from`, the first seat of
 * the keeper's run. A market is wound down for good, so none leaves the list.
 */
export function settleWalks(
  walks: SettleWalk[],
  windingDown: number[],
  from: number,
): SettleWalk[] {
  const started = windingDown
    .filter((marketId) => !walks.some((walk) => walk.marketId === marketId))
    .map((marketId) => ({
      marketId,
      next: from,
      window: initialSweepWindow(SETTLE_RANGE_SEATS),
      failures: 0,
      retryAtMs: 0,
    }));
  return [...walks, ...started];
}

/** The range `walk` sends next at `nowMs` over a run that ends below `to`; null once it is done, or while it waits after a failure. */
export function settleRangeOf(
  walk: SettleWalk,
  to: number,
  nowMs: number,
): SeatRange | null {
  if (walk.next >= to || nowMs < walk.retryAtMs) return null;
  return {
    start: walk.next,
    count: Math.min(walk.window.slots, to - walk.next),
  };
}

/**
 * `walk` after its call over `range` landed (`failure` null) or failed with
 * the message `failure` at `nowMs`. A call that landed moves the walk past its
 * range. One that ran out of compute halves the seats the next asks for, sent
 * at once; any other failure, or one at a single seat, sends the same range
 * again after `backoffMs(everyMs, failures)`.
 */
export function afterSettleCall(
  walk: SettleWalk,
  range: SeatRange,
  failure: string | null,
  nowMs: number,
  everyMs: number,
): SettleWalk {
  const result =
    failure === null ? "ok" : isComputeFailure(failure) ? "compute" : "failed";
  const window = afterSweepCall(walk.window, result, SETTLE_RANGE_SEATS);
  if (result === "ok") {
    return {
      ...walk,
      next: range.start + range.count,
      window,
      failures: 0,
      retryAtMs: 0,
    };
  }
  const failures = walk.failures + 1;
  const halved = window.slots < walk.window.slots;
  return {
    ...walk,
    window,
    failures,
    retryAtMs: halved ? 0 : nowMs + backoffMs(everyMs, failures),
  };
}

/** The seats of a run that ends below `to` that `walk` has still to settle. */
export const seatsLeft = (walk: SettleWalk, to: number): number =>
  Math.max(0, to - walk.next);
