/**
 * The operator's liquidation keeper (SECURITY.md, "Running a small mainnet
 * market").
 *
 * Nobody can read the ledger through the private endpoint, the operator
 * included: it is sealed by a permission with no members. So the keeper does
 * not look for seats below maintenance margin; it does what the program is
 * built for instead (RULES 8). From a funded seat of its own it sends
 * `liquidate_range` blind over every trader seat on every perp market, sweep
 * after sweep, at the mark as its worst price, read again before each batch,
 * and reads each outcome from its own view, which only its owner may read. A
 * seat that does not exist, holds no position or is above maintenance reads
 * the same: nothing to liquidate. While a market records a shortfall it also
 * sends `reconcile_shortfall` calls over the whole table at the start of the
 * pass, before the liquidation sweep, and `cover_shortfall_range` over every
 * seat after it, which anyone may call (RULES 8, steps 6 and 7). The reconcile
 * sweep's cursor is on chain, so it advances every pass and completes within
 * one pass from idle.
 *
 * The mainnet profile's setup funds the keeper's seat. A seat is taken by a
 * deposit and given back when it is empty, at any index, so the sweep covers
 * the whole table: its bound is the exchange's seat capacity, read from the
 * exchange each sweep, and nothing is kept on disk or set by hand. A sweep
 * sends `ORDER_KEYS` ranges of `KEEPER_RANGE` seats at a time, and a range a
 * call left unfinished (its takeover limit, or a seat the keeper's margin
 * could not carry) is sent again from where it stopped. A range that ran out
 * of compute (seats holding many markets in the next layout's pool) is sent
 * again as its two halves, down to one seat.
 *
 * Every `RELEASE_EVERY_MS` (ten minutes by default), beside the liquidation
 * sweep and never holding it up, the keeper also sends `release_empty_seats`
 * (`release_empty_seats_v4` on the next layout, whose ledger does not grow)
 * over the table in ranges of `RELEASE_RANGE` seats, which anyone may send: it
 * gives back the empty seats so the table does not fill with dust. At the
 * same cadence, while the next layout's pool is on, it reads the eight pool
 * pages and alerts on one with under 30 percent of its slots free above its
 * reserve, until a read finds it grown (the pool-pages target); a page is
 * sealed, so this works only where the network serves it.
 *
 * Every instruction replaces the order key it signs with, so the keeper keeps
 * one set of keys for the life of the process and saves where they sit in the
 * derivation (a file of indices, no secret, `keeper-order-keys` beside the
 * keys) after each batch. A restart picks them up from it instead of
 * searching from index 0, which gives up past 100,000 rotations, about seven
 * hours of sweeping.
 *
 * A position the keeper takes over is closed at once: after each batch that
 * took one, and at the start of a sweep for what an earlier one left, the
 * keeper sends one reduce-only order for the whole position, priced half the
 * crossing band from the mark. The program refuses a reduce-only order that is
 * also post only, and a reduce-only order never rests, so it fills against what
 * the book shows inside that price and the rest is tried again on the next
 * sweep. It needs no margin and no listing. A position it could not close,
 * or not in full, is an `ALERT` line that says what to do, never a failed
 * sweep: a keeper that stopped for it would leave nobody liquidating.
 *
 * A sweep fails when an attempt fails to send, a cover fails, or a perp market
 * or its price feed cannot be read. A liquidatable seat the keeper's own
 * margin cannot take is an `ALERT` line that says to fund the keeper, and no
 * failed sweep for the same reason. After `KEEPER_GIVE_UP` failed sweeps in a
 * row the keeper exits non-zero, so its supervisor tells someone. It also
 * exits non-zero once one market has ended every sweep at
 * "stale price" for longer than `KEEPER_STALE_GIVE_UP` seconds, 1,800 by
 * default: then it can liquidate nobody there, and a price incident that the
 * program settles within its settle window does not last that long. A sweep
 * has a deadline too, `KEEPER_DEADLINE` seconds (by default 180 or, on a large
 * table, two seconds for each round of ranges on each perp market): a request
 * that never answers ends it as failed instead of holding the keeper, and the
 * sweep sends nothing more once its deadline has passed. An error that stops a whole sweep (an
 * endpoint's 5xx or 429, a refused connection, a timeout) is logged, counts as
 * a failed sweep and doubles the pause before the next, up to 60 s, back to
 * `KEEPER_EVERY` after a good one. A wrong setup (a key file that cannot be
 * read, no seat, a seat without collateral on the first sweep, an exchange not
 * in the rollup) stops it at once: a takeover needs the keeper's own margin.
 * With `HEALTHCHECK_URL` set, each sweep that did not fail, ended no market
 * at "stale price" and left no ALERT standing (a liquidatable seat its margin
 * cannot carry, a position it could not close) sends a plain GET to it, for a
 * dead-man's switch outside the server, so the switch means healthy and not
 * only alive; a ping that fails is logged and dropped.
 *
 * Last in each pass, the keeper also sends one `sweep_triggers` call per perp
 * market, which drops the take-profit and stop-loss triggers that no longer
 * belong to their seat. The trigger book keeps its cursor on chain, so every
 * pass reads the next `SWEEP_TRIGGER_SLOTS_PER_CALL` slots and the passes
 * together cover the whole book. A call may stop early, after as many heap
 * changes as one call may make, and the next resumes at its cursor (said where
 * the book is readable). A call that runs out of compute reverts whole, so
 * the next pass asks that market for half the window and never sends the
 * reverted one again; the window doubles back after eight good calls. A
 * trigger is safe whether or not it is swept,
 * so a call that fails is said and stands as an alert (it holds back the
 * ping and shows in the status's failed steps), and never fails the pass or
 * holds up a step before it.
 *
 * The exchange, the markets and their price feeds are held in memory from
 * websocket subscriptions (`ops/watching.ts`, as the crank does), so a sweep
 * reads none of them over RPC: only the sends and the keeper's own signed-in
 * view go over the network. The sweeps still run every `KEEPER_EVERY`
 * seconds. A busy account with no news for 2 s, or a change that a check read
 * (every 10 s) shows and the socket never delivered, makes the keeper read
 * by hand once a second; a missed change fails the sweep like any other
 * fault. `ROLLUP_WS_URL` names the websocket.
 *
 * On an exchange of the next layout the keeper sends the `_v4` forms of the
 * liquidation sweep, the unwind, the sync of its view, the covers, the
 * reconcile and the release sweep (`release_empty_seats_v4`), and no trigger
 * sweep, which has no form there (`ops/keeper-layout.ts`). There, before the
 * reconcile and the liquidation sweep, it also sends `sync_price_v4` for
 * every perp market whose risk row has passed half its max price age: past it,
 * a leg on that market counts its loss at the edge of its group's planned gap
 * and its profit as zero, so a lagging row would judge a live position too
 * strictly. With the pool on, it first reaps its own seat's exits that protect nothing on
 * every market whose slot it holds flat with no order, once all four of its
 * slots are tagged, so such a slot is free for a takeover. Each sweep reads
 * the layout afresh.
 *
 * The pass is bounded (`ops/keeper-pass.ts`). The liquidation step takes at
 * most `KEEPER_PASS_SECONDS` (two thirds of the pass's deadline unless set);
 * past it the step stops at a market and seat that the next pass starts from,
 * so the last markets of a long pass are never starved. The seats a range call
 * asks for start at `KEEPER_RANGE` and learn from compute: the next pass
 * starts at half the smallest range that ran out, and the size doubles again
 * after 30 clean passes. Once the custody meter exists, the reconcile is its
 * scan of `KEEPER_SCAN_SEATS` seats a call (2,048 unless set) and an apply per
 * risk page, in a bounded number of calls a pass. A market whose session is
 * closed (on chain or by its calendar) and reads "stale price" is said, and
 * not counted toward `KEEPER_STALE_GIVE_UP`. `KEEPER_HEALTH_FILE`, when set,
 * takes its health (`ops/bot-health.ts`): the last good pass, each market's
 * hours, each group's recorded shortfall and custody against its cap, its
 * signer's lamports and how long its last pass took.
 *
 * On the next layout the liquidation step is one account-wide sweep of the
 * table (`ops/keeper-accounts.ts`). With `KEEPER_SHARD` set to `<index>/<keepers>`,
 * several keepers split it: each sweeps its own equal run of the trader seats
 * (`shardSeats`), and the first, index 0, alone also sends the reconcile and
 * the covers. Each keeper runs with its own `KEYS_DIR`, so its own key and
 * seat, funded with the keeper-deposit target (`KEEPER_KEYFILE=<its key file>`). On
 * the current layout every keeper sweeps every seat.
 *
 * On the next layout a market whose extension holds a settlement price is
 * wound down (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9):
 * the keeper syncs it no more and, after the covers, settles its own run of
 * the table there in ranges, one `settle_wound_down_range_v4` call a market a
 * pass, until the run is walked (`ops/keeper-wind-down.ts`). A call that fails
 * is sent again by a later pass and stands as an alert, never a failed pass.
 * A range passes over a seat whose own numbers the program refuses and
 * returns those seats: the keeper reads them from each range's return data
 * (a range whose return data cannot be read counts as passed over whole),
 * goes on with the walk, sends each passed-over seat `settle_wound_down_v4`
 * once a pass, which is refused with the refusal's name, logs that name, and
 * says an ALERT naming the market and the seats while any stands, and a
 * RECOVERED line once the last is settled. The health file gives each such
 * market's seats still to settle and its passed-over seats.
 *
 * It skips preflight on the rollup and sends every pass on the rollup
 * charging nothing for its calls, so each pass it reads its signer's balance
 * there (`rollupFees`, `ops/upkeep.ts`): a fall at all is an ALERT for an
 * hour, as is a spend past `ROLLUP_SPEND_ALERT_PER_HOUR` lamports in the last
 * hour, and either holds back the ping; the health file carries `rollupFees`.
 *
 * With `KEEPER_STATUS_PORT` set, the keeper also answers a service's signed
 * status request over HTTP (`ops/keeper-status.ts`).
 *
 * The Makefile is the way in (`make rehearsal-keeper`).
 */
