/**
 * An operator changes a market's settings on the next layout, and the settings a retail
 * venue needs are there. Leverage is the market's initial margin: it changes only while
 * the market takes no opening order, and every margin check on any market reads the new
 * value from the very next transaction. An order below the market's minimum notional is
 * refused, a market order valued at the mark, while a reduce-only order that closes a
 * smaller position passes. Any seat rests orders on a market whose maker list is off.
 * One market's stale risk row never shields a seat that holds that market from
 * liquidation on another: the leg counts at the edge of its group's gap. The row is cured
 * by a sync anyone may send, which the keeper sends before it sweeps. Runs after the new traders, which leave `PERP` marked at 100,000 and
 * active with its maker list off, and `NEXT_MARKET` marked at 150,000, active and bound
 * to the healed five-decimal price account.
 *
 * Every seat here is opened on the next layout. `PERP` starts at 1,000 bps of initial
 * margin and 500 of maintenance, a 5 bps taker fee, a tick of 100 and a minimum of
 * 1,000,000 atoms (1 USDC) of notional; `NEXT_MARKET` keeps 1,000 and 500 throughout. A
 * maker pays no fee, and no funding moves on either market here.
 */
import { expect } from "chai";
import type { Keypair } from "@solana/web3.js";
import {
  CORE4,
  EXCHANGE_LAYOUT_NEXT,
  LIQUIDATION_STATUS,
  MARKET_STATUS,
  ORACLE_HEALTH,
  ORDER_TYPE,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  decodePriceFeed,
  positionOn,
  type MarketLimits,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { keeperCalls } from "../../ops/keeper-layout";
import { rowAges } from "../../ops/keeper-reads";
import { limitsOf } from "../../ops/limits";
import {
  addresses,
  admin,
  instructions,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  PERP,
  PERP_BIT,
  USD,
  attempted,
  custodyMatchesLedger,
  order,
  refuses,
  resultFor,
  stranger,
  type Trader,
} from "../orderbook/world";
import { NEXT_FEEDS, PUBLISH_TIME_AT } from "../upgrade/price-fixtures";
import {
  nextFixturesOnSolana,
  sentWith,
  type NextFixtures,
} from "../upgrade/served-prices";
import { seatedWith } from "./seats";
import {
  NEXT_MARKET,
  cancelled,
  cancelledBy,
  exchangeOnChain,
  TRADING,
  gatesOnChain,
  keyedCall,
  marketOf,
  next,
  placed,
  placing,
  rested,
  restricting,
  resuming,
  riskRowOnChain,
  seatOf,
  walkedTo,
  type KeyedBuild,
} from "./tracer";

const BPS = 10_000n;
/** `PERP`'s mark as the new traders leave it, where every entry on it is made. */
const PRICE = 100_000n;
/** `NEXT_MARKET`'s mark, the healed price: 15,000,000 * 1,000,000 / 10^(5 + 9 - 6) = 150,000. */
const NEXT_PRICE = 150_000n;
/** One tick below it, where every entry on `NEXT_MARKET` rests and is sold into: 100 a lot of profit at the mark. */
const NEXT_ENTRY = 149_900n;
const PERP_IM = 1_000;
const NEXT_IM = 1_000;
const MM = 500;
const TAKER_FEE_BPS = 5n;
/** Five times leverage: 10,000 / 2,000. */
const LAUNCH_IM = 2_000;
/** Four times: 10,000 / 2,500. */
const RAISED_IM = 2_500;
/** One USDC of notional, the least an order may be worth. */
const MINIMUM = 1_000_000n;
/** The most a market's maintenance margin may rise in one update. */
const MM_RISE = 100;
/** The longest max price age the program takes, a day. */
const MAX_PRICE_AGE = 86_400n;

/** Lots each cross seat holds on either market, and the lots of the bid that proves the raise. */
const CROSS_LOTS = 10n;
/** Where the cross seats bid on `NEXT_MARKET`: below the mark, so it rests. */
const CROSS_BID = 140_000n;
/**
 * A cross seat holds 10 lots of `PERP` bought at 100,000, worth 0 at that mark, and 10 of
 * `NEXT_MARKET` bought at 149,900, worth 10 * 100 = 1,000 at 150,000: its equity is its
 * collateral plus 1,000. Its bid of 10 lots at 140,000 on `NEXT_MARKET` reserves 5 bps of
 * 1,400,000 = 700 of fee and counts as 20 lots held there. With `PERP` at 2,500 bps it
 * needs 10 * 100,000 * 25% + 20 * 150,000 * 10% = 250,000 + 300,000 = 550,000, so
 * collateral + 1,000 - 700 >= 550,000 holds from 549,700 on. With `PERP` at 2,000 bps
 * the same bid needs 200,000 + 300,000 = 500,000, which an atom less covers too.
 */
const CROSS_EXACT = 549_700n;
const CROSS_FEE = 700n;
const CROSS_PROFIT = 1_000n;

/** Where `five` bids on `PERP`, below the mark so the bid rests. */
const FIVE_BID = 96_000n;
const FIVE_LOTS = 50n;
const FOUR_LOTS = 40n;
/**
 * `five`'s bid of 50 lots counts as 50 lots held at the mark, 5,000,000 of notional, and
 * reserves 5 bps of 50 * 96,000 = 2,400 of fee. At 2,000 bps it needs a fifth of
 * 5,000,000 = 1,000,000: five times leverage, exactly. At 2,500 bps the same bid needs
 * 1,250,000, while 40 lots need a quarter of 4,000,000 = 1,000,000 and 5 bps of 3,840,000
 * = 1,920 of fee: four times, with 480 to spare.
 */
const FIVE_COLLATERAL = 1_002_400n;

/** `exposed`'s short on `PERP`, sold at 100,000, and its long on `NEXT_MARKET`, bought at 149,900. */
const EXPOSED_LOTS = 100n;
const EXPOSED_NEXT_LOTS = 10n;
/**
 * Once `PERP` is marked at 111,111 its equity is 1,700,000 - 100 * (111,111 - 100,000)
 * + 1,000 = 589,900, below its maintenance margin of 5% of 100 * 111,111 plus 5% of
 * 10 * 150,000 = 555,555 + 75,000 = 630,555.
 */
const EXPOSED_COLLATERAL = 1_700_000n;
/** Where `PERP` is marked from the minimum's second half on: 9 lots there are 999,999. */
const HIGH_MARK = 111_111n;

/** The lots of every order of the minimum's and the access's parts, unless said. */
const LOTS = 10n;
/** Where `dealer` and `tiny` rest asks on `PERP`, one tick apart above the mark. */
const DEALER_ASK = 100_100n;
const TINY_ASK = 100_200n;
/** `small` takes 13 lots: 10 of `dealer`'s at 100,100 and 3 of `tiny`'s at 100,200, which leaves `tiny` short 3 lots, 300,600 at that price, under the minimum. */
const TAKEN = 13n;
const TINY_SHORT = 3n;
/** The worst price of the 9-lot market bid at 111,111: 9 * 111,200 = 1,000,800 at it, 999,999 at the mark. */
const NINE_LOTS = 9n;
const NINE_WORST = 111_200n;

/** Where the access part trades, above `HIGH_MARK`: `newcomer` rests at the first, `dealer` at the second, and the refused ask is at the third. */
const OPEN_ASK = 111_200n;
const DEALER_REST = 111_300n;
const REFUSED_ASK = 111_400n;

/** How far past its max price age `NEXT_MARKET`'s row is when the keeper reads it. */
const STALE_BY = 4n;
/** More than any position here, so a takeover's size is the rule's. */
const ALL = 1_000n;
/** No takeover of a short is priced below this. */
const LOWEST = 100n;
/**
 * While `NEXT_MARKET`'s row is stale its mark may not act, so a liquidation counts
 * `exposed`'s long there at the edge of its group's planned gap, here none set and so
 * `MIN_GAP_BPS` (500): 150,000 - 7,500 = 142,500, its loss in full and its profit as
 * zero, 10 * (142,500 - 149,900) = -74,000 where the live mark gives +1,000. The counted
 * equity is 589,900 - 1,000 - 74,000 = 514,900, and back to maintenance plus the 100 bps
 * buffer on `PERP`, at 111,111 with a penalty of ceil(1% of 111,111) = 1,112 a lot, takes
 * ceil((630,555 * 10,000 + 100 * 111,111 * 100 - 514,900 * 10,000) / (111,111 * 600 - 1,112 * 10,000))
 *   = ceil(2,267,660,000 / 55,546,600) = 41 lots,
 * sold to the liquidator at 111,111 plus 1,112 = 112,223, with floor(41 * 1,112 / 2) =
 * 22,796 of the penalty to the insurance seat.
 */
const TAKEN_OVER = 41n;
const TAKEOVER_PRICE = 112_223n;
const TO_INSURANCE = 22_796n;

const story = {} as {
  /** Takes the other side of every entry: 10 USD. */
  dealer: Trader;
  exposed: Trader;
  crossExact: Trader;
  crossShort: Trader;
  five: Trader;
  tiny: Trader;
  small: Trader;
  newcomer: Trader;
  liquidator: Trader;
};

/** `update_market_v4` of `marketId` signed by `by`: the limits the market holds, with `change`. */
async function updating(
  marketId: number,
  change: Partial<MarketLimits>,
  by: Keypair = admin,
): Promise<string> {
  const limits = { ...limitsOf(await marketOf(marketId)), ...change };
  return send(rollup, next.updateMarket(by.publicKey, marketId, limits), by);
}

const accessOfPerp = (makersListed: boolean, takersListed: boolean) =>
  send(
    rollup,
    next.setMarketAccess(admin.publicKey, PERP, { makersListed, takersListed }),
    admin,
  );

const cancelledOnNext = (trader: Trader, orderSeq: bigint) =>
  cancelledBy(trader, (use, clientOrderId, expiresAt) =>
    next.cancelOrder(
      keyedCall(trader, use, NEXT_MARKET, clientOrderId, expiresAt),
      orderSeq,
    ),
  );

const reduceOnly = (sample: OrderInput): OrderInput => ({
  ...sample,
  reduceOnly: true,
});

/** `liquidate_v4` on `PERP` against `target`, by the story's liquidator. */
const liquidating =
  (target: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(story.liquidator, use, PERP, clientOrderId, expiresAt),
        riskPages: [0],
      },
      target.seat,
      ALL,
      LOWEST,
    );

