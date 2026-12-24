/**
 * Room for 56 markets on the next layout. Risk pages 1 to 6 are created, each paid by
 * the exchange, and perp markets 8, 9, 17 and 55 are created on pages 1, 1, 2 and 6 and
 * priced from the price accounts the validator holds. A seat opened on the next layout
 * holds positions on four markets on four pages, 7, 8, 17 and 55, and every call that
 * values it names exactly those pages, by rising number: a page left out, a page named
 * twice and pages out of order are refused. Funding on one market settles when the seat
 * is next touched on another, a fall of id 55 alone makes it liquidatable on id 7, a
 * settings change on id 55 is written to page 6 and nowhere else, and a blocked seat may
 * still cancel and withdraw. Runs last: from here every call that values a perp market
 * names pages 0, 1, 2 and 6.
 *
 * Every market the seat trades is marked at 150,000 when it trades and takes 1,000 bps
 * of initial margin, 500 of maintenance, a 100 bps penalty, a 100 bps buffer and a 5 bps
 * taker fee. Here id 7, the page-0 market, gives half of each penalty and a fifth of each
 * taker fee to the insurance seat; the new markets give it nothing.
 */
import { expect } from "chai";
import {
  CORE4,
  LEDGER_PREFIX,
  LIQUIDATION_STATUS,
  MARKET_IDS,
  MARKET_STATUS,
  MarketReader,
  ORACLE_HEALTH,
  ORDER_TYPE,
  RECONCILE_SEATS_PER_CALL,
  RESULT_KIND,
  RESULT_STATUS,
  RISK_PAGE_LEN,
  RISK_ROWS_PER_PAGE,
  SIDE,
  decodeRiskPage,
  decodeRoot4,
  positionOn,
  rollupRent,
  type OrderInput,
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
  USD,
  custodyMatchesLedger,
  custodyOf,
  exchangeBalance,
  fundedWith,
  limits,
  mints,
  order,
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
  updating,
} from "./markets";
import { NEXT_FEEDS } from "../upgrade/price-fixtures";
import {
  nextFixturesOnSolana,
  sentWith,
  type NextFixtures,
} from "../upgrade/served-prices";
import {
  creating,
  grownAndFinalised,
  newMarket,
  pageBytes,
  pageOf,
} from "./risk-pages";
import { seatedWith } from "./seats";
import {
  NEXT_MARKET,
  cancelledBy,
  exchangeOnChain,
  TRADING,
  gatesOnChain,
  keyedCall,
  marketOf,
  movedTo,
  next,
  nextAddresses,
  placed,
  placing,
  restricting,
  riskRowOnChain,
  seatOf,
  walkedTo,
  withdrawing,
  type KeyedBuild,
} from "./tracer";

const BPS = 10_000n;
const ID_8 = 8;
const ID_9 = 9;
const ID_17 = 17;
const ID_55 = 55;
/** The perp markets the earlier parts leave, all on page 0. */
const EARLIER_PERPS = [1, 3, 5, NEXT_MARKET];
/** The pages that hold every perp market's row once ids 8, 9, 17 and 55 exist. */
const PAGES = riskPagesOf([...EARLIER_PERPS, ID_8, ID_9, ID_17, ID_55]);
const FIVE_DECIMALS = 5;
const THREE_DECIMALS = 3;

/**
 * What every market here is marked at when the seat trades it: 15,000,000 stored with five
 * decimals, or 150,000 with three, times a lot of 1,000,000 over 10^(decimals + 9 - 6).
 */
const PRICE = 150_000n;
const TAKER_FEE_BPS = 5n;
const IM_BPS = 1_000n;
const MM_BPS = 500n;
const LIQ_BUFFER_BPS = 100n;
const LIQ_PENALTY_BPS = 100n;

/**
 * The seat's positions, 57 lots in all, each bought at 150,000. The fee on each is
 * 5 bps of lots * 150,000, which is 75 a lot and exact: 750, 600, 675 and 2,250.
 */
const POSITIONS = [
  [NEXT_MARKET, 10n],
  [ID_8, 8n],
  [ID_17, 9n],
  [ID_55, 30n],
] as const;
const ALL_LOTS = 57n;
const feeOn = (lots: bigint) => (lots * PRICE * TAKER_FEE_BPS) / BPS;
/** 75 * 57. */
const ENTRY_FEES = 4_275n;
/** A fifth of id 7's fee of 750 is insurance's; every other fee is the fee seat's. */
const FEE_TO_INSURANCE = 150n;
const TRADER_COLLATERAL = 2n * USD;

/** Where the second maker offers id 9, the fifth market the seat may not take. */
const FIFTH_LOTS = 8n;

/**
 * Id 17's settings: at the default cap of 10 bps and an interval of 2 seconds one interval
 * moves its funding index by at most 150,000 * 10 * 2 / (10,000 * 28,800), about a
 * hundredth of an atom; at 100 bps over 20 seconds it can move it by a whole one.
 */