import {
  Connection,
  type Keypair,
  type PublicKey,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  AddressesV4,
  EXCHANGE_LAYOUT_NEXT,
  InstructionsV4,
  MARKET_STATUS,
  MeterInstructionsV4,
  ORDER_KEYS,
  ORDER_TYPE,
  OrderKeyManager,
  POOL_PAGE_NUMBERS,
  RECONCILE_SEATS_PER_CALL,
  RELEASE_SEATS_PER_CALL,
  RESULT_STATUS,
  SCAN_SEATS_PER_CALL,
  SIDE,
  SWEEP_TRIGGER_SLOTS_PER_CALL,
  TraderClient,
  accountsCursor,
  clockOf,
  decodeMarketExt,
  decodeMeter,
  decodePassedOver,
  decodeRoot4,
  decodeView,
  marketExtAddress,
  marketsWithExt,
  sizingOf,
  positionOn,
  settleWoundDown,
  settleWoundDownRange,
  viewOverflow,
  type MeterState,
  type OrderResult,
  type Root4,
} from "../sdk/dist/index.js";
import { Health, healthFile, type KeeperDepositHealth } from "./bot-health";
import {
  groupExposure,
  groupShortfalls,
  riskRows,
  sessionStatesOf,
  woundDownMarkets,
} from "./bot-reads";
import {
  DEFAULT_SCAN_SEATS,
  afterPassRanges,
  initialRangeWindow,
  meterCallsPerPass,
  meterRefusal,
  nextMeterStep,
  passBudgetSeconds,
  passOrder,
  rangesFrom,
  scanCount,
  staleAfterPass,
  staleCounted,
  startSeat,
  type MeterRefusal,
  type PassCursor,
} from "./keeper-pass";
import { CALENDAR } from "./session-calendar";
import { REOPEN_GRACE_SECONDS, marketHours } from "./session-plan";
import {
  errorLine,
  keeperKeysPath,
  keyPath,
  messageOf,
  run,
  sendingAs,
  type Target,
} from "./deployment";
import {
  HEARTBEAT_FILE_LABEL,
  HEARTBEAT_LABEL,
  at,
  heartbeatFile,
  heartbeatTo,
  heartbeatUrl,
} from "./heartbeat";
import {
  afterSweep,
  keeperStatusSettings,
  serveKeeperStatus,
  type KeeperStatusSettings,
  type SweepRecord,
} from "./keeper-status";
import {
  keeperCalls,
  nextReaps,
  reapTransactions,
  REAPS_PER_TRANSACTION,
  riskPagesOf,
  type KeeperCalls,
  type KeeperSeat,
  type ReapCursor,
} from "./keeper-layout";
import { keeperDepositCheck } from "./launch";
import {
  markOf as heldMarkOf,
  marketsWithHeaps,
  perpMarketCount as heldPerpMarketCount,
  perpMarketIds as heldPerpMarketIds,
  perpMarkets as heldPerpMarkets,
  rowAges,
  seatCapacity as heldSeatCapacity,
  type PerpMarket,
} from "./keeper-reads";
import { keepOrderKeys, keyAt, orderKeysFor, readingAs } from "./keys";
import {
  accountsLanes,
  afterAccountsCall,
  keeperShard,
  shardSeats,
  spreadLanes,
  sweepOf,
  type AccountsLane,
  type KeeperShard,
} from "./keeper-accounts";
import {
  afterSettleCall,
  afterSingleSettles,
  passedOverHealth,
  passedOverNotices,
  rangeSeats,
  refusalIn,
  returnedBy,
  seatsLeft,
  settleRangeOf,
  settleWalks,
  withPassedOver,
  type PassedOver,
  type SettleWalk,
} from "./keeper-wind-down";
import { poolAlerts, publishedSupply } from "./pool-supply";
import { botStarts } from "./program";
import { retried, send, sleep, withFullBudget } from "./sending";
import { sweepCursorOf } from "./triggercursor";
import {
  SetupError,
  afterSweepCall,
  attemptOf,
  backoffMs,
  dustAlert,
  emptySeatRefusal,
  endsSweep,
  floatAlert,
  heapRoomAlerts,
  initialSweepWindow,
  marginAlert,
  marketsOwed,
  passSteps,
  reconcileCalls,
  positiveInteger,
  releaseDue,
  pausedRefusal,
  rangesAfterFailure,
  rangeIsClear,
  restOfRange,
  retriedOnPageMismatch,
  rollupFees,
  roundErrorKind,
  seatRanges,
  slotsFullAlert,
  staleTooLong,
  MAX_DEADLINE_SECONDS,
  oneAtATime,
  passDeadlineSeconds,
  passIsSlow,
  startReaps,
  startUntilSettled,
  stillOwed,
  sweepFailed,
  sweepHealthy,
  sweepOnce,
  sweepRangeSeats,
  unwindAlert,
  unwindOrder,
  withDeadline,
  worstPriceFor,
  type Attempt,
  type SeatRange,
  type Standing,
  type SweepWindow,
} from "./upkeep";
import { AccountWatch, RollupClock } from "./watching";

type Settings = {
  status: KeeperStatusSettings | null;
  rangeSeats: number;
  releaseEveryMs: number;
  releaseRangeSeats: number;
  everySeconds: number;
  giveUpAfter: number;
  staleGiveUpSeconds: number;
  deadlineSeconds: number | null;
  healthcheck: string | null;
  heartbeatPath: string | undefined;
  passSeconds: number | null;
  scanSeats: number;
  healthPath: string | undefined;
  floatFloor: bigint | null;
  shard: KeeperShard;
};

/**
 * The least a sweep may be given, and what the read of the exchange's seat
 * count is given. A request that never answers in an outage would otherwise
 * hold the keeper for as long as it hangs; past its deadline the sweep counts
 * as failed and the next one starts. A sweep of a large table takes about a
 * round trip per `ORDER_KEYS` ranges of `KEEPER_RANGE` seats and market, so
 * unless `KEEPER_DEADLINE` names one, each sweep's deadline is the more of this
 * and two seconds for each such round on each perp market, worked out from the
 * seat capacity and market count read at its start.
 */
const DEADLINE_SECONDS = 180;

/**
 * The seats one `liquidate_range` call looks at first, unless `KEEPER_RANGE`
 * says another number. The call has the 400,000 units `extend_compute` gives:
 * on the current layout 64 seats with four takeovers measure about 250,000,
 * while 128 already exceed it; a range that runs out of compute is sent again
 * in halves, down to one seat. The next layout does not read it: a call there
 * has the whole budget and ends where its compute ends, so each market's
 * table is split into `ORDER_KEYS` parts that follow `next_start`
 * (`sweepRangeSeats`).
 */
const DEFAULT_RANGE_SEATS = 64;
/** The most takeovers one `liquidate_range` call makes before it ends. */
const TAKEOVERS_PER_CALL = 4;
/** The seats one `cover_shortfall_range` call looks at. */
const COVER_RANGE_SEATS = 256;
/** Ten minutes between release sweeps, unless `RELEASE_EVERY_MS` says another. */
const DEFAULT_RELEASE_EVERY_MS = 600_000;
/** The most a seat count, a range or a call's seats may be: the program takes 16 bits of count. */
const U16_MAX = 0xffff;

function settings(): Settings {
  return {
    status: keeperStatusSettings(process.env),
    rangeSeats: positiveInteger(
      "KEEPER_RANGE",
      process.env.KEEPER_RANGE,
      DEFAULT_RANGE_SEATS,
      U16_MAX,
    ),
    releaseEveryMs: positiveInteger(
      "RELEASE_EVERY_MS",
      process.env.RELEASE_EVERY_MS,
      DEFAULT_RELEASE_EVERY_MS,
    ),
    releaseRangeSeats: positiveInteger(
      "RELEASE_RANGE",
      process.env.RELEASE_RANGE,
      RELEASE_SEATS_PER_CALL,
      RELEASE_SEATS_PER_CALL,
    ),
    everySeconds: positiveInteger("KEEPER_EVERY", process.env.KEEPER_EVERY, 1),
    giveUpAfter: positiveInteger(
      "KEEPER_GIVE_UP",
      process.env.KEEPER_GIVE_UP,
      6,
    ),
    staleGiveUpSeconds: positiveInteger(
      "KEEPER_STALE_GIVE_UP",
      process.env.KEEPER_STALE_GIVE_UP,
      1_800,
    ),
    deadlineSeconds: process.env.KEEPER_DEADLINE
      ? positiveInteger(
          "KEEPER_DEADLINE",
          process.env.KEEPER_DEADLINE,
          null,
          MAX_DEADLINE_SECONDS,
        )
      : null,
    healthcheck: heartbeatUrl(process.env.HEALTHCHECK_URL),
    heartbeatPath: process.env.KEEPER_HEARTBEAT_FILE,
    passSeconds: process.env.KEEPER_PASS_SECONDS
      ? positiveInteger(
          "KEEPER_PASS_SECONDS",
          process.env.KEEPER_PASS_SECONDS,
          null,
          MAX_DEADLINE_SECONDS,
        )
      : null,
    scanSeats: positiveInteger(
      "KEEPER_SCAN_SEATS",
      process.env.KEEPER_SCAN_SEATS,
      DEFAULT_SCAN_SEATS,
      SCAN_SEATS_PER_CALL,
    ),
    healthPath: process.env.KEEPER_HEALTH_FILE,
    floatFloor: process.env.KEEPER_FLOAT_FLOOR_LAMPORTS
      ? BigInt(
          positiveInteger(
            "KEEPER_FLOAT_FLOOR_LAMPORTS",
            process.env.KEEPER_FLOAT_FLOOR_LAMPORTS,
            null,
          ),
        )
      : null,
    shard: keeperShard(process.env.KEEPER_SHARD),
  };
}

/**
 * With `KEEPER_FLOAT_FLOOR_LAMPORTS` set, on the release sweep's cadence,
 * reads the exchange's lamports on the rollup and says `floatAlert` when they
 * are under the floor. Resolves to whether they are. The watch holds account
 * data only, so this one balance is asked for directly, once a release cadence.
 */
