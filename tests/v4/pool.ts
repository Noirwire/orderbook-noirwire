/**
 * Positions beyond a seat's four slots, on the next layout
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, section 4). The admin
 * creates the eight pool pages and the sidecar, each paid by the exchange, which turns
 * the pool on. A seat opened on the next layout trades six markets: four in its slots,
 * the fifth and sixth in slots of its home page. Every call that values it walks both,
 * and refuses the seat when the pool is not named. Closing a pool position gives its
 * slot back, and another seat takes it with none of the old bytes. Funding on a pool
 * market settles when the seat is touched elsewhere. A fall on a pool market makes the
 * seat liquidatable on an inline one; a takeover of the pool position lands in the
 * liquidator's slot, or in its own pool slot. With the home page full a new pool
 * position is refused by the pool's own error, while reducing, closing, cancelling,
 * withdrawing and liquidating go on. The seat closes once its last pool position does.
 * A seat measured at four, eight and twelve positions fits, and a thirteenth market is
 * refused. A page at its reserve refuses an ordinary new position while a liquidation
 * takeover still claims there, one reserve slot per seat at a time, until no slot is free
 * at all. A pass of one fire is measured on an inline position and one in the pool, its
 * order taking its own fill budget from makers at twelve positions and, on a reduce-only
 * market, spending it first on removing their bids it cannot fill, which cannot be posted
 * again there, and filling behind them at its retry. Runs last: from here every
 * order and liquidation names the sidecar and all eight pool pages.
 *
 * Every market here is created for this story, priced by the oracle at 150,000, and
 * takes 1,000 bps of initial margin, 500 of maintenance, a 100 bps penalty, a 100 bps
 * buffer and a 5 bps taker fee, all of it the fee seat's. A and F give half of each
 * penalty to the insurance seat; F's funding runs in intervals of 20 seconds with a cap
 * of 100 bps.
 */
import { expect } from "chai";
import {
  ATTACHED_EXITS,
  CORE4,
  EXIT_KIND,
  EXIT_LIMIT,
  EXIT_WHOLE,
  FIRED_ORDER_STEPS,
  HOME_PAGES_ON,
  LEDGER_PREFIX,
  LIQUIDATION_STATUS,
  MARKET_IDS,
  MARKET_STATUS,
  MAX_FILLS,
  NEXT_LAYOUT_MAX_STEPS,
  MAX_FIRES_PER_PASS,
  MAX_OPEN_ORDERS,
  MAX_POSITIONS,
  MAX_SKIPS,
  NEW_CLAIMS,
  ORACLE_HEALTH,
  ORDER_TYPE,
  POOL_CREATE_SLOTS,
  POOL_GROW_SLOTS,
  POOL_LOW_PERCENT,
  POOL_PAGES,
  POOL_PAGE_NUMBERS,
  POOL_SLOT_LEN,
  RESULT_KIND,
  RESULT_STATUS,
  SEAT_LEN,
  SIDE,
  TRIGGER_RETRY_SECONDS,
  decodeHeap,
  decodePoolPage,
  decodeRoot4,
  decodeSidecar,
  homePageOf,
  overflowCountOf,
  poolPageLen,
  positionOn,
  rollupRent,
  sidecarLen,
  sidecarRow,
  viewOverflow,
  type ExitSpec,
  type OrderInput,
  type PoolPosition,
} from "../../sdk/dist/index.js";
import {
  FIRE_COMPUTE_UNITS,
  firePass,
  riskPagesOf,
} from "../../ops/keeper-layout";
import { send as sentAsTheCrankSends, until } from "../../ops/sending";
import { restOfRange, type SeatRange } from "../../ops/upkeep";
import {
  addresses,
  admin,
  balanceOf,
  computeUnits,
  fundingThroughThePort,
  instructions,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  COLLATERAL,
  NSOL,
  NUSD,
  SEAT_CLOSED,
  SEAT_OPEN,
  USD,
  attempted,
  custodyOf,
  exchangeBalance,
  limits,
  mints,
  order,
  perpMarket,
  refuses,
  settings,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import {
  SEALED_PERMISSION_LEN,
  bid,
  fundingApplied,
  measured,
  offer,
  reportedUnits,
  reserves,
  updating,
} from "./markets";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  NEXT_MARKET,
  TRADING,
  exchangePausing,
  gatesOnChain,
  keyedCall,
  movedTo,
  next,
  nextAddresses,
  resultOf,
  riskRowOnChain,
  seatOf,
  walkedTo,
  type KeyedBuild,
} from "./tracer";
import {
  grownForTheLedger,
  ledgerSeats,
  perpsOnChain,
  resultsFor,
  resultsOnRollupOf,
} from "./protection-support";

const BPS = 10_000n;
const PRICE = 150_000n;
const TAKER_FEE_BPS = 5n;
const IM_BPS = 1_000n;
const MM_BPS = 500n;
const FIVE_DECIMALS = 5;

/** The story's markets: A to E on page 3, F on page 4. */
const [A, B, C, D, E] = [24, 25, 26, 27, 28];
const F = 32;
const INLINE = [A, B, C, D];
/** The markets only the measured seat trades; with the story's six, twelve in all. */
const MEASURED_ONLY = [29, 30, 31, 33, 34, 35];
/** A market the measured seat is refused once it holds twelve. */
const THIRTEENTH = 36;
const CREATED = [A, B, C, D, E, F, ...MEASURED_ONLY, THIRTEENTH];
/** The perp markets the earlier parts leave, on pages 0, 1, 2 and 6. */
const EARLIER_PERPS = [1, 3, 5, NEXT_MARKET, 8, 9, 17, 55];
/** The pages that hold every perp market's row once these exist: 0, 1, 2, 3, 4 and 6. */
const PAGES = riskPagesOf([...EARLIER_PERPS, ...CREATED]);
/** F's risk page. */
const F_PAGE = 4;

/** The trader's home page has room for three positions; every other page for 79. */
const SMALL_PAGE_SLOTS = 3;
/** The sidecar is created with 10,240 bytes and grows by as many a call. */
const SIDECAR_STEP = 10_240;
/** 80 more slots of 128 bytes at 32 lamports a byte. */
const GROWN_RENT = 327_680;
const SLOT_FREE = 1;
const SLOT_LIVE = 2;
const KIND_POSITION = 1;
const KIND_EXIT = 2;
/** Where a slot's record body starts, and where the body keeps its market's id. */
const SLOT_BODY_AT = 16;
const BODY_MARKET_AT = 74;
/** Bytes of the next layout's statistics: a 16-byte header, the order and fill counts, a volume column and an open interest column. */
const STATS4_OPEN_INTEREST_AT = 32 + 8 * MARKET_IDS;
/** The most writable accounts and loaded bytes a transaction may have. */
const MAX_WRITABLE = 37;
const MAX_LOADED_BYTES = 64 * 1024 * 1024;

/** A, B, C and D take 10 lots each, E 10 and F 100: 150 lots, at 75 of fee a lot. */
const INLINE_LOTS = 10n;
const E_LOTS = 10n;
const F_LOTS = 100n;
const ALL_LOTS = 150n;
const FEE_PER_LOT = 75n;
/** 75 * 150. */
const ENTRY_FEES = 11_250n;
const TRADER_COLLATERAL = 3n * USD;
/** 10% of 150 * 150,000. */
const INITIAL_MARGIN = 2_250_000n;
/** 3,000,000 less 11,250 of fees less the initial margin. */
const MOST = 738_750n;

/** The second seat on the trader's home page buys 8 lots of A to D, then 8 of E. */
const SECOND_LOTS = 8n;

/** F's funding: a 20-second interval at a cap of 100 bps; A and F give half of each penalty to insurance. */
const FUNDED_LIMITS = limits({
  fundingInterval: 20n,
  fundingCapBps: 100,
  liqInsuranceShareBps: 5_000,
});
const HALF_TO_INSURANCE = limits({ liqInsuranceShareBps: 5_000 });
/** The helper buys 10 lots of F from the second maker 1,500 above the mark, inside the 400 bps band of 6,000. */
const PREMIUM_PRICE = 151_500n;
const PREMIUM_LOTS = 10n;
/** 10 lots at 1,500 above the mark, each under the cap of 1% of 151,500 = 1,515. */
const PREMIUM = 15_000n;
/**
 * The interval's depth is the larger of 10 * 5 * 28,800 = 1,440,000 by volume and
 * 110 * 4 * 100 * 20 = 880,000 by open interest (the trader's 100 lots and the helper's
 * 10). The raw step, 15,000 * 20 * 5 * 65,536 / 1,440,000 = 68,266 sixty-five-thousandths
 * of an atom, equals the cap of 150,000 * 100 * 20 * 65,536 / (10,000 * 28,800) = 68,266,
 * so the index moves by one atom with a carry of 68,266 - 65,536 = 2,730.
 */
const FUNDING_STEP_UNITS = 68_266n;
const FUNDING_CARRY = 2_730n;
/** The trader's 100 lots of F pay 100 * (1 - 0). */
const FUNDING_PAID = 100n;
/** Where the trader's touch on A bids for 7 lots, 1,043,000 of notional: nothing is offered there. */
const TOUCH_BID = 149_000n;
const TOUCH_LOTS = 7n;

/**
 * After the withdrawal, the close of E (a fee of 750) and the funding, the trader holds
 * 2,249,250 of collateral, 40 lots of A to D at 150,000 and 100 lots of F whose quote is
 * -15,000,100. With F marked at P its equity is 100 * P - 12,750,850 and its maintenance
 * 5% of 40 * 150,000 + 100 * P, which is 300,000 + 5 * P. At 137,400 that is 989,150
 * against 987,000; at 137,000, 949,150 against 985,000.
 */
const COLLATERAL_AT_FALL = 2_249_250n;
const F_QUOTE_AT_FALL = -15_000_100n;
const EDGE_F = 137_400n;
const BELOW_F = 137_000n;
/** One lot a takeover, so the seat stays below maintenance from one to the next. */
const ONE = 1n;
/** No takeover of a long here is priced above this. */
const ANY_PRICE = 2n * PRICE;
/** ceil(1% of 150,000) on A and ceil(1% of 137,000) on F, half of each the insurance seat's. */
const PENALTY_A = 1_500n;
const PENALTY_F = 1_370n;
/** Lots of F taken over: two while the home page has room, one more once it is full. */
const F_TAKEN = 3n;

/**
 * At 150,000 again, after one lot of A was taken over at 148,500 and three of F at
 * 137,000 - 1,370 = 135,630, the trader keeps 9 lots of A whose
 * quote is -1,500,000 + 148,500 = -1,351,500 and 97 of F whose quote is -15,000,100 +
 * 3 * 135,630 = -14,593,210. Its equity is 2,249,250 + (9 * 150,000 - 1,351,500) +
 * (97 * 150,000 - 14,593,210) = 2,249,250 - 1,500 - 43,210 = 2,204,540, and its initial
 * margin 10% of (9 + 10 + 10 + 10 + 97) * 150,000 = 2,040,000.
 */
const EQUITY_RECOVERED = 2_204_540n;
const MARGIN_RECOVERED = 2_040_000n;
/** A resting bid for 8 lots of F at 149,000, 1,192,000 of notional, inside the band. */
const RESTING_BID = 149_000n;
const RESTING_LOTS = 8n;
/** Withdrawn with the home page full: 2,204,540 - 100,000 stays above 2,040,000. */
const FULL_POOL_WITHDRAWAL = 100_000n;
/** Sold back on F with the home page full, 1,050,000 of notional, from a bid of 9 lots that keeps 2 for the second seat. */
const REDUCED_LOTS = 7n;
const REDUCING_BID_LOTS = 9n;

/**
 * F walked up to 170,000. The trader, left with 90 lots of F whose quote is -13,543,210
 * and 2,144,300 of collateral, has equity 2,144,300 + 90 * 170,000 - 13,543,210 =
 * 3,901,090 against an initial margin of 10% of 90 * 170,000 = 1,530,000, so all of its
 * collateral may go and 1,756,790 stays. Sold at 170,000 the 90 lots realise 1,756,790,
 * less a fee of 5 bps of 15,300,000 = 7,650: 1,749,140.
 */
const RISEN_F = 170_000n;
const COLLATERAL_BEFORE_RISE = 2_144_300n;
const F_LOTS_LEFT = 90n;
const F_QUOTE_LEFT = -13_543_210n;
const LAST_PAYOUT = 1_749_140n;

/** Each measured market: 7 lots, at least 1,050,000 of notional. */
const MEASURED_LOTS = 7n;

/** The reserve the emptied home page is given once one of its three slots is held: the two left. */
const RESERVE = 2;
/**
 * The seat taken over from the reserve buys 7 lots of five markets the second seat does
 * not hold, the fifth in its home page: 525,000 of initial margin and 5 * 525 of fees.
 */
const RESERVE_TARGET_MARKETS = [E, ...MEASURED_ONLY.slice(0, 3), THIRTEENTH];
const RESERVE_TARGET_COLLATERAL = 540_000n;
/**
 * The thirteenth market falls to 100,000: equity 540,000 - 2,625 - 7 * 50,000 = 187,375
 * against a maintenance of 5% of 28 * 150,000 + 7 * 100,000 = 245,000. Two takeovers of
 * one lot at a penalty of 1,500 each leave it at 184,375 against 230,000, still below.
 */
const RESERVE_FALL = 100_000n;
/** A market the second seat holds nothing of, for its ordinary fifth. */
const RESERVE_OPEN_MARKET = MEASURED_ONLY[5];

/** Seats that each hold twelve markets, the most a seat may; the last four fall below maintenance. */
const CROWD_SEATS = 40;
const UNDERWATER_SEATS = 4;
/** The seats a keeper asks of a `liquidate_range_v4` range, and the takeovers a call makes before it ends. */
const KEEPER_RANGE_SEATS = 64;
const KEEPER_TAKEOVERS = 4;
/** The pool market whose mark falls under the underwater seats, and the one 32 of the crowd offer on. */
const SWEPT = MEASURED_ONLY[5];
const OFFERED = MEASURED_ONLY[4];
/**
 * The dealer offers each market at 151,000 and every crowd seat buys 7 lots of each:
 * 84 lots, an initial margin of 10% of 84 * 150,000 = 1,260,000 at the mark, 84,000
 * behind it and about 530 of fees a market. An underwater seat buys 21 lots of SWEPT
 * instead: 98 lots, 1,470,000 of initial margin against about 1,600,000 - 98,000 -
 * 7,400 = 1,494,600. SWEPT falling to 100,000 leaves it about 444,600 against a
 * maintenance of 5% of 77 * 150,000 + 21 * 100,000 = 682,500, while a crowd seat keeps
 * about 1,559,600 against 612,500.
 */
const CROWD_PRICE = PRICE + 1_000n;
const CROWD_COLLATERAL = 2n * USD;
const UNDERWATER_COLLATERAL = 1_600_000n;
const UNDERWATER_LOTS = 3n * MEASURED_LOTS;
const SWEPT_FALL = 100_000n;
const DEALER_COLLATERAL = 60n * USD;
/** The 32 makers offer 7 lots each between the dealer's leftover offers and the bids left on the book. */
const MAKER_ASK = PRICE + 500n;
/** Crowd orders sent at once. */
const CROWD_BATCH = 8;
/**
 * The pool market a reduce-only sale walks under a pause, past bids of one lot at
 * `WALL_BID` from crowd seats that are long there, to the dealer's bid at `DEALER_BID`.
 * Both sit above the bids earlier steps leave at `PRICE`, so the sale reaches nothing
 * else. Its minimum notional is lowered for the walk so a bid of one lot rests.
 */