const FUNDED_LIMITS = limits({ fundingInterval: 20n, fundingCapBps: 100 });
/** Where the helper buys 10 lots of id 17 from the maker: 1,500 above the mark, inside the 400 bps band of 6,000. */
const PREMIUM_PRICE = 151_500n;
const PREMIUM_LOTS = 10n;
/** 10 lots at 1,500 above the mark, each under the cap of 1% of 151,500 = 1,515. */
const PREMIUM = 15_000n;
/**
 * The interval's depth is the larger of 10 * 5 * 28,800 = 1,440,000 by volume and
 * 19 * 4 * 100 * 20 = 152,000 by open interest (the seat's 9 lots and the helper's 10).
 * The raw step, 15,000 * 20 * 5 * 65,536 / 1,440,000 = 68,266 sixty-five-thousandths of
 * an atom, equals the cap of 150,000 * 100 * 20 * 65,536 / (10,000 * 28,800) = 68,266,
 * so the index moves by 68,266 / 65,536: one atom, and a carry of 2,730.
 */
const FUNDING_STEP_UNITS = 68_266n;
const FUNDING_CARRY = 2_730n;
/** The seat's 9 lots of id 17 pay 9 * (1 - 0). */
const FUNDING_PAID = 9n;
/** Where the seat's touch on id 8 bids for 7 lots, 1,043,000 of notional: nothing is offered there, so it fills nothing. */
const TOUCH_BID = 149_000n;
const TOUCH_LOTS = 7n;

/**
 * The seat's equity at the marks is its collateral, 2,000,000 less 4,275 of fees, less
 * the 9 of funding taken from its quote on id 17: 1,995,716. Its initial margin is 10%
 * of 57 * 150,000 = 855,000, so the most it may withdraw is 1,140,716.
 */
const INITIAL_MARGIN = 855_000n;
const MOST = 1_140_716n;

/**
 * At the edge the seat holds 855,000 of equity at 150,000. Once id 55 is marked at P its
 * equity is 855,000 + 30 * (P - 150,000) and its maintenance margin 5% of
 * 27 * 150,000 + 30 * P. At 135,000 both are 405,000, so the seat is not below it; at
 * 134,900 equity is 402,000 and maintenance 202,500 + 202,350 = 404,850.
 */
const EDGE_55 = 135_000n;
const BELOW_EDGE_55 = 134_900n;
/** More than any position here, so a takeover's size is the rule's. */
const ALL = 1_000n;
/** No takeover of a long here is priced above this. */
const ANY_PRICE = 2n * PRICE;
/**
 * Back to maintenance plus the buffer on id 7: maintenance is
 * 27 * 150,000 * 500 + 30 * 134,900 * 500 = 4,048,500,000, the buffer
 * 10 * 150,000 * 100 = 150,000,000 and equity 402,000 * 10,000 = 4,020,000,000, a
 * shortage of 178,500,000. A lot frees 150,000 * 600 less the penalty of
 * ceil(1% of 150,000) = 1,500 times 10,000: 75,000,000. So ceil(2.38) = 3 lots, sold to
 * the liquidator at 150,000 - 1,500 = 148,500, and half of 3 * 1,500 = 2,250 is the
 * insurance seat's.
 */
const TAKEN_OVER = 3n;
const TAKEOVER_PRICE = 148_500n;
const PENALTY_TO_INSURANCE = 2_250n;

/** The longest age id 55's price may reach after its settings change. */
const SHORTER_PRICE_AGE = 1_800n;

/** Where the blocked seat bids on id 8: 8 lots at 140,000, which crosses nothing. */
const BLOCKED_BID = 140_000n;
const BLOCKED_LOTS = 8n;

/**
 * The debtor's short on id 55: 70 lots sold at the mark, 134,900, need 944,300 of initial
 * margin, inside its 1,000,000 less the 4,721 fee.
 */
const DEBTOR_LOTS = 70n;
/** What the debt the rise of id 55 leaves exceeds the insurance and fee seats by, at least. */
const BEYOND_RESERVES = 100_000n;
/** Every takeover price of a short is above this. */
const NO_FLOOR = 1n;

/** Bytes of the next layout's statistics: a 16-byte header, the order and fill counts, then a volume and an open interest column per id. */
const STATS4_VOLUME_AT = 32;
const STATS4_OPEN_INTEREST_AT = STATS4_VOLUME_AT + 8 * MARKET_IDS;

const story = {} as {
  served: NextFixtures;
  trader: Trader;
  maker: Trader;
  /** Offers id 9, which the maker, already on four markets, could not. */
  second: Trader;
  /** Buys id 17 above its mark, which moves its funding. */
  helper: Trader;
  liquidator: Trader;
  blocked: Trader;
  /** The debt on id 55 its debtor repaid, which id 55 still records. */
  repaid: bigint;
};

/** An order on `marketId` valued against the pages of every perp market. */
const placedOnAll = (trader: Trader, marketId: number, sample: OrderInput) =>
  placed(trader, marketId, sample, PAGES);