async function floatShort(on: Target, floor: bigint): Promise<boolean> {
  const lamports = await on.rollup.getBalance(
    on.instructions.addresses.exchange,
  );
  const line = floatAlert(BigInt(lamports), floor);
  if (line) console.log(`${at()} ${line}`);
  return line !== null;
}

/**
 * The keeper's copy of the rollup's public accounts (`ops/watching.ts`), made
 * when it starts: the reads below take the exchange, the markets and the price
 * feeds from it, and send nothing over RPC in steady state.
 */
let rollupWatch: AccountWatch;
/** The rollup's clock, read now and then, which a risk row's age is measured against. */
let rollupClock: RollupClock;

const seatCapacity = (on: Target) =>
  heldSeatCapacity(on.instructions.addresses, rollupWatch);
const perpMarketCount = (on: Target) =>
  heldPerpMarketCount(on.instructions.addresses, rollupWatch);
const markOf = (on: Target, id: number) =>
  heldMarkOf(on.instructions.addresses, rollupWatch, id);
const perpMarkets = (on: Target, fresh = false) =>
  heldPerpMarkets(on.instructions.addresses, rollupWatch, fresh);

/** The instructions this sweep sends, for the layout the exchange reads now. */
async function callsNow(on: Target): Promise<KeeperCalls> {
  const { addresses, programId } = on.instructions;
  const { layout, ids, poolOn, extended } = await heldPerpMarketIds(
    addresses,
    rollupWatch,
  );
  const heaped = await marketsWithHeaps(programId, rollupWatch, ids, poolOn);
  return keeperCalls(on.instructions, layout, ids, poolOn, heaped, extended);
}

/**
 * Reads the root record by hand and has `calls` name the pages of the perp
 * markets it holds now (`retriedOnPageMismatch`).
 */
async function repaged(on: Target, calls: KeeperCalls): Promise<void> {
  const { addresses } = on.instructions;
  await rollupWatch.fresh([new AddressesV4(addresses.programId).root4]);
  const { ids, poolOn, extended } = await heldPerpMarketIds(
    addresses,
    rollupWatch,
  );
  calls.repage(ids, poolOn, extended);
}

/** The capacity after this sweep's read of the exchange, said when it grew. */
async function capacityNow(on: Target, before: number | null) {
  const capacity = await seatCapacity(on);
  if (before !== null && capacity > before) {
    console.log(
      `${at()} the ledger grew by ${capacity - before} seats: sweeping seats below ${capacity}`,
    );
  }
  return capacity;
}

/** Whether a save of the order key checkpoint failed during the sweep under way, which then fails. */
let checkpointFailed = false;

/** Saves the keys' places, and remembers a failed save for the sweep to fail on. */
function keptKeys(on: Target, client: TraderClient): void {
  if (!keepOrderKeys(keeperKeysPath(on), client.keys)) checkpointFailed = true;
}

/**
 * The keeper's order keys, kept for the life of the process. Every instruction
 * replaces the key it signs with, so a keeper that searched for its keys from
 * index 0 at each sweep would stop finding them past 100,000 rotations.
 */
type HeldKeys = { manager: OrderKeyManager | null };

/**
 * The keeper as a trader, signed in afresh for each sweep, since a private
 * endpoint's sign-in runs out. It signs with the same order keys as the sweep
 * before, brought in line with its view; only the first sweep after a start
 * picks them up from the checkpoint kept beside the keeper's key. A
 * sweep given up on after its deadline stops at the first check of `signal`,
 * before it touches the keys held for the next. Its calls are built by
 * `calls.client`, the `_v4` forms on the next layout. Comes with the signed-in
 * connection it reads the view through.
 */
async function signedIn(
  on: Target,
  owner: Keypair,
  held: HeldKeys,
  signal: AbortSignal,
  calls: KeeperCalls,
) {
  const reader = await readingAs(on.privateUrl, owner);
  const view = await reader.getAccountInfo(
    on.instructions.addresses.view(owner.publicKey),
  );
  signal.throwIfAborted();
  if (!view) {
    throw new SetupError(
      `The keeper ${owner.publicKey.toBase58()} has no seat. Run the setup target with KEEPER_DEPOSIT.`,
    );
  }
  const keys = orderKeysFor(
    owner.secretKey.subarray(0, 32),
    decodeView(view.data),
    keeperKeysPath(on),
    held.manager,
  );
  held.manager = keys;
  if (keys.recovering) {
    console.log(
      "The keeper's order keys have no history yet: waiting one cooldown before the first call.",
    );
    await keys.waitUntilReady(signal);
  }
  const client = new TraderClient(
    await sendingAs(on, owner),
    reader,
    owner.publicKey,
    keys,
    on.instructions.programId,
    { push: false, instructions: calls.client },
  );
  await client.ready();
  return { client, reader };
}

/** What a `liquidate_range` call came to, as one line; `orderSeq` is where it stopped. */
function described(
  range: SeatRange,
  attempt: Attempt,
  result: OrderResult,
  marketId: number,
): string {
  const seats = `seats ${range.start} to ${range.start + range.count - 1}`;
  const stoppedAt = Number(result.orderSeq);
  if (attempt === "margin insufficient") return marginAlert(stoppedAt);
  if (attempt === "slots full") return slotsFullAlert(marketId);
  if (result.code === 0) return `${seats}: ${attempt}`;
  return (
    `${seats}: ${result.code} takeovers, took ${result.filled} lots for ${result.filledNotional} quote atoms, ` +
    `cancelled ${result.cancelled} of their orders, insurance and fees paid ${result.fee}, ${result.rested} left uncovered`
  );
}

/**
 * Closes what the keeper holds on a market with one reduce-only order inside
 * the band (`unwindOrder`), read from its own view after a sync. Trouble with
 * the order is an alert line and never an error, so a position the market will
 * not take back does not count as a failed sweep; a read that fails does throw,
 * like any other read of a sweep. `afterTakeover` says a takeover just left the
 * position, which is when a position too small for any order is worth a line.
 * Resolves to whether an alert stands: a position is left that was not closed.
 */
async function unwound(
  on: Target,
  client: TraderClient,
  market: PerpMarket,
  signal: AbortSignal,
  afterTakeover: boolean,
): Promise<boolean> {
  signal.throwIfAborted();
  await client.syncView(market.id);
  signal.throwIfAborted();
  const held = positionOn((await client.view()).snapshot.seat, market.id).base;
  const unwind = unwindOrder(held, await markOf(on, market.id), market.params);
  if (unwind.kind === "flat") return false;
  const lots = held > 0n ? held : -held;
  if (unwind.kind === "dust") {
    console.log(`${at()} ${dustAlert(market.id, held, afterTakeover)}`);
    return true;
  }
  signal.throwIfAborted();
  let placed;
  try {
    placed = await client.placeOrder(market.id, {
      side: unwind.side,
      orderType: ORDER_TYPE.market,
      price: unwind.price,
      size: unwind.size,
      reduceOnly: true,
    });
  } catch (error) {
    signal.throwIfAborted();
    console.log(`${at()} ${unwindAlert(market.id, held, errorLine(error))}`);
    return true;
  }
  keptKeys(on, client);
  if (placed.outcome !== "placed") {
    const why =
      placed.outcome === "unknown"
        ? "the order's outcome is not known yet"
        : "the order expired without running";
    console.log(`${at()} ${unwindAlert(market.id, held, why)}`);
    return true;
  }
  const { status, code, filled, filledNotional, fee } = placed.result;
  console.log(
    `${at()} market ${market.id} unwind: ${unwind.side === SIDE.ask ? "sold" : "bought"} ${filled} of ${lots} lots for ${filledNotional} quote atoms, ` +
      `fee ${fee}, no worse than ${unwind.price} per lot`,
  );
  const left = held > 0n ? held - filled : held + filled;
  if (left !== 0n) {
    const why =
      status === RESULT_STATUS.refused
        ? `the program refused the order, error ${6000 + code}`
        : `${filled} of ${lots} lots filled inside the price limit`;
    console.log(`${at()} ${unwindAlert(market.id, left, why)}`);
  }
  return left !== 0n;
}

/**
 * One sweep of one market over the whole table, `ORDER_KEYS` ranges at a time
 * at the mark read just before each batch, until done or a stale price (or a
 * keeper seat with no slot left for the market) ends it. A range a call left
 * unfinished is sent again from where it stopped, and one that ran out of
 * compute is sent again as its two halves (`rangesAfterFailure`), down to one
 * seat; only a failure that halving cannot help counts as failed. Resolves to what the calls
 * came to, counted, and whether an alert stands: a seat the keeper's margin
 * could not take, or a position it could not close. The order keys' places are
 * saved after each batch, so a restart is never more than a batch behind them.
 * A sweep given up on stops before its next batch. A call the program refuses
 * `RiskPageMismatch` (a perp market created on a new page since the sweep read
 * the root record) is sent once more after `calls` names the pages anew.
 */