const WALKED = MEASURED_ONLY[0];
const WALL_BID = PRICE + 1_000n;
const DEALER_BID = PRICE + 500n;
const WALL_MIN_NOTIONAL = 100_000n;
/** Bids walked past before the whole budget, so one skip is priced twice. */
const CALIBRATION_SKIPS = 16;
/**
 * The bids a reduce-only order under a stop holds back and removes once its budget ends
 * on them, whatever placed it (the engine's `FIRED_ORDER_REMOVALS`).
 */
const HELD_BACK_REMOVALS = 10n;
/**
 * The markets where one fire is measured: one the crowd holds in a seat's slots and one
 * it holds in the pool. The first holder buys to `HOLDER_LOTS`, more than a fired order
 * fills, and the second to `STOPPED_HOLDER_LOTS`, more than its two fired orders fill,
 * from the dealer at `DEALER_PRICE`, and ten crowd seats sell twice
 * their lots to the dealer there to go short. Their one-lot bids at `FILLED_BID`, which a
 * fill shrinks, and the long seats' at `BLOCKING_BID` above them, which a fill grows, sit
 * above every bid earlier steps leave at `PRICE`. Each market is walked back to `PRICE`
 * once measured, and the walk's wall comes down at the end of its own step: the second
 * holder, still long 11 lots of the first at 147,000, would hold about 1,505,000 of equity
 * against 1,281,700 of initial margin, and its 14 more lots of the second need 210,000
 * more and cost 22,061, which leaves it short, the more so with one-lot bids of the wall
 * still resting. Back at `PRICE` the first adds 33,000 of equity and 3,300 of margin,
 * and the buy leaves about 20,000 to spare.
 */
const FIRED_INLINE = A;
const FIRED_POOLED = MEASURED_ONLY[1];
const HOLDER_LOTS = 2n * MEASURED_LOTS;
const STOPPED_HOLDER_LOTS = 3n * MEASURED_LOTS;
const DEALER_PRICE = PRICE + 1_500n;
const BLOCKING_BID = PRICE + 1_000n;
const FILLED_BID = PRICE + 500n;
/** A bid a reduce-only order under a stop holds back to remove costs a quarter of one of its steps (the engine's `HOLDS_PER_STEP`). */
const HOLDS_PER_STEP = 4;
/** The long seats whose bids a fired order on a reduce-only market passes, four each: two steps of its budget. */
const BLOCKING_MAKERS = 2;
const BIDS_PER_BLOCKING_MAKER = 4;
const WALL_BIDS = BLOCKING_MAKERS * BIDS_PER_BLOCKING_MAKER;
/**
 * A fill costs a call its step and half a step for the walk of its maker's exits, whatever
 * the maker's order carries (the engine's `WALKS_PER_STEP`).
 */
const STEPS_A_FILL = 1.5;
/** The fills of a fired order's steps: 6. */
const FIRED_ORDER_FILLS = Math.floor(FIRED_ORDER_STEPS / STEPS_A_FILL);
/**
 * The bids behind the wall a fired order on a reduce-only market fills at each attempt,
 * what the rest of its step budget buys beside the wall: 5. Once it fills behind the
 * bids it could only grow, it leaves them, as any reduce-only order does.
 */
const FILLED_BEHIND_THE_WALL = Math.floor(
  (FIRED_ORDER_STEPS - WALL_BIDS / HOLDS_PER_STEP) / STEPS_A_FILL,
);
/** The first holder's stop fires on an open market, the second's on a reduce-only one. */
const OPEN_STOP = PRICE - 1_000n;
const OPEN_FALL = PRICE - 1_500n;
const STOPPED_STOP = PRICE - 2_500n;
const STOPPED_FALL = PRICE - 3_000n;
/**
 * The costliest pass of one fire: the most retried records a pass moves back to their
 * region and the most stale ones it releases beside its fire. Four take profits cross at
 * `RETRIED_TAKE_PROFIT`, meet no bid and wait in the retry region; eight stops at
 * `STALE_STOP` go stale as their seats close; the fire is a stop at `VICTIM_STOP`, the
 * stale stops deeper below the mark at `VICTIM_FALL`.
 */
const PROMOTED_PER_PASS = 4;
const STALE_PER_PASS = 8;
const RETRIED_TAKE_PROFIT = PRICE + 2_000n;
const STALE_STOP = PRICE - 1_000n;
const VICTIM_STOP = PRICE - 2_000n;
const VICTIM_FALL = PRICE - 2_500n;
/**
 * The costliest fill of an order that carries exits: the call walks its maker's list of
 * exits on the market to credit the fill. Ten seats at twelve positions, long on a market
 * they hold in the pool, each rest a one-lot bid at `ATTACHED_BID` carrying a stop and set
 * seven exits more on the position, `EXIT_LIMIT` in all; a stop at `VICTIM_STOP` fires
 * into those bids, and an order of an order's whole step bound sells into them. Every fill
 * costs a call a step and a half (`STEPS_A_FILL`), its own and the walk's, whether or not
 * the maker's order carries exits.
 */
const ATTACHED_MAKERS = 10;
/** The steps of an order on a market without an extension, whatever its class: 13. */
const ORDER_STEPS = NEXT_LAYOUT_MAX_STEPS - 2;
/** The fills they buy: 8. */
const ORDER_FILLS = Math.floor(ORDER_STEPS / STEPS_A_FILL);
const ATTACHED_BID = PRICE + 1_200n;
const SET_BESIDE = EXIT_LIMIT - 1;
const MAKER_STOP = PRICE - 20_000n;
const MAKER_TAKE_PROFIT = PRICE + 20_000n;
/** The root record's published pool supply: eight pages of a capacity, a low flag and three reserved bytes, from byte 128. */
const ROOT4_POOL_SUPPLY_AT = 128;
const ROOT4_POOL_SUPPLY_END = ROOT4_POOL_SUPPLY_AT + 8 * 8;
/** A reserve set on one page while the supply is published, so the figure is seen to leave it out. */
const PUBLISHED_RESERVE = 3;

const story = {} as {
  trader: Trader;
  /** On the trader's home page: reuses its slot and takes a pool position by liquidation. */
  second: Trader;
  /** Offers A to D. */
  maker: Trader;
  /** Offers E and F. */
  secondMaker: Trader;
  /** Buys F above its mark, which moves its funding. */
  helper: Trader;
  liquidator: Trader;
  /** The pool's free slots across the eight pages once it is on. */
  poolFree: number;
  /** Short every measured market against the crowd. */
  dealer: Trader;
  /** Long 7 lots of every measured market, at twelve positions unless filled since. */
  crowd: Trader[];
};

const feeOn = (lots: bigint, price: bigint) =>
  (lots * price * TAKER_FEE_BPS + BPS - 1n) / BPS;
const sell = (price: bigint, lots: bigint): OrderInput => ({
  ...order(SIDE.ask, ORDER_TYPE.immediateOrCancel, price, lots),
  reduceOnly: true,
});
const restingBid = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.postOnly, price, lots);

/** An order on `marketId`, valued against every perp market's page, naming `poolPages`, or no pool account when null. */
const ordering =
  (
    trader: Trader,
    marketId: number,
    sample: OrderInput,
    poolPages: number[] | null = POOL_PAGE_NUMBERS,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: PAGES,
        poolPages: poolPages ?? undefined,
      },
      sample,
    );

const ordered = (
  trader: Trader,
  marketId: number,
  sample: OrderInput,
  poolPages: number[] | null = POOL_PAGE_NUMBERS,
) => resultOf(trader, ordering(trader, marketId, sample, poolPages));

/** `liquidate_v4` of `target` on `marketId` by `liquidator`, one lot at the most. */
const liquidating =
  (liquidator: Trader, target: Trader, marketId: number): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(liquidator, use, marketId, clientOrderId, expiresAt),
        riskPages: PAGES,
        poolPages: POOL_PAGE_NUMBERS,
      },
      target.seat,
      ONE,
      ANY_PRICE,
    );

/** `withdraw_v4` of `amount` collateral, naming `riskPages` and `poolPages` with the sidecar writable, or the sidecar read only and no pool page when null. */
const withdrawingWith = (
  trader: Trader,
  amount: bigint,
  poolPages: number[] | null,
  riskPages: number[] = PAGES,
) =>
  next.withdraw(
    trader.owner.publicKey,
    tokenAccount(trader, mints.nUSD),
    custodyOf(mints.nUSD),
    COLLATERAL,
    amount,
    riskPages,
    poolPages ?? undefined,
  );

/** A withdrawal that names the seat's home page unless told otherwise. */
const withdrawn = (
  trader: Trader,
  amount: bigint,
  poolPages: number[] | null = [homePageOf(trader.seat)],
  riskPages: number[] = PAGES,
) =>
  send(
    rollup,
    withdrawingWith(trader, amount, poolPages, riskPages),
    trader.owner,
  );

/** `maker` rests an offer of `lots` at `price` on `marketId` and `taker` buys all of it. */
async function bought(
  maker: Trader,
  taker: Trader,
  marketId: number,
  lots: bigint,
  price: bigint = PRICE,
) {
  expect(
    (await ordered(maker, marketId, offer(price, lots))).status,
    `the offer on ${marketId}`,
  ).to.equal(RESULT_STATUS.rested);
  const result = await ordered(taker, marketId, bid(price, lots));
  expect(
    [result.status, result.filled, result.fee],
    `the buy on ${marketId}`,
  ).to.deep.equal([RESULT_STATUS.filled, lots, feeOn(lots, price)]);
}

/** `buyer` rests a bid of `lots` at `price` on `marketId` and `seller` sells `sold` of them, reduce-only. */
async function soldBack(
  buyer: Trader,
  seller: Trader,
  marketId: number,
  lots: bigint,
  sold: bigint = lots,
  price: bigint = PRICE,
) {
  expect(
    (await ordered(buyer, marketId, restingBid(price, lots))).status,
    `the bid on ${marketId}`,
  ).to.equal(RESULT_STATUS.rested);
  const result = await ordered(seller, marketId, sell(price, sold));
  expect(
    [result.status, result.filled],
    `the sale on ${marketId}`,
  ).to.deep.equal([RESULT_STATUS.filled, sold]);
}

const poolPage = async (page: number) =>
  decodePoolPage(await throughThePort(nextAddresses.poolPage(page)));
const rootBytes = () => throughThePort(nextAddresses.root4);
/** `publish_pool_supply_v4` by a wallet with no seat, naming `pages`. */
const publishing = (pages: number[] = POOL_PAGE_NUMBERS) =>
  send(rollup, next.publishPoolSupply(pages), stranger);
/** Whether a page of `capacity` slots with `open` free above its reserve runs low. */
const runsLow = (capacity: number, open: number) =>
  Math.max(0, open) * 100 < POOL_LOW_PERCENT * capacity;
const homePage = (trader: Trader) => poolPage(homePageOf(trader.seat));
const poolPageBytes = (page: number) =>
  throughThePort(nextAddresses.poolPage(page));
const rowOf = async (trader: Trader) =>
  sidecarRow(await throughThePort(nextAddresses.sidecar), trader.seat);
/** Byte 122 of the seat as the ledger stores it: how many positions it keeps in the pool. */
const countInLedger = async (trader: Trader) =>
  overflowCountOf(
    await throughThePort(addresses.ledger),
    LEDGER_PREFIX + trader.seat * SEAT_LEN,
  );
const freeInPool = async () =>
  (await Promise.all(POOL_PAGE_NUMBERS.map(poolPage))).reduce(
    (free, page) => free + page.free,
    0,
  );
/** The markets on which the seat's own slots hold a position; a slot keeps its market after the position closes. */
const inlineMarkets = async (trader: Trader) =>
  (await seatOf(trader)).positions
    .filter(({ base }) => base !== 0n)
    .map(({ marketId }) => marketId)
    .sort((a, b) => a - b);

/** The seat's pool positions, in the order its chain links them, each in a live slot of the seat. */
async function chainOf(trader: Trader): Promise<PoolPosition[]> {
  const page = await homePage(trader);
  const chain: PoolPosition[] = [];
  let handle = (await rowOf(trader)).overflowHead;
  while (handle !== null) {
    const slot = page.slots[handle.slot];
    expect(
      [slot.tag, slot.kind, slot.generation, slot.ownerSeat],
      "a live slot of the seat",
    ).to.deep.equal([SLOT_LIVE, KIND_POSITION, handle.generation, trader.seat]);
    chain.push(slot.position);
    handle = slot.position.next;
  }
  return chain;
}

/** The seat's pool position on `marketId`. */
async function pooled(trader: Trader, marketId: number) {
  const found = (await chainOf(trader)).find(
    (position) => position.marketId === marketId,
  );
  if (found === undefined) {
    throw new Error(`seat ${trader.seat} keeps nothing on ${marketId}`);
  }
  return found;
}

/** A position's base, quote and funding checkpoint. */
const held = (position: {
  base: bigint;
  quote: bigint;
  fundingCheckpoint: bigint;
}) => [position.base, position.quote, position.fundingCheckpoint];

/**
 * The bytes of a slot that holds a position just opened and nothing after it: live, of
 * the position kind, the slot's generation and its owner, then the body with the base,
 * quote and checkpoint, no orders, no next link, an economic generation and incarnation
 * of zero, and the market's id
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, section 4.2).
 */
function freshSlotBytes(
  generation: number,
  owner: number,
  marketId: number,
  base: bigint,
  quote: bigint,
  checkpoint: bigint,
): Buffer {
  const bytes = Buffer.alloc(POOL_SLOT_LEN);
  bytes[0] = SLOT_LIVE;
  bytes[1] = KIND_POSITION;
  bytes.writeUInt32LE(generation, 4);
  bytes.writeUInt32LE(owner, 12);
  bytes.writeBigInt64LE(base, SLOT_BODY_AT);
  bytes.writeBigInt64LE(quote, SLOT_BODY_AT + 8);
  bytes.writeBigInt64LE(checkpoint, SLOT_BODY_AT + 16);
  bytes[SLOT_BODY_AT + BODY_MARKET_AT] = marketId;
  return bytes;
}

/** The bytes of a slot given back with generation `generation` to an empty free list. */
function freedSlotBytes(generation: number): Buffer {
  const bytes = Buffer.alloc(POOL_SLOT_LEN);
  bytes[0] = SLOT_FREE;
  bytes.writeUInt32LE(generation, 4);
  return bytes;
}

/** A new seat on the next layout whose home page is `page` when `wanted`, or is not; the seats passed over go to `spares`. */
async function seatOnPage(
  collateral: bigint,
  page: number,
  wanted: boolean,
  spares: Trader[] = [],
): Promise<Trader> {
  for (let tries = 0; tries < 2 * POOL_PAGES; tries += 1) {
    const trader = await seatedWith(collateral);
    if ((homePageOf(trader.seat) === page) === wanted) return trader;
    spares.push(trader);
  }
  throw new Error(`no seat ${wanted ? "on" : "off"} page ${page}`);
}

/** Runs `each` over the seats, `CROWD_BATCH` at a time. */
async function inBatches(
  seats: Trader[],
  each: (seat: Trader) => Promise<void>,
): Promise<void> {
  for (let at = 0; at < seats.length; at += CROWD_BATCH) {
    await Promise.all(seats.slice(at, at + CROWD_BATCH).map(each));
  }
}

/** The seat's lots on `marketId`, in its slots or in the pool. */
async function lotsOn(trader: Trader, marketId: number): Promise<bigint> {
  const inline = (await seatOf(trader)).positions.find(
    (position) => position.marketId === marketId && position.base !== 0n,
  );
  if (inline !== undefined) return inline.base;
  const found = (await chainOf(trader)).find(
    (position) => position.marketId === marketId,
  );
  return found?.base ?? 0n;
}

/** The lots the seat counts as resting bids on the market, inline or in the pool. */
async function openBidsOn(trader: Trader, marketId: number): Promise<bigint> {
  const inline = (await seatOf(trader)).positions.find(
    (position) => position.marketId === marketId,
  );
  if (inline !== undefined) return inline.openBidLots;
  const found = (await chainOf(trader)).find(
    (position) => position.marketId === marketId,
  );
  return found?.openBidLots ?? 0n;
}