const resumingOnAll = (marketId: number) =>
  send(rollup, next.resumeMarket(admin.publicKey, marketId, PAGES), admin);

/** `liquidate_v4` on id 7 against `target`, by the liquidator, naming the four pages. */
const liquidating =
  (target: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(
          story.liquidator,
          use,
          NEXT_MARKET,
          clientOrderId,
          expiresAt,
        ),
        riskPages: PAGES,
      },
      target.seat,
      ALL,
      ANY_PRICE,
    );

/** `liquidate_v4` on id 55 against `target`'s short, by the liquidator, naming the four pages. */
const liquidatingShortOn55 =
  (target: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(story.liquidator, use, ID_55, clientOrderId, expiresAt),
        riskPages: PAGES,
      },
      target.seat,
      ALL,
      NO_FLOOR,
    );

/**
 * `reconcile_shortfall_range_v4` over ids `first` to `last` and the whole seat table,
 * naming the perp markets of the root record in that range and the pages of their rows;
 * the accounts its last call named.
 */
async function reconciledOver(first: number, last: number): Promise<number> {
  const tableSize = (await ledgerThroughThePort()).seats.length;
  let named = 0;
  for (let read = 0; read < tableSize; read += RECONCILE_SEATS_PER_CALL) {
    const call = await reconcileRange(
      first,
      last,
      Math.min(RECONCILE_SEATS_PER_CALL, tableSize - read),
    );
    named = call.keys.length;
    await send(rollup, call, stranger);
  }
  return named;
}

/**
 * One `reconcile_shortfall_range_v4` call over ids `first` to `last` that reads `count`
 * seats, naming the perp markets of the root record in that range and the pages of
 * their rows.
 */
async function reconcileRange(first: number, last: number, count: number) {
  const { perpMask } = decodeRoot4(await throughThePort(nextAddresses.root4));
  const ids = Array.from({ length: MARKET_IDS }, (_, id) => id).filter(
    (id) => id >= first && id <= last && (perpMask >> BigInt(id)) & 1n,
  );
  return next.reconcileShortfallRange(
    first,
    last,
    ids,
    riskPagesOf(ids),
    count,
  );
}

/** Id 55's recorded shortfall, on its market account and on its risk row. */
const recordedOn55 = async () => [
  (await marketOf(ID_55)).uncoveredShortfall,
  (await riskRowOnChain(ID_55)).uncoveredShortfall,
];

/** `deposit_v4` of `amount` nUSD into `trader`'s seat, which the trader is first given. */
async function repaid(trader: Trader, amount: bigint): Promise<void> {
  await fundedWith(trader, mints.nUSD, amount);
  await send(
    rollup,
    next.deposit(
      trader.owner.publicKey,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      trader.owner.publicKey,
      COLLATERAL,
      amount,
    ),
    trader.owner,
  );
}

