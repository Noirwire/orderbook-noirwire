/**
 * The keeper's account-wide liquidation pass on the next layout, as plain
 * functions (docs/next-layout/02-money-margin-and-liquidation.md, 10.8). One
 * `liquidate_accounts_v4` call values every seat of its range once for all the
 * markets the seat holds, where a sweep per market valued it once a market. A
 * call acts on one market: it takes over the seats due on it and names the first
 * seat due on another, which the next call acts on.
 *
 * The pass is a set of lanes, each a run of seats one call at a time, as many in
 * flight as the keeper has order keys. The measured figures are in
 * docs/next-layout/README.md, section 5.1.
 */
import {
  LIQUIDATION_STATUS,
  accountsCursor,
  type AccountsSweep,
} from "../sdk/dist/index.js";
import type { RangeResult, SeatRange } from "./upkeep";

/** A run of seats still to sweep: for the seat at `start` the first market still to try, and the market the next call acts on. */
export type AccountsLane = SeatRange & { fromMarket: number; acting: number };

/** The first seat a lane may hold: the fee seat and the insurance seat are never swept. */
const FIRST_TRADER_SEAT = 2;
/** The most seats one call may be asked for, the width of its `count`. */
const MAX_CALL_SEATS = 0xffff;

/**
 * The lanes a pass begins with over the trader seats from `from` to below `to`:
 * `width` equal runs, each acting on `acting` first.
 */
export function accountsLanes(
  from: number,
  to: number,
  width: number,
  acting: number,
): AccountsLane[] {
  const first = Math.max(from, FIRST_TRADER_SEAT);
  if (to <= first) return [];
  const size = Math.min(MAX_CALL_SEATS, Math.ceil((to - first) / width));
  const lanes: AccountsLane[] = [];
  for (let start = first; start < to; start += size) {
    lanes.push({
      start,
      count: Math.min(size, to - start),
      fromMarket: 0,
      acting,
    });
  }
  return lanes;
}

/**
 * `lanes` as `width` of them where they can be: while fewer stand, the longest
 * gives its upper half away as a lane of its own. In-use seats sit together in a
 * table, so the lanes over its empty part end in a call each, and without this
 * the one lane left would be swept a call at a time.
 */
export function spreadLanes(
  lanes: AccountsLane[],
  width: number,
): AccountsLane[] {
  const spread = [...lanes];
  while (spread.length < width) {
    const longest = spread.reduce(
      (best, lane, at) => (lane.count > spread[best].count ? at : best),
      0,
    );
    const lane = spread[longest];
    if (!lane || lane.count < 2) break;
    const kept = Math.ceil(lane.count / 2);
    spread[longest] = { ...lane, count: kept };
    spread.push({
      start: lane.start + kept,
      count: lane.count - kept,
      fromMarket: 0,
      acting: lane.acting,
    });
  }
  return spread;
}

/** What a lane asks of its next call, at the size and price the acting market gives. */
export const sweepOf = (
  lane: AccountsLane,
  size: bigint,
  worstPrice: bigint,
  maxTakeovers: number,
): AccountsSweep => ({
  start: lane.start,
  count: lane.count,
  fromMarket: lane.fromMarket,
  size,
  worstPrice,
  maxTakeovers,
});

/**
 * The lane after a call that landed, or null when its seats are done or no
 * market is left to act on. `usable` holds the markets the keeper may act on
 * now, by rising id: a market paused, without a mark or found stale this pass is
 * not among them, and the caller takes the acting market out before asking when
 * the call ended at its stale price.
 *
 * The call's cursor is where the next one goes on. A seat the call named a
 * market for is taken up on that market; where the keeper may not act there,
 * the seat is tried from the market above it, so one market that cannot be
 * acted on never holds a seat's other markets back. A takeover the keeper's
 * margin could not carry, or had no slot for, is passed the same way.
 */
export function afterAccountsCall(
  lane: AccountsLane,
  result: RangeResult,
  usable: number[],
): AccountsLane | null {
  const end = lane.start + lane.count;
  const cursor = accountsCursor(result.orderSeq);
  const start = Math.max(cursor.nextStart, lane.start);
  if (start >= end || usable.length === 0) return null;
  const refused =
    result.status === LIQUIDATION_STATUS.liquidatorMarginInsufficient ||
    result.status === LIQUIDATION_STATUS.liquidatorSlotsFull;
  const acting = usable.includes(lane.acting) ? lane.acting : usable[0];
  const rest = { start, count: end - start };
  if (cursor.named && usable.includes(cursor.nextMarket)) {
    return {
      ...rest,
      fromMarket: cursor.nextMarket,
      acting: cursor.nextMarket,
    };
  }
  const passed = cursor.named || refused;
  return {
    ...rest,
    fromMarket: cursor.nextMarket + (passed ? 1 : 0),
    acting,
  };
}

/** Which of several keepers this one is, `index` of `of`, each sweeping its own run of seats. */
export type KeeperShard = { index: number; of: number };

/** The most keepers a table may be split between. */
export const MAX_KEEPER_SHARDS = 64;

/**
 * `KEEPER_SHARD`, written `<index>/<keepers>` with the index counted from 0:
 * the whole table for one keeper when it is not set.
 */
export function keeperShard(text: string | undefined): KeeperShard {
  if (text === undefined || text === "") return { index: 0, of: 1 };
  const match = /^(\d+)\/(\d+)$/.exec(text.trim());
  const index = match ? Number(match[1]) : NaN;
  const of = match ? Number(match[2]) : NaN;
  if (!(of >= 1 && of <= MAX_KEEPER_SHARDS && index >= 0 && index < of)) {
    throw new Error(
      `KEEPER_SHARD must be <index>/<keepers>, the index from 0 to one under the keepers and at most ${MAX_KEEPER_SHARDS} keepers, not "${text}"`,
    );
  }
  return { index, of };
}

/**
 * The seats `shard` sweeps of a table of `capacity` seats: the trader seats
 * split into equal runs by rising seat, the first run from seat 0, the last
 * to `capacity`, so every seat belongs to exactly one keeper. In-use seats sit
 * at the bottom of a table, so the runs carry equal work once the table is
 * full and the lower runs carry more while it fills.
 */
export function shardSeats(
  shard: KeeperShard,
  capacity: number,
): { from: number; to: number } {
  const span = Math.max(0, capacity - FIRST_TRADER_SEAT);
  const at = (part: number) =>
    FIRST_TRADER_SEAT + Math.floor((span * part) / shard.of);
  return {
    from: shard.index === 0 ? 0 : at(shard.index),
    to: shard.index === shard.of - 1 ? capacity : at(shard.index + 1),
  };
}