async function swept(
  on: Target,
  client: TraderClient,
  calls: KeeperCalls,
  market: PerpMarket,
  capacity: number,
  rangeSeats: number,
  signal: AbortSignal,
  bound: { fromSeat: number; endsAtMs: number } = {
    fromSeat: 0,
    endsAtMs: Infinity,
  },
): Promise<{
  counts: Map<string, number>;
  alert: boolean;
  outOfCompute: number[];
  stoppedAt: number | null;
}> {
  const began = Date.now();
  let alert = false;
  const counts = new Map<string, number>();
  const counted = (what: string, by = 1) =>
    counts.set(what, (counts.get(what) ?? 0) + by);
  const pending = rangesFrom(seatRanges(capacity, rangeSeats), bound.fromSeat);
  const outOfCompute: number[] = [];
  let stoppedAt: number | null = null;
  let mark = market.mark;
  while (pending.length > 0) {
    signal.throwIfAborted();
    if (Date.now() >= bound.endsAtMs) {
      stoppedAt = Math.min(...pending.map(({ start }) => start));
      console.log(
        `${at()} market ${market.id}: the pass's liquidation time is spent, so the sweep stops at seat ${stoppedAt} and the next pass resumes there`,
      );
      break;
    }
    mark = await markOf(on, market.id);
    signal.throwIfAborted();
    const batch = pending.splice(0, ORDER_KEYS);
    const halves: SeatRange[] = [];
    const results = await Promise.all(
      batch.map((range) =>
        retriedOnPageMismatch(
          () =>
            client.liquidateRange(market.id, {
              ...range,
              size: market.params.openInterestCap,
              worstPrice: worstPriceFor(mark),
              maxTakeovers: TAKEOVERS_PER_CALL,
            }),
          () => repaged(on, calls),
        )
          .then((result) => {
            const attempt = attemptOf(result.status);
            if (result.code > 0) counted("liquidated", result.code);
            else if (attempt === "nothing to liquidate")
              counted("ranges clear");
            else counted(attempt);
            if (result.code > 0 || attempt !== "nothing to liquidate") {
              console.log(
                `${at()} market ${market.id} ${described(range, attempt, result, market.id)}`,
              );
            }
            if (attempt === "margin insufficient" || attempt === "slots full") {
              alert = true;
            }
            return { range, result, attempt };
          })
          .catch((error: Error) => {
            const seats = `seats ${range.start} to ${range.start + range.count - 1}`;
            const again = rangesAfterFailure(range, error.message);
            if (again.length > 0) {
              counted("halved");
              outOfCompute.push(range.count);
              halves.push(...again);
              console.log(
                `${at()} market ${market.id} ${seats}: out of compute, sent again as ${again.map(({ count }) => count).join(" and ")} seats`,
              );
              return null;
            }
            if (pausedRefusal(error.message)) {
              counted("paused");
              console.log(
                `${at()} market ${market.id} ${seats}: the exchange is paused, so liquidation is refused: expected`,
              );
              return null;
            }
            counted("failed");
            console.log(
              `${at()} market ${market.id} ${seats}: failed, ${errorLine(error)}`,
            );
            return null;
          }),
      ),
    );
    keptKeys(on, client);
    const finished = results.flatMap((each) => (each === null ? [] : [each]));
    if (finished.some(({ result }) => result.code > 0)) {
      if (await unwound(on, client, market, signal, true)) alert = true;
    }
    const ended = finished.find(({ attempt }) => endsSweep(attempt));
    if (ended) {
      console.log(
        `${at()} market ${market.id}: ${ended.attempt}, so the sweep of this market ends`,
      );
      break;
    }
    const rests = finished.flatMap(({ range, result }) => {
      const rest = restOfRange(range, result);
      return rest === null ? [] : [rest];
    });
    pending.unshift(...halves, ...rests);
  }
  const summary = [...counts]
    .map(([what, count]) => `${count} ${what}`)
    .join(", ");
  console.log(
    `${at()} market ${market.id} swept in ${Date.now() - began} ms, last at mark ${mark}: ${summary || "nothing tried"}`,
  );
  return { counts, alert, outOfCompute, stoppedAt };
}

/**
 * The next layout's sweep: one account-wide pass over the seats from
 * `bound.fromSeat` to below `bound.toSeat` (`ops/keeper-accounts.ts`), `ORDER_KEYS`
 * lanes in flight, each call valuing a seat once for all its markets and acting
 * on one of `markets`, which the keeper may act on: none paused or without a
 * mark. A market whose call ends at "stale price" is acted on no more this pass
 * and is among `stale`; the seats due on it are tried on their other markets. A
 * call that ran out of compute is sent again as its two halves, a refused one
 * counts as `swept` counts it, and the pass stops at its time as a market's
 * sweep does. The keeper's position is unwound on every market a batch took
 * over on.
 */
async function sweptAccounts(
  on: Target,
  client: TraderClient,
  calls: KeeperCalls,
  markets: PerpMarket[],
  signal: AbortSignal,
  bound: { fromSeat: number; toSeat: number; endsAtMs: number },
): Promise<{
  counts: Map<string, number>;
  alert: boolean;
  outOfCompute: number[];
  stoppedAt: number | null;
  stale: number[];
}> {
  const began = Date.now();
  let alert = false;
  let sent = 0;
  const counts = new Map<string, number>();
  const counted = (what: string, by = 1) =>
    counts.set(what, (counts.get(what) ?? 0) + by);
  const byId = new Map(markets.map((market) => [market.id, market]));
  const usable = markets.map(({ id }) => id).sort((a, b) => a - b);
  const stale: number[] = [];
  const outOfCompute: number[] = [];
  let stoppedAt: number | null = null;
  let pending = accountsLanes(
    bound.fromSeat,
    bound.toSeat,
    ORDER_KEYS,
    usable[0],
  );
  while (pending.length > 0 && usable.length > 0) {
    signal.throwIfAborted();
    if (Date.now() >= bound.endsAtMs) {
      stoppedAt = Math.min(...pending.map(({ start }) => start));
      console.log(
        `${at()} the pass's liquidation time is spent, so the account-wide sweep stops at seat ${stoppedAt} and the next pass resumes there`,
      );
      break;
    }
    const batch = spreadLanes(pending, ORDER_KEYS);
    const marks = new Map<number, bigint>();
    for (const id of new Set(batch.map(({ acting }) => acting))) {
      marks.set(id, await markOf(on, id));
    }
    signal.throwIfAborted();
    sent += batch.length;
    const results = await Promise.all(
      batch.map((lane) => {
        const market = byId.get(lane.acting) as PerpMarket;
        const seats = `seats ${lane.start} to ${lane.start + lane.count - 1}`;
        return retriedOnPageMismatch(
          () =>
            client.liquidateAccounts(
              market.id,
              sweepOf(
                lane,
                market.params.openInterestCap,
                worstPriceFor(marks.get(market.id) as bigint),
                TAKEOVERS_PER_CALL,
              ),
            ),
          () => repaged(on, calls),
        )
          .then((result) => {
            const attempt = attemptOf(result.status);
            if (result.code > 0) counted("liquidated", result.code);
            else if (attempt === "nothing to liquidate") counted("calls clear");
            else counted(attempt);
            if (result.code > 0 || attempt !== "nothing to liquidate") {
              const stoppedAt = BigInt(
                accountsCursor(result.orderSeq).nextStart,
              );
              console.log(
                `${at()} market ${market.id} ${described(lane, attempt, { ...result, orderSeq: stoppedAt }, market.id)}`,
              );
            }
            if (attempt === "margin insufficient" || attempt === "slots full") {
              alert = true;
            }
            return { lane, result, attempt, halves: [] as AccountsLane[] };
          })
          .catch((error: Error) => {
            const again = rangesAfterFailure(lane, error.message);
            if (again.length > 0) {
              counted("halved");
              outOfCompute.push(lane.count);
              console.log(
                `${at()} market ${market.id} ${seats}: out of compute, sent again as ${again.map(({ count }) => count).join(" and ")} seats`,
              );
              const [lower, upper] = again;
              return {
                lane,
                result: null,
                attempt: null,
                halves: [
                  { ...lane, ...lower },
                  { ...upper, fromMarket: 0, acting: lane.acting },
                ],
              };
            }
            if (pausedRefusal(error.message)) {
              counted("paused");
              console.log(
                `${at()} ${seats}: the exchange is paused, so liquidation is refused: expected`,
              );
            } else {
              counted("failed");
              console.log(
                `${at()} market ${market.id} ${seats}: failed, ${errorLine(error)}`,
              );
            }
            return { lane, result: null, attempt: null, halves: [] };
          });
      }),
    );
    keptKeys(on, client);
    for (const { lane, attempt } of results) {
      if (attempt !== "stale price" || !usable.includes(lane.acting)) continue;
      usable.splice(usable.indexOf(lane.acting), 1);
      stale.push(lane.acting);
      console.log(
        `${at()} market ${lane.acting}: stale price, so nothing more is taken over on it this pass`,
      );
    }
    const tookOver = new Set(
      results.flatMap(({ lane, result }) =>
        result !== null && result.code > 0 ? [lane.acting] : [],
      ),
    );
    for (const id of tookOver) {
      if (await unwound(on, client, byId.get(id) as PerpMarket, signal, true)) {
        alert = true;
      }
    }
    pending = results.flatMap(({ lane, result, halves }) => {
      if (result === null) return halves;
      const after = afterAccountsCall(lane, result, usable);
      return after === null ? [] : [after];
    });
  }
  const summary = [...counts]
    .map(([what, count]) => `${count} ${what}`)
    .join(", ");
  console.log(
    `${at()} seats ${bound.fromSeat} to ${bound.toSeat - 1} swept account-wide in ${Date.now() - began} ms, ${sent} calls: ${summary || "nothing tried"}`,
  );
  return { counts, alert, outOfCompute, stoppedAt, stale };
}

/**
 * Gives back the empty seats of the table, `rangeSeats` at a time, with
 * `release_empty_seats`. It runs beside the liquidation sweep and is not part
 * of it: a call that fails is said and the next range goes on, since the
 * seats it missed are looked at again by the next release sweep. On the next
 * layout it sends `release_empty_seats_v4`, which gives back the seats emptied
 * by a liquidation, a cover or anything else but a withdrawal.
 */
async function released(
  on: Target,
  owner: Keypair,
  capacity: number,
  rangeSeats: number,
): Promise<void> {
  const calls = await callsNow(on);
  const began = Date.now();
  const sender = await sendingAs(on, owner);
  let failed = 0;
  const ranges = seatRanges(capacity, rangeSeats);
  for (const { start, count } of ranges) {
    await send(
      sender,
      withFullBudget(calls.release(owner.publicKey, start, count)),
      owner,
    ).catch((error: Error) => {
      failed += 1;
      console.log(
        `${at()} release of seats ${start} to ${start + count - 1} failed: ${errorLine(error)}`,
      );
    });
  }
  console.log(
    `${at()} release sweep of seats below ${capacity}: ${ranges.length - failed} of ${ranges.length} calls in ${Date.now() - began} ms`,
  );
}

/**
 * While the pool is on, with the release sweep's cadence, has the program copy
 * the eight pool pages' supply into the root record (`publish_pool_supply_v4`,
 * since a page is sealed and only the program reads it), reads it there, and
 * says the alerts of `poolAlerts`: one for each page the root record says runs
 * low, which it says until the page grows, and one when no page's supply can be
 * read. Resolves to
 * whether there is any, which stands as an alert until the next read. A
 * publish that fails leaves only an older figure, which is not read.
 */