describe("room for 56 markets on the next layout", () => {
  before(async () => {
    story.served = await nextFixturesOnSolana();
    expect(await gatesOnChain()).to.equal(TRADING);
    expect((await exchangeOnChain()).paused).to.equal(false);
    const { perpMask } = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(perpMask).to.equal(
      EARLIER_PERPS.reduce((mask, id) => mask | (1n << BigInt(id)), 0n),
    );
    const row = await riskRowOnChain(NEXT_MARKET);
    expect([row.mark, row.status, row.oracleHealth]).to.deep.equal([
      PRICE,
      MARKET_STATUS.active,
      ORACLE_HEALTH.healthy,
    ]);
  });

  it("creates risk pages 1 to 6, each empty and paid by the exchange, and refuses page 0, page 7, a page twice and a stranger", async () => {
    const rent = rollupRent(RISK_PAGE_LEN);
    expect(rent, "(800 + 60) * 32").to.equal(27_520);
    for (let page = 1; page <= 6; page += 1) {
      const before = await exchangeBalance();
      await send(rollup, next.devCreateRiskPage(admin.publicKey, page), admin);
      expect(before - (await exchangeBalance()), `page ${page}`).to.equal(rent);
      const created = decodeRiskPage(await pageBytes(page));
      expect([created.ready, created.page, created.present]).to.deep.equal([
        true,
        page,
        0,
      ]);
    }
    for (const page of [0, 7]) {
      await refuses(
        send(rollup, next.devCreateRiskPage(admin.publicKey, page), admin),
        "RiskPageMismatch",
        `page ${page}`,
      );
    }
    await refuses(
      send(rollup, next.devCreateRiskPage(admin.publicKey, 1), admin),
      "AccountExists",
    );
    await refuses(
      send(rollup, next.devCreateRiskPage(stranger.publicKey, 2), stranger),
      "NotAdmin",
    );
  });

  it("creates perp markets 8, 9, 17 and 55 on pages 1, 1, 2 and 6, grows and finalises them, and refuses id 56 and id 9 twice", async () => {
    const { fiveDecimals, threeDecimals } = NEXT_FEEDS;
    await creating(ID_8, newMarket(fiveDecimals), FIVE_DECIMALS);
    await creating(ID_9, newMarket(fiveDecimals), FIVE_DECIMALS);
    await refuses(
      creating(ID_9, newMarket(fiveDecimals), FIVE_DECIMALS),
      "AccountExists",
      "id 9 a second time",
    );
    await creating(
      ID_17,
      newMarket(fiveDecimals, FUNDED_LIMITS),
      FIVE_DECIMALS,
    );
    await creating(ID_55, newMarket(threeDecimals), THREE_DECIMALS);
    await refuses(
      creating(MARKET_IDS, newMarket(fiveDecimals), FIVE_DECIMALS),
      "InvalidSettings",
      "id 56, past the last row of page 6",
    );

    const created = [ID_8, ID_9, ID_17, ID_55];
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    const bits = created.reduce((mask, id) => mask | (1n << BigInt(id)), 0n);
    expect(root.createdMask & bits).to.equal(bits);
    expect(root.perpMask).to.equal(
      EARLIER_PERPS.reduce((mask, id) => mask | (1n << BigInt(id)), bits),
    );
    expect(root.createdMask >> BigInt(MARKET_IDS), "no id past 55").to.equal(
      0n,
    );
    for (const id of created) {
      const page = decodeRiskPage(await pageBytes(pageOf(id)));
      expect(page.page).to.equal(pageOf(id));
      expect(
        (page.present >> (id % RISK_ROWS_PER_PAGE)) & 1,
        `the row of ${id}`,
      ).to.equal(1);
      expect((await riskRowOnChain(id)).mark, "no mark yet").to.equal(0n);
      await grownAndFinalised(id);
    }
    expect(decodeRiskPage(await pageBytes(1)).present).to.equal(0b11);
    for (const page of [3, 4, 5]) {
      expect(decodeRiskPage(await pageBytes(page)).present).to.equal(0);
    }
  });

  it("prices each new market from a price account the validator holds and opens it, naming the pages of every perp market", async () => {
    const { fiveDecimals, threeDecimals } = story.served;
    for (const id of [ID_8, ID_9, ID_17]) {
      await sentWith(
        "fiveDecimals",
        fiveDecimals,
        send(rollup, next.syncPrice(id, fiveDecimals.address), stranger),
      );
      expect((await riskRowOnChain(id)).status).to.equal(
        MARKET_STATUS.reduceOnly,
      );
      await resumingOnAll(id);
    }
    await sentWith(
      "threeDecimals",
      threeDecimals,
      send(rollup, next.syncPrice(ID_55, threeDecimals.address), stranger),
    );
    for (const pages of [
      [0, 1, 2],
      [1, 2, 6],
      [0, 1, 6, 2],
    ]) {
      await refuses(
        send(rollup, next.resumeMarket(admin.publicKey, ID_55, pages), admin),
        "RiskPageMismatch",
        `resuming id 55 naming pages ${pages}`,
      );
    }
    await resumingOnAll(ID_55);
    for (const id of [ID_8, ID_9, ID_17, ID_55]) {
      const row = await riskRowOnChain(id);
      expect(
        [row.mark, row.status, row.oracleHealth],
        `market ${id}`,
      ).to.deep.equal([PRICE, MARKET_STATUS.active, ORACLE_HEALTH.healthy]);
    }

    // The price accounts of the local network never publish again, so the oracle
    // stands in for id 55's from here: on a book with no position and no order a rebind
    // to no account clears the mark, and a reset gives it one the oracle can move.
    await restricting(ID_55, MARKET_STATUS.paused);
    await send(rollup, next.setPriceSource(admin.publicKey, ID_55, 0), admin);
    expect((await riskRowOnChain(ID_55)).mark).to.equal(0n);
    await send(
      rollup,
      next.resetPrice(admin.publicKey, ID_55, PRICE, BigInt(await rollupNow())),
      admin,
    );
    await resumingOnAll(ID_55);
    const row = await riskRowOnChain(ID_55);
    expect([row.mark, row.status, row.oracleHealth]).to.deep.equal([
      PRICE,
      MARKET_STATUS.active,
      ORACLE_HEALTH.healthy,
    ]);
  });

  it("trades a seat opened on the next layout on ids 7, 8, 17 and 55 from a maker, fills and fees exact, and refuses a fifth market, id 9, for want of a slot", async () => {
    await updating(NEXT_MARKET, {
      liqInsuranceShareBps: 5_000,
      feeInsuranceShareBps: 2_000,
    });
    story.trader = await seatedWith(TRADER_COLLATERAL);
    story.maker = await seatedWith(20n * USD);
    story.second = await seatedWith(5n * USD);
    const { trader, maker, second } = story;

    for (const [id, lots] of POSITIONS) {
      expect(
        (await placedOnAll(maker, id, offer(PRICE, lots))).status,
        `the maker's offer on ${id}`,
      ).to.equal(RESULT_STATUS.rested);
      const held = await seatOf(trader);
      const reserved = await reserves();
      const bought = await placedOnAll(trader, id, bid(PRICE, lots));
      const fee = feeOn(lots);
      expect(
        [bought.status, bought.filled, bought.filledNotional, bought.fee],
        `market ${id}`,
      ).to.deep.equal([RESULT_STATUS.filled, lots, lots * PRICE, fee]);
      const seat = await seatOf(trader);
      const position = positionOn(seat, id);
      expect([position.base, position.quote]).to.deep.equal([
        lots,
        -lots * PRICE,
      ]);
      expect(seat.collateral).to.equal(held.collateral - fee);
      const toInsurance = id === NEXT_MARKET ? FEE_TO_INSURANCE : 0n;
      expect(await reserves()).to.deep.equal({
        insurance: reserved.insurance + toInsurance,
        fees: reserved.fees + fee - toInsurance,
      });
    }
    const seat = await seatOf(trader);
    expect(
      seat.positions.map(({ marketId }) => marketId).sort((a, b) => a - b),
      "four positions on pages 0, 1, 2 and 6",
    ).to.deep.equal([NEXT_MARKET, ID_8, ID_17, ID_55]);
    expect(seat.collateral, "2,000,000 less 75 * 57").to.equal(
      TRADER_COLLATERAL - ENTRY_FEES,
    );

    const stats = await throughThePort(nextAddresses.stats4);
    expect(stats.length).to.equal(928);
    expect(
      stats.readBigUInt64LE(STATS4_VOLUME_AT + 8 * ID_55),
      "id 55's volume, 30 * 150,000",
    ).to.equal(30n * PRICE);
    expect(
      stats.readBigUInt64LE(STATS4_OPEN_INTEREST_AT + 8 * ID_55),
      "id 55's open interest",
    ).to.equal(30n);
    const read = await new MarketReader(rollup, addresses.programId).stats();
    expect(
      [read.volume.length, read.volume[ID_55], read.openInterest[ID_55]],
      "the client reads the next layout's statistics",
    ).to.deep.equal([MARKET_IDS, 30n * PRICE, 30n]);

    expect(
      (await placedOnAll(second, ID_9, offer(PRICE, FIFTH_LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    await refuses(
      placedOnAll(trader, ID_9, bid(PRICE, FIFTH_LOTS)),
      "SlotsFull",
      "a fifth market",
    );
    expect(await seatOf(trader), "a refusal changes nothing").to.deep.equal(
      seat,
    );
  });

  it("applies funding on id 17, and settles it on the seat when the seat is next touched, by an order on id 8", async () => {
    const { trader, maker } = story;
    const started = await fundingApplied(
      ID_17,
      await fundingThroughThePort(ID_17),
    );
    expect(
      [started.index, started.carry, started.tradedPremium, started.tradedSize],
      "the only fill so far was at the mark, so nothing moved, and a new interval starts",
    ).to.deep.equal([0n, 0n, 0n, 0n]);

    story.helper = await seatedWith(USD);
    expect(
      (await placedOnAll(maker, ID_17, offer(PREMIUM_PRICE, PREMIUM_LOTS)))
        .status,
    ).to.equal(RESULT_STATUS.rested);
    expect(
      (await placedOnAll(story.helper, ID_17, bid(PREMIUM_PRICE, PREMIUM_LOTS)))
        .status,
    ).to.equal(RESULT_STATUS.filled);
    const before = await fundingThroughThePort(ID_17);
    expect([
      before.tradedPremium,
      before.tradedSize,
      before.openInterest,
    ]).to.deep.equal([PREMIUM, PREMIUM_LOTS, 19n]);

    const after = await fundingApplied(ID_17, before);
    const units = (state: { index: bigint; carry: bigint }) =>
      state.index * 65_536n + state.carry;
    expect(units(after) - units(before)).to.equal(FUNDING_STEP_UNITS);
    expect([after.index, after.carry]).to.deep.equal([1n, FUNDING_CARRY]);
    expect((await riskRowOnChain(ID_17)).fundingIndex).to.equal(1n);

    const lots = POSITIONS[2][1];
    const unsettled = await seatOf(trader);
    expect(
      [
        positionOn(unsettled, ID_17).quote,
        positionOn(unsettled, ID_17).fundingCheckpoint,
      ],
      "funding moves no seat by itself",
    ).to.deep.equal([-lots * PRICE, 0n]);

    const touch = await measured(
      trader,
      placing(trader, ID_8, bid(TOUCH_BID, TOUCH_LOTS), PAGES),
    );
    expect([touch.result.status, touch.result.filled]).to.deep.equal([
      RESULT_STATUS.remainderCancelled,
      0n,
    ]);
    const touched = await seatOf(trader);
    expect(
      [
        positionOn(touched, ID_17).quote,
        positionOn(touched, ID_17).fundingCheckpoint,
      ],
      "9 lots pay 9 * (1 - 0) out of the quote",
    ).to.deep.equal([-lots * PRICE - FUNDING_PAID, 1n]);
    expect(touched.collateral).to.equal(unsettled.collateral);
    expect(positionOn(touched, ID_8)).to.deep.equal(
      positionOn(unsettled, ID_8),
    );
    expect(
      touch.accounts,
      "the order's 11 accounts, its market's extension among them, and the four pages",
    ).to.equal(15);
    await reportedUnits(
      `place_order_v4, four positions on pages 0, 1, 2 and 6, ${touch.accounts} accounts`,
      touch.signature,
    );
  });

  it("withdraws exactly to the initial margin with the four pages named, and refuses the same withdrawal with any one page left out, page 2 twice in place of page 6, or the pages out of order", async () => {
    const { trader } = story;
    const held = await seatOf(trader);
    expect(held.collateral).to.equal(TRADER_COLLATERAL - ENTRY_FEES);
    expect((ALL_LOTS * PRICE * IM_BPS) / BPS, "10% of 57 * 150,000").to.equal(
      INITIAL_MARGIN,
    );
    expect(
      TRADER_COLLATERAL - ENTRY_FEES - FUNDING_PAID - INITIAL_MARGIN,
      "1,995,716 of equity less 855,000",
    ).to.equal(MOST);

    await refuses(
      withdrawing(trader, MOST + 1n, PAGES),
      "InsufficientMargin",
      "an atom past the initial margin",
    );
    const leftOut = PAGES.map((page) => PAGES.filter((p) => p !== page));
    for (const pages of leftOut) {
      await refuses(
        withdrawing(trader, MOST, pages),
        "RiskPageMismatch",
        `pages ${pages}`,
      );
    }
    await refuses(
      withdrawing(trader, MOST, [0, 1, 2, 2]),
      "DuplicateMarket",
      "page 2 twice in place of page 6",
    );
    await refuses(
      withdrawing(trader, MOST, [0, 2, 1, 6]),
      "RiskPageMismatch",
      "the pages out of order",
    );
    expect(await seatOf(trader), "the refusals change nothing").to.deep.equal(
      held,
    );

    const destination = tokenAccount(trader, mints.nUSD);
    const paid = await balanceOf(destination);
    const withdrawal = next.withdraw(
      trader.owner.publicKey,
      destination,
      custodyOf(mints.nUSD),
      COLLATERAL,
      MOST,
      PAGES,
    );
    expect(
      withdrawal.keys.length,
      "the withdrawal's 12 accounts, the meter and the deposit cursor among them, and the four pages",
    ).to.equal(16);
    const signature = await send(rollup, withdrawal, trader.owner);
    expect((await balanceOf(destination)) - paid).to.equal(MOST);
    expect((await seatOf(trader)).collateral).to.equal(
      INITIAL_MARGIN + FUNDING_PAID,
    );
    await reportedUnits(
      `withdraw_v4, four positions on pages 0, 1, 2 and 6, ${withdrawal.keys.length} accounts`,
      signature,
    );
  });

  it("liquidates the seat on id 7 when id 55 alone falls: not at 135,000, and at 134,900 by the takeover the rule sizes, with the penalty and insurance's share exact", async () => {
    const { trader } = story;
    story.liquidator = await seatedWith(5n * USD);
    const { liquidator } = story;
    const [heldLots, lots55] = [ALL_LOTS - POSITIONS[3][1], POSITIONS[3][1]];
    const equityAt = (mark: bigint) => INITIAL_MARGIN + lots55 * (mark - PRICE);
    const maintenanceAt = (mark: bigint) =>
      ((heldLots * PRICE + lots55 * mark) * MM_BPS) / BPS;
    expect([equityAt(EDGE_55), maintenanceAt(EDGE_55)]).to.deep.equal([
      405_000n,
      405_000n,
    ]);
    expect([
      equityAt(BELOW_EDGE_55),
      maintenanceAt(BELOW_EDGE_55),
    ]).to.deep.equal([402_000n, 404_850n]);
    await walkedTo(ID_55, EDGE_55);
    for (const id of [NEXT_MARKET, ID_8, ID_17]) {
      expect((await riskRowOnChain(id)).mark, `market ${id}`).to.equal(PRICE);
    }
    const bothSeats = async () => [
      await seatOf(trader),
      await seatOf(liquidator),
    ];
    const atTheEdge = await bothSeats();
    const early = await measured(liquidator, liquidating(trader));
    expect([early.result.kind, early.result.status]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.nothingToLiquidate,
    ]);
    expect(await bothSeats(), "nothing moves").to.deep.equal(atTheEdge);

    const buffer = POSITIONS[0][1] * PRICE * LIQ_BUFFER_BPS;
    const shortage =
      maintenanceAt(BELOW_EDGE_55) * BPS +
      buffer -
      equityAt(BELOW_EDGE_55) * BPS;
    const penalty = (PRICE * LIQ_PENALTY_BPS) / BPS;
    const freed = PRICE * (MM_BPS + LIQ_BUFFER_BPS) - penalty * BPS;
    expect([shortage, freed]).to.deep.equal([178_500_000n, 75_000_000n]);
    expect((shortage + freed - 1n) / freed).to.equal(TAKEN_OVER);
    expect(PRICE - penalty).to.equal(TAKEOVER_PRICE);
    expect((TAKEN_OVER * penalty) / 2n).to.equal(PENALTY_TO_INSURANCE);

    await movedTo(ID_55, BELOW_EDGE_55);
    const [held, liquidatorHeld] = await bothSeats();
    const reserved = await reserves();
    const landed = await measured(liquidator, liquidating(trader));
    expect([
      landed.result.kind,
      landed.result.status,
      landed.result.filled,
      landed.result.filledNotional,
      landed.result.orderSeq,
      landed.result.fee,
    ]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.liquidated,
      TAKEN_OVER,
      TAKEN_OVER * TAKEOVER_PRICE,
      PENALTY_TO_INSURANCE,
      0n,
    ]);
    const [left, liquidatorLeft] = await bothSeats();
    const was = positionOn(held, NEXT_MARKET);
    expect(left.collateral).to.equal(held.collateral);
    expect([
      positionOn(left, NEXT_MARKET).base,
      positionOn(left, NEXT_MARKET).quote,
    ]).to.deep.equal([
      was.base - TAKEN_OVER,
      was.quote + TAKEN_OVER * TAKEOVER_PRICE,
    ]);
    for (const id of [ID_8, ID_17, ID_55]) {
      expect(positionOn(left, id), `market ${id}`).to.deep.equal(
        positionOn(held, id),
      );
    }
    expect([
      positionOn(liquidatorLeft, NEXT_MARKET).base,
      positionOn(liquidatorLeft, NEXT_MARKET).quote,
      liquidatorLeft.collateral,
    ]).to.deep.equal([
      TAKEN_OVER,
      -TAKEN_OVER * TAKEOVER_PRICE,
      liquidatorHeld.collateral - PENALTY_TO_INSURANCE,
    ]);
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + PENALTY_TO_INSURANCE,
      fees: reserved.fees,
    });
    expect(
      landed.accounts,
      "the order's 11 accounts, its market's extension among them, and the four pages",
    ).to.equal(15);
    await reportedUnits(
      `liquidate_v4, target with four positions on pages 0, 1, 2 and 6, ${landed.accounts} accounts`,
      landed.signature,
    );
  });

  it("writes a settings change on id 55 to its row on page 6 in the same transaction, and to no other page", async () => {
    const pages = [0, 1, 2, 3, 4, 5, 6];
    const before = await Promise.all(pages.map(pageBytes));
    await updating(ID_55, { maxPriceAge: SHORTER_PRICE_AGE });
    const after = await Promise.all(pages.map(pageBytes));
    for (const page of [0, 1, 2, 3, 4, 5]) {
      expect(
        after[page].equals(before[page]),
        `page ${page} byte for byte`,
      ).to.equal(true);
    }
    expect(after[6].equals(before[6])).to.equal(false);
    const page6 = decodeRiskPage(after[6]);
    expect(page6.present, "id 55 alone, the last row").to.equal(1 << 7);
    expect(BigInt((await riskRowOnChain(ID_55)).maxPriceAge)).to.equal(
      SHORTER_PRICE_AGE,
    );
    expect((await marketOf(ID_55)).maxPriceAge).to.equal(SHORTER_PRICE_AGE);
  });

  it("blocks a seat with set_seat_access_v4: its new order is refused, while its cancel and its withdrawal go through", async () => {
    story.blocked = await seatedWith(USD);
    const { blocked } = story;
    const owner = blocked.owner.publicKey;
    const resting = await placedOnAll(
      blocked,
      ID_8,
      order(SIDE.bid, ORDER_TYPE.postOnly, BLOCKED_BID, BLOCKED_LOTS),
    );
    expect(resting.status).to.equal(RESULT_STATUS.rested);

    await refuses(
      send(
        rollup,
        next.setSeatAccess(stranger.publicKey, owner, 0n, true),
        stranger,
      ),
      "NotAdmin",
    );
    await refuses(
      send(
        rollup,
        next.setSeatAccess(admin.publicKey, owner, 1n << BigInt(ID_8), false),
        admin,
      ),
      "InvalidSettings",
      "a seat's lists hold ids 0 to 7",
    );
    await send(
      rollup,
      next.setSeatAccess(admin.publicKey, owner, 0n, true),
      admin,
    );
    const seat = await seatOf(blocked);
    expect([seat.blocked, seat.takerMarkets]).to.deep.equal([true, 0n]);

    await refuses(
      placedOnAll(
        blocked,
        ID_8,
        order(SIDE.bid, ORDER_TYPE.postOnly, BLOCKED_BID, BLOCKED_LOTS),
      ),
      "SeatBlocked",
    );
    await cancelledBy(blocked, (use, clientOrderId, expiresAt) =>
      next.cancelOrder(
        keyedCall(blocked, use, ID_8, clientOrderId, expiresAt),
        resting.orderSeq,
      ),
    );
    const destination = tokenAccount(blocked, mints.nUSD);
    const paid = await balanceOf(destination);
    await withdrawing(blocked, USD, PAGES);
    expect((await balanceOf(destination)) - paid).to.equal(USD);
    expect((await seatOf(blocked)).collateral).to.equal(0n);
  });

  it("refuses switching a maker or taker list on for ids 8 and 55, which no seat's list can name, and switches both off", async () => {
    const access = (
      marketId: number,
      makersListed: boolean,
      takersListed: boolean,
    ) =>
      send(
        rollup,
        next.setMarketAccess(admin.publicKey, marketId, {
          makersListed,
          takersListed,
        }),
        admin,
      );
    for (const marketId of [ID_8, ID_55]) {
      for (const [makers, takers] of [
        [true, false],
        [false, true],
        [true, true],
      ]) {
        await refuses(
          access(marketId, makers, takers),
          "AccessListUnavailable",
          `id ${marketId}, makers ${makers}, takers ${takers}`,
        );
      }
      await access(marketId, false, false);
      expect((await marketOf(marketId)).access).to.equal(0);
    }
  });

  it("records a shortfall on id 55 that the range of ids 16 to 55, naming its own markets and pages, does not lower while the debt is owed", async () => {
    const { second, liquidator } = story;
    const debtor = await seatedWith(USD);
    const mark = (await riskRowOnChain(ID_55)).mark;
    expect(
      (
        await placedOnAll(
          second,
          ID_55,
          order(SIDE.bid, ORDER_TYPE.postOnly, mark, DEBTOR_LOTS),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    const sold = await placedOnAll(
      debtor,
      ID_55,
      order(SIDE.ask, ORDER_TYPE.immediateOrCancel, mark, DEBTOR_LOTS),
    );
    expect([sold.status, sold.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      DEBTOR_LOTS,
    ]);

    const reserved = await reserves();
    const held = (await seatOf(debtor)).collateral;
    const rise =
      (held + reserved.insurance + reserved.fees + BEYOND_RESERVES) /
        DEBTOR_LOTS +
      1n;
    await walkedTo(ID_55, mark + rise);
    const { result } = await measured(liquidator, liquidatingShortOn55(debtor));
    expect([result.kind, result.status, result.filled]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.liquidated,
      DEBTOR_LOTS,
    ]);
    const owing = await seatOf(debtor);
    expect(positionOn(owing, ID_55).base, "flat").to.equal(0n);
    const uncovered = -owing.collateral;
    expect(
      uncovered >= BEYOND_RESERVES,
      "the debt beyond what the reserves paid",
    ).to.equal(true);
    expect(await reserves()).to.deep.equal({ insurance: 0n, fees: 0n });
    expect(await recordedOn55()).to.deep.equal([uncovered, uncovered]);
    await refuses(withdrawing(second, 1n, PAGES), "ShortfallOutstanding");

    expect(
      await reconciledOver(16, 55),
      "ids 17 and 55 and pages 2 and 6",
    ).to.equal(3 + 2 + 2);
    expect(await recordedOn55(), "the debt is still owed").to.deep.equal([
      uncovered,
      uncovered,
    ]);

    await repaid(debtor, uncovered);
    expect((await seatOf(debtor)).collateral).to.equal(0n);
    story.repaid = uncovered;
  });

  it("a reconcile range in which no market records a shortfall is refused", async () => {
    const { second } = story;
    const tableSize = (await ledgerThroughThePort()).seats.length;
    const firstPart = Math.ceil(tableSize / 2);
    const sweep = async () =>
      (await throughThePort(addresses.ledger)).slice(0, LEDGER_PREFIX);
    await send(rollup, await reconcileRange(16, 55, firstPart), stranger);
    const begun = await sweep();
    expect(
      (await reconcileRange(0, 15, tableSize)).keys.length,
      "ids 1, 3, 5, 7, 8 and 9 and pages 0 and 1",
    ).to.equal(3 + 6 + 2);
    for (const [first, last] of [
      [0, 15],
      [54, 54],
    ]) {
      await refuses(
        send(rollup, await reconcileRange(first, last, tableSize), stranger),
        "NoShortfallRecorded",
        `ids ${first} to ${last}`,
      );
      expect(await sweep(), "the sweep did not move").to.deep.equal(begun);
    }
    expect(await recordedOn55()).to.deep.equal([story.repaid, story.repaid]);
    await refuses(withdrawing(second, 1n, PAGES), "ShortfallOutstanding");

    await send(
      rollup,
      await reconcileRange(16, 55, tableSize - firstPart),
      stranger,
    );
    expect(await recordedOn55()).to.deep.equal([0n, 0n]);

    const destination = tokenAccount(second, mints.nUSD);
    const paid = await balanceOf(destination);
    await withdrawing(second, 1n, PAGES);
    expect((await balanceOf(destination)) - paid).to.equal(1n);
    await resumingOnAll(ID_55);
    expect((await riskRowOnChain(ID_55)).status).to.equal(MARKET_STATUS.active);
  });

  it("keeps custody equal to the ledger", async () => {
    await custodyMatchesLedger();
  });
});
