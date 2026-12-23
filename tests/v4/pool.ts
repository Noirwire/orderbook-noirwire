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
 * takeover still claims there, until no slot is free at all. Runs last: from here every order and liquidation names the sidecar and all
 * eight pool pages.
 *
 * Every market here is created for this story, priced by the oracle at 150,000, and
 * takes 1,000 bps of initial margin, 500 of maintenance, a 100 bps penalty, a 100 bps
 * buffer and a 5 bps taker fee, all of it the fee seat's. A and F give half of each
 * penalty to the insurance seat; F's funding runs in intervals of 20 seconds with a cap
 * of 100 bps.
 */
import { expect } from "chai";
import {
  HOME_PAGES_ON,
  LEDGER_PREFIX,
  LIQUIDATION_STATUS,
  MARKET_IDS,
  MARKET_STATUS,
  MAX_POSITIONS,
  ORACLE_HEALTH,
  ORDER_TYPE,
  POOL_CREATE_SLOTS,
  POOL_GROW_SLOTS,
  POOL_PAGES,
  POOL_PAGE_NUMBERS,
  POOL_SLOT_LEN,
  RESULT_KIND,
  RESULT_STATUS,
  SEAT_LEN,
  SIDE,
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
  type OrderInput,
  type PoolPosition,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  addresses,
  admin,
  balanceOf,
  fundingThroughThePort,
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
  custodyOf,
  exchangeBalance,
  limits,
  mints,
  order,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import {
  bid,
  fundingApplied,
  measured,
  offer,
  reportedUnits,
  reserves,
} from "./markets";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  NEXT_MARKET,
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

/** The permission each sealed pool page and the sidecar carry, as the permission program stores one with no member: 68 bytes (measured). */
const SEALED_PERMISSION_LEN = 68;
/** The trader's home page has room for three positions; every other page for 79. */
const SMALL_PAGE_SLOTS = 3;
/** The sidecar is created with 10,240 bytes and grows by as many a call. */
const SIDECAR_STEP = 10_240;
/** 80 more slots of 128 bytes at 32 lamports a byte. */
const GROWN_RENT = 327_680;
const SLOT_FREE = 1;
const SLOT_LIVE = 2;
const KIND_POSITION = 1;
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

/** `withdraw_v4` of `amount` collateral, naming `riskPages` and, after the sidecar, `poolPages`, or no pool account when null. */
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
 * its slots or in the pool, the quote less the funding it has not settled.
 */
async function custodyMatchesLedgerAndPool(): Promise<void> {
  const ledger = await ledgerThroughThePort();
  const open = ledger.seats.filter((seat) => seat.status === SEAT_OPEN);
  const pages = await Promise.all(POOL_PAGE_NUMBERS.map(poolPage));
  const positions = [
    ...open.flatMap((seat) => seat.positions),
    ...pages.flatMap((page) =>
      page.slots
        .filter((slot) => slot.tag === SLOT_LIVE)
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
      "no pool account",
    );
    await refuses(
      withdrawn(trader, MOST, []),
      "ChainIncomplete",
      "the sidecar alone",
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
      "9 accounts, six risk pages, the sidecar and the home page",
    ).to.equal(17);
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
      "the order's 10 accounts, six risk pages, the sidecar and eight pool pages",
    ).to.equal(25);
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
    expect(onA.accounts, "25 accounts").to.equal(25);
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
    const closing = () => send(rollup, next.closeTrader(owner), trader.owner);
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

  it("lets a liquidation takeover use a page's reserve that refuses every ordinary claim, until the page has no free slot at all, and gives the slot back when the position closes", async () => {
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
    for (const [taken, free] of [
      [first, RESERVE - 1],
      [then, 0],
    ] as const) {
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
    }
    expect(
      (await chainOf(second)).map(({ marketId }) => marketId),
      "both in reserve slots",
    ).to.deep.equal([first, then]);

    const unchanged = async () => [
      await seatOf(second),
      await seatOf(target),
      await poolPageBytes(home),
    ];
    const before = await unchanged();
    const refused = await measured(second, liquidating(second, target, full));
    expect(refused.result.status, "no free slot at all").to.equal(
      LIQUIDATION_STATUS.liquidatorSlotsFull,
    );
    expect(await unchanged()).to.deep.equal(before);

    await soldBack(counterparty, second, first, MEASURED_LOTS, ONE);
    expect((await homePage(second)).free, "one slot back").to.equal(1);
    await soldBack(counterparty, second, then, MEASURED_LOTS, ONE);
    page = await homePage(second);
    expect([page.free, page.reserve], "the reserve whole again").to.deep.equal([
      RESERVE,
      RESERVE,
    ]);
    expect(await rowOf(second)).to.deep.equal({
      overflowHead: null,
      overflowCount: 0,
    });
    await refusedOpen();

    await reserving(admin, 0);
    expect((await homePage(second)).reserve).to.equal(0);
  });

  it("keeps custody equal to the ledger with every position in the pool counted", async () => {
    await custodyMatchesLedgerAndPool();
  });
});