async function poolPagesLow(on: Target, owner: Keypair): Promise<boolean> {
  const { addresses, programId } = on.instructions;
  if (!(await heldPerpMarketIds(addresses, rollupWatch)).poolOn) return false;
  const next = new AddressesV4(programId);
  const published = await send(
    await sendingAs(on, owner),
    new InstructionsV4(programId).publishPoolSupply(),
    owner,
  )
    .then(() => true)
    .catch((error: Error) => {
      console.log(
        `${at()} publishing the pool pages' supply failed: ${errorLine(error)}`,
      );
      return false;
    });
  let root: Root4 | null = null;
  if (published) {
    await rollupWatch.fresh([next.root4]);
    const account = await rollupWatch.get(next.root4);
    root = account ? decodeRoot4(account.data) : null;
  }
  const alerts = poolAlerts(
    POOL_PAGE_NUMBERS.map((page) => publishedSupply(page, root)),
  );
  for (const line of alerts) console.log(`${at()} ${line}`);
  return alerts.length > 0;
}

/**
 * On the next layout, reads the root record and says `heapRoomAlerts` for a ledger of
 * `capacity` seats: one line for each perp market whose trigger heap has less than
 * `HEAP_SPARE_MARGIN` entries beyond two a seat. Resolves to whether there is any.
 */
async function heapsShort(on: Target, capacity: number): Promise<boolean> {
  const { addresses, programId } = on.instructions;
  const { layout } = await heldPerpMarketIds(addresses, rollupWatch);
  if (layout !== EXCHANGE_LAYOUT_NEXT) return false;
  const root4 = new AddressesV4(programId).root4;
  await rollupWatch.fresh([root4]);
  const account = await rollupWatch.get(root4);
  if (!account) throw new SetupError("The root record is not in the rollup.");
  const alerts = heapRoomAlerts(decodeRoot4(account.data), capacity);
  for (const line of alerts) console.log(`${at()} ${line}`);
  return alerts.length > 0;
}

/**
 * RULES 8.6: while a market records a shortfall, sends the calls that read the
 * whole table, one per transaction, for each range of markets the layout
 * reconciles in (`reconcileRanges`: the one call on the current layout, one per
 * risk page of an owed market on the next). The sweep's cursor is kept on
 * chain, so each pass advances a sweep and one from idle completes within the
 * pass for each range. A call that fails is said and the rest of the pass goes
 * on. On the next layout a range whose markets record nothing any more (its
 * record came down earlier in the pass, or a cover cleared it) is refused
 * `NoShortfallRecorded`, which ends that range's calls and is no failure.
 * Resolves to whether any of it failed.
 */
async function reconciled(
  on: Target,
  owner: Keypair,
  markets: PerpMarket[],
  owed: number[],
  capacity: number,
  signal: AbortSignal,
  scanSeats: number,
): Promise<boolean> {
  let failed = false;
  const built = await callsNow(on);
  const sender = await sendingAs(on, owner);
  if (built.meter && (await meterNow(on))?.ready) {
    return reconciledByMeter(
      on,
      owner,
      built.meter,
      capacity,
      signal,
      scanSeats,
    );
  }
  const calls = reconcileCalls(capacity);
  const ranges = built.reconcileRanges(
    markets.map(({ id }) => id),
    owed,
    RECONCILE_SEATS_PER_CALL,
  );
  for (const [index, instruction] of ranges.entries()) {
    for (let call = 1; call <= calls; call += 1) {
      signal.throwIfAborted();
      const clear = await send(sender, withFullBudget(instruction), owner).then(
        () => false,
        (error: Error) => {
          if (rangeIsClear(error.message)) return true;
          failed = true;
          console.log(
            `${at()} reconcile call ${call} of ${calls}, range ${index + 1} of ${ranges.length}, failed: ${errorLine(error)}`,
          );
          return false;
        },
      );
      if (clear) {
        console.log(
          `${at()} reconcile range ${index + 1} of ${ranges.length}: no market in it records a shortfall now, its calls stop`,
        );
        break;
      }
    }
  }
  return failed;
}

/**
 * On the next layout, the markets whose hours are closed now (their session
 * on chain, or their calendar), whose staleness the keeper does not give up
 * on, and what the health file says of the pass: each extended market's
 * hours, and, when `withHealth`, each group's recorded shortfall and custody
 * against its cap. Nothing on the current layout.
 */
async function closedNow(
  on: Target,
  health: Health,
  withHealth: boolean,
): Promise<Set<number>> {
  const { programId, addresses } = on.instructions;
  const root4 = await rollupWatch.get(new AddressesV4(programId).root4);
  if (!root4) return new Set();
  const { ids } = await heldPerpMarketIds(addresses, rollupWatch);
  const rows = await riskRows(programId, rollupWatch, ids);
  const extended = new Set(marketsWithExt(root4.data));
  await rollupClock.ready();
  const clock = rollupClock.seconds();
  const closed = new Set<number>();
  for (const state of sessionStatesOf(rows)) {
    if (!extended.has(state.marketId)) continue;
    const hours = marketHours(
      state,
      CALENDAR,
      clock,
      Date.now(),
      REOPEN_GRACE_SECONDS,
    );
    if (hours === "closed") closed.add(state.marketId);
    health.market(state.marketId, { hours });
  }
  if (withHealth) {
    health.shortfalls(groupShortfalls(rows));
    const sizing = sizingOf(root4.data);
    if (sizing.keeperSteps > 0) {
      const wound = await woundDownMarkets(programId, rollupWatch, [
        ...extended,
      ]);
      health.exposure(
        groupExposure(
          new Map([...rows].filter(([id]) => !wound.has(id))),
          sizing,
          fundedInsurance(on),
        ),
      );
    }
    const meter = await meterNow(on);
    health.custodyOf(meter?.booked ?? null, meter?.cap ?? null);
  }
  return closed;
}

/**
 * The insurance the deployment funded, which the group rooms are sized from,
 * or null where none is recorded and none is set: the fee income since is not
 * counted, so a room read from it is a floor.
 */
function fundedInsurance(on: Target): bigint | null {
  try {
    return on.insurance;
  } catch {
    return null;
  }
}

/** The custody meter as the rollup holds it now, or null where it does not exist. */
async function meterNow(on: Target): Promise<MeterState | null> {
  const { meter } = new MeterInstructionsV4(on.instructions.programId);
  await rollupWatch.fresh([meter]);
  const account = await rollupWatch.get(meter);
  return account ? decodeMeter(account.data) : null;
}

/** The scan's window, kept between passes: it halves when a scan runs out of compute and is won back after clean scans. */
let scanWindow: SweepWindow | null = null;

/** What a scan came to, for its window. */
const scanResult = (
  refusal: { kind: MeterRefusal } | null,
): "ok" | "compute" | "failed" => {
  if (refusal === null) return "ok";
  return refusal.kind === "compute" ? "compute" : "failed";
};

/**
 * Once the custody meter exists, the reconcile that replaces the range form
 * (docs/next-layout/02-money-margin-and-liquidation.md, 10.7): scans of the
 * seats until the sweep is set, then one apply per risk page in the order the
 * meter names, each read fresh from the meter before it is sent, at most
 * `meterCallsPerPass` calls a pass. The sweep's cursor is kept on chain, so a
 * pass that stops at its bound is resumed by the next. A scan that runs out of
 * compute is sent again at half; a sweep pending or an apply out of order
 * (another caller moved the meter) reads the meter again; nothing recorded
 * any more ends it. Resolves to whether any of it failed.
 */
async function reconciledByMeter(
  on: Target,
  owner: Keypair,
  meter: NonNullable<KeeperCalls["meter"]>,
  capacity: number,
  signal: AbortSignal,
  scanSeats: number,
): Promise<boolean> {
  const sender = await sendingAs(on, owner);
  const { ids } = await heldPerpMarketIds(
    on.instructions.addresses,
    rollupWatch,
  );
  scanWindow ??= initialSweepWindow(scanSeats);
  const most = meterCallsPerPass(capacity, scanSeats, ids);
  let applied = false;
  for (let call = 1; call <= most; call += 1) {
    signal.throwIfAborted();
    const state = await meterNow(on);
    if (!state) throw new SetupError("The custody meter is not in the rollup.");
    const step = nextMeterStep(state, scanCount(scanWindow.slots));
    if (step.kind === "scan" && applied) return false;
    const instruction =
      step.kind === "scan" ? meter.scan(step.count) : meter.apply(step.page);
    const refusal = await send(sender, withFullBudget(instruction), owner).then(
      () => null,
      (error: Error) => ({ kind: meterRefusal(error.message), error }),
    );
    if (step.kind === "scan") {
      scanWindow = afterSweepCall(scanWindow, scanResult(refusal), scanSeats);
    } else if (refusal === null) {
      applied = true;
    }
    if (refusal === null || refusal.kind === "reread") continue;
    if (refusal.kind === "compute" && step.kind === "scan") {
      console.log(
        `${at()} reconcile scan of ${step.count} seats ran out of compute: the next asks for ${scanWindow.slots}`,
      );
      continue;
    }
    if (refusal.kind === "clear") {
      console.log(
        `${at()} reconcile: no market records a shortfall now, the meter's sweep stops`,
      );
      return false;
    }
    console.log(
      `${at()} reconcile ${step.kind === "scan" ? `scan of ${step.count} seats` : `apply of page ${step.page}`} failed: ${errorLine(refusal.error)}`,
    );
    return true;
  }
  console.log(
    `${at()} reconcile: ${most} meter calls this pass, the most it sends; the next pass resumes where the meter stands`,
  );
  return false;
}

/**
 * On the next layout, one `sync_price_v4` for each perp market in `markets`
 * whose risk row has passed half its max price age (`ops/keeper-layout.ts`),
 * sent before the liquidation sweep: a seat that holds a position on a market
 * with a stale row cannot be liquidated on any market. A sync the program
 * refuses (the bound account has published nothing newer) is said and the
 * sweep goes on; that market's own sweep then ends at "stale price", which the
 * keeper already counts.
 */