/** Grows the seat's home page until an ordinary claim there has a slot. */
async function roomForAnExit(trader: Trader) {
  await roomForExits(trader, 1);
}

/** Grows the seat's home page until ordinary claims there have `count` slots. */
async function roomForExits(trader: Trader, count: number) {
  for (;;) {
    const { free, reserve } = await homePage(trader);
    if (free - reserve >= count) return;
    await send(
      rollup,
      next.growPoolPage(
        admin.publicKey,
        homePageOf(trader.seat),
        POOL_GROW_SLOTS,
      ),
      admin,
    );
  }
}

/** `set_trigger_v4` of a whole stop loss at `trigger` on `marketId`, dead after `expiry` when given. */
const settingStop =
  (
    trader: Trader,
    marketId: number,
    trigger: bigint,
    expiry = 0n,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.setTrigger(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: PAGES,
        poolPages: POOL_PAGE_NUMBERS,
      },
      {
        kind: EXIT_KIND.stopLoss,
        flags: EXIT_WHOLE,
        trigger,
        expiry,
        secret: order(SIDE.bid, ORDER_TYPE.limit, ONE, ONE).secret,
      },
    );

/** `cancel_trigger_v4` of the exit on `marketId` that `handle` names. */
const cancellingExit =
  (trader: Trader, marketId: number, handle: bigint): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.cancelTrigger(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: PAGES,
        poolPages: POOL_PAGE_NUMBERS,
      },
      handle,
    );

/**
 * Turns the trigger feature on, with the new claims an exit record needs, once every perp
 * market's heap holds two entries a ledger seat.
 */
const turnedOnExits = async () => {
  for (const marketId of await perpsOnChain()) {
    await grownForTheLedger(marketId);
  }
  await send(
    rollup,
    next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS | ATTACHED_EXITS),
    admin,
  );
};

/** Grows `marketId`'s heap until it holds `bestEffort` records beyond two a ledger seat. */
const grownForBestEffort = async (marketId: number, bestEffort: number) => {
  const seats = await ledgerSeats();
  for (;;) {
    const { capacity } = decodeHeap(
      await throughThePort(nextAddresses.heap(marketId)),
    );
    if (capacity >= 2 * seats + bestEffort) return;
    await send(rollup, next.growHeap(admin.publicKey, marketId), admin);
  }
};

/** The records `marketId`'s heap counts and its five region lengths. */
const heapOn = async (marketId: number) => {
  const { records, lengths } = decodeHeap(
    await throughThePort(nextAddresses.heap(marketId)),
  );
  return { records, lengths };
};

/** The bytes every account a call names holds, as the rollup serves them. */
async function loadedBytes(
  keys: { pubkey: Parameters<typeof throughThePort>[0] }[],
) {
  let total = 0;
  for (const { pubkey } of keys) {
    total += await throughThePort(pubkey).then(
      (data) => data.length,
      () => 0,
    );
  }
  return total;
}

/**
 * Custody equals every open seat's balances, its collateral and, for each position in
 * its slots or in the pool, the quote less the funding it has not settled. A live pool
 * slot that holds an exit record holds no money and is not counted.
 */
async function custodyMatchesLedgerAndPool(): Promise<void> {
  const ledger = await ledgerThroughThePort();
  const open = ledger.seats.filter((seat) => seat.status === SEAT_OPEN);
  const pages = await Promise.all(POOL_PAGE_NUMBERS.map(poolPage));
  const positions = [
    ...open.flatMap((seat) => seat.positions),
    ...pages.flatMap((page) =>
      page.slots
        .filter((slot) => slot.tag === SLOT_LIVE && slot.kind === KIND_POSITION)
        .map((slot) => slot.position),
    ),
  ];
  const indexes = new Map<number, bigint>();
  for (const { marketId } of positions) {
    if (!indexes.has(marketId)) {
      indexes.set(marketId, (await fundingThroughThePort(marketId)).index);
    }
  }
  const settled = positions.reduce(
    (sum, position) =>
      sum +
      position.quote -
      position.base *
        ((indexes.get(position.marketId) ?? 0n) - position.fundingCheckpoint),
    0n,
  );
  for (const [index, mint] of [
    [NUSD, mints.nUSD],
    [NSOL, mints.nSOL],
  ] as const) {
    let total = index === NUSD ? settled : 0n;
    for (const seat of open) {
      total += seat.spot[index].available + seat.spot[index].locked;
      if (index === NUSD) total += seat.collateral;
    }
    expect(
      await balanceOf(addresses.custody(custodyOf(mint))),
      `custody of token ${index}`,
    ).to.equal(total);
  }
}

