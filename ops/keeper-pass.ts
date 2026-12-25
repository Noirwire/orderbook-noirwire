/**
 * The bounds of a keeper pass, as plain functions: the seats one
 * `liquidate_range` call looks at, which learns from compute failures across
 * passes; the time the liquidation step may take, after which it stops at a
 * cursor the next pass resumes from, so the last markets of a long pass are
 * never starved; and the custody meter's sweep on the next layout, a scan of
 * the seats and then an apply per risk page, in a bounded number of calls.
 *
 * The figures behind the defaults, and the arithmetic from them, are in
 * docs/next-layout/README.md, section 5.1.
 */
import {
  RISK_ROWS_PER_PAGE,
  SCAN_SEATS_PER_CALL,
  nextSweepPage,
  type MeterState,
} from "../sdk/dist/index.js";
import { errorCode, isComputeFailure, type SeatRange } from "./upkeep";

/** The seats the next `liquidate_range` call of a pass asks for, and the clean passes in a row since it last ran out of compute. */
export type RangeWindow = { seats: number; cleanPasses: number };

/**
 * Clean passes before the window doubles again. A seat's cost to value is
 * set by how many markets it holds, which changes slowly, so the window is
 * won back slowly: about once every few minutes at the keeper's pace, never
 * from one pass to the next.
 */
export const RANGE_CLEAN_PASSES_BEFORE_GROWING = 30;

export const initialRangeWindow = (seats: number): RangeWindow => ({
  seats,
  cleanPasses: 0,
});

/**
 * The window after a pass. `outOfCompute` holds the seat count of each range
 * of the pass that ran out of compute: the next pass starts at half the
 * smallest of them, the largest size it saw fail, so it does not halve its way
 * down again; never below one seat. A pass with none counts as clean, and
 * after `RANGE_CLEAN_PASSES_BEFORE_GROWING` of them the window doubles, up to
 * `full`, the configured range.
 */
export function afterPassRanges(
  window: RangeWindow,
  outOfCompute: number[],
  full: number,
): RangeWindow {
  if (outOfCompute.length > 0) {
    const failedAt = Math.min(...outOfCompute);
    return {
      seats: Math.max(1, Math.min(window.seats, Math.floor(failedAt / 2))),
      cleanPasses: 0,
    };
  }
  const cleanPasses = window.cleanPasses + 1;
  if (window.seats < full && cleanPasses >= RANGE_CLEAN_PASSES_BEFORE_GROWING) {
    return { seats: Math.min(full, window.seats * 2), cleanPasses: 0 };
  }
  return { seats: window.seats, cleanPasses };
}

/** Where the liquidation step of a pass stopped: the market and the first seat it had not swept; null when the last pass swept every market. */
export type PassCursor = { marketId: number; seat: number } | null;

/**
 * `ids` in the order a pass sweeps them: from the market the cursor names (or
 * the next id above it, when that market is gone), round to the one before it.
 */
export function passOrder(ids: number[], cursor: PassCursor): number[] {
  const sorted = [...ids].sort((a, b) => a - b);
  if (cursor === null) return sorted;
  const at = sorted.findIndex((id) => id >= cursor.marketId);
  return at <= 0 ? sorted : [...sorted.slice(at), ...sorted.slice(0, at)];
}

/** The seat a pass starts market `marketId` at: the cursor's seat for the market it names, else the first. */
export const startSeat = (cursor: PassCursor, marketId: number) =>
  cursor !== null && cursor.marketId === marketId ? cursor.seat : 0;

/** `ranges` from seat `from` on: a range wholly below it dropped, one that holds it begun there. */
export function rangesFrom(ranges: SeatRange[], from: number): SeatRange[] {
  return ranges.flatMap(({ start, count }) => {
    const end = start + count;
    if (end <= from) return [];
    if (start >= from) return [{ start, count }];
    return [{ start: from, count: end - from }];
  });
}

/**
 * Seconds the liquidation step of a pass may take (`KEEPER_PASS_SECONDS`):
 * two thirds of the pass's deadline unless named, so the step stops at its
 * cursor before the deadline would end the whole pass as failed, and the
 * reconcile and the covers after it keep the last third.
 */