async function refreshed(
  on: Target,
  owner: Keypair,
  calls: KeeperCalls,
  markets: PerpMarket[],
  signal: AbortSignal,
): Promise<void> {
  if (!calls.refreshes) return;
  await rollupClock.ready();
  const rows = await rowAges(
    on.instructions.addresses,
    rollupWatch,
    markets.map(({ id }) => id),
  );
  const refreshes = calls.refreshes(rows, rollupClock.seconds());
  if (refreshes.length === 0) return;
  const sender = await sendingAs(on, owner);
  for (const { marketId, sync } of refreshes) {
    signal.throwIfAborted();
    await send(sender, sync, owner)
      .then(() => console.log(`${at()} market ${marketId}: risk row refreshed`))
      .catch((error: Error) =>
        console.log(
          `${at()} market ${marketId}: risk row refresh failed, ${errorLine(error)}`,
        ),
      );
  }
}

/**
 * On the next layout with the pool on, the reaps of the keeper's own seat that
 * free a slot listing an exit that protects nothing (`ops/keeper-layout.ts`),
 * inline or in the pool, in one transaction while they fit one: a takeover never
 * uses such a slot. Started beside the liquidation sweep and not waited for
 * (`startReaps`), so a reap that fails or hangs neither stops nor delays a
 * liquidation; a takeover that finds no slot meanwhile ends that market's sweep
 * at "slots full", which the keeper already alerts on. One batch is in flight at
 * a time (`ownReapsInFlight`): a sweep while one hangs sends none of its own.
 */
async function reapedOwn(
  on: Target,
  owner: Keypair,
  calls: KeeperCalls,
  seat: KeeperSeat,
  seatIndex: number,
): Promise<void> {
  const reaps = calls.ownReaps(seat, seatIndex);
  if (reaps.length === 0) return;
  await ownReapsInFlight(async () => {
    await reapsSent(
      on,
      owner,
      reaps.map(({ reap }) => reap),
    );
    console.log(
      `${at()} own stale exits reaped on markets ${reaps.map(({ marketId }) => marketId).join(", ")}`,
    );
  });
}

const ownReapsInFlight = oneAtATime();

/** Where the keeper's pass over other seats' exits goes on from, and whether one is in flight. */
const otherReapsAt: { cursor: ReapCursor; inFlight: boolean } = {
  cursor: { seat: 0, market: 0 },
  inFlight: false,
};

/**
 * One step of the keeper's pass over other seats' exits on the next layout with
 * the pool on: the next `REAPS_PER_TRANSACTION` (seat, market) pairs
 * (`nextReaps`) in one transaction. Each releases a seat's exits that no
 * longer protect a position, which frees its slot and heap entry; one that finds
 * none changes nothing. Started beside the liquidation sweep and not waited for
 * (`startReaps`); a step still in flight makes the next sweep skip its own, and
 * the cursor moves on whether the step lands or not, so a pair that fails is
 * tried again on the next walk.
 */
async function reapedOthers(
  on: Target,
  owner: Keypair,
  calls: KeeperCalls,
  capacity: number,
  own: number | null,
): Promise<void> {
  if (otherReapsAt.inFlight) return;
  const { pairs, cursor } = nextReaps(
    otherReapsAt.cursor,
    capacity,
    own,
    calls.heaped,
    REAPS_PER_TRANSACTION,
  );
  otherReapsAt.cursor = cursor;
  const reaps = calls.otherReaps(pairs);
  if (reaps.length === 0) return;
  otherReapsAt.inFlight = true;
  try {
    await reapsSent(on, owner, reaps);
  } finally {
    otherReapsAt.inFlight = false;
  }
}

/** Sends `reaps` as the keeper, in the transactions `reapTransactions` packs them into, one after another. */
async function reapsSent(
  on: Target,
  owner: Keypair,
  reaps: TransactionInstruction[],
): Promise<void> {
  const sender = await sendingAs(on, owner);
  for (const transaction of reapTransactions(reaps)) {
    await send(sender, transaction, owner);
  }
}

/**
 * On the next layout, the markets the root record lists with an extension
 * whose extension holds a settlement price: the wound-down markets, which
 * nothing syncs or trades again. None on the current layout.
 */
async function woundDownNow(on: Target): Promise<number[]> {
  const { programId, addresses } = on.instructions;
  const { layout, extended } = await heldPerpMarketIds(addresses, rollupWatch);
  if (layout !== EXCHANGE_LAYOUT_NEXT) return [];
  const exts = await Promise.all(
    extended.map((id) => rollupWatch.get(marketExtAddress(programId, id))),
  );
  return extended.filter((_, at) => {
    const ext = exts[at];
    return ext !== null && decodeMarketExt(ext.data).windDown.price !== 0n;
  });
}

/** The keeper's walks over its run of the table on the wound-down markets, kept between passes. */
let settling: SettleWalk[] = [];
/** The alerts on the seats those walks' ranges passed over, by market. */
let passedOverAlerts = new Map<number, Standing<PassedOver[]>>();

/**
 * The seats a landed `settle_wound_down_range_v4` passed over, from the return
 * data its transaction's log shows. Throws when the rollup does not show the
 * log, or shows it truncated.
 */
async function passedOverBy(
  connection: Connection,
  signature: string,
  programId: PublicKey,
): Promise<number[]> {
  const shown = await retried(() =>
    connection.getTransaction(signature, {
      commitment: "confirmed",
      maxSupportedTransactionVersion: 0,
    }),
  );
  const logs = shown?.meta?.logMessages;
  if (!logs) throw new Error("the rollup does not show the transaction's log");
  const data = returnedBy(logs, programId.toBase58());
  if (data === null) throw new Error("the transaction's log is truncated");
  return decodePassedOver(data);
}

/**
 * One `settle_wound_down_range_v4` call for each market of `windingDown` whose
 * walk over the keeper's run of the table is not done (`ops/keeper-wind-down.ts`),
 * naming every perp market's risk page, and the pool's once it is on; the
 * seats a call passed over, read from its return data, stay on the walk, and
 * every seat of a call whose return data cannot be read does. Then one
 * `settle_wound_down_v4` for each seat a walk holds passed over, which logs
 * the refusal's name. A call that fails is said and sent again by a later
 * pass; it stands as an alert, as a passed-over seat does, and never fails
 * the pass, since a keeper that stopped for it would leave nobody liquidating.
 * Resolves to whether a range call failed or a passed-over seat stands.
 */
async function settledWoundDown(
  on: Target,
  owner: Keypair,
  windingDown: number[],
  run: { from: number; to: number },
  everyMs: number,
  signal: AbortSignal,
): Promise<boolean> {
  settling = settleWalks(settling, windingDown, run.from);
  const { programId, addresses } = on.instructions;
  const { ids, poolOn } = await heldPerpMarketIds(addresses, rollupWatch);
  const accounts = {
    riskPages: riskPagesOf(ids),
    poolPages: poolOn ? POOL_PAGE_NUMBERS : undefined,
    programId,
  };
  const sender = await sendingAs(on, owner);
  let failed = false;
  for (const [index, walk] of settling.entries()) {
    const range = settleRangeOf(walk, run.to, Date.now());
    if (range === null) continue;
    signal.throwIfAborted();
    const seats = `seats ${range.start} to ${range.start + range.count - 1}`;
    const say = (line: string) =>
      console.log(`${at()} market ${walk.marketId} is wound down: ${line}`);
    let failure: string | null = null;
    let passedOver: number[] = [];
    try {
      const signature = await send(
        sender,
        withFullBudget(
          settleWoundDownRange(
            walk.marketId,
            range.start,
            range.count,
            accounts,
          ),
        ),
        owner,
      );
      passedOver = await passedOverBy(sender, signature, programId).catch(
        (error: unknown) => {
          say(
            `the seats the settlement of ${seats} passed over cannot be read (${errorLine(error)}), so each of them is settled alone`,
          );
          return rangeSeats(range);
        },
      );
    } catch (error) {
      failed = true;
      failure = messageOf(error);
      say(`the settlement of ${seats} failed, ${errorLine(error)}`);
    }
    settling[index] = withPassedOver(
      afterSettleCall(walk, range, failure, Date.now(), everyMs),
      passedOver,
    );
    if (failure === null) {
      say(
        `${seats} settled${passedOver.length > 0 ? ` but for ${passedOver.length} passed over` : ""}, ${seatsLeft(settling[index], run.to)} left`,
      );
    }
  }
  for (const [index, walk] of settling.entries()) {
    const outcomes = new Map<number, string | null>();
    try {
      for (const { seat } of walk.passedOver) {
        signal.throwIfAborted();
        outcomes.set(
          seat,
          await send(
            sender,
            withFullBudget(settleWoundDown(walk.marketId, seat, accounts)),
            owner,
          ).then(
            () => null,
            (error: Error) => refusalIn(error.message) ?? errorLine(error),
          ),
        );
      }
    } finally {
      const settled = afterSingleSettles(walk, outcomes);
      settling[index] = settled.walk;
      for (const line of settled.lines) console.log(`${at()} ${line}`);
    }
  }
  const notices = passedOverNotices(passedOverAlerts, settling, Date.now());
  passedOverAlerts = notices.after;
  for (const line of notices.lines) console.log(`${at()} ${line}`);
  return failed || passedOverAlerts.size > 0;
}

/**
 * RULES 8, step 6: covers every flat seat in debt on each market that records
 * a shortfall. Resolves to whether any of it failed.
 */
async function covered(
  on: Target,
  owner: Keypair,
  markets: PerpMarket[],
  capacity: number,
  signal: AbortSignal,
): Promise<boolean> {
  const owed = marketsOwed(
    markets.map(({ id, params }) => ({
      id,
      uncoveredShortfall: params.uncoveredShortfall,
    })),
  );
  if (owed.length === 0) return false;
  let failed = false;
  const failure = (what: string) => (error: Error) => {
    failed = true;
    console.log(`${at()} ${what} failed: ${errorLine(error)}`);
  };
  const shortfall = (of: PerpMarket[], id: number) =>
    of.find((market) => market.id === id)?.params.uncoveredShortfall;
  const calls = await callsNow(on);
  const sender = await sendingAs(on, owner);
  for (const id of owed) {
    console.log(
      `${at()} market ${id} records a shortfall of ${shortfall(markets, id)}: covering every seat`,
    );
    for (const { start, count } of seatRanges(capacity, COVER_RANGE_SEATS)) {
      signal.throwIfAborted();
      await send(
        sender,
        withFullBudget(calls.coverShortfallRange(id, start, count)),
        owner,
      ).catch(
        failure(`market ${id} cover of seats ${start} to ${start + count - 1}`),
      );
    }
  }
  const { markets: after } = await perpMarkets(on, true);
  for (const id of owed) {
    console.log(
      `${at()} market ${id} records ${shortfall(after, id)} after covering`,
    );
  }
  return failed;
}