describe("positions beyond four markets, in the pool, on the next layout", () => {
  before(async () => {
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.perpMask).to.equal(
      EARLIER_PERPS.reduce((mask, id) => mask | (1n << BigInt(id)), 0n),
    );
    expect(root.homePages, "the pool is off").to.equal(0);
    expect(PAGES).to.deep.equal([0, 1, 2, 3, 4, 6]);

    story.trader = await seatedWith(TRADER_COLLATERAL);
    const spares: Trader[] = [];
    story.second = await seatOnPage(
      50n * USD,
      homePageOf(story.trader.seat),
      true,
      spares,
    );
    while (spares.length < 4) spares.push(await seatedWith(50n * USD));
    [story.maker, story.secondMaker, story.helper, story.liquidator] = spares;

    for (const id of CREATED) {
      const marketLimits =
        id === F ? FUNDED_LIMITS : id === A ? HALF_TO_INSURANCE : limits();
      await creating(
        id,
        { ...perpMarket(), limits: marketLimits },
        FIVE_DECIMALS,
      );
      await grownAndFinalised(id);
    }
    for (const id of CREATED) {
      await send(
        rollup,
        [
          next.resetPrice(
            admin.publicKey,
            id,
            PRICE,
            BigInt(await rollupNow()),
          ),
          next.resumeMarket(admin.publicKey, id, PAGES),
        ],
        admin,
      );
      const row = await riskRowOnChain(id);
      expect(
        [row.mark, row.status, row.oracleHealth],
        `market ${id}`,
      ).to.deep.equal([PRICE, MARKET_STATUS.active, ORACLE_HEALTH.healthy]);
    }
  });

  it("creates the eight pool pages and the sidecar, each paid by the exchange and by the admin alone, which turns the pool on, and then refuses an order that names no pool or seven pages", async () => {
    const { trader } = story;
    const home = homePageOf(trader.seat);
    const slotsOf = (page: number) =>
      page === home ? SMALL_PAGE_SLOTS : POOL_CREATE_SLOTS;
    await refuses(
      send(
        rollup,
        next.addPoolPage(stranger.publicKey, 1, SMALL_PAGE_SLOTS),
        stranger,
      ),
      "NotAdmin",
    );
    for (const page of [0, POOL_PAGES + 1]) {
      await refuses(
        send(rollup, next.addPoolPage(admin.publicKey, page, 1), admin),
        "PoolPageMismatch",
        `page ${page}`,
      );
    }
    for (const slots of [0, POOL_CREATE_SLOTS + 1]) {
      await refuses(
        send(rollup, next.addPoolPage(admin.publicKey, 1, slots), admin),
        "InvalidGrowth",
        `${slots} slots`,
      );
    }

    expect(poolPageLen(POOL_CREATE_SLOTS), "64 + 79 * 128 + 64").to.equal(
      10_240,
    );
    for (const page of POOL_PAGE_NUMBERS) {
      const before = await exchangeBalance();
      await send(
        rollup,
        next.addPoolPage(admin.publicKey, page, slotsOf(page)),
        admin,
      );
      expect(
        before - (await exchangeBalance()),
        `page ${page}'s rent`,
      ).to.equal(
        rollupRent(poolPageLen(slotsOf(page))) +
          rollupRent(SEALED_PERMISSION_LEN),
      );
      const created = await poolPage(page);
      expect([
        created.ready,
        created.page,
        created.capacity,
        created.free,
        created.slots.length,
      ]).to.deep.equal([true, page, slotsOf(page), slotsOf(page), 0]);
    }
    await refuses(
      send(rollup, next.addPoolPage(admin.publicKey, 1, 1), admin),
      "AccountExists",
    );

    const grown = (home % POOL_PAGES) + 1;
    await refuses(
      send(
        rollup,
        next.growPoolPage(stranger.publicKey, grown, POOL_GROW_SLOTS),
        stranger,
      ),
      "NotAdmin",
    );
    await refuses(
      send(
        rollup,
        next.growPoolPage(admin.publicKey, grown, POOL_GROW_SLOTS + 1),
        admin,
      ),
      "InvalidGrowth",
    );
    expect(
      rollupRent(poolPageLen(POOL_CREATE_SLOTS + POOL_GROW_SLOTS)) -
        rollupRent(poolPageLen(POOL_CREATE_SLOTS)),
    ).to.equal(GROWN_RENT);
    const beforeGrowth = await exchangeBalance();
    await send(
      rollup,
      next.growPoolPage(admin.publicKey, grown, POOL_GROW_SLOTS),
      admin,
    );
    expect(beforeGrowth - (await exchangeBalance())).to.equal(GROWN_RENT);
    const after = await poolPage(grown);
    expect([after.capacity, after.free]).to.deep.equal([
      POOL_CREATE_SLOTS + POOL_GROW_SLOTS,
      POOL_CREATE_SLOTS + POOL_GROW_SLOTS,
    ]);

    const seats = Math.floor(
      ((await throughThePort(addresses.ledger)).length - LEDGER_PREFIX) /
        SEAT_LEN,
    );
    const full = sidecarLen(seats);
    const calls = Math.ceil(full / SIDECAR_STEP);
    await refuses(
      send(
        rollup,
        next.devSidecar(stranger.publicKey, POOL_PAGE_NUMBERS),
        stranger,
      ),
      "NotAdmin",
    );
    const beforeSidecar = await exchangeBalance();
    for (let call = 1; call < calls; call += 1) {
      await send(
        rollup,
        next.devSidecar(admin.publicKey, POOL_PAGE_NUMBERS),
        admin,
      );
    }
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).homePages,
      "off until the sidecar holds every row",
    ).to.equal(0);
    await refuses(
      send(
        rollup,
        next.devSidecar(admin.publicKey, POOL_PAGE_NUMBERS.slice(1)),
        admin,
      ),
      "PoolPageMismatch",
      "the last call naming seven pages",
    );
    await send(
      rollup,
      next.devSidecar(admin.publicKey, POOL_PAGE_NUMBERS),
      admin,
    );
    expect(beforeSidecar - (await exchangeBalance())).to.equal(
      rollupRent(full) + rollupRent(SEALED_PERMISSION_LEN),
    );
    const sidecar = await throughThePort(nextAddresses.sidecar);
    expect(sidecar.length, "96 + 128 a seat").to.equal(96 + 128 * seats);
    expect(decodeSidecar(sidecar)).to.deep.equal({
      ready: true,
      capacity: seats,
      rowsReady: seats,
    });
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).homePages,
    ).to.equal(HOME_PAGES_ON);
    await refuses(
      send(rollup, next.devSidecar(admin.publicKey, POOL_PAGE_NUMBERS), admin),
      "AlreadyReady",
    );
    story.poolFree = await freeInPool();
    expect(story.poolFree, "3 + 6 * 79 + 159").to.equal(
      SMALL_PAGE_SLOTS + 7 * POOL_CREATE_SLOTS + POOL_GROW_SLOTS,
    );

    await refuses(
      ordered(trader, A, bid(PRICE, INLINE_LOTS), null),
      "ChainIncomplete",
      "an order that names no pool account",
    );
    await refuses(
      ordered(trader, A, bid(PRICE, INLINE_LOTS), POOL_PAGE_NUMBERS.slice(1)),
      "PoolPageMismatch",
      "an order that names seven pool pages",
    );
  });

  it("trades six markets: four in the seat's slots, the fifth and sixth in slots of its home page claimed in the order's own call, linked from its row, counted in its seat and shown by a sync, fills and fees exact", async () => {
    const { trader, maker, secondMaker } = story;
    const home = homePageOf(trader.seat);
    const reserved = await reserves();
    for (const id of INLINE) await bought(maker, trader, id, INLINE_LOTS);
    expect(await inlineMarkets(trader)).to.deep.equal(INLINE);
    expect(await countInLedger(trader)).to.equal(0);
    expect((await homePage(trader)).free).to.equal(SMALL_PAGE_SLOTS);

    await bought(secondMaker, trader, E, E_LOTS);
    let page = await homePage(trader);
    expect([page.free, page.livePositions, page.slots.length]).to.deep.equal([
      SMALL_PAGE_SLOTS - 1,
      1,
      1,
    ]);
    expect(
      Buffer.from(page.slots[0].bytes),
      "slot 0, generation 0, E's 10 lots bought at 150,000",
    ).to.deep.equal(
      freshSlotBytes(0, trader.seat, E, E_LOTS, -E_LOTS * PRICE, 0n),
    );
    expect(await rowOf(trader)).to.deep.equal({
      overflowHead: { slot: 0, generation: 0 },
      overflowCount: 1,
    });
    expect(await countInLedger(trader)).to.equal(1);

    await bought(secondMaker, trader, F, F_LOTS);
    page = await homePage(trader);
    expect([page.free, page.livePositions]).to.deep.equal([
      SMALL_PAGE_SLOTS - 2,
      2,
    ]);
    expect(page.slots[0].position.next, "E links to F").to.deep.equal({
      slot: 1,
      generation: 0,
    });
    expect(
      Buffer.from(page.slots[1].bytes),
      "slot 1, generation 0, F's 100 lots bought at 150,000",
    ).to.deep.equal(
      freshSlotBytes(0, trader.seat, F, F_LOTS, -F_LOTS * PRICE, 0n),
    );
    expect(
      (await chainOf(trader)).map((position) => [
        position.marketId,
        ...held(position),
      ]),
    ).to.deep.equal([
      [E, E_LOTS, -E_LOTS * PRICE, 0n],
      [F, F_LOTS, -F_LOTS * PRICE, 0n],
    ]);
    expect(await rowOf(trader)).to.deep.equal({
      overflowHead: { slot: 0, generation: 0 },
      overflowCount: 2,
    });
    expect(await countInLedger(trader)).to.equal(2);
    expect(await inlineMarkets(trader), "the slots hold A to D").to.deep.equal(
      INLINE,
    );
    expect(ALL_LOTS * FEE_PER_LOT).to.equal(ENTRY_FEES);
    expect((await seatOf(trader)).collateral).to.equal(
      TRADER_COLLATERAL - ENTRY_FEES,
    );
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance,
      fees: reserved.fees + ENTRY_FEES,
    });
    expect(
      (await throughThePort(nextAddresses.stats4)).readBigUInt64LE(
        STATS4_OPEN_INTEREST_AT + 8 * F,
      ),
      "F's open interest in the statistics, as its book keeps it",
    ).to.equal((await fundingThroughThePort(F)).openInterest);
    expect((await fundingThroughThePort(F)).openInterest).to.equal(F_LOTS);

    const syncing =
      (poolPages: number[] | undefined): KeyedBuild =>
      (use, clientOrderId, expiresAt) =>
        next.syncView({
          ...keyedCall(trader, use, F, clientOrderId, expiresAt),
          poolPages,
        });
    const viewBytes = () =>
      throughThePort(addresses.view(trader.owner.publicKey));
    expect((await resultOf(trader, syncing([home]))).kind).to.equal(
      RESULT_KIND.sync,
    );
    expect(viewOverflow(await viewBytes())).to.deep.equal({
      overflowCount: 2,
      position: {
        marketId: F,
        openOrders: 0,
        base: F_LOTS,
        quote: -F_LOTS * PRICE,
        fundingCheckpoint: 0n,
        openBidLots: 0n,
        openAskLots: 0n,
      },
    });
    await resultOf(trader, syncing(undefined));
    expect(
      viewOverflow(await viewBytes()),
      "without the pool a sync shows the count and no position",
    ).to.deep.equal({ overflowCount: 2, position: null });
  });

  it("withdraws exactly to the initial margin with six positions named through the pool, and refuses an atom more, no pool account, the sidecar alone, every page but the home page, and the risk pages without F's", async () => {
    const { trader } = story;
    const home = homePageOf(trader.seat);
    expect((ALL_LOTS * PRICE * IM_BPS) / BPS, "10% of 150 * 150,000").to.equal(
      INITIAL_MARGIN,
    );
    expect(TRADER_COLLATERAL - ENTRY_FEES - INITIAL_MARGIN).to.equal(MOST);
    const state = async () => [
      await seatOf(trader),
      await poolPageBytes(home),
      await rowOf(trader),
    ];
    const before = await state();

    await refuses(
      withdrawn(trader, MOST + 1n),
      "InsufficientMargin",
      "an atom past the initial margin",
    );
    await refuses(
      withdrawn(trader, MOST, null),
      "ChainIncomplete",
      "no pool page, the sidecar read only",
    );
    await refuses(
      withdrawn(trader, MOST, []),
      "ChainIncomplete",
      "no pool page, the sidecar writable",
    );
    await refuses(
      withdrawn(
        trader,
        MOST,
        POOL_PAGE_NUMBERS.filter((page) => page !== home),
      ),
      "ChainIncomplete",
      "every pool page but the home page",
    );
    await refuses(
      withdrawn(
        trader,
        MOST,
        [home],
        PAGES.filter((page) => page !== F_PAGE),
      ),
      "RiskPageMismatch",
      "the risk pages without page 4, F's",
    );
    expect(await state(), "the refusals change nothing").to.deep.equal(before);

    const destination = tokenAccount(trader, mints.nUSD);
    const paid = await balanceOf(destination);
    const withdrawal = withdrawingWith(trader, MOST, [home]);
    expect(
      withdrawal.keys.length,
      "12 accounts, the meter and the deposit cursor among them, with the sidecar, six risk pages and the home page",
    ).to.equal(19);
    const signature = await send(rollup, withdrawal, trader.owner);
    expect((await balanceOf(destination)) - paid).to.equal(MOST);
    expect((await seatOf(trader)).collateral).to.equal(INITIAL_MARGIN);
    await reportedUnits(
      `withdraw_v4, six positions, two in the pool, ${withdrawal.keys.length} accounts`,
      signature,
    );
  });

  it("gives the fifth market's slot back when its position closes, with a new generation and no bytes, and a second seat on the same page takes that slot with only its own bytes", async () => {
    const { trader, second, maker, secondMaker } = story;
    await soldBack(secondMaker, trader, E, E_LOTS);
    let page = await homePage(trader);
    expect([page.free, page.livePositions, page.freeLen]).to.deep.equal([
      SMALL_PAGE_SLOTS - 1,
      1,
      1,
    ]);
    expect(
      Buffer.from(page.slots[0].bytes),
      "free, generation 1, nothing else",
    ).to.deep.equal(freedSlotBytes(1));
    expect(await rowOf(trader)).to.deep.equal({
      overflowHead: { slot: 1, generation: 0 },
      overflowCount: 1,
    });
    expect(await countInLedger(trader)).to.equal(1);
    expect((await seatOf(trader)).collateral, "a fee of 75 * 10").to.equal(
      INITIAL_MARGIN - E_LOTS * FEE_PER_LOT,
    );

    expect(homePageOf(second.seat)).to.equal(homePageOf(trader.seat));
    for (const id of INLINE) await bought(maker, second, id, SECOND_LOTS);
    await bought(secondMaker, second, E, SECOND_LOTS);
    page = await homePage(trader);
    expect([page.free, page.livePositions, page.slots.length]).to.deep.equal([
      SMALL_PAGE_SLOTS - 2,
      2,
      2,
    ]);
    expect(
      Buffer.from(page.slots[0].bytes),
      "slot 0 again, generation 1, the second seat's 8 lots of E and nothing of the trader's 10",
    ).to.deep.equal(
      freshSlotBytes(1, second.seat, E, SECOND_LOTS, -SECOND_LOTS * PRICE, 0n),
    );
    expect(await rowOf(second)).to.deep.equal({
      overflowHead: { slot: 0, generation: 1 },
      overflowCount: 1,
    });
    expect(
      (await chainOf(trader)).map(({ marketId }) => marketId),
      "the trader's chain is F alone",
    ).to.deep.equal([F]);
  });

  it("applies funding on F, a pool market, and settles it on the seat's pool position when the seat is next touched, by an order on A", async () => {
    const { trader, secondMaker, helper } = story;
    const started = await fundingApplied(F, await fundingThroughThePort(F));
    expect(
      [started.index, started.carry, started.tradedPremium, started.tradedSize],
      "the fills so far were at the mark, so nothing moved, and a new interval starts",
    ).to.deep.equal([0n, 0n, 0n, 0n]);

    await bought(secondMaker, helper, F, PREMIUM_LOTS, PREMIUM_PRICE);
    const before = await fundingThroughThePort(F);
    expect([
      before.tradedPremium,
      before.tradedSize,
      before.openInterest,
    ]).to.deep.equal([PREMIUM, PREMIUM_LOTS, F_LOTS + PREMIUM_LOTS]);
    const after = await fundingApplied(F, before);
    const units = (state: { index: bigint; carry: bigint }) =>
      state.index * 65_536n + state.carry;
    expect(units(after) - units(before)).to.equal(FUNDING_STEP_UNITS);
    expect([after.index, after.carry]).to.deep.equal([1n, FUNDING_CARRY]);
    expect((await riskRowOnChain(F)).fundingIndex).to.equal(1n);

    expect(
      held(await pooled(trader, F)),
      "funding moves no seat by itself",
    ).to.deep.equal([F_LOTS, -F_LOTS * PRICE, 0n]);
    const untouched = await seatOf(trader);
    const touch = await measured(
      trader,
      ordering(trader, A, bid(TOUCH_BID, TOUCH_LOTS)),
    );
    expect([touch.result.status, touch.result.filled]).to.deep.equal([
      RESULT_STATUS.remainderCancelled,
      0n,
    ]);
    expect(
      held(await pooled(trader, F)),
      "100 lots pay 100 * (1 - 0) out of the quote",
    ).to.deep.equal([F_LOTS, -F_LOTS * PRICE - FUNDING_PAID, 1n]);
    const touched = await seatOf(trader);
    expect([touched.collateral, touched.positions]).to.deep.equal([
      untouched.collateral,
      untouched.positions,
    ]);
    expect(
      touch.accounts,
      "the order's 11 accounts, its market's extension among them, six risk pages, the sidecar and eight pool pages",
    ).to.equal(26);
    await reportedUnits(
      `place_order_v4, five positions, one in the pool, ${touch.accounts} accounts`,
      touch.signature,
    );
  });

  it("liquidates the seat when F alone falls: not at 137,400, and at 137,000 on A in its slots, then on F into the liquidator's free slot, then on F into the second seat's pool slot, penalties and insurance exact", async () => {
    const { trader, second, liquidator } = story;
    const equityAt = (mark: bigint) =>
      COLLATERAL_AT_FALL + F_LOTS * mark + F_QUOTE_AT_FALL;
    const maintenanceAt = (mark: bigint) =>
      ((4n * INLINE_LOTS * PRICE + F_LOTS * mark) * MM_BPS) / BPS;
    expect([equityAt(EDGE_F), maintenanceAt(EDGE_F)]).to.deep.equal([
      989_150n,
      987_000n,
    ]);
    expect([equityAt(BELOW_F), maintenanceAt(BELOW_F)]).to.deep.equal([
      949_150n,
      985_000n,
    ]);
    expect((await seatOf(trader)).collateral).to.equal(COLLATERAL_AT_FALL);
    expect((await pooled(trader, F)).quote).to.equal(F_QUOTE_AT_FALL);

    await walkedTo(F, EDGE_F);
    const early = await measured(
      liquidator,
      liquidating(liquidator, trader, A),
    );
    expect([early.result.kind, early.result.status]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.nothingToLiquidate,
    ]);
    await movedTo(F, BELOW_F);
    expect(PRICE - PENALTY_A).to.equal(148_500n);
    expect((PRICE * 100n + BPS - 1n) / BPS).to.equal(PENALTY_A);
    expect((BELOW_F * 100n + BPS - 1n) / BPS).to.equal(PENALTY_F);

    const outcome = (landed: Awaited<ReturnType<typeof measured>>) => [
      landed.result.kind,
      landed.result.status,
      landed.result.filled,
      landed.result.filledNotional,
      landed.result.orderSeq,
      landed.result.fee,
    ];
    const taken = (penalty: bigint, mark: bigint) => [
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.liquidated,
      ONE,
      mark - penalty,
      penalty / 2n,
      0n,
    ];

    let reserved = await reserves();
    const liquidatorHeld = await seatOf(liquidator);
    const onA = await measured(liquidator, liquidating(liquidator, trader, A));
    expect(outcome(onA), "A, in the trader's slots").to.deep.equal(
      taken(PENALTY_A, PRICE),
    );
    const traderA = positionOn(await seatOf(trader), A);
    expect([traderA.base, traderA.quote]).to.deep.equal([
      INLINE_LOTS - ONE,
      -INLINE_LOTS * PRICE + (PRICE - PENALTY_A),
    ]);
    let liquidatorSeat = await seatOf(liquidator);
    expect([
      positionOn(liquidatorSeat, A).base,
      positionOn(liquidatorSeat, A).quote,
      liquidatorSeat.collateral,
    ]).to.deep.equal([
      ONE,
      -(PRICE - PENALTY_A),
      liquidatorHeld.collateral - PENALTY_A / 2n,
    ]);
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + PENALTY_A / 2n,
      fees: reserved.fees,
    });
    expect(onA.accounts, "26 accounts").to.equal(26);
    await reportedUnits(
      `liquidate_v4 on an inline position, target with five positions, one in the pool, ${onA.accounts} accounts`,
      onA.signature,
    );

    reserved = await reserves();
    const onF = await measured(liquidator, liquidating(liquidator, trader, F));
    expect(outcome(onF), "F, in the trader's pool").to.deep.equal(
      taken(PENALTY_F, BELOW_F),
    );
    liquidatorSeat = await seatOf(liquidator);
    expect(
      held(positionOn(liquidatorSeat, F)),
      "F lands in the liquidator's free slot, at F's funding index",
    ).to.deep.equal([ONE, -(BELOW_F - PENALTY_F), 1n]);
    expect(await countInLedger(liquidator)).to.equal(0);
    expect(held(await pooled(trader, F))).to.deep.equal([
      F_LOTS - ONE,
      F_QUOTE_AT_FALL + (BELOW_F - PENALTY_F),
      1n,
    ]);
    await reportedUnits(
      `liquidate_v4 on a pool position, target with five positions, one in the pool, ${onF.accounts} accounts`,
      onF.signature,
    );

    const intoPool = await measured(second, liquidating(second, trader, F));
    expect(
      outcome(intoPool),
      "F, taken by a seat with four positions in its slots",
    ).to.deep.equal(taken(PENALTY_F, BELOW_F));
    expect(
      held(await pooled(second, F)),
      "F lands in the second seat's pool slot",
    ).to.deep.equal([ONE, -(BELOW_F - PENALTY_F), 1n]);
    expect(await countInLedger(second)).to.equal(2);
    expect(
      (await chainOf(second)).map(({ marketId }) => marketId),
    ).to.deep.equal([E, F]);
    const page = await homePage(trader);
    expect(
      [page.free, page.livePositions],
      "the home page is full",
    ).to.deep.equal([0, SMALL_PAGE_SLOTS]);
    expect(held(await pooled(trader, F))).to.deep.equal([
      F_LOTS - 2n * ONE,
      F_QUOTE_AT_FALL + 2n * (BELOW_F - PENALTY_F),
      1n,
    ]);
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + PENALTY_F,
      fees: reserved.fees,
    });
    await reportedUnits(
      `liquidate_v4 into the liquidator's pool, target with five positions, one in the pool, ${intoPool.accounts} accounts`,
      intoPool.signature,
    );
  });

  it("with the home page full refuses a new pool position by the pool's own error and changes nothing, while a liquidation, a cancel, a withdrawal, a close and a reduce of the seat land", async () => {
    const { trader, second, maker, secondMaker } = story;
    const home = homePageOf(trader.seat);
    expect((await homePage(trader)).free).to.equal(0);

    const reserved = await reserves();
    const last = await measured(second, liquidating(second, trader, F));
    expect([last.result.status, last.result.filled]).to.deep.equal([
      LIQUIDATION_STATUS.liquidated,
      ONE,
    ]);
    expect(
      held(await pooled(second, F)),
      "the second seat's pool position grows in place",
    ).to.deep.equal([2n * ONE, -2n * (BELOW_F - PENALTY_F), 1n]);
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + PENALTY_F / 2n,
      fees: reserved.fees,
    });

    await walkedTo(F, PRICE);
    const aQuote = -INLINE_LOTS * PRICE + (PRICE - PENALTY_A);
    const fBase = F_LOTS - F_TAKEN;
    const fQuote = F_QUOTE_AT_FALL + F_TAKEN * (BELOW_F - PENALTY_F);
    expect(held(await pooled(trader, F))).to.deep.equal([fBase, fQuote, 1n]);
    const recovered =
      COLLATERAL_AT_FALL +
      ((INLINE_LOTS - ONE) * PRICE + aQuote) +
      (fBase * PRICE + fQuote);
    expect(recovered, "the equity back at 150,000").to.equal(EQUITY_RECOVERED);
    expect(((4n * INLINE_LOTS - ONE + fBase) * PRICE * IM_BPS) / BPS).to.equal(
      MARGIN_RECOVERED,
    );

    const unchanged = async () => [
      await seatOf(trader),
      await poolPageBytes(home),
      await rowOf(trader),
      await countInLedger(trader),
    ];
    const before = await unchanged();
    await refuses(
      ordered(trader, E, bid(PRICE, RESTING_LOTS)),
      "PoolFull",
      "a sixth market with the home page full",
    );
    expect(await unchanged(), "the refusal changes nothing").to.deep.equal(
      before,
    );

    const resting = await ordered(
      trader,
      F,
      restingBid(RESTING_BID, RESTING_LOTS),
    );
    expect(resting.status).to.equal(RESULT_STATUS.rested);
    let position = await pooled(trader, F);
    expect([position.openOrders, position.openBidLots]).to.deep.equal([
      1,
      RESTING_LOTS,
    ]);
    const cancel = await resultOf(trader, (use, clientOrderId, expiresAt) =>
      next.cancelOrder(
        {
          ...keyedCall(trader, use, F, clientOrderId, expiresAt),
          poolPages: [home],
        },
        resting.orderSeq,
      ),
    );
    expect([cancel.kind, cancel.cancelled]).to.deep.equal([
      RESULT_KIND.cancel,
      1n,
    ]);
    position = await pooled(trader, F);
    expect([position.openOrders, position.openBidLots]).to.deep.equal([0, 0n]);

    const destination = tokenAccount(trader, mints.nUSD);
    const paid = await balanceOf(destination);
    await withdrawn(trader, FULL_POOL_WITHDRAWAL);
    expect((await balanceOf(destination)) - paid).to.equal(
      FULL_POOL_WITHDRAWAL,
    );
    expect(recovered - FULL_POOL_WITHDRAWAL > MARGIN_RECOVERED).to.equal(true);

    await soldBack(maker, trader, D, INLINE_LOTS);
    expect(await inlineMarkets(trader), "D closed").to.deep.equal([A, B, C]);

    await soldBack(secondMaker, trader, F, REDUCING_BID_LOTS, REDUCED_LOTS);
    expect(held(await pooled(trader, F))).to.deep.equal([
      F_LOTS_LEFT,
      F_QUOTE_LEFT,
      1n,
    ]);
    expect(fQuote + REDUCED_LOTS * PRICE).to.equal(F_QUOTE_LEFT);
    expect((await homePage(trader)).free, "still full").to.equal(0);
  });

  it("refuses to close the seat while its one pool position stays, with nothing else left, closes it once that position is sold, and gives every pool slot back", async () => {
    const { trader, second, maker, secondMaker } = story;
    const home = homePageOf(trader.seat);
    const sold = await ordered(second, F, sell(PRICE, 2n * ONE));
    expect([sold.status, sold.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      2n * ONE,
    ]);
    await soldBack(secondMaker, second, E, SECOND_LOTS);
    expect(await rowOf(second)).to.deep.equal({
      overflowHead: null,
      overflowCount: 0,
    });
    expect(await countInLedger(second)).to.equal(0);

    await soldBack(maker, trader, A, INLINE_LOTS - ONE);
    await soldBack(maker, trader, B, INLINE_LOTS);
    await soldBack(maker, trader, C, INLINE_LOTS);
    expect(
      await inlineMarkets(trader),
      "no position in the slots",
    ).to.deep.equal([]);
    expect(
      (await chainOf(trader)).map((position) => [
        position.marketId,
        ...held(position),
      ]),
    ).to.deep.equal([[F, F_LOTS_LEFT, F_QUOTE_LEFT, 1n]]);
    expect(await countInLedger(trader)).to.equal(1);
    const fees = (lots: bigint) => lots * FEE_PER_LOT;
    expect(
      COLLATERAL_AT_FALL -
        FULL_POOL_WITHDRAWAL -
        fees(INLINE_LOTS) -
        fees(REDUCED_LOTS) -
        PENALTY_A -
        fees(INLINE_LOTS - ONE) -
        2n * fees(INLINE_LOTS),
      "D, F and A to C sold back at 150,000, A's 1,500 lost to the takeover",
    ).to.equal(COLLATERAL_BEFORE_RISE);
    expect((await seatOf(trader)).collateral).to.equal(COLLATERAL_BEFORE_RISE);

    await walkedTo(F, RISEN_F);
    const equity =
      COLLATERAL_BEFORE_RISE + F_LOTS_LEFT * RISEN_F + F_QUOTE_LEFT;
    const marginAtRise = (F_LOTS_LEFT * RISEN_F * IM_BPS) / BPS;
    expect([equity, marginAtRise]).to.deep.equal([3_901_090n, 1_530_000n]);
    expect(equity - COLLATERAL_BEFORE_RISE >= marginAtRise).to.equal(true);
    await withdrawn(trader, COLLATERAL_BEFORE_RISE);
    expect((await seatOf(trader)).collateral).to.equal(0n);

    const owner = trader.owner.publicKey;
    const closing = () =>
      send(rollup, next.closeTrader(owner, true), trader.owner);
    const seatBefore = await seatOf(trader);
    await refuses(
      closing(),
      "SeatNotEmpty",
      "a pool position and nothing else",
    );
    expect(await seatOf(trader)).to.deep.equal(seatBefore);
    expect(await rollup.getAccountInfo(addresses.view(owner))).to.not.equal(
      null,
    );

    await soldBack(secondMaker, trader, F, F_LOTS_LEFT, F_LOTS_LEFT, RISEN_F);
    expect(feeOn(F_LOTS_LEFT, RISEN_F)).to.equal(7_650n);
    expect(
      F_QUOTE_LEFT + F_LOTS_LEFT * RISEN_F - feeOn(F_LOTS_LEFT, RISEN_F),
    ).to.equal(LAST_PAYOUT);
    expect((await seatOf(trader)).collateral).to.equal(LAST_PAYOUT);
    expect(await rowOf(trader)).to.deep.equal({
      overflowHead: null,
      overflowCount: 0,
    });
    expect(await countInLedger(trader)).to.equal(0);
    const page = await homePage(trader);
    expect([page.free, page.livePositions]).to.deep.equal([
      SMALL_PAGE_SLOTS,
      0,
    ]);
    expect(
      await freeInPool(),
      "back to the count the pool started with",
    ).to.equal(story.poolFree);

    await withdrawn(trader, LAST_PAYOUT, [home]);
    await closing();
    expect(await rollup.getAccountInfo(addresses.view(owner))).to.equal(null);
    expect((await ledgerThroughThePort()).seats[trader.seat].status).to.equal(
      SEAT_CLOSED,
    );
  });

  it("measures a seat at four, eight and twelve positions, its order, withdrawal and liquidation within the transaction limits, and refuses a thirteenth market", async () => {
    const { liquidator } = story;
    const avoided = homePageOf(story.trader.seat);
    const wide = await seatOnPage(5n * USD, avoided, false);
    const counter = await seatOnPage(50n * USD, avoided, false);
    const markets = [A, B, C, D, E, F, ...MEASURED_ONLY];
    expect(markets.length).to.equal(MAX_POSITIONS);

    for (const [at, id] of markets.entries()) {
      await bought(
        counter,
        wide,
        id,
        MEASURED_LOTS,
        (await riskRowOnChain(id)).mark,
      );
      const positions = at + 1;
      if (positions % 4 !== 0) continue;
      expect(await countInLedger(wide)).to.equal(positions - 4);
      expect((await chainOf(wide)).length).to.equal(positions - 4);

      const placed = await measured(
        wide,
        ordering(wide, A, bid(TOUCH_BID, MEASURED_LOTS)),
      );
      expect(placed.result.status).to.equal(RESULT_STATUS.remainderCancelled);
      const writable = placed.keys.filter((key) => key.isWritable).length + 1;
      const loaded = await loadedBytes(placed.keys);
      expect(writable, "the fee payer and the writable accounts").to.be.at.most(
        MAX_WRITABLE,
      );
      expect(loaded).to.be.below(MAX_LOADED_BYTES);
      await reportedUnits(
        `place_order_v4, ${positions} positions, ${positions - 4} in the pool, ${placed.accounts} accounts, ${writable} writable, ${loaded} bytes`,
        placed.signature,
      );

      const withdrawal = withdrawingWith(wide, 1n, [homePageOf(wide.seat)]);
      const signature = await send(rollup, withdrawal, wide.owner);
      await reportedUnits(
        `withdraw_v4, ${positions} positions, ${positions - 4} in the pool, ${withdrawal.keys.length} accounts`,
        signature,
      );

      const looked = await measured(
        liquidator,
        liquidating(liquidator, wide, A),
      );
      expect(looked.result.status).to.equal(
        LIQUIDATION_STATUS.nothingToLiquidate,
      );
      await reportedUnits(
        `liquidate_v4 that values the target and takes nothing, ${positions} positions, ${positions - 4} in the pool, ${looked.accounts} accounts`,
        looked.signature,
      );
    }

    await refuses(
      ordered(wide, THIRTEENTH, bid(PRICE, MEASURED_LOTS)),
      "SlotsFull",
      "a thirteenth market",
    );
  });

  it("lets a liquidation takeover use a page's reserve that refuses every ordinary claim, one reserve slot per seat at a time, marks that slot until it is given back, and refuses a takeover once no slot is free at all", async () => {
    const { second } = story;
    const home = homePageOf(story.trader.seat);
    expect((await homePage(second)).page).to.equal(home);
    expect((await homePage(second)).free, "the home page is empty").to.equal(
      SMALL_PAGE_SLOTS,
    );
    expect(await inlineMarkets(second), "four markets held").to.deep.equal(
      INLINE,
    );
    const counterparty = await seatOnPage(50n * USD, home, false);
    const target = await seatOnPage(RESERVE_TARGET_COLLATERAL, home, true);
    for (const id of RESERVE_TARGET_MARKETS) {
      expect((await riskRowOnChain(id)).mark, `market ${id}`).to.equal(PRICE);
      await bought(counterparty, target, id, MEASURED_LOTS);
    }
    expect(
      (await chainOf(target)).map(({ marketId }) => marketId),
      "the fifth market in a slot of the home page",
    ).to.deep.equal([THIRTEENTH]);

    const reserving = (signer: typeof admin, reserve: number) =>
      send(
        rollup,
        next.devPoolReserve(signer.publicKey, home, reserve),
        signer,
      );
    await refuses(reserving(stranger, RESERVE), "NotAdmin");
    const { capacity } = await homePage(second);
    await refuses(
      reserving(admin, capacity + 1),
      "InvalidSettings",
      "a reserve above the page's capacity",
    );
    expect((await homePage(second)).reserve).to.equal(0);
    await reserving(admin, RESERVE);
    let page = await homePage(second);
    expect([page.free, page.reserve], "at exactly its reserve").to.deep.equal([
      RESERVE,
      RESERVE,
    ]);
    const refusedOpen = () =>
      refuses(
        ordered(
          second,
          RESERVE_OPEN_MARKET,
          restingBid(RESTING_BID, RESTING_LOTS),
        ),
        "PoolReserveOnly",
        "an ordinary fifth market",
      );
    await refusedOpen();

    await walkedTo(THIRTEENTH, RESERVE_FALL);
    const notional = (lots: bigint) => lots * PRICE;
    const equity =
      RESERVE_TARGET_COLLATERAL -
      BigInt(RESERVE_TARGET_MARKETS.length) * feeOn(MEASURED_LOTS, PRICE) -
      MEASURED_LOTS * (PRICE - RESERVE_FALL);
    const maintenance =
      ((notional(4n * MEASURED_LOTS) + MEASURED_LOTS * RESERVE_FALL) * MM_BPS) /
      BPS;
    expect([equity, maintenance], "below maintenance").to.deep.equal([
      187_375n,
      245_000n,
    ]);

    const [first, then, full] = RESERVE_TARGET_MARKETS;
    /** The home page's slots marked as taken from the reserve: owner and market. */
    const reserveSlots = async () =>
      (await homePage(second)).slots
        .filter(({ fromReserve }) => fromReserve)
        .map(({ ownerSeat, position }) => [ownerSeat, position.marketId]);
    const takenOver = async (taken: number, free: number) => {
      const takeover = await measured(
        second,
        liquidating(second, target, taken),
      );
      expect(
        [takeover.result.status, takeover.result.filled],
        `the takeover on ${taken}`,
      ).to.deep.equal([LIQUIDATION_STATUS.liquidated, ONE]);
      page = await homePage(second);
      expect([page.free, page.reserve], `after ${taken}`).to.deep.equal([
        free,
        RESERVE,
      ]);
      expect(await reserveSlots(), `${taken} from the reserve`).to.deep.equal([
        [second.seat, taken],
      ]);
    };
    const unchanged = async () => [
      await seatOf(second),
      await seatOf(target),
      await poolPageBytes(home),
    ];
    const refusedTakeover = async (taken: number, why: string) => {
      const before = await unchanged();
      const refused = await measured(
        second,
        liquidating(second, target, taken),
      );
      expect(refused.result.status, why).to.equal(
        LIQUIDATION_STATUS.liquidatorSlotsFull,
      );
      expect(await unchanged(), why).to.deep.equal(before);
    };

    await takenOver(first, RESERVE - 1);
    await refusedTakeover(then, "a second reserve slot for one seat");
    await soldBack(counterparty, second, first, MEASURED_LOTS, ONE);
    expect((await homePage(second)).free, "the slot back").to.equal(RESERVE);
    expect(await reserveSlots(), "its mark gone with it").to.deep.equal([]);
    await takenOver(then, RESERVE - 1);

    await reserving(admin, 0);
    const resting = await ordered(
      second,
      RESERVE_OPEN_MARKET,
      restingBid(RESTING_BID, RESTING_LOTS),
    );
    expect(
      resting.status,
      "an ordinary claim above the reserve, beside a reserve slot",
    ).to.equal(RESULT_STATUS.rested);
    page = await homePage(second);
    expect([page.free, page.reserve]).to.deep.equal([0, 0]);
    expect(
      (await chainOf(second)).map(({ marketId }) => marketId).sort(),
      "a reserve slot and an ordinary one",
    ).to.deep.equal([then, RESERVE_OPEN_MARKET].sort());
    expect(await reserveSlots()).to.deep.equal([[second.seat, then]]);
    await refusedTakeover(full, "no free slot at all");

    const cancel = await resultOf(second, (use, clientOrderId, expiresAt) =>
      next.cancelOrder(
        {
          ...keyedCall(
            second,
            use,
            RESERVE_OPEN_MARKET,
            clientOrderId,
            expiresAt,
          ),
          poolPages: [home],
        },
        resting.orderSeq,
      ),
    );
    expect([cancel.kind, cancel.cancelled]).to.deep.equal([
      RESULT_KIND.cancel,
      1n,
    ]);
    await soldBack(counterparty, second, then, MEASURED_LOTS, ONE);
    await reserving(admin, RESERVE);
    page = await homePage(second);
    expect([page.free, page.reserve], "the reserve whole again").to.deep.equal([
      RESERVE,
      RESERVE,
    ]);
    expect(await reserveSlots()).to.deep.equal([]);
    expect(await rowOf(second)).to.deep.equal({
      overflowHead: null,
      overflowCount: 0,
    });
    await refusedOpen();

    await reserving(admin, 0);
    expect((await homePage(second)).reserve).to.equal(0);
  });

  it("publishes each pool page's capacity and whether its free slots above its reserve run low in the root record, for anyone and while paused, writes nothing else there, and refuses a call that does not name the eight pages once each", async () => {
    const before = await rootBytes();
    expect(
      decodeRoot4(before).poolSupply,
      "nothing published yet",
    ).to.deep.equal(POOL_PAGE_NUMBERS.map(() => ({ capacity: 0, low: false })));
    await refuses(
      publishing(POOL_PAGE_NUMBERS.slice(1)),
      "PoolPageMismatch",
      "seven pages",
    );
    await refuses(
      publishing([...POOL_PAGE_NUMBERS.slice(0, 7), 1]),
      "PoolPageMismatch",
      "a page named twice",
    );

    const reserved = POOL_PAGES;
    await send(
      rollup,
      next.devPoolReserve(admin.publicKey, reserved, PUBLISHED_RESERVE),
      admin,
    );
    const pausing = async (paused: boolean) =>
      send(rollup, await exchangePausing(paused), admin);
    await pausing(true);
    let signature: string;
    try {
      signature = await publishing([...POOL_PAGE_NUMBERS].reverse());
    } finally {
      await pausing(false);
    }
    await reportedUnits("publish_pool_supply_v4, eight pages", signature);

    const after = await rootBytes();
    const published = decodeRoot4(after).poolSupply;
    for (const page of POOL_PAGE_NUMBERS) {
      const { capacity, free, reserve } = await poolPage(page);
      expect(reserve, `page ${page}'s reserve`).to.equal(
        page === reserved ? PUBLISHED_RESERVE : 0,
      );
      expect(published[page - 1], `page ${page}`).to.deep.equal({
        capacity,
        low: runsLow(capacity, free - reserve),
      });
    }
    expect(
      [
        Buffer.from(after.subarray(0, ROOT4_POOL_SUPPLY_AT)),
        Buffer.from(after.subarray(ROOT4_POOL_SUPPLY_END)),
      ],
      "every other byte of the root record",
    ).to.deep.equal([
      Buffer.from(before.subarray(0, ROOT4_POOL_SUPPLY_AT)),
      Buffer.from(before.subarray(ROOT4_POOL_SUPPLY_END)),
    ]);
    await send(
      rollup,
      next.devPoolReserve(admin.publicKey, reserved, 0),
      admin,
    );
  });

  it("measures a keeper's range liquidation over 64 seats, 40 of them at twelve positions, with and without takeovers, each call ending where its compute ends and the next going on from there, and an order sent to 32 such makers", async function () {
    this.timeout(1_800_000);
    const { liquidator } = story;
    const avoided = homePageOf(story.trader.seat);
    const markets = [A, B, C, D, E, F, ...MEASURED_ONLY];
    expect(markets.length).to.equal(MAX_POSITIONS);
    const dealer = await seatOnPage(DEALER_COLLATERAL, avoided, false);
    const crowd: Trader[] = [];
    while (crowd.length < CROWD_SEATS) {
      const underwater = crowd.length >= CROWD_SEATS - UNDERWATER_SEATS;
      crowd.push(
        await seatOnPage(
          underwater ? UNDERWATER_COLLATERAL : CROWD_COLLATERAL,
          avoided,
          false,
        ),
      );
    }
    const underwater = crowd.slice(CROWD_SEATS - UNDERWATER_SEATS);
    const lotsOf = (seat: Trader, id: number) =>
      id === SWEPT && underwater.includes(seat)
        ? UNDERWATER_LOTS
        : MEASURED_LOTS;

    const pooledSlots = new Map<number, number>();
    for (const seat of [dealer, ...crowd]) {
      const page = homePageOf(seat.seat);
      pooledSlots.set(
        page,
        (pooledSlots.get(page) ?? 0) + MAX_POSITIONS - INLINE.length,
      );
    }
    for (const [page, slots] of pooledSlots) {
      while ((await poolPage(page)).free < slots) {
        await send(
          rollup,
          next.growPoolPage(admin.publicKey, page, POOL_GROW_SLOTS),
          admin,
        );
      }
    }

    for (const id of markets) {
      await walkedTo(id, PRICE);
      expect((await riskRowOnChain(id)).mark, `market ${id}`).to.equal(PRICE);
      const offered = crowd.reduce((sum, seat) => sum + lotsOf(seat, id), 0n);
      expect(
        (await ordered(dealer, id, offer(CROWD_PRICE, offered))).status,
        `the dealer's offer on ${id}`,
      ).to.equal(RESULT_STATUS.rested);
      await inBatches(crowd, async (seat) => {
        const lots = lotsOf(seat, id);
        const bought = await ordered(seat, id, bid(CROWD_PRICE, lots));
        expect(
          [bought.status, bought.filled],
          `seat ${seat.seat} on ${id}`,
        ).to.deep.equal([RESULT_STATUS.filled, lots]);
      });
    }
    for (const seat of crowd) {
      expect(await countInLedger(seat), `seat ${seat.seat}`).to.equal(
        MAX_POSITIONS - INLINE.length,
      );
    }
    story.dealer = dealer;
    story.crowd = crowd;

    const end = Math.max(...underwater.map(({ seat }) => seat)) + 1;
    expect(
      underwater.every(({ seat }) => seat >= end - 8),
      "the underwater seats at the end of every measured range",
    ).to.equal(true);
    const ranging =
      (start: number, count: number): KeyedBuild =>
      (use, clientOrderId, expiresAt) =>
        next.liquidateRange(
          {
            ...keyedCall(liquidator, use, SWEPT, clientOrderId, expiresAt),
            riskPages: PAGES,
            poolPages: POOL_PAGE_NUMBERS,
          },
          {
            start,
            count,
            size: UNDERWATER_LOTS,
            worstPrice: ANY_PRICE,
            maxTakeovers: KEEPER_TAKEOVERS,
          },
        );
    /**
     * The range of `count` seats that ends at the last underwater seat, as the keeper
     * sends it: each call ends where its compute ends and the next goes on from its
     * `next_start`, every call measured. A call never runs out of compute.
     */
    const rangeFollowed = async (count: number, what: string) => {
      const calls: Awaited<ReturnType<typeof measured>>[] = [];
      let range: SeatRange | null = { start: end - count, count };
      while (range !== null) {
        const { start } = range;
        const twelve = crowd.filter(
          ({ seat }) => seat >= start && seat < end,
        ).length;
        const label = `liquidate_range_v4, ${what}, call ${calls.length + 1} of a range of ${count} seats, asked for ${range.count} seats from ${start}, ${twelve} of them at twelve positions`;
        const swept = await measured(liquidator, ranging(start, range.count));
        const writable = swept.keys.filter((key) => key.isWritable).length + 1;
        const loaded = await loadedBytes(swept.keys);
        expect(writable).to.be.at.most(MAX_WRITABLE);
        expect(loaded).to.be.below(MAX_LOADED_BYTES);
        await reportedUnits(
          `${label}, ending before seat ${swept.result.orderSeq}, ${swept.result.code} takeovers, ${swept.accounts} accounts, ${writable} writable, ${loaded} bytes`,
          swept.signature,
        );
        calls.push(swept);
        range = restOfRange(range, swept.result);
      }
      return calls;
    };

    for (const count of [KEEPER_RANGE_SEATS, 32, 16, 8]) {
      const looked = await rangeFollowed(count, "nothing to take");
      expect(
        looked.map(({ result }) => result.code),
        "no takeover yet",
      ).to.deep.equal(looked.map(() => 0));
    }

    await walkedTo(SWEPT, SWEPT_FALL);
    const followed = await rangeFollowed(
      KEEPER_RANGE_SEATS,
      "four underwater at its end",
    );
    const taken = followed[followed.length - 1];
    expect(
      [
        taken.result.kind,
        followed.reduce((sum, { result }) => sum + result.code, 0),
      ],
      "the four underwater seats taken over",
    ).to.deep.equal([RESULT_KIND.liquidateRange, KEEPER_TAKEOVERS]);

    await send(
      rollup,
      instructions.updateExchange(
        admin.publicKey,
        settings({ maxSteps: MAX_FILLS }),
      ),
      admin,
    );
    const makers = crowd.slice(0, MAX_FILLS);
    await inBatches(makers, async (maker) => {
      expect(
        (await ordered(maker, OFFERED, offer(MAKER_ASK, MEASURED_LOTS))).status,
        `seat ${maker.seat}'s offer`,
      ).to.equal(RESULT_STATUS.rested);
    });
    const fills = ORDER_FILLS;
    const lotsBefore = new Map<Trader, bigint>();
    await inBatches(makers, async (maker) => {
      lotsBefore.set(maker, await lotsOn(maker, OFFERED));
    });
    const placed = await measured(
      dealer,
      ordering(
        dealer,
        OFFERED,
        bid(MAKER_ASK, BigInt(MAX_FILLS) * MEASURED_LOTS),
      ),
    );
    const writable = placed.keys.filter((key) => key.isWritable).length + 1;
    const loaded = await loadedBytes(placed.keys);
    expect(
      [placed.result.status, placed.result.filled],
      `an exchange allowing ${MAX_FILLS} steps, the next layout's call stops at ${fills}`,
    ).to.deep.equal([
      RESULT_STATUS.remainderCancelledStepLimit,
      BigInt(fills) * MEASURED_LOTS,
    ]);
    await reportedUnits(
      `place_order_v4 that fills ${fills} makers at twelve positions, each order the maker's last on the market, and stops at the step limit, ${placed.accounts} accounts, ${writable} writable, ${loaded} bytes`,
      placed.signature,
    );
    await send(
      rollup,
      instructions.updateExchange(admin.publicKey, settings()),
      admin,
    );

    const filled: Trader[] = [];
    await inBatches(makers, async (maker) => {
      if ((await lotsOn(maker, OFFERED)) !== lotsBefore.get(maker)) {
        filled.push(maker);
      }
    });
    expect(filled.length, "the makers the call reached").to.equal(fills);
    const left = makers.filter((maker) => !filled.includes(maker));
    await inBatches(left, async (maker) => {
      const cancel = await resultOf(maker, (use, clientOrderId, expiresAt) =>
        next.cancelAll(
          {
            ...keyedCall(maker, use, OFFERED, clientOrderId, expiresAt),
            poolPages: [homePageOf(maker.seat)],
          },
          1,
        ),
      );
      expect(cancel.cancelled, `seat ${maker.seat}'s offer left`).to.equal(1n);
    });
    expect(
      (
        await ordered(
          dealer,
          OFFERED,
          offer(CROWD_PRICE, BigInt(fills) * MEASURED_LOTS),
        )
      ).status,
      "the dealer's offer the filled makers buy back from",
    ).to.equal(RESULT_STATUS.rested);
    await inBatches(filled, async (maker) => {
      const bought = await ordered(
        maker,
        OFFERED,
        bid(CROWD_PRICE, MEASURED_LOTS),
      );
      expect(
        [bought.status, bought.filled],
        `seat ${maker.seat} buys its position back`,
      ).to.deep.equal([RESULT_STATUS.filled, MEASURED_LOTS]);
    });
    for (const seat of makers) {
      expect(
        await countInLedger(seat),
        `seat ${seat.seat} at twelve positions again, for the steps after`,
      ).to.equal(MAX_POSITIONS - INLINE.length);
    }
  });

  it("measures a reduce-only sale under a pause that walks past the whole walk budget of bids from makers at twelve positions and fills behind them, leaving them, and stops one bid further with the walk limit, removing the first ten it held back as a fired close would", async function () {
    this.timeout(1_800_000);
    const { dealer, crowd } = story;
    const atTwelve: Trader[] = [];
    for (const seat of crowd.slice(0, CROWD_SEATS - UNDERWATER_SEATS)) {
      if ((await countInLedger(seat)) === MAX_POSITIONS - INLINE.length) {
        atTwelve.push(seat);
      }
    }
    const [bare, calibrated, whole, beyond, ...makers] = atTwelve;
    const perMaker = Math.ceil((MAX_SKIPS + 1) / makers.length);
    expect(perMaker, "the bids each maker rests").to.be.at.most(8);

    const pausing = async (paused: boolean) =>
      send(rollup, await exchangePausing(paused), admin);
    let walled = 0;
    /** `count` more bids of one lot at `WALL_BID`, spread over the makers. */
    const walledBy = async (count: number) => {
      const owed = new Map<Trader, number>();
      for (let bid = walled; bid < walled + count; bid += 1) {
        const maker = makers[bid % makers.length];
        owed.set(maker, (owed.get(maker) ?? 0) + 1);
      }
      walled += count;
      await inBatches([...owed.keys()], async (maker) => {
        for (let bid = 0; bid < (owed.get(maker) ?? 0); bid += 1) {
          expect(
            (await ordered(maker, WALKED, restingBid(WALL_BID, ONE))).status,
            `seat ${maker.seat}'s bid`,
          ).to.equal(RESULT_STATUS.rested);
        }
      });
    };
    /** The lots the makers count as resting bids on the walked market. */
    const wallBids = async () => {
      let lots = 0n;
      for (const maker of makers) lots += await openBidsOn(maker, WALKED);
      return lots;
    };
    /** The dealer bids for 7 lots at `DEALER_BID`; then, paused, `taker` sells 7 down to it, reduce-only. */
    const soldUnderPause = async (taker: Trader, removed = 0n) => {
      expect(
        (await ordered(dealer, WALKED, restingBid(DEALER_BID, MEASURED_LOTS)))
          .status,
        "the dealer's bid",
      ).to.equal(RESULT_STATUS.rested);
      await pausing(true);
      try {
        const sold = await measured(
          taker,
          ordering(taker, WALKED, sell(DEALER_BID, MEASURED_LOTS)),
        );
        const label = `place_order_v4, reduce-only under a pause, ${walled} bids of makers at twelve positions walked past${removed > 0n ? ` and the first ${removed} removed` : ""}, a taker at twelve`;
        await reportedUnits(label, sold.signature);
        return { ...sold.result, units: await computeUnits(sold.signature) };
      } finally {
        await pausing(false);
      }
    };
    const filledAtTheDealer = [
      RESULT_STATUS.filled,
      MEASURED_LOTS,
      MEASURED_LOTS * DEALER_BID,
    ];

    await updating(WALKED, { minNotional: WALL_MIN_NOTIONAL });
    const restingBefore = await wallBids();
    const none = await soldUnderPause(bare);
    expect([none.status, none.filled, none.filledNotional]).to.deep.equal(
      filledAtTheDealer,
    );
    await walledBy(CALIBRATION_SKIPS);
    const some = await soldUnderPause(calibrated);
    expect([some.status, some.filled, some.filledNotional]).to.deep.equal(
      filledAtTheDealer,
    );
    expect(
      (await wallBids()) - restingBefore,
      "a sale that fills behind the bids it held back leaves them",
    ).to.equal(BigInt(CALIBRATION_SKIPS));
    await walledBy(MAX_SKIPS - CALIBRATION_SKIPS);
    const all = await soldUnderPause(whole);
    expect(
      [all.status, all.filled, all.filledNotional],
      "the whole budget walked and the dealer filled behind it",
    ).to.deep.equal(filledAtTheDealer);
    expect(
      (await wallBids()) - restingBefore,
      "every bid of the wall still rests",
    ).to.equal(BigInt(MAX_SKIPS));
    console.log(
      `      CU | one skip of a maker at twelve positions: ${(some.units - none.units) / CALIBRATION_SKIPS} over ${CALIBRATION_SKIPS}, ${(all.units - none.units) / MAX_SKIPS} over ${MAX_SKIPS}`,
    );

    await walledBy(1);
    const stopped = await soldUnderPause(beyond, HELD_BACK_REMOVALS);
    expect(
      [stopped.status, stopped.filled, stopped.cancelled],
      "one bid past the budget",
    ).to.deep.equal([
      RESULT_STATUS.remainderCancelledWalkLimit,
      0n,
      MEASURED_LOTS,
    ]);
    expect(
      (await wallBids()) - restingBefore,
      "its walk ended on the wall, so the first ten it held back went with their makers' lots, as a fired close's would",
    ).to.equal(BigInt(MAX_SKIPS + 1) - HELD_BACK_REMOVALS);
    await inBatches(makers, async (maker) => {
      const resting = await openBidsOn(maker, WALKED);
      if (resting === 0n) return;
      const cancel = await resultOf(maker, (use, clientOrderId, expiresAt) =>
        next.cancelAll(
          {
            ...keyedCall(maker, use, WALKED, clientOrderId, expiresAt),
            poolPages: [homePageOf(maker.seat)],
          },
          Number(resting),
        ),
      );
      expect(cancel.cancelled, `seat ${maker.seat}'s wall bids`).to.equal(
        resting,
      );
    });
    expect(await wallBids(), "the wall taken down").to.equal(0n);
    await updating(WALKED, { minNotional: limits().minNotional });
  });

  it("measures a pass of one fire whose order takes its own fill budget from makers at twelve positions and, on a reduce-only market, passes the bids it cannot fill, leaving them, and fills behind them at each attempt, on an inline position and one in the pool, the stop retried with the rest", async function () {
    this.timeout(1_800_000);
    const { dealer, crowd } = story;
    const atTwelve: Trader[] = [];
    for (const seat of crowd.slice(0, CROWD_SEATS - UNDERWATER_SEATS)) {
      if ((await countInLedger(seat)) === MAX_POSITIONS - INLINE.length) {
        atTwelve.push(seat);
      }
    }
    const [openHolder, stoppedHolder, ...makers] = atTwelve;
    const filling = makers.slice(0, FIRED_ORDER_FILLS);
    const blocking = makers.slice(
      FIRED_ORDER_FILLS,
      FIRED_ORDER_FILLS + BLOCKING_MAKERS,
    );
    expect(blocking.length, "seats at twelve positions enough").to.equal(
      BLOCKING_MAKERS,
    );
    const perps = [...EARLIER_PERPS, ...CREATED];
    const flipped = 2n * MEASURED_LOTS;

    expect(
      await gatesOnChain(),
      "the core switch and new claims, attached exits closed",
    ).to.equal(TRADING);
    expect(await perpsOnChain(), "the story's perp markets").to.have.members(
      perps,
    );
    await turnedOnExits();
    for (const marketId of [FIRED_INLINE, FIRED_POOLED]) {
      const where =
        marketId === FIRED_INLINE
          ? "an inline position"
          : "a position in the pool";
      /** One pass of at most one fire, as the crank sends it, measured. */
      const firedOnce = async (label: string) => {
        const signature = await sentAsTheCrankSends(
          rollup,
          firePass(instructions, marketId, 1, perps),
          stranger,
        );
        await reportedUnits(label, signature);
        const units = await computeUnits(signature);
        console.log(
          `      CU | ${label}: ${FIRE_COMPUTE_UNITS - units} units to spare of ${FIRE_COMPUTE_UNITS}`,
        );
        return units;
      };
      const lotsOf = (seats: Trader[]) =>
        Promise.all(seats.map((seat) => lotsOn(seat, marketId)));
      const openBidsOf = (seats: Trader[]) =>
        Promise.all(seats.map((seat) => openBidsOn(seat, marketId)));

      await updating(marketId, { minNotional: WALL_MIN_NOTIONAL });
      await movedTo(marketId, PRICE);
      expect(
        (
          await ordered(
            dealer,
            marketId,
            offer(
              DEALER_PRICE,
              HOLDER_LOTS + STOPPED_HOLDER_LOTS - 2n * MEASURED_LOTS,
            ),
          )
        ).status,
        "the dealer's offer",
      ).to.equal(RESULT_STATUS.rested);
      for (const [holder, lots] of [
        [openHolder, HOLDER_LOTS],
        [stoppedHolder, STOPPED_HOLDER_LOTS],
      ] as const) {
        const buying = lots - MEASURED_LOTS;
        const bought = await ordered(
          holder,
          marketId,
          bid(DEALER_PRICE, buying),
        );
        expect([bought.status, bought.filled]).to.deep.equal([
          RESULT_STATUS.filled,
          buying,
        ]);
      }
      expect(
        (
          await ordered(
            dealer,
            marketId,
            restingBid(DEALER_PRICE, flipped * BigInt(filling.length)),
          )
        ).status,
        "the dealer's bid",
      ).to.equal(RESULT_STATUS.rested);
      await inBatches(filling, async (maker) => {
        const sold = await ordered(
          maker,
          marketId,
          order(SIDE.ask, ORDER_TYPE.immediateOrCancel, DEALER_PRICE, flipped),
        );
        expect([sold.status, sold.filled], `seat ${maker.seat}`).to.deep.equal([
          RESULT_STATUS.filled,
          flipped,
        ]);
      });
      for (let round = 0; round < 2; round += 1) {
        await inBatches(filling, async (maker) => {
          expect(
            (await ordered(maker, marketId, restingBid(FILLED_BID, ONE)))
              .status,
            `seat ${maker.seat}'s bid`,
          ).to.equal(RESULT_STATUS.rested);
        });
      }
      const handles = new Map<Trader, bigint>();
      for (const [holder, trigger] of [
        [openHolder, OPEN_STOP],
        [stoppedHolder, STOPPED_STOP],
      ] as const) {
        await roomForAnExit(holder);
        const set = await resultOf(
          holder,
          settingStop(holder, marketId, trigger),
        );
        expect(set.status, `the stop at ${trigger}`).to.equal(
          RESULT_STATUS.done,
        );
        handles.set(holder, set.orderSeq);
      }
      expect(await lotsOf([openHolder, stoppedHolder])).to.deep.equal([
        HOLDER_LOTS,
        STOPPED_HOLDER_LOTS,
      ]);
      expect(
        await lotsOf(filling),
        "every bid of a seat short there",
      ).to.deep.equal(filling.map(() => -MEASURED_LOTS));
      const cancelled = async (holder: Trader) => {
        const result = await resultOf(
          holder,
          cancellingExit(holder, marketId, handles.get(holder)!),
        );
        expect(result.status, "the stop cancelled").to.equal(
          RESULT_STATUS.done,
        );
      };

      await movedTo(marketId, OPEN_FALL);
      await firedOnce(
        `fire_triggers_v4 of one stop on ${where}, the holder at twelve positions, its order filling ${FIRED_ORDER_FILLS} one-lot bids of makers at twelve positions`,
      );
      expect(
        await lotsOn(openHolder, marketId),
        "the fired order's own fill budget",
      ).to.equal(HOLDER_LOTS - BigInt(FIRED_ORDER_FILLS));
      expect(await lotsOf(filling), "one bid of each short seat").to.deep.equal(
        filling.map(() => ONE - MEASURED_LOTS),
      );
      expect(
        await heapOn(marketId),
        "the stop retried with the rest, the second stop not yet crossed",
      ).to.deep.equal({ records: 2, lengths: [0, 1, 0, 0, 1] });
      await cancelled(openHolder);

      await inBatches(blocking, async (maker) => {
        for (let bid = 0; bid < BIDS_PER_BLOCKING_MAKER; bid += 1) {
          expect(
            (await ordered(maker, marketId, restingBid(BLOCKING_BID, ONE)))
              .status,
            `seat ${maker.seat}'s bid`,
          ).to.equal(RESULT_STATUS.rested);
        }
      });
      expect(await openBidsOf(blocking)).to.deep.equal(
        blocking.map(() => BigInt(BIDS_PER_BLOCKING_MAKER)),
      );
      const topUp = filling.slice(
        0,
        2 * FILLED_BEHIND_THE_WALL - FIRED_ORDER_FILLS,
      );
      for (const maker of topUp) {
        expect(
          (await ordered(maker, marketId, restingBid(FILLED_BID, ONE))).status,
          `seat ${maker.seat}'s third bid, so the retry meets as many bids behind the wall as it can fill`,
        ).to.equal(RESULT_STATUS.rested);
      }
      await movedTo(marketId, STOPPED_FALL);
      await send(
        rollup,
        next.restrictMarket(
          admin.publicKey,
          marketId,
          MARKET_STATUS.reduceOnly,
        ),
        admin,
      );
      try {
        await firedOnce(
          `fire_triggers_v4 of one stop on ${where} of a reduce-only market, the holder at twelve positions, its order passing ${WALL_BIDS} one-lot bids of makers at twelve positions it could only grow, leaving them, and filling ${FILLED_BEHIND_THE_WALL} behind them`,
        );
        expect(
          await lotsOn(stoppedHolder, marketId),
          "the step budget spent on the passes and the fills behind them",
        ).to.equal(STOPPED_HOLDER_LOTS - BigInt(FILLED_BEHIND_THE_WALL));
        expect(
          [await lotsOf(blocking), await openBidsOf(blocking)],
          "the long seats keep their lots and their bids",
        ).to.deep.equal([
          blocking.map(() => MEASURED_LOTS),
          blocking.map(() => BigInt(BIDS_PER_BLOCKING_MAKER)),
        ]);
        expect(
          (await lotsOf(filling)).filter(
            (lots) => lots === 2n * ONE - MEASURED_LOTS,
          ).length,
          "one short seat's bid behind the wall for each lot filled",
        ).to.equal(FILLED_BEHIND_THE_WALL);
        await refuses(
          ordered(blocking[0], marketId, restingBid(BLOCKING_BID, ONE)),
          "MarketReduceOnly",
          "the wall cannot grow while the market is reduce-only",
        );
        expect(await heapOn(marketId), "the stop retried").to.deep.equal({
          records: 1,
          lengths: [0, 0, 0, 0, 1],
        });
        const tried = BigInt(await rollupNow());
        await until(
          async () =>
            BigInt(await rollupNow()) >= tried + BigInt(TRIGGER_RETRY_SECONDS),
          "the stop's retry time",
        );
        await movedTo(marketId, STOPPED_FALL);
        await firedOnce(
          `fire_triggers_v4 of one stop on ${where} of a reduce-only market, the holder at twelve positions, its order passing the same ${WALL_BIDS} bids and filling ${FILLED_BEHIND_THE_WALL} behind them again at its retry`,
        );
      } finally {
        await send(
          rollup,
          next.resumeMarket(admin.publicKey, marketId, PAGES),
          admin,
        );
      }
      expect(
        await lotsOn(stoppedHolder, marketId),
        "as many fills behind the wall at the next attempt",
      ).to.equal(STOPPED_HOLDER_LOTS - BigInt(2 * FILLED_BEHIND_THE_WALL));
      expect(
        await lotsOf(filling),
        "every bid of each short seat",
      ).to.deep.equal(
        filling.map(
          (maker) => (topUp.includes(maker) ? 3n : 2n) * ONE - MEASURED_LOTS,
        ),
      );
      expect(await heapOn(marketId), "the stop retried").to.deep.equal({
        records: 1,
        lengths: [0, 0, 0, 0, 1],
      });
      await cancelled(stoppedHolder);
      expect((await heapOn(marketId)).records).to.equal(0);
      expect(
        await openBidsOf(blocking),
        "the wall still rests after both attempts",
      ).to.deep.equal(blocking.map(() => BigInt(BIDS_PER_BLOCKING_MAKER)));
      await inBatches(blocking, async (maker) => {
        const cancel = await resultOf(maker, (use, clientOrderId, expiresAt) =>
          next.cancelAll(
            {
              ...keyedCall(maker, use, marketId, clientOrderId, expiresAt),
              poolPages: [homePageOf(maker.seat)],
            },
            BIDS_PER_BLOCKING_MAKER,
          ),
        );
        expect(cancel.cancelled, `seat ${maker.seat}'s wall bids`).to.equal(
          BigInt(BIDS_PER_BLOCKING_MAKER),
        );
      });
      await updating(marketId, { minNotional: limits().minNotional });
      await walkedTo(marketId, PRICE);
    }
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
  });

  it("measures the costliest pass of one fire: it moves back four retried take profits, releases eight stale stops of seats at twelve positions held in the pool, and fires a stop whose order fills its whole budget from makers at twelve positions", async function () {
    this.timeout(1_800_000);
    const { dealer, crowd } = story;
    const marketId = FIRED_POOLED;
    const perps = [...EARLIER_PERPS, ...CREATED];
    const atTwelve: Trader[] = [];
    for (const seat of crowd.slice(0, CROWD_SEATS - UNDERWATER_SEATS)) {
      if ((await countInLedger(seat)) === MAX_POSITIONS - INLINE.length) {
        atTwelve.push(seat);
      }
    }
    const filling = atTwelve.slice(2, 2 + FIRED_ORDER_FILLS);
    const fresh = atTwelve.slice(2 + FIRED_ORDER_FILLS + BLOCKING_MAKERS);
    const [victim, ...others] = fresh;
    const promoted = others.slice(0, PROMOTED_PER_PASS);
    const stale = others.slice(
      PROMOTED_PER_PASS,
      PROMOTED_PER_PASS + STALE_PER_PASS,
    );
    expect(stale.length, "seats at twelve positions enough").to.equal(
      STALE_PER_PASS,
    );
    const lotsOf = (seats: Trader[]) =>
      Promise.all(seats.map((seat) => lotsOn(seat, marketId)));
    const setExit = async (seat: Trader, spec: ExitSpec) => {
      await roomForAnExit(seat);
      const set = await resultOf(seat, (use, clientOrderId, expiresAt) =>
        next.setTrigger(
          {
            ...keyedCall(seat, use, marketId, clientOrderId, expiresAt),
            riskPages: PAGES,
            poolPages: POOL_PAGE_NUMBERS,
          },
          spec,
        ),
      );
      expect(set.status, `seat ${seat.seat}'s exit`).to.equal(
        RESULT_STATUS.done,
      );
      return set.orderSeq;
    };
    const secret = order(SIDE.bid, ORDER_TYPE.limit, ONE, ONE).secret;

    await turnedOnExits();
    await updating(marketId, { minNotional: WALL_MIN_NOTIONAL });
    await walkedTo(marketId, PRICE);
    expect(
      (await ordered(dealer, marketId, offer(DEALER_PRICE, MEASURED_LOTS)))
        .status,
      "the dealer's offer",
    ).to.equal(RESULT_STATUS.rested);
    const bought = await ordered(
      victim,
      marketId,
      bid(DEALER_PRICE, MEASURED_LOTS),
    );
    expect([bought.status, bought.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      MEASURED_LOTS,
    ]);

    const handles = new Map<Trader, bigint>();
    for (const seat of promoted) {
      handles.set(
        seat,
        await setExit(seat, {
          kind: EXIT_KIND.takeProfit,
          flags: EXIT_WHOLE,
          trigger: RETRIED_TAKE_PROFIT,
          worst: RETRIED_TAKE_PROFIT,
          secret,
        }),
      );
    }
    for (const seat of stale) {
      await setExit(seat, {
        kind: EXIT_KIND.stopLoss,
        flags: EXIT_WHOLE,
        trigger: STALE_STOP,
        secret,
      });
    }
    expect(
      (
        await ordered(
          dealer,
          marketId,
          restingBid(DEALER_PRICE, MEASURED_LOTS * BigInt(STALE_PER_PASS)),
        )
      ).status,
      "the dealer's bid",
    ).to.equal(RESULT_STATUS.rested);
    await inBatches(stale, async (seat) => {
      const sold = await ordered(
        seat,
        marketId,
        order(
          SIDE.ask,
          ORDER_TYPE.immediateOrCancel,
          DEALER_PRICE,
          MEASURED_LOTS,
        ),
      );
      expect([sold.status, sold.filled], `seat ${seat.seat}`).to.deep.equal([
        RESULT_STATUS.filled,
        MEASURED_LOTS,
      ]);
    });
    expect(await lotsOf(stale), "flat, so their stops are stale").to.deep.equal(
      stale.map(() => 0n),
    );
    handles.set(
      victim,
      await setExit(victim, {
        kind: EXIT_KIND.stopLoss,
        flags: EXIT_WHOLE,
        trigger: VICTIM_STOP,
        secret,
      }),
    );

    await walkedTo(marketId, RETRIED_TAKE_PROFIT);
    await sentAsTheCrankSends(
      rollup,
      firePass(instructions, marketId, MAX_FIRES_PER_PASS, perps),
      stranger,
    );
    const retriedAt = BigInt(await rollupNow());
    expect(
      [await heapOn(marketId), await lotsOf(promoted)],
      "the take profits crossed, met no bid and wait for their retry",
    ).to.deep.equal([
      {
        records: 1 + PROMOTED_PER_PASS + STALE_PER_PASS,
        lengths: [0, 1 + STALE_PER_PASS, 0, 0, PROMOTED_PER_PASS],
      },
      promoted.map(() => MEASURED_LOTS),
    ]);
    await inBatches(filling, async (maker) => {
      expect(
        (await ordered(maker, marketId, restingBid(FILLED_BID, ONE))).status,
        `seat ${maker.seat}'s bid`,
      ).to.equal(RESULT_STATUS.rested);
    });
    const shortBefore = await lotsOf(filling);

    await walkedTo(marketId, VICTIM_FALL);
    await until(
      async () =>
        BigInt(await rollupNow()) >= retriedAt + BigInt(TRIGGER_RETRY_SECONDS),
      "the take profits' retry time",
    );
    await movedTo(marketId, VICTIM_FALL);
    const label = `fire_triggers_v4 of one stop on a position in the pool, the holder at twelve positions, its order filling ${FIRED_ORDER_FILLS} one-lot bids of makers at twelve positions, beside ${PROMOTED_PER_PASS} retried take profits moved back and ${STALE_PER_PASS} stale stops of seats at twelve positions released`;
    const signature = await sentAsTheCrankSends(
      rollup,
      firePass(instructions, marketId, 1, perps),
      stranger,
    );
    await reportedUnits(label, signature);
    const units = await computeUnits(signature);
    console.log(
      `      CU | ${label}: ${FIRE_COMPUTE_UNITS - units} units to spare of ${FIRE_COMPUTE_UNITS}`,
    );
    expect(units).to.be.below(FIRE_COMPUTE_UNITS);
    expect(
      await heapOn(marketId),
      "four take profits back in their region, the stale stops gone, the stop retried",
    ).to.deep.equal({
      records: 1 + PROMOTED_PER_PASS,
      lengths: [PROMOTED_PER_PASS, 0, 0, 0, 1],
    });
    expect(await lotsOn(victim, marketId)).to.equal(
      HOLDER_LOTS - BigInt(FIRED_ORDER_FILLS),
    );
    expect(await lotsOf(filling)).to.deep.equal(
      shortBefore.map((lots) => lots + ONE),
    );
    for (const seat of stale) {
      expect(
        await countInLedger(seat),
        `seat ${seat.seat}'s flat position given back with its stop`,
      ).to.equal(MAX_POSITIONS - INLINE.length - 1);
    }

    for (const [seat, handle] of handles) {
      const cancelled = await resultOf(seat, (use, clientOrderId, expiresAt) =>
        next.cancelTrigger(
          {
            ...keyedCall(seat, use, marketId, clientOrderId, expiresAt),
            riskPages: PAGES,
            poolPages: POOL_PAGE_NUMBERS,
          },
          handle,
        ),
      );
      expect(cancelled.status, `seat ${seat.seat}'s exit`).to.equal(
        RESULT_STATUS.done,
      );
    }
    expect((await heapOn(marketId)).records).to.equal(0);
    await updating(marketId, { minNotional: limits().minNotional });
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
  });

  it("charges a call a step and a half for every fill, whether or not the maker's order carries exits, so a stop fired into bids of ten makers at twelve positions, each with the most exits a list holds, fills six and an order of its whole step bound fills eight, each within the compute a transaction may have, measured", async function () {
    this.timeout(1_800_000);
    const { dealer, crowd } = story;
    const marketId = FIRED_POOLED;
    const perps = [...EARLIER_PERPS, ...CREATED];
    const atTwelve = MAX_POSITIONS - INLINE.length;
    const long: Trader[] = [];
    const flat: Trader[] = [];
    for (const seat of crowd.slice(0, CROWD_SEATS - UNDERWATER_SEATS)) {
      const count = await countInLedger(seat);
      const lots = await lotsOn(seat, marketId);
      if (count === atTwelve && lots > 0n) long.push(seat);
      if (count === atTwelve - 1 && lots === 0n) flat.push(seat);
    }
    const missing = Math.max(0, ATTACHED_MAKERS + 1 - long.length);
    expect(
      flat.length,
      "seats flat on the market at eleven positions, to buy back to twelve",
    ).to.be.at.least(missing);
    const lotsOf = (seats: Trader[]) =>
      Promise.all(seats.map((seat) => lotsOn(seat, marketId)));
    const callOf = (seat: Trader, ...keyed: Parameters<KeyedBuild>) => ({
      ...keyedCall(seat, keyed[0], marketId, keyed[1], keyed[2]),
      riskPages: PAGES,
      poolPages: POOL_PAGE_NUMBERS,
    });
    const exit = (kind: number, trigger: bigint): ExitSpec => ({
      kind,
      flags: EXIT_WHOLE,
      trigger,
      secret: order(SIDE.bid, ORDER_TYPE.limit, ONE, ONE).secret,
    });
    const attachedStops = new Map<Trader, bigint>();
    /** A one-lot bid at `ATTACHED_BID` carrying a whole stop, which takes the position's stop place. */
    const restedWithAStop = async (maker: Trader) => {
      await roomForAnExit(maker);
      const { clientOrderId } = await attempted(maker, (...keyed) =>
        next.placeOrder(
          callOf(maker, ...keyed),
          restingBid(ATTACHED_BID, ONE),
          [exit(EXIT_KIND.stopLoss, MAKER_STOP)],
        ),
      );
      const [placed, attached] = await resultsFor(maker, clientOrderId, 2);
      expect(
        [placed.status, placed.filled, attached.status],
        `seat ${maker.seat}'s bid and the stop it carries`,
      ).to.deep.equal([RESULT_STATUS.rested, 0n, RESULT_STATUS.done]);
      attachedStops.set(maker, attached.orderSeq);
    };

    await turnedOnExits();
    await grownForBestEffort(marketId, ATTACHED_MAKERS * (EXIT_LIMIT - 2));
    await updating(marketId, { minNotional: WALL_MIN_NOTIONAL });
    await walkedTo(marketId, PRICE);
    const back = flat.slice(0, missing);
    expect(
      (
        await ordered(
          dealer,
          marketId,
          offer(DEALER_PRICE, MEASURED_LOTS * BigInt(back.length + 1)),
        )
      ).status,
      "the dealer's offer",
    ).to.equal(RESULT_STATUS.rested);
    for (const seat of back) {
      await roomForAnExit(seat);
      const bought = await ordered(
        seat,
        marketId,
        bid(DEALER_PRICE, MEASURED_LOTS),
      );
      expect(
        [bought.status, bought.filled],
        `seat ${seat.seat} back at twelve positions`,
      ).to.deep.equal([RESULT_STATUS.filled, MEASURED_LOTS]);
    }
    const [holder, ...others] = [...long, ...back];
    const makers = others.slice(0, ATTACHED_MAKERS);
    expect(makers.length).to.equal(ATTACHED_MAKERS);
    const bought = await ordered(
      holder,
      marketId,
      bid(DEALER_PRICE, MEASURED_LOTS),
    );
    expect([bought.status, bought.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      MEASURED_LOTS,
    ]);
    const holderLots = await lotsOn(holder, marketId);
    await roomForAnExit(holder);
    const stop = await resultOf(
      holder,
      settingStop(holder, marketId, VICTIM_STOP),
    );
    expect(stop.status, "the holder's stop").to.equal(RESULT_STATUS.done);

    await inBatches(makers, restedWithAStop);
    await inBatches(makers, async (maker) => {
      await roomForExits(maker, SET_BESIDE);
      const specs = Array.from({ length: SET_BESIDE }, (_, at) =>
        at % 2 === 0
          ? exit(EXIT_KIND.takeProfit, MAKER_TAKE_PROFIT + 1_000n * BigInt(at))
          : exit(EXIT_KIND.stopLoss, MAKER_STOP - 1_000n * BigInt(at)),
      );
      const { results: sets } = await resultsOnRollupOf(
        maker,
        (...keyed) => next.setTrigger(callOf(maker, ...keyed), ...specs),
        SET_BESIDE,
      );
      expect(
        sets.map((result) => result.status),
        `seat ${maker.seat}'s exits beside the one its bid carries`,
      ).to.deep.equal(sets.map(() => RESULT_STATUS.done));
    });
    expect(
      (await heapOn(marketId)).records,
      "the holder's stop and every maker's whole list",
    ).to.equal(1 + ATTACHED_MAKERS * EXIT_LIMIT);
    const makerLots = await lotsOf(makers);

    const fired = FIRED_ORDER_FILLS;
    await walkedTo(marketId, VICTIM_FALL);
    await movedTo(marketId, VICTIM_FALL);
    const label = `fire_triggers_v4 of one stop on a position in the pool, the holder at twelve positions, its order filling ${fired} one-lot bids that carry exits, of makers at twelve positions with ${EXIT_LIMIT} exits each on the market`;
    const signature = await sentAsTheCrankSends(
      rollup,
      firePass(instructions, marketId, 1, perps),
      stranger,
    );
    await reportedUnits(label, signature);
    const units = await computeUnits(signature);
    console.log(
      `      CU | ${label}: ${FIRE_COMPUTE_UNITS - units} units to spare of ${FIRE_COMPUTE_UNITS}`,
    );
    expect(units).to.be.below(FIRE_COMPUTE_UNITS);
    expect(
      await lotsOn(holder, marketId),
      "a step and a half of the fired order's ten for each maker it credited",
    ).to.equal(holderLots - BigInt(fired));
    const gained = (await lotsOf(makers)).map(
      (lots, at) => lots - makerLots[at],
    );
    const credited = makers.filter((_, at) => gained[at] === ONE);
    expect(
      [credited.length, gained.filter((lots) => lots === 0n).length],
      "one bid each of six makers, the others' left",
    ).to.deep.equal([fired, ATTACHED_MAKERS - fired]);
    expect(
      (await heapOn(marketId)).records,
      "the stop retried with the rest, every maker's exits kept",
    ).to.equal(1 + ATTACHED_MAKERS * EXIT_LIMIT);
    expect(
      (await resultOf(holder, cancellingExit(holder, marketId, stop.orderSeq)))
        .status,
      "the holder's stop taken back",
    ).to.equal(RESULT_STATUS.done);

    await walkedTo(marketId, PRICE);
    for (const maker of credited) {
      expect(
        (
          await resultOf(
            maker,
            cancellingExit(maker, marketId, attachedStops.get(maker)!),
          )
        ).status,
        `seat ${maker.seat}'s credited stop taken back, which frees its stop place`,
      ).to.equal(RESULT_STATUS.done);
      await restedWithAStop(maker);
    }
    const taken = ORDER_FILLS;
    await send(
      rollup,
      instructions.updateExchange(
        admin.publicKey,
        settings({ maxSteps: MAX_FILLS }),
      ),
      admin,
    );
    try {
      const sold = await measured(
        dealer,
        ordering(
          dealer,
          marketId,
          order(
            SIDE.ask,
            ORDER_TYPE.immediateOrCancel,
            ATTACHED_BID,
            BigInt(ATTACHED_MAKERS),
          ),
        ),
      );
      expect(
        [sold.result.status, sold.result.filled],
        `the order's step bound, a step and a half a fill`,
      ).to.deep.equal([
        RESULT_STATUS.remainderCancelledStepLimit,
        BigInt(taken),
      ]);
      await reportedUnits(
        `place_order_v4 that fills ${taken} one-lot bids that carry exits, of makers at twelve positions with ${EXIT_LIMIT} exits each on the market, and stops at the step limit`,
        sold.signature,
      );
      expect(await computeUnits(sold.signature)).to.be.below(
        FIRE_COMPUTE_UNITS,
      );
    } finally {
      await send(
        rollup,
        instructions.updateExchange(admin.publicKey, settings()),
        admin,
      );
    }

    await inBatches(makers, async (maker) => {
      const cancelled = await resultOf(maker, (...keyed) =>
        next.cancelAll(callOf(maker, ...keyed), MAX_OPEN_ORDERS),
      );
      expect(cancelled.status, `seat ${maker.seat}'s bids`).to.equal(
        RESULT_STATUS.done,
      );
      const takenBack = await resultOf(maker, (...keyed) =>
        next.cancelExits(callOf(maker, ...keyed)),
      );
      expect(takenBack.status, `seat ${maker.seat}'s exits`).to.equal(
        RESULT_STATUS.done,
      );
    });
    expect((await heapOn(marketId)).records).to.equal(0);
    await updating(marketId, { minNotional: limits().minNotional });
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
  });

  it("keeps custody equal to the ledger with every position in the pool counted, and a stop left resting in the pool counted as no position", async () => {
    const { crowd } = story;
    let holder: Trader | undefined;
    for (const seat of crowd) {
      if ((await lotsOn(seat, FIRED_POOLED)) > 0n) {
        holder = seat;
        break;
      }
    }
    expect(holder, "a crowd seat still long there").to.not.equal(undefined);
    if (holder === undefined) return;
    await turnedOnExits();
    await roomForAnExit(holder);
    await movedTo(FIRED_POOLED, VICTIM_FALL);
    const set = await resultOf(
      holder,
      settingStop(holder, FIRED_POOLED, VICTIM_FALL - 1_000n),
    );
    expect(set.status).to.equal(RESULT_STATUS.done);
    const page = await homePage(holder);
    expect(
      page.slots.filter(
        (slot) => slot.tag === SLOT_LIVE && slot.kind === KIND_EXIT,
      ).length,
      "the stop's record is live on its home page",
    ).to.be.at.least(1);
    await custodyMatchesLedgerAndPool();
    const cancelled = await resultOf(
      holder,
      cancellingExit(holder, FIRED_POOLED, set.orderSeq),
    );
    expect(cancelled.status).to.equal(RESULT_STATUS.done);
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
    await custodyMatchesLedgerAndPool();
  });

  it("publishes no byte that a stop set, cancelled or reaped by a stranger moves, though each takes or gives back a slot of the seat's home page, and a page that ran low reads low until it grows", async () => {
    let found: Trader | undefined;
    for (const seat of story.crowd) {
      if ((await lotsOn(seat, FIRED_POOLED)) > 0n) {
        found = seat;
        break;
      }
    }
    expect(found, "a crowd seat still long there").to.not.equal(undefined);
    if (found === undefined) return;
    const holder: Trader = found;
    const page = homePageOf(holder.seat);
    await turnedOnExits();
    await roomForAnExit(holder);
    const free = async () => (await poolPage(page)).free;
    /** Publishes, then says whether the root record is what it was before `step`, and the page's free slots after it less before. */
    const aroundStep = async (step: () => Promise<unknown>) => {
      await publishing();
      const [root, slots] = [await rootBytes(), await free()];
      await step();
      const moved = (await free()) - slots;
      await publishing();
      return { same: Buffer.compare(await rootBytes(), root) === 0, moved };
    };

    let handle = 0n;
    expect(
      await aroundStep(async () => {
        const set = await resultOf(
          holder,
          settingStop(holder, FIRED_POOLED, VICTIM_FALL - 1_000n),
        );
        expect(set.status).to.equal(RESULT_STATUS.done);
        handle = set.orderSeq;
      }),
      "a stop set into a slot of its own",
    ).to.deep.equal({ same: true, moved: -1 });
    expect(
      await aroundStep(async () => {
        const cancelled = await resultOf(
          holder,
          cancellingExit(holder, FIRED_POOLED, handle),
        );
        expect(cancelled.status).to.equal(RESULT_STATUS.done);
      }),
      "the stop cancelled",
    ).to.deep.equal({ same: true, moved: 1 });
    const expiry = BigInt(await rollupNow()) + 2n;
    const dying = await resultOf(
      holder,
      settingStop(holder, FIRED_POOLED, VICTIM_FALL - 1_000n, expiry),
    );
    expect(dying.status).to.equal(RESULT_STATUS.done);
    await until(
      async () => BigInt(await rollupNow()) > expiry,
      "the stop's expiry",
    );
    expect(
      await aroundStep(() =>
        send(
          rollup,
          next.reapExits(holder.seat, FIRED_POOLED, 1, [page]),
          stranger,
        ),
      ),
      "an expired stop reaped by a stranger",
    ).to.deep.equal({ same: true, moved: 1 });
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);

    const publishedOf = async () => {
      await publishing();
      return decodeRoot4(await rootBytes()).poolSupply[page - 1];
    };
    const { capacity, reserve } = await poolPage(page);
    const reserving = (slots: number) =>
      send(rollup, next.devPoolReserve(admin.publicKey, page, slots), admin);
    await reserving(capacity);
    expect(await publishedOf(), "no slot open").to.deep.equal({
      capacity,
      low: true,
    });
    await reserving(reserve);
    expect(
      await publishedOf(),
      "slots open again leave it low at the same capacity",
    ).to.deep.equal({ capacity, low: true });
    await send(
      rollup,
      next.growPoolPage(admin.publicKey, page, POOL_GROW_SLOTS),
      admin,
    );
    const grown = await poolPage(page);
    expect(grown.capacity).to.equal(capacity + POOL_GROW_SLOTS);
    expect(await publishedOf(), "a grown page read afresh").to.deep.equal({
      capacity: grown.capacity,
      low: runsLow(grown.capacity, grown.free - grown.reserve),
    });
  });
});