/**
 * The syncs the keeper would send before its liquidation sweep, from the rows and the
 * price feeds of `PERP` and `NEXT_MARKET` as the rollup holds them now.
 */
async function keeperRefreshes() {
  const held = {
    get: async (address: Parameters<typeof throughThePort>[0]) => ({
      data: await throughThePort(address),
    }),
    fresh: async () => {},
    markBusy: () => {},
  };
  const rows = await rowAges(addresses, held, [PERP, NEXT_MARKET]);
  return keeperCalls(instructions, EXCHANGE_LAYOUT_NEXT, [PERP, NEXT_MARKET])
    .refreshes!(rows, await rollupNow());
}

describe("market settings on the next layout", () => {
  const served = {} as NextFixtures;

  before(async () => {
    Object.assign(served, await nextFixturesOnSolana());
    expect(await gatesOnChain()).to.equal(TRADING);
    expect((await exchangeOnChain()).paused).to.equal(false);
    const perp = await marketOf(PERP);
    expect([
      perp.imBps,
      perp.mmBps,
      perp.minNotional,
      perp.access,
      perp.status,
      perp.uncoveredShortfall,
    ]).to.deep.equal([PERP_IM, MM, MINIMUM, 0, MARKET_STATUS.active, 0n]);
    expect((await riskRowOnChain(PERP)).mark).to.equal(PRICE);
    const row = await riskRowOnChain(NEXT_MARKET);
    expect([row.mark, row.status, row.oracleHealth, row.imBps]).to.deep.equal([
      NEXT_PRICE,
      MARKET_STATUS.active,
      ORACLE_HEALTH.healthy,
      NEXT_IM,
    ]);
  });

  it("opens every seat on the next layout and holds positions on two markets, each bought from the dealer", async () => {
    story.dealer = await seatedWith(10n * USD);
    story.exposed = await seatedWith(EXPOSED_COLLATERAL);
    story.crossExact = await seatedWith(CROSS_EXACT);
    story.crossShort = await seatedWith(CROSS_EXACT - 1n);
    story.five = await seatedWith(FIVE_COLLATERAL);
    story.tiny = await seatedWith(USD);
    story.small = await seatedWith(2n * USD);
    story.liquidator = await seatedWith(20n * USD);
    const { dealer, exposed, crossExact, crossShort } = story;
    const cross = [crossExact, crossShort];

    await rested(
      exposed,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, PRICE, EXPOSED_LOTS),
    );
    const bought = await placed(
      dealer,
      PERP,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, PRICE, EXPOSED_LOTS),
    );
    expect(bought.filled).to.equal(EXPOSED_LOTS);
    for (const seat of cross) {
      await rested(
        seat,
        PERP,
        order(SIDE.bid, ORDER_TYPE.postOnly, PRICE, CROSS_LOTS),
      );
    }
    const sold = await placed(
      dealer,
      PERP,
      order(SIDE.ask, ORDER_TYPE.immediateOrCancel, PRICE, 2n * CROSS_LOTS),
    );
    expect(sold.filled).to.equal(2n * CROSS_LOTS);
    for (const seat of [exposed, ...cross]) {
      await rested(
        seat,
        NEXT_MARKET,
        order(SIDE.bid, ORDER_TYPE.postOnly, NEXT_ENTRY, CROSS_LOTS),
      );
    }
    const soldNext = await placed(
      dealer,
      NEXT_MARKET,
      order(
        SIDE.ask,
        ORDER_TYPE.immediateOrCancel,
        NEXT_ENTRY,
        EXPOSED_NEXT_LOTS + 2n * CROSS_LOTS,
      ),
    );
    expect(soldNext.filled).to.equal(EXPOSED_NEXT_LOTS + 2n * CROSS_LOTS);

    const held = await seatOf(exposed);
    expect([
      held.collateral,
      positionOn(held, PERP).base,
      positionOn(held, PERP).quote,
      positionOn(held, NEXT_MARKET).base,
      positionOn(held, NEXT_MARKET).quote,
    ]).to.deep.equal([
      EXPOSED_COLLATERAL,
      -EXPOSED_LOTS,
      EXPOSED_LOTS * PRICE,
      EXPOSED_NEXT_LOTS,
      -EXPOSED_NEXT_LOTS * NEXT_ENTRY,
    ]);
    for (const [seat, collateral] of [
      [crossExact, CROSS_EXACT],
      [crossShort, CROSS_EXACT - 1n],
    ] as const) {
      const after = await seatOf(seat);
      expect(
        [
          after.collateral,
          positionOn(after, PERP).base,
          positionOn(after, NEXT_MARKET).base,
          positionOn(after, NEXT_MARKET).quote,
        ],
        "a maker pays no fee",
      ).to.deep.equal([
        collateral,
        CROSS_LOTS,
        CROSS_LOTS,
        -CROSS_LOTS * NEXT_ENTRY,
      ]);
    }
  });

  it("(a) sets five times leverage, then raises PERP's initial margin to 2,500 bps: the row shows it in the same transaction, the next order on the other market is margined with it to the atom, and a seat that opened at five times opens at four", async () => {
    const { five, crossExact, crossShort } = story;

    await restricting(PERP, MARKET_STATUS.reduceOnly);
    await updating(PERP, { imBps: LAUNCH_IM });
    await resuming(PERP);
    expect((await marketOf(PERP)).imBps).to.equal(LAUNCH_IM);
    expect((await riskRowOnChain(PERP)).imBps).to.equal(LAUNCH_IM);
    expect(
      (FIVE_LOTS * PRICE * BigInt(LAUNCH_IM)) / BPS +
        (FIVE_LOTS * FIVE_BID * TAKER_FEE_BPS) / BPS,
      "a fifth of 5,000,000 and the fee on 4,800,000",
    ).to.equal(FIVE_COLLATERAL);
    const fiveTimes = order(SIDE.bid, ORDER_TYPE.postOnly, FIVE_BID, FIVE_LOTS);
    await cancelled(five, await rested(five, PERP, fiveTimes));
    const crossBid = order(
      SIDE.bid,
      ORDER_TYPE.postOnly,
      CROSS_BID,
      CROSS_LOTS,
    );
    await cancelledOnNext(
      crossShort,
      await rested(crossShort, NEXT_MARKET, crossBid),
    );

    await restricting(PERP, MARKET_STATUS.reduceOnly);
    await updating(PERP, { imBps: RAISED_IM });
    const row = await riskRowOnChain(PERP);
    expect(
      [row.imBps, row.mmBps, row.status],
      "the row as the update left it",
    ).to.deep.equal([RAISED_IM, MM, MARKET_STATUS.reduceOnly]);
    expect((await marketOf(PERP)).imBps).to.equal(RAISED_IM);

    const required =
      (CROSS_LOTS * PRICE * BigInt(RAISED_IM) +
        2n * CROSS_LOTS * NEXT_PRICE * BigInt(NEXT_IM)) /
      BPS;
    expect(required, "250,000 + 300,000").to.equal(550_000n);
    expect(CROSS_EXACT + CROSS_PROFIT - CROSS_FEE).to.equal(required);
    const before = await seatOf(crossShort);
    await refuses(
      attempted(crossShort, placing(crossShort, NEXT_MARKET, crossBid)),
      "InsufficientMargin",
      "an atom short of the new margin, in the transaction after the update",
    );
    expect(await seatOf(crossShort), "a refusal changes nothing").to.deep.equal(
      before,
    );
    await rested(crossExact, NEXT_MARKET, crossBid);
    await resuming(PERP);
    expect((await riskRowOnChain(PERP)).status).to.equal(MARKET_STATUS.active);

    await refuses(
      attempted(five, placing(five, PERP, fiveTimes)),
      "InsufficientMargin",
      "a quarter of 5,000,000 is 1,250,000",
    );
    const fourTimes = order(SIDE.bid, ORDER_TYPE.postOnly, FIVE_BID, FOUR_LOTS);
    await cancelled(five, await rested(five, PERP, fourTimes));
  });

  it("(b) refuses an update by anyone but the admin, a margin change while the market takes opening orders, and settings out of bounds, each by name and changing nothing", async () => {
    const unchanged = async (refusal: Promise<string>, error: string) => {
      const market = await marketOf(PERP);
      const row = await riskRowOnChain(PERP);
      await refuses(refusal, error);
      expect(await marketOf(PERP)).to.deep.equal(market);
      expect(await riskRowOnChain(PERP)).to.deep.equal(row);
    };
    await unchanged(updating(PERP, {}, stranger), "NotAdmin");
    await unchanged(updating(PERP, { imBps: 3_000 }), "LeverageChangeUnsafe");
    await unchanged(
      updating(PERP, { mmBps: MM - 100 }),
      "LeverageChangeUnsafe",
    );

    await restricting(PERP, MARKET_STATUS.reduceOnly);
    await unchanged(
      updating(PERP, { mmBps: MM + MM_RISE + 1 }),
      "LeverageChangeUnsafe",
    );
    /*
     * A paused exchange takes no deposit and no order while liquidations go on, so a
     * rise of maintenance then is refused: the pause and the rise in one transaction
     * are refused whole, and the exchange stays open.
     */
    await unchanged(
      send(
        rollup,
        [
          instructions.setPaused(admin.publicKey, true),
          next.updateMarket(admin.publicKey, PERP, {
            ...limitsOf(await marketOf(PERP)),
            mmBps: MM + MM_RISE,
          }),
        ],
        admin,
      ),
      "MarginRiseWhilePaused",
    );
    expect((await exchangeOnChain()).paused).to.equal(false);
    /*
     * A rise of maintenance is announced in the market's extension and lands only when
     * sent again a full day later in which neither the exchange nor the market was
     * paused (the funding story announces one on a market with an extension), so
     * `PERP`, which has no extension, takes none.
     */
    await unchanged(
      updating(PERP, { mmBps: MM + MM_RISE }),
      "MarginRiseNeedsExt",
    );
    await unchanged(
      updating(PERP, { mmBps: MM + 2 * MM_RISE }),
      "LeverageChangeUnsafe",
    );
    await unchanged(updating(PERP, { imBps: MM }), "InvalidMarketParams");
    await unchanged(
      updating(PERP, { imBps: Number(BPS) + 1 }),
      "InvalidMarketParams",
    );
    await unchanged(updating(PERP, { bandBps: 0 }), "InvalidSettings");
    await unchanged(
      updating(PERP, { maxPriceAge: MAX_PRICE_AGE + 1n }),
      "InvalidSettings",
    );
    await resuming(PERP);
    const perp = await marketOf(PERP);
    expect([perp.imBps, perp.mmBps, perp.status]).to.deep.equal([
      RAISED_IM,
      MM,
      MARKET_STATUS.active,
    ]);

    /*
     * No transaction raises maintenance at once, however many updates it holds and
     * however short its restriction is: one that restricts, raises it by 100 twice and
     * resumes is refused whole at its first rise, which `PERP` cannot record.
     */
    const limits = limitsOf(perp);
    await unchanged(
      send(
        rollup,
        [
          next.restrictMarket(admin.publicKey, PERP, MARKET_STATUS.reduceOnly),
          next.updateMarket(admin.publicKey, PERP, {
            ...limits,
            mmBps: MM + MM_RISE,
          }),
          next.updateMarket(admin.publicKey, PERP, {
            ...limits,
            mmBps: MM + 2 * MM_RISE,
          }),
          next.resumeMarket(admin.publicKey, PERP, [0]),
        ],
        admin,
      ),
      "MarginRiseNeedsExt",
    );
  });

  it("(c) refuses an order under one USDC of notional, a market order valued at the mark, and lets a reduce-only order close a smaller position", async () => {
    const { dealer, tiny, small, five } = story;
    await rested(
      dealer,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, DEALER_ASK, LOTS),
    );
    const tinyAsk = await rested(
      tiny,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, TINY_ASK, LOTS),
    );
    const taken = await placed(
      small,
      PERP,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, TINY_ASK, TAKEN),
    );
    expect(
      [taken.filled, taken.filledNotional],
      "10 * 100,100 + 3 * 100,200",
    ).to.deep.equal([TAKEN, LOTS * DEALER_ASK + TINY_SHORT * TINY_ASK]);
    await cancelled(tiny, tinyAsk);
    expect(positionOn(await seatOf(tiny), PERP).base).to.equal(-TINY_SHORT);
    expect(TINY_SHORT * TINY_ASK < MINIMUM, "300,600").to.equal(true);

    const smallAsk = await rested(
      small,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, TINY_ASK, LOTS),
    );
    await refuses(
      attempted(
        tiny,
        placing(
          tiny,
          PERP,
          reduceOnly(
            order(
              SIDE.bid,
              ORDER_TYPE.immediateOrCancel,
              TINY_ASK,
              TINY_SHORT - 1n,
            ),
          ),
        ),
      ),
      "NotionalTooSmall",
      "a reduce-only order of 200,400 that leaves a lot of the short",
    );
    const closed = await placed(
      tiny,
      PERP,
      reduceOnly(
        order(SIDE.bid, ORDER_TYPE.immediateOrCancel, TINY_ASK, TINY_SHORT),
      ),
    );
    expect(
      [closed.status, closed.filled],
      "a reduce-only order of 300,600 that closes the short",
    ).to.deep.equal([RESULT_STATUS.filled, TINY_SHORT]);
    expect(positionOn(await seatOf(tiny), PERP).base).to.equal(0n);
    await cancelled(small, smallAsk);

    expect(LOTS * PRICE, "10 lots at the mark").to.equal(MINIMUM);
    const atTheMark = await placed(
      five,
      PERP,
      order(SIDE.bid, ORDER_TYPE.market, PRICE, LOTS),
    );
    expect(
      [atTheMark.kind, atTheMark.filled],
      "a market order of exactly 1,000,000 at the mark is taken, with nothing to fill",
    ).to.deep.equal([RESULT_KIND.place, 0n]);

    await walkedTo(PERP, HIGH_MARK);
    expect((await riskRowOnChain(PERP)).mark).to.equal(HIGH_MARK);
    expect(NINE_LOTS * HIGH_MARK, "9 lots at the mark").to.equal(MINIMUM - 1n);
    expect(
      NINE_LOTS * NINE_WORST >= MINIMUM,
      "1,000,800 at the worst price, which the current layout would take",
    ).to.equal(true);
    await refuses(
      attempted(
        five,
        placing(
          five,
          PERP,
          order(SIDE.bid, ORDER_TYPE.market, NINE_WORST, NINE_LOTS),
        ),
      ),
      "NotionalTooSmall",
      "999,999 at the mark",
    );
  });

  it("(d) lets a brand-new seat rest on a market whose maker list is off and a taker fill it, and with the lists on refuses its resting orders and treats its taking orders as today", async () => {
    const { dealer } = story;
    const newcomer = await seatedWith(2n * USD);
    story.newcomer = newcomer;
    expect((await marketOf(PERP)).access, "both lists off").to.equal(0);

    await rested(
      newcomer,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, OPEN_ASK, LOTS),
    );
    const filled = await placed(
      dealer,
      PERP,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, OPEN_ASK, LOTS),
    );
    expect([filled.status, filled.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
    ]);
    expect(positionOn(await seatOf(newcomer), PERP).base).to.equal(-LOTS);

    await rested(
      dealer,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, DEALER_REST, LOTS),
    );
    await accessOfPerp(true, false);
    expect((await marketOf(PERP)).access, "the maker list on").to.equal(1);
    await refuses(
      attempted(
        newcomer,
        placing(
          newcomer,
          PERP,
          order(SIDE.ask, ORDER_TYPE.postOnly, REFUSED_ASK, LOTS),
        ),
      ),
      "MakerNotListed",
    );
    const taking = order(
      SIDE.bid,
      ORDER_TYPE.immediateOrCancel,
      DEALER_REST,
      LOTS,
    );
    const took = await placed(newcomer, PERP, taking);
    expect(
      [took.kind, took.status, took.filled],
      "taken, and the ask of a maker no longer listed is dropped when reached",
    ).to.deep.equal([RESULT_KIND.place, RESULT_STATUS.remainderCancelled, 0n]);
    expect(positionOn(await seatOf(dealer), PERP).openOrders).to.equal(0);

    await accessOfPerp(true, true);
    await refuses(
      attempted(newcomer, placing(newcomer, PERP, taking)),
      "TakerNotListed",
    );

    await accessOfPerp(false, false);
    expect((await marketOf(PERP)).access).to.equal(0);
    await cancelled(
      newcomer,
      await rested(
        newcomer,
        PERP,
        order(SIDE.ask, ORDER_TYPE.postOnly, REFUSED_ASK, LOTS),
      ),
    );
  });

  it("(e) liquidates a seat under maintenance while another market it holds has a stale row, that leg counted at the edge of its group's gap, with both lists of the market on and naming neither seat, and once anyone sends the sync the keeper builds finds nothing left to take", async () => {
    const { exposed } = story;
    const held = await seatOf(exposed);
    const equity =
      held.collateral +
      positionOn(held, PERP).base * HIGH_MARK +
      positionOn(held, PERP).quote +
      positionOn(held, NEXT_MARKET).base * NEXT_PRICE +
      positionOn(held, NEXT_MARKET).quote;
    const maintenance =
      (EXPOSED_LOTS * HIGH_MARK * BigInt(MM) +
        EXPOSED_NEXT_LOTS * NEXT_PRICE * BigInt(MM)) /
      BPS;
    expect([equity, maintenance]).to.deep.equal([589_900n, 630_555n]);

    const healed = await riskRowOnChain(NEXT_MARKET);
    const later = served.laterFiveDecimals;
    const laterStamp = later.data.readBigInt64LE(PUBLISH_TIME_AT);
    const now = BigInt(await rollupNow());
    const maxPriceAge = now - healed.publishTime - STALE_BY;
    expect(
      now - laterStamp <= maxPriceAge,
      "the later price is young enough for the shorter age",
    ).to.equal(true);
    await updating(NEXT_MARKET, { maxPriceAge });
    const stale = await riskRowOnChain(NEXT_MARKET);
    expect([BigInt(stale.maxPriceAge), stale.publishTime]).to.deep.equal([
      maxPriceAge,
      healed.publishTime,
    ]);

    const first = await keeperRefreshes();
    expect(
      first.map(({ marketId }) => marketId),
      "only the bound market past half its age: PERP is bound to no account",
    ).to.deep.equal([NEXT_MARKET]);
    const [refresh] = first;
    const healedAccount = decodePriceFeed(
      await throughThePort(addresses.priceFeed(NEXT_MARKET)),
    ).binding.account;
    expect(refresh.sync.keys.map(({ pubkey }) => pubkey.toBase58())).to.include(
      healedAccount.toBase58(),
    );
    await refuses(
      send(rollup, refresh.sync, stranger),
      "PriceTooOld",
      "the healed account has published nothing newer",
    );

    await accessOfPerp(true, true);
    expect(
      (await marketOf(PERP)).access,
      "both lists on, and neither names the liquidator or the target",
    ).to.equal(3);
    const landed = await attempted(story.liquidator, liquidating(exposed));
    const liquidated = await resultFor(story.liquidator, landed.clientOrderId);
    expect([
      liquidated.kind,
      liquidated.status,
      liquidated.filled,
      liquidated.filledNotional,
      liquidated.orderSeq,
    ]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.liquidated,
      TAKEN_OVER,
      TAKEN_OVER * TAKEOVER_PRICE,
      TO_INSURANCE,
    ]);
    const left = await seatOf(exposed);
    expect(
      [
        left.collateral,
        positionOn(left, PERP).base,
        positionOn(left, NEXT_MARKET).base,
      ],
      "the target keeps its collateral and buys back 41 lots, and its stale leg is untouched",
    ).to.deep.equal([
      EXPOSED_COLLATERAL,
      TAKEN_OVER - EXPOSED_LOTS,
      EXPOSED_NEXT_LOTS,
    ]);
    expect(positionOn(await seatOf(story.liquidator), PERP).base).to.equal(
      -TAKEN_OVER,
    );
    await accessOfPerp(false, false);

    // The price accounts of the local network never publish again, so the admin
    // stands in for the oracle's next print by binding the market to the account
    // stamped later, which keeps its mark and its stale row until a sync.
    await restricting(NEXT_MARKET, MARKET_STATUS.paused);
    await sentWith(
      "laterFiveDecimals",
      later,
      send(
        rollup,
        next.setPriceSource(
          admin.publicKey,
          NEXT_MARKET,
          NEXT_FEEDS.laterFiveDecimals,
        ),
        admin,
      ),
    );
    const rebound = await riskRowOnChain(NEXT_MARKET);
    expect([rebound.publishTime, rebound.oracleHealth]).to.deep.equal([
      healed.publishTime,
      ORACLE_HEALTH.settling,
    ]);
    const refreshes = await keeperRefreshes();
    expect(refreshes.map(({ marketId }) => marketId)).to.deep.equal([
      NEXT_MARKET,
    ]);
    expect(
      refreshes[0].sync.keys.map(({ pubkey }) => pubkey.toBase58()),
    ).to.include(later.address.toBase58());
    await sentWith(
      "laterFiveDecimals",
      later,
      send(rollup, refreshes[0].sync, stranger),
    );
    const cured = await riskRowOnChain(NEXT_MARKET);
    expect([cured.publishTime, cured.oracleHealth, cured.mark]).to.deep.equal([
      laterStamp,
      ORACLE_HEALTH.healthy,
      NEXT_PRICE,
    ]);

    /*
     * Cured, the row values the long at 150,000 in full. `exposed`, short 59 with a quote
     * of 10,000,000 - 41 * 112,223 = 5,398,857, has 1,700,000 + 5,398,857 - 59 * 111,111
     * + 1,000 = 544,308 of equity against 5% of (6,555,549 + 1,500,000), 402,778 rounded
     * up, so nothing is left to take.
     */
    const bothSeats = async () => [
      await seatOf(exposed),
      await seatOf(story.liquidator),
    ];
    const before = await bothSeats();
    const { clientOrderId } = await attempted(
      story.liquidator,
      liquidating(exposed),
    );
    const healthy = await resultFor(story.liquidator, clientOrderId);
    expect([healthy.kind, healthy.status]).to.deep.equal([
      RESULT_KIND.liquidate,
      LIQUIDATION_STATUS.nothingToLiquidate,
    ]);
    expect(await bothSeats(), "nothing moves").to.deep.equal(before);

    await updating(NEXT_MARKET, { maxPriceAge: 3_600n });
    await resuming(NEXT_MARKET);
    const restored = await riskRowOnChain(NEXT_MARKET);
    expect([restored.maxPriceAge, restored.status]).to.deep.equal([
      3_600,
      MARKET_STATUS.active,
    ]);
  });

  it("(e) closes with a reduce-only order on a market whose taker list is on and does not name the seat, which the same order without the flag may not", async () => {
    const { dealer, liquidator } = story;
    await rested(
      dealer,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, DEALER_REST, LOTS),
    );
    await accessOfPerp(false, true);
    expect((await marketOf(PERP)).access, "the taker list on").to.equal(2);
    const closing = order(
      SIDE.bid,
      ORDER_TYPE.immediateOrCancel,
      DEALER_REST,
      LOTS,
    );
    await refuses(
      attempted(liquidator, placing(liquidator, PERP, closing)),
      "TakerNotListed",
    );
    const closed = await placed(liquidator, PERP, reduceOnly(closing));
    expect([closed.status, closed.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
    ]);
    expect(positionOn(await seatOf(liquidator), PERP).base).to.equal(
      LOTS - TAKEN_OVER,
    );
    await accessOfPerp(false, false);
  });

  it("(f) refuses the current layout's market update and access calls with the layout error", async () => {
    const limits = limitsOf(await marketOf(PERP));
    const owner = story.newcomer.owner.publicKey;
    const current = [
      [
        "update_market_v2",
        instructions.updateMarket(admin.publicKey, PERP, limits),
      ],
      [
        "set_market_access",
        instructions.setMarketAccess(admin.publicKey, PERP, {
          makersListed: true,
          takersListed: false,
        }),
      ],
      [
        "set_seat_access",
        instructions.setSeatAccess(
          admin.publicKey,
          owner,
          { makerMarkets: PERP_BIT, takerMarkets: 0n, blocked: false },
          [],
        ),
      ],
    ] as const;
    for (const [name, instruction] of current) {
      await refuses(
        send(rollup, instruction, admin),
        "LayoutAlreadyActive",
        name,
      );
    }
    expect((await marketOf(PERP)).access).to.equal(0);
  });

  it("(g) keeps custody equal to the ledger", async () => {
    await custodyMatchesLedger();
  });
});