/**
 * Upkeep: one `sweep_triggers` call on each perp market, which reads the next
 * slots of its trigger book from the cursor the book keeps, up to the
 * market's window in `windows`. A call may stop before its window (it has a
 * budget of heap changes) and the book resumes at the first slot it did not
 * finish; where the book can be read the keeper says so. A call that runs out
 * of compute reverts whole, so the market's window is halved for the next
 * pass and the same window is never sent twice; a window that has gone through
 * a number of calls in a row doubles back. A call that fails is said and the
 * next market goes on; a connection that cannot be made is said once and skips
 * the calls. Resolves to whether any of it failed, which stands as an alert
 * and not as a failed sweep. The keeper starts it after the liquidation sweep
 * without waiting for it (one at a time, under its own deadline), so slow
 * sends here never delay the next sweep; only an overrun of that deadline
 * throws. The next layout has no trigger book to sweep, so there it sends
 * nothing.
 */
async function triggersSwept(
  on: Target,
  owner: Keypair,
  markets: PerpMarket[],
  windows: Map<number, SweepWindow>,
  capacity: number,
  signal: AbortSignal,
): Promise<boolean> {
  if (!(await callsNow(on)).upkeep) return false;
  let sender: Connection;
  try {
    sender = await sendingAs(on, owner);
  } catch (error) {
    console.log(`${at()} trigger sweep failed: ${errorLine(error)}`);
    return true;
  }
  let failed = false;
  for (const { id } of markets) {
    signal.throwIfAborted();
    const swept = await sweepOnce({
      marketId: id,
      window:
        windows.get(id) ?? initialSweepWindow(SWEEP_TRIGGER_SLOTS_PER_CALL),
      full: SWEEP_TRIGGER_SLOTS_PER_CALL,
      capacity,
      send: async (slots) => {
        await send(
          sender,
          withFullBudget(on.instructions.sweepTriggers(id, slots)),
          owner,
        );
      },
      cursor: () => sweepCursorOf(on, id),
      say: (line) => console.log(`${at()} ${line}`),
    });
    windows.set(id, swept.window);
    failed ||= swept.failed;
  }
  return failed;
}

/**
 * What a sweep came to: whether it failed, the markets it ended at "stale
 * price", whether an alert stands, and the perp markets it read, which the
 * trigger upkeep that follows the sweep goes over.
 */
type SweepOutcome = {
  failed: boolean;
  stale: number[];
  alert: boolean;
  markets: PerpMarket[];
  /** The keeper's collateral against the largest takeover the position caps allow. */
  deposit: KeeperDepositHealth;
} & PassReach;

/** The markets the liquidation step reached, the seat counts of the ranges that ran out of compute, and where it stopped. */
type PassReach = {
  visited: number[];
  outOfCompute: number[];
  cursor: PassCursor;
};

/** What bounds a pass's liquidation step: its range, where it starts, how long it may take, and the keeper's share of the table; and the pause between passes, which a failed settlement's wait doubles from. */
type PassBound = {
  rangeSeats: number;
  cursor: PassCursor;
  budgetSeconds: number;
  scanSeats: number;
  shard: KeeperShard;
  everyMs: number;
};

/**
 * One sweep of every perp market, then the covers. Resolves to whether it
 * failed and which markets ended it at "stale price", and throws when a read
 * or a send outside an attempt does. On the first sweep, a seat without
 * collateral is refused. Once `signal` aborts, at the sweep's deadline, it
 * sends nothing more, so the next sweep is the only one signing with the keys.
 */
async function sweptAll(
  on: Target,
  owner: Keypair,
  capacity: number,
  bound: PassBound,
  first: boolean,
  held: HeldKeys,
  signal: AbortSignal,
): Promise<SweepOutcome> {
  checkpointFailed = false;
  const calls = await callsNow(on);
  const rangeSeats = sweepRangeSeats(
    calls.meter !== null,
    capacity,
    bound.rangeSeats,
    ORDER_KEYS,
  );
  const { client, reader } = await signedIn(on, owner, held, signal, calls);
  let outcome: Omit<SweepOutcome, keyof PassReach>;
  let reach: PassReach = { visited: [], outOfCompute: [], cursor: null };
  try {
    signal.throwIfAborted();
    const { markets, unreadable } = await perpMarkets(on);
    signal.throwIfAborted();
    if (markets.length > 0) await client.syncView(markets[0].id);
    const view = await client.view();
    const { collateral } = view.snapshot.seat;
    if (first && !view.seatRecorded) {
      throw new SetupError(
        `The keeper ${owner.publicKey.toBase58()} holds no seat, so it could not take over a liquidatable seat. Fund it first: run the setup target with KEEPER_DEPOSIT, or, where the admin key is gone, the keeper-deposit target from any funded wallet.`,
      );
    }
    const refusal = first ? emptySeatRefusal(view.seat, collateral) : null;
    if (refusal) throw new SetupError(refusal);
    console.log(
      `${at()} keeper seat ${view.seat}, collateral ${collateral} quote atoms, seats below ${capacity}`,
    );
    if (view.seatRecorded && calls.heaped.length > 0) {
      const raw = await reader.getAccountInfo(
        on.instructions.addresses.view(owner.publicKey),
      );
      const seat: KeeperSeat = {
        ...view.snapshot.seat,
        overflowCount: raw ? viewOverflow(raw.data).overflowCount : 0,
      };
      startReaps(
        () => reapedOwn(on, owner, calls, seat, view.seat),
        (error) =>
          console.log(`${at()} reap of own exits failed, ${errorLine(error)}`),
      );
    }
    startReaps(
      () =>
        reapedOthers(
          on,
          owner,
          calls,
          capacity,
          view.seatRecorded ? view.seat : null,
        ),
      (error) =>
        console.log(
          `${at()} reap of other seats' exits failed, ${errorLine(error)}`,
        ),
    );
    let failed = unreadable.length > 0;
    for (const id of unreadable) {
      console.log(
        `${at()} market ${id}: ALERT, its market or price feed account is unreadable, so it is not swept`,
      );
    }
    const owed = marketsOwed(
      markets.map(({ id, params }) => ({
        id,
        uncoveredShortfall: params.uncoveredShortfall,
      })),
    );
    const windingDown = await woundDownNow(on);
    await refreshed(
      on,
      owner,
      calls,
      markets.filter(({ id }) => !windingDown.includes(id)),
      signal,
    );
    const accountWide = calls.meter !== null;
    const keepsTheRest = !accountWide || bound.shard.index === 0;
    const reconcileRan = keepsTheRest && passSteps(owed)[0] === "reconcile";
    if (reconcileRan) {
      if (
        await reconciled(
          on,
          owner,
          markets,
          owed,
          capacity,
          signal,
          bound.scanSeats,
        )
      ) {
        failed = true;
      }
    }
    const stale: number[] = [];
    let alert = false;
    const visited: number[] = [];
    const outOfCompute: number[] = [];
    let cursor: PassCursor = null;
    const endsAtMs = Date.now() + bound.budgetSeconds * 1_000;
    const order = passOrder(
      markets.map(({ id }) => id),
      bound.cursor,
    );
    markets.sort((a, b) => order.indexOf(a.id) - order.indexOf(b.id));
    const actedOn: PerpMarket[] = [];
    for (const market of markets) {
      const { id } = market;
      if (!accountWide && Date.now() >= endsAtMs) {
        cursor = { marketId: id, seat: 0 };
        console.log(
          `${at()} the pass's liquidation time (${bound.budgetSeconds} s, KEEPER_PASS_SECONDS) is spent before market ${id}: the next pass starts there`,
        );
        break;
      }
      visited.push(id);
      if (market.params.status === MARKET_STATUS.paused) {
        console.log(
          `${at()} market ${market.id} is paused, so liquidation is refused there: skipped`,
        );
        continue;
      }
      if (market.mark === 0n) {
        console.log(`${at()} market ${market.id} has no mark yet: skipped`);
        continue;
      }
      if (positionOn(view.snapshot.seat, market.id).base !== 0n) {
        if (await unwound(on, client, market, signal, false)) alert = true;
      }
      if (accountWide) {
        actedOn.push(market);
        continue;
      }
      const result = await swept(
        on,
        client,
        calls,
        market,
        capacity,
        rangeSeats,
        signal,
        { fromSeat: startSeat(bound.cursor, id), endsAtMs },
      );
      const { counts } = result;
      if (result.alert) alert = true;
      if (sweepFailed(counts)) failed = true;
      if ((counts.get("stale price") ?? 0) > 0) stale.push(market.id);
      outOfCompute.push(...result.outOfCompute);
      if (result.stoppedAt !== null) {
        cursor = { marketId: id, seat: result.stoppedAt };
        break;
      }
    }
    if (actedOn.length > 0) {
      const share = shardSeats(bound.shard, capacity);
      const resumed = bound.cursor?.seat ?? share.from;
      const result = await sweptAccounts(on, client, calls, actedOn, signal, {
        fromSeat: Math.min(Math.max(resumed, share.from), share.to),
        toSeat: share.to,
        endsAtMs,
      });
      if (result.alert) alert = true;
      if (sweepFailed(result.counts)) failed = true;
      stale.push(...result.stale);
      outOfCompute.push(...result.outOfCompute);
      if (result.stoppedAt !== null) {
        cursor = { marketId: actedOn[0].id, seat: result.stoppedAt };
      }
    }
    let toCover = markets;
    if (reconcileRan) {
      signal.throwIfAborted();
      const { markets: fresh } = await perpMarkets(on, true);
      const keep = new Set(
        stillOwed(
          owed,
          fresh.map(({ id, params }) => ({
            id,
            uncoveredShortfall: params.uncoveredShortfall,
          })),
        ),
      );
      toCover = fresh.filter(({ id }) => keep.has(id));
    }
    if (keepsTheRest && (await covered(on, owner, toCover, capacity, signal))) {
      failed = true;
    }
    if (
      await settledWoundDown(
        on,
        owner,
        windingDown,
        shardSeats(bound.shard, capacity),
        bound.everyMs,
        signal,
      )
    ) {
      alert = true;
    }
    outcome = {
      failed,
      stale,
      alert,
      markets,
      deposit: keeperDepositCheck(
        collateral,
        markets.filter(({ id }) => !windingDown.includes(id)),
      ),
    };
    reach = { visited, outOfCompute, cursor };
  } finally {
    keptKeys(on, client);
    client.close();
  }
  if (checkpointFailed) outcome.failed = true;
  return { ...outcome, ...reach };
}