export function passBudgetSeconds(
  explicit: number | null,
  deadlineSeconds: number,
): number {
  if (explicit !== null) return Math.min(explicit, deadlineSeconds);
  return Math.max(1, Math.floor((deadlineSeconds * 2) / 3));
}

/**
 * When each market began ending its sweep at "stale price", after a pass that
 * swept only `visited`: a market the pass reached keeps its time while it
 * stays stale and leaves when it does not; a market it did not reach keeps
 * what stood, so a pass stopped at its cursor neither starts nor ends a
 * market's staleness.
 */
export function staleAfterPass(
  before: ReadonlyMap<number, number>,
  stale: number[],
  visited: number[],
  now: number,
): Map<number, number> {
  const reached = new Set(visited);
  const after = new Map<number, number>();
  for (const [id, began] of before) {
    if (!reached.has(id)) after.set(id, began);
  }
  for (const id of stale) after.set(id, before.get(id) ?? now);
  return after;
}

/**
 * The markets whose staleness is the closed hours of their session, which
 * the keeper does not give up on: a closed market's feed may fall silent
 * until it opens, and nothing the keeper does brings a price.
 */
export const staleCounted = (
  stale: number[],
  closed: ReadonlySet<number>,
): number[] => stale.filter((id) => !closed.has(id));

/** The next call of the meter's sweep: the apply of the page it goes to next while one is pending, else a scan. */
export type MeterStep =
  { kind: "scan"; count: number } | { kind: "apply"; page: number };

export function nextMeterStep(meter: MeterState, scanSeats: number): MeterStep {
  const page = nextSweepPage(meter);
  return page === undefined
    ? { kind: "scan", count: scanSeats }
    : { kind: "apply", page };
}

/**
 * The seats one `reconcile_scan_v4` reads, unless `KEEPER_SCAN_SEATS` says
 * another: 2,048, half the most a call may take. A scan of 2,048 seats with
 * 166 holding positions measured 105,167 units against the 1,400,000 a
 * transaction may use; a scan that runs out is sent again at half.
 */
export const DEFAULT_SCAN_SEATS = 2_048;

/**
 * The most meter calls one pass sends: a scan of the whole table at the
 * smallest window the pass may fall to (`scanSeats` halved down to an eighth),
 * then one apply for each risk page that holds a perp market, plus one for a
 * sweep found pending. Past it the pass stops and the next one resumes where
 * the meter's cursor stands, since the sweep is kept on chain.
 */
export function meterCallsPerPass(
  capacity: number,
  scanSeats: number,
  perpIds: number[],
): number {
  const smallest = Math.max(1, Math.floor(scanSeats / 8));
  const pages = new Set(
    perpIds.map((id) => Math.floor(id / RISK_ROWS_PER_PAGE)),
  );
  return Math.ceil(capacity / smallest) + pages.size + 1;
}

/** `ScanRange`, `SweepPending`, `ApplyOutOfOrder` and `NoShortfallRecorded`, with Anchor's offset. */
const SCAN_RANGE = 6265;
const SWEEP_PENDING = 6266;
const APPLY_OUT_OF_ORDER = 6267;
const NO_SHORTFALL_RECORDED = 6202;

/** What a refused meter call came to. */
export type MeterRefusal =
  "compute" | "reread" | "clear" | "scan range" | "failed";

/**
 * A refusal read: out of compute (the scan is sent again at half); a sweep
 * pending or an apply out of order, which another caller's call explains (the
 * meter is read again); nothing recorded any more (the sweep ends); a scan
 * count the program refuses; or a failure.
 */
export function meterRefusal(message: string): MeterRefusal {
  if (isComputeFailure(message)) return "compute";
  const code = errorCode(message);
  if (code === SWEEP_PENDING || code === APPLY_OUT_OF_ORDER) return "reread";
  if (code === NO_SHORTFALL_RECORDED) return "clear";
  if (code === SCAN_RANGE) return "scan range";
  return "failed";
}

/** A scan count the program takes: 1 to `SCAN_SEATS_PER_CALL`. */
export const scanCount = (seats: number) =>
  Math.max(1, Math.min(SCAN_SEATS_PER_CALL, Math.floor(seats)));