async function keeper(on: Target): Promise<void> {
  const {
    status,
    rangeSeats,
    releaseEveryMs,
    releaseRangeSeats,
    everySeconds,
    giveUpAfter,
    staleGiveUpSeconds,
    deadlineSeconds,
    healthcheck,
    heartbeatPath,
    passSeconds,
    scanSeats,
    healthPath,
    floatFloor,
    shard,
  } = settings();
  await botStarts(on);
  const owner = keyAt(keyPath(on, "keeper"));
  rollupWatch = new AccountWatch(
    new Connection(on.rollupUrl, {
      commitment: "confirmed",
      wsEndpoint: process.env.ROLLUP_WS_URL || undefined,
    }),
    on.rollup,
    () => performance.now(),
  );
  rollupClock = new RollupClock(
    () => clockOf(on.rollup),
    () => performance.now(),
  );
  let capacity = await seatCapacity(on);
  console.log(
    `keeping ${on.network}: seats below ${capacity}, ${rangeSeats} to a call, a sweep every ${everySeconds} s, a release sweep every ${releaseEveryMs / 1_000} s, giving up after ${giveUpAfter} failed sweeps in a row ` +
      `or ${staleGiveUpSeconds} s of stale prices on one market; a sweep that takes more than ${deadlineSeconds === null ? `its deadline (at least ${DEADLINE_SECONDS} s, more as the table and the markets grow; KEEPER_DEADLINE fixes it)` : `${deadlineSeconds} s`} counts as failed` +
      `${healthcheck ? `; pinging ${HEARTBEAT_LABEL} after each good sweep` : ""}` +
      `${heartbeatPath ? `; stamping ${HEARTBEAT_FILE_LABEL} after each good sweep` : ""}` +
      `${status ? `; answering status requests as ${status.id} on ${status.host}:${status.port}` : ""}`,
  );
  const alive = heartbeatTo(healthcheck);
  const stamp = heartbeatFile(heartbeatPath);
  const health = new Health("keeper", on.network);
  const fees = rollupFees(on, owner.publicKey, health);
  const writeHealth = healthFile(healthPath, "KEEPER_HEALTH_FILE");
  let rangeWindow = initialRangeWindow(rangeSeats);
  let cursor: PassCursor = null;
  let lastSweep: SweepRecord | null = null;
  if (status) serveKeeperStatus(status, on.network, () => lastSweep);
  let failedInARow = 0;
  let erroredInARow = 0;
  let first = true;
  let stale = new Map<number, number>();
  const held: HeldKeys = { manager: null };
  let releasing = false;
  let releaseBeganAt: number | null = null;
  let poolLow = false;
  let heapShort = false;
  let floatLow = false;
  const triggerSweep = { inFlight: false, failing: false };
  const sweepWindows = new Map<number, SweepWindow>();
  for (;;) {
    const passBeganMs = Date.now();
    let failed: boolean;
    let alert = false;
    let socketFault = false;
    try {
      const read = await withDeadline(
        "The read of the seat capacity",
        deadlineSeconds ?? DEADLINE_SECONDS,
        async () => {
          socketFault = (await rollupWatch.maintain()).fault !== null;
          return {
            seats: await capacityNow(on, capacity),
            markets: await perpMarketCount(on),
          };
        },
      );
      capacity = read.seats;
      const passDeadline = passDeadlineSeconds(
        deadlineSeconds,
        DEADLINE_SECONDS,
        capacity,
        rangeWindow.seats,
        ORDER_KEYS,
        read.markets,
      );
      const passBegan = Date.now();
      const bound: PassBound = {
        rangeSeats: rangeWindow.seats,
        cursor,
        budgetSeconds: passBudgetSeconds(passSeconds, passDeadline),
        scanSeats,
        shard,
        everyMs: everySeconds * 1_000,
      };
      const sweep: SweepOutcome = await withDeadline(
        "The sweep",
        passDeadline,
        (signal) => sweptAll(on, owner, capacity, bound, first, held, signal),
      );
      const window = afterPassRanges(
        rangeWindow,
        sweep.outOfCompute,
        rangeSeats,
      );
      if (window.seats !== rangeWindow.seats) {
        console.log(
          `${at()} liquidation ranges of ${window.seats} seats from the next pass (KEEPER_RANGE ${rangeSeats})`,
        );
      }
      rangeWindow = window;
      cursor = sweep.cursor;
      health.keeperDeposit(sweep.deposit);
      const took = Date.now() - passBegan;
      if (passIsSlow(took, passDeadline)) {
        console.log(
          `${at()} the pass took ${Math.round(took / 1_000)} s of its ${passDeadline} s deadline: the table has grown, so give the pass more time (KEEPER_DEADLINE) or run more keepers over parts of it`,
        );
      }
      if (!triggerSweep.inFlight) {
        triggerSweep.inFlight = true;
        startUntilSettled(
          "The trigger sweep",
          passDeadline,
          async (signal) => {
            if (
              await triggersSwept(
                on,
                owner,
                sweep.markets,
                sweepWindows,
                capacity,
                signal,
              )
            ) {
              throw new Error("a trigger sweep call failed");
            }
          },
          (error) => {
            console.log(`${at()} trigger sweep failed: ${errorLine(error)}`);
            triggerSweep.failing = true;
          },
          (failed) => {
            triggerSweep.inFlight = false;
            triggerSweep.failing = failed;
          },
        );
      }
      if (
        !releasing &&
        releaseDue(releaseBeganAt, Date.now(), releaseEveryMs)
      ) {
        releasing = true;
        releaseBeganAt = Date.now();
        void released(on, owner, capacity, releaseRangeSeats)
          .catch((error: Error) =>
            console.log(`${at()} release sweep failed: ${errorLine(error)}`),
          )
          .finally(() => {
            releasing = false;
          });
        void poolPagesLow(on, owner)
          .then((low) => {
            poolLow = low;
          })
          .catch((error: Error) => {
            console.log(`${at()} pool supply read failed: ${errorLine(error)}`);
            poolLow = true;
          });
        void heapsShort(on, capacity)
          .then((short) => {
            heapShort = short;
          })
          .catch((error: Error) => {
            console.log(`${at()} heap room read failed: ${errorLine(error)}`);
            heapShort = true;
          });
        if (floatFloor !== null) {
          void floatShort(on, floatFloor)
            .then((short) => {
              floatLow = short;
            })
            .catch((error: Error) => {
              console.log(`${at()} float read failed: ${errorLine(error)}`);
              floatLow = true;
            });
        }
      }
      failed = sweep.failed || socketFault;
      alert = sweep.alert || triggerSweep.failing;
      if (poolLow || heapShort) alert = true;
      if (floatLow) alert = true;
      const closed = await closedNow(
        on,
        health,
        healthPath !== undefined,
      ).catch((error: Error) => {
        console.log(`${at()} session read failed: ${errorLine(error)}`);
        return new Set<number>();
      });
      const run = shardSeats(shard, capacity);
      for (const walk of settling) {
        health.market(walk.marketId, {
          settleSeatsLeft: seatsLeft(walk, run.to),
          settlePassedOver: passedOverHealth(walk),
        });
      }
      for (const id of sweep.stale.filter((each) => closed.has(each))) {
        console.log(
          `${at()} market ${id} reads "stale price" while closed: not counted toward KEEPER_STALE_GIVE_UP`,
        );
      }
      stale = staleAfterPass(
        stale,
        staleCounted(sweep.stale, closed),
        sweep.visited,
        Date.now(),
      );
      first = false;
      erroredInARow = 0;
    } catch (error) {
      if (roundErrorKind(error) === "fatal") throw error;
      console.log(`${at()} sweep failed: ${errorLine(error)}`);
      failed = true;
      erroredInARow += 1;
    }
    failedInARow = failed ? failedInARow + 1 : 0;
    if (failedInARow >= giveUpAfter) {
      throw new Error(
        `${giveUpAfter} sweeps in a row failed. The keeper stops.`,
      );
    }
    const staleMarket = staleTooLong(stale, Date.now(), staleGiveUpSeconds);
    if (staleMarket !== null) {
      throw new Error(
        `Market ${staleMarket} has read "stale price" on every sweep for more than ${staleGiveUpSeconds} s, so nobody there can be liquidated: ` +
          "check the cranks and the feed. The keeper stops.",
      );
    }
    if (await fees.check(Date.now())) alert = true;
    const healthy = sweepHealthy(failed, stale.size, alert);
    lastSweep = afterSweep(
      lastSweep,
      healthy ? 0 : (failed ? 1 : 0) + stale.size + (alert ? 1 : 0),
      Date.now(),
    );
    if (healthy) {
      void alive();
      stamp();
    }
    health.duty("pass", !failed, Date.now());
    health.duty("no alert", healthy, Date.now());
    if (fees.lamports !== null) {
      health.keeper({
        signerLamports: fees.lamports,
        lastPassSeconds: (Date.now() - passBeganMs) / 1_000,
      });
    }
    writeHealth(health.report(Date.now()));
    const pause = backoffMs(everySeconds * 1_000, erroredInARow);
    if (erroredInARow > 0) {
      console.log(`${at()} next sweep in ${pause / 1_000} s`);
    }
    await sleep(pause);
  }
}

run(keeper);
