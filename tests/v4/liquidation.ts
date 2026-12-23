/**
 * Liquidations, shortfalls and funding on the next layout. A liquidation values the
 * market it takes over from that market's own accounts and every other perp market from
 * its risk row, and rewrites the market's row in the same instruction; it runs while the
 * exchange is paused and the core switch is closed. A gap's bad debt is paid from the
 * insurance seat, then from the fee seat, and what is left is recorded on the market and
 * in its row at once; funding is applied by the current rule and its index read from
 * the row. Runs after the exits, which leave `PERP` marked at 144,000 and active, the
 * core switch open and the exchange not paused, and `UNFINISHED` with no price yet.
 *
 * `PERP` takes 1,000 bps of initial margin, 500 of maintenance, a 100 bps penalty, a
 * 100 bps buffer and a 5 bps taker fee; half of each penalty and a fifth of each fee go
 * to the insurance seat (`liquidation-seats.ts`). No funding is applied to `PERP` here,
 * so no position on it pays any.
 */
import { expect } from "chai";
import type { PublicKey } from "@solana/web3.js";
import {
  CORE4,
  FEE_SEAT,
  INSURANCE_SEAT,
  LIQUIDATION_STATUS,
  MARKET_STATUS,
  ORDER_TYPE,
  RECONCILE_SEATS_PER_CALL,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  decodeExchange,
  decodeMarket,
  decodePriceFeed,
  decodeRoot4,
  positionOn,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  addresses,
  admin,
  balanceOf,
  computeUnits,
  fundingThroughThePort,
  instructions,
  ledgerThroughThePort,
  reportUnits,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import {
  COLLATERAL,
  MARK,
  PERP,
  SPOT,
  UNFINISHED,
  attempted,
  call,
  custodyMatchesLedger,
  custodyOf,
  funded,
  mints,
  order,
  perpMarket,
  refuses,
  resultFor,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { LIQUIDATION_COLLATERAL, seats } from "./liquidation-seats";
import {
  NEXT_MARKET,
  movedTo,
  next,
  nextAddresses,
  placed,
  placing,
  riskRowOnChain,
  type KeyedBuild,
} from "./tracer";

const BPS = 10_000n;
const { limits } = perpMarket();
/** `PERP`'s mark as the exits leave it, where every long here buys from `maker`. */
const ENTRY = 144_000n;
const LONG_LOTS = 100n;
const GAPPED_LOTS = [10n, 50n] as const;
/** `UNFINISHED`'s first price, where `crossed` sells 100 lots to `maker`. */
const CROSS_ENTRY = 150_000n;
const CROSS_LOTS = 100n;
/** The most one publish may move it, 2.5%: 150,000 less 3,750. */
const CROSS_PROFIT_MARK = 146_250n;
/** 146,250 plus 3,656, the most one publish may move it (2.5%, rounded down). */
const CROSS_LOSS_MARK = 149_906n;
/**
 * `longA`'s maintenance edge: 2,880,015 of collateral less 100 lots bought at 144,000
 * has equity 2,880,015 - 14,400,000 + 100 * 121,263 = 606,315 at a mark of 121,263,
 * exactly 5% of the 12,126,300 the position is worth there.
 */
const EDGE_LONG = 121_263n;
/** `paused`'s: 2,886,000 - 14,400,000 + 12,120,000 = 606,000, 5% of 12,120,000. */
const EDGE_PAUSED = 121_200n;
/** Where the admin's reset gaps `PERP` to. */
const GAP_MARK = 100_000n;
/** More than any position here, so each takeover's size is the rule's. */
const ALL = 1_000n;
/** No takeover of a long here is priced above this. */
const ANY_PRICE = 2n * MARK;
/** Where `funding` buys on `UNFINISHED`, 1,594 above its mark of 149,906 and within the 400 bps band (5,996). */
const FUNDED_PRICE = 151_500n;
const FUNDED_LOTS = 50n;
/** What the treasury steps leave: the admin moves 1,000 of fees to insurance and collects all but 5,000. */
const MOVED_FEES = 1_000n;
const FEES_LEFT = 5_000n;
const FUNDED_INSURANCE = 100_000n;
/** The admin's own nUSD: the 100,000 it puts into insurance before the gap, and the under 395,000 the gap leaves uncovered (400,000 less the fee seat's 5,000 and what insurance pays). */
const ADMIN_FUNDS = 500_000n;

/** The admin's nUSD token account, from the gap on. */
let adminUsd: PublicKey;

const seatOf = async (trader: Trader) =>
  (await ledgerThroughThePort()).seats[trader.seat];

const marketOf = async (marketId: number) =>
  decodeMarket(await throughThePort(addresses.market(marketId))).params;

/** The collateral of the insurance seat and of the fee seat. */
async function reserves() {
  const all = (await ledgerThroughThePort()).seats;
  return {
    insurance: all[INSURANCE_SEAT].collateral,
    fees: all[FEE_SEAT].collateral,
  };
}

const perpMarketIds = async () => {
  const { perpMask } = decodeRoot4(await throughThePort(nextAddresses.root4));
  return [...Array(8).keys()].filter((id) => (perpMask >> BigInt(id)) & 1n);
};

/** The oracle walks a market's mark to `target`, each publish moving it as far as the market allows. */
async function walkedTo(marketId: number, target: bigint): Promise<void> {
  for (;;) {
    const { price } = decodePriceFeed(
      await throughThePort(addresses.priceFeed(marketId)),
    );
    if (price === target) return;
    const most = (price * BigInt(limits.maxMoveBps)) / BPS;
    const step =
      price > target
        ? price - target > most
          ? price - most
          : target
        : target - price > most
          ? price + most
          : target;
    await movedTo(marketId, step);
  }
}

/** The row of `marketId` holds what its accounts hold. */
async function rowMatchesMarket(marketId: number): Promise<void> {
  const row = await riskRowOnChain(marketId);
  const market = await marketOf(marketId);
  const feed = decodePriceFeed(
    await throughThePort(addresses.priceFeed(marketId)),
  );
  const { index } = await fundingThroughThePort(marketId);
  expect(row.mark, `market ${marketId}`).to.equal(feed.price);
  expect(row.publishTime).to.equal(feed.publishTime);
  expect(row.uncoveredShortfall).to.equal(market.uncoveredShortfall);
  expect(row.fundingIndex).to.equal(index);
  expect(row.status).to.equal(market.status);
  expect(row.oracleHealth).to.equal(market.oracleHealth);
}

/** `liquidate_v4` on `PERP` against `target`, by the story's liquidator, naming `riskPages`. */
const liquidating =
  (target: Trader, riskPages: number[] = [0]): KeyedBuild =>
  (use, clientOrderId, expiresAt) => {
    const { riskMarkets: _, ...keyed } = call(
      seats.liquidator,
      use,
      PERP,
      clientOrderId,
      expiresAt,
    );
    return next.liquidate({ ...keyed, riskPages }, target.seat, ALL, ANY_PRICE);
  };

/** One `liquidate_v4` against `target`, its result and its signature. */
async function liquidation(target: Trader) {
  const { clientOrderId, signature } = await attempted(
    seats.liquidator,
    liquidating(target),
  );
  return {
    result: await resultFor(seats.liquidator, clientOrderId),
    signature,
  };
}

/** A liquidation of `target` that changes nothing, which the liquidator is told and nobody else. */
async function leftAlone(target: Trader): Promise<void> {
  const before = await ledgerThroughThePort();
  const { result } = await liquidation(target);
  expect(result.kind).to.equal(RESULT_KIND.liquidate);
  expect(result.status).to.equal(LIQUIDATION_STATUS.nothingToLiquidate);
  const after = await ledgerThroughThePort();
  for (const seat of [target.seat, seats.liquidator.seat]) {
    expect(after.seats[seat]).to.deep.equal(before.seats[seat]);
  }
}

type Takeover = { lots: bigint; price: bigint; toInsurance: bigint };

/**
 * A liquidation of `target` that takes `lots` of its `PERP` position over at `price`,
 * as the result, both seats and the two reserved seats show to the atom: the target
 * keeps its collateral, the liquidator pays the insurance seat its share of the
 * penalty, and the fee seat takes nothing. Returns the signature.
 */
async function tookOver(target: Trader, takeover: Takeover): Promise<string> {
  const { lots, price, toInsurance } = takeover;
  const held = await seatOf(target);
  const liquidatorHeld = await seatOf(seats.liquidator);
  const reserved = await reserves();
  const { result, signature } = await liquidation(target);
  expect(result.kind).to.equal(RESULT_KIND.liquidate);
  expect(result.status).to.equal(LIQUIDATION_STATUS.liquidated);
  expect(result.filled).to.equal(lots);
  expect(result.filledNotional).to.equal(lots * price);
  expect(result.orderSeq, "the penalty's share for insurance").to.equal(
    toInsurance,
  );
  expect(result.fee, "no debt to pay").to.equal(0n);
  expect(result.rested, "nothing uncovered").to.equal(0n);

  const left = await seatOf(target);
  const was = positionOn(held, PERP);
  const is = positionOn(left, PERP);
  expect(left.collateral).to.equal(held.collateral);
  expect(is.base).to.equal(was.base - lots);
  expect(is.quote).to.equal(was.quote + lots * price);

  const liquidator = await seatOf(seats.liquidator);
  const before = positionOn(liquidatorHeld, PERP);
  const after = positionOn(liquidator, PERP);
  expect(after.base).to.equal(before.base + lots);
  expect(after.quote).to.equal(before.quote - lots * price);
  expect(liquidator.collateral).to.equal(
    liquidatorHeld.collateral - toInsurance,
  );
  expect(await reserves()).to.deep.equal({
    insurance: reserved.insurance + toInsurance,
    fees: reserved.fees,
  });
  await rowMatchesMarket(PERP);
  return signature;
}

const withdrawing = (trader: Trader, amount: bigint) =>
  send(
    rollup,
    next.withdraw(
      trader.owner.publicKey,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      COLLATERAL,
      amount,
      [0],
    ),
    trader.owner,
  );

const collecting = (amount: bigint) =>
  send(
    rollup,
    next.collectFees(
      admin.publicKey,
      adminUsd,
      custodyOf(mints.nUSD),
      COLLATERAL,
      amount,
      [0],
    ),
    admin,
  );

const fundingInsurance = (amount: bigint) =>
  send(
    rollup,
    next.fundInsurance(
      admin.publicKey,
      adminUsd,
      custodyOf(mints.nUSD),
      amount,
    ),
    admin,
  );

const bid = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.immediateOrCancel, price, lots);

const openSeats = async () => (await ledgerThroughThePort()).openSeats;

/** `reconcile_shortfall_v4` over the whole seat table, which leaves its cursor at the start again. */
async function reconciledWhole(): Promise<void> {
  const ids = await perpMarketIds();
  const tableSize = (await ledgerThroughThePort()).seats.length;
  for (let read = 0; read < tableSize; read += RECONCILE_SEATS_PER_CALL) {
    await send(
      rollup,
      next.reconcileShortfall(
        ids,
        [0],
        Math.min(RECONCILE_SEATS_PER_CALL, tableSize - read),
      ),
      stranger,
    );
  }
}

describe("liquidations, shortfalls and funding on the next layout", () => {
  it("opens the story's positions: three longs and two gapped longs on PERP, and one seat also short UNFINISHED once it has a first price", async () => {
    const { maker, longA, paused, crossed, gapped } = seats;
    expect((await riskRowOnChain(PERP)).mark).to.equal(ENTRY);
    expect(
      (
        await placed(
          maker,
          PERP,
          order(SIDE.ask, ORDER_TYPE.postOnly, ENTRY, 360n),
        )
      ).status,
      "300 lots for the three longs and 60 for the gapped ones",
    ).to.equal(RESULT_STATUS.rested);
    const reserved = await reserves();

    const longs: [Trader, bigint, bigint][] = [
      [longA, LONG_LOTS, LIQUIDATION_COLLATERAL.longA],
      [paused, LONG_LOTS, LIQUIDATION_COLLATERAL.paused],
      [crossed, LONG_LOTS, LIQUIDATION_COLLATERAL.crossed],
      [gapped[0], GAPPED_LOTS[0], LIQUIDATION_COLLATERAL.gapped[0]],
      [gapped[1], GAPPED_LOTS[1], LIQUIDATION_COLLATERAL.gapped[1]],
    ];
    let toInsurance = 0n;
    let fees = 0n;
    for (const [trader, lots, collateral] of longs) {
      const { clientOrderId, signature } = await attempted(
        trader,
        placing(trader, PERP, bid(ENTRY, lots)),
      );
      expect((await resultFor(trader, clientOrderId)).status).to.equal(
        RESULT_STATUS.filled,
      );
      if (trader === longA) {
        reportUnits(
          "place_order_v4",
          await openSeats(),
          await computeUnits(signature),
        );
      }
      const fee = (lots * ENTRY * BigInt(limits.takerFeeBps)) / BPS;
      const share = (fee * 2_000n) / BPS;
      toInsurance += share;
      fees += fee - share;
      const seat = await seatOf(trader);
      expect(seat.collateral).to.equal(collateral - fee);
      expect(positionOn(seat, PERP).base).to.equal(lots);
      expect(positionOn(seat, PERP).quote).to.equal(-lots * ENTRY);
    }
    expect(
      { toInsurance, fees },
      "fees of 7,200 on 100 lots, 720 on 10 and 3,600 on 50; a fifth of each, rounded down, to insurance: 3 * 1,440 + 144 + 720",
    ).to.deep.equal({ toInsurance: 5_184n, fees: 20_736n });
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + toInsurance,
      fees: reserved.fees + fees,
    });

    await send(
      rollup,
      [
        next.resetPrice(
          admin.publicKey,
          UNFINISHED,
          CROSS_ENTRY,
          BigInt(await rollupNow()),
        ),
        next.resumeMarket(admin.publicKey, UNFINISHED, [0]),
      ],
      admin,
    );
    expect(
      (
        await placed(
          maker,
          UNFINISHED,
          order(SIDE.bid, ORDER_TYPE.postOnly, CROSS_ENTRY, CROSS_LOTS),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    expect(
      (
        await placed(
          crossed,
          UNFINISHED,
          order(
            SIDE.ask,
            ORDER_TYPE.immediateOrCancel,
            CROSS_ENTRY,
            CROSS_LOTS,
          ),
        )
      ).status,
    ).to.equal(RESULT_STATUS.filled);
    const seat = await seatOf(crossed);
    expect(
      seat.collateral,
      "3,514,700 less 7,200 on PERP and 7,500 on 100 lots at 150,000",
    ).to.equal(3_500_000n);
    expect(positionOn(seat, UNFINISHED).base).to.equal(-CROSS_LOTS);

    await movedTo(UNFINISHED, CROSS_PROFIT_MARK);
    expect((await riskRowOnChain(UNFINISHED)).mark).to.equal(CROSS_PROFIT_MARK);
  });

  it("leaves a seat long PERP at five times leverage alone at its maintenance edge, and one atom below it hands 21 of its 100 lots to the liquidator at the mark less the penalty", async () => {
    const { longA } = seats;
    await walkedTo(PERP, EDGE_LONG);
    expect((await riskRowOnChain(PERP)).mark).to.equal(EDGE_LONG);
    await leftAlone(longA);

    await movedTo(PERP, EDGE_LONG - 1n);
    /*
     * At 121,262 the equity is 2,880,015 - 14,400,000 + 12,126,200 = 606,215, under the
     * maintenance of 606,310. Back to maintenance plus the buffer takes
     * ceil((100 * 121,262 * (500 + 100) - 606,215 * 10,000) / (121,262 * 600 - 1,213 * 10,000))
     *   = ceil(1,213,570,000 / 60,627,200) = 21 lots,
     * at 121,262 less the penalty of ceil(1% of 121,262) = 1,213: 120,049. Half the
     * penalty, floor(21 * 1,213 / 2) = 12,736, goes to the insurance seat.
     */
    const signature = await tookOver(longA, {
      lots: 21n,
      price: 120_049n,
      toInsurance: 12_736n,
    });
    reportUnits(
      "liquidate_v4",
      await openSeats(),
      await computeUnits(signature),
    );
    const seat = await seatOf(longA);
    expect(seat.collateral).to.equal(2_880_015n);
    expect(positionOn(seat, PERP).base).to.equal(79n);
    expect(positionOn(seat, PERP).quote, "-14,400,000 + 21 * 120,049").to.equal(
      -11_878_971n,
    );
  });

  it("leaves a seat alone whose loss on PERP its profit on UNFINISHED covers, with UNFINISHED valued from its row", async () => {
    const { crossed } = seats;
    expect((await riskRowOnChain(UNFINISHED)).mark).to.equal(CROSS_PROFIT_MARK);
    /*
     * At 121,262 and 146,250 the equity is 3,500,000 - 100 * 22,738 + 100 * 3,750 =
     * 1,601,200 against a maintenance of 5% of (12,126,200 + 14,625,000) = 1,337,560.
     * Without the profit, UNFINISHED at 150,000, it would be 1,226,200 against
     * 1,356,310: under it.
     */
    await leftAlone(crossed);
  });

  it("liquidates that seat on PERP once UNFINISHED rises, and refuses the call that leaves out the page UNFINISHED's row is in", async () => {
    const { crossed } = seats;
    await movedTo(UNFINISHED, CROSS_LOSS_MARK);
    expect((await riskRowOnChain(UNFINISHED)).mark).to.equal(CROSS_LOSS_MARK);
    const held = await ledgerThroughThePort();
    await refuses(
      attempted(seats.liquidator, liquidating(crossed, [])),
      "RiskPageMismatch",
      "every market's row is in page 0, so leaving out UNFINISHED's page leaves out PERP's too",
    );
    expect((await ledgerThroughThePort()).seats[crossed.seat]).to.deep.equal(
      held.seats[crossed.seat],
    );
    /*
     * At 121,262 and 149,906 the equity is 3,500,000 - 2,273,800 + 100 * 94 = 1,235,600
     * against 5% of (12,126,200 + 14,990,600) = 1,355,840. Back to maintenance plus
     * the buffer on PERP takes
     * ceil((1,355,840 * 10,000 + 100 * 121,262 * 100 - 1,235,600 * 10,000) / 60,627,200)
     *   = ceil(2,415,020,000 / 60,627,200) = 40 lots,
     * at 120,049, and floor(40 * 1,213 / 2) = 24,260 to the insurance seat.
     */
    await tookOver(crossed, {
      lots: 40n,
      price: 120_049n,
      toInsurance: 24_260n,
    });
    const seat = await seatOf(crossed);
    expect(positionOn(seat, PERP).base).to.equal(60n);
    expect(
      positionOn(seat, UNFINISHED).base,
      "the short on UNFINISHED stays",
    ).to.equal(-CROSS_LOTS);
  });

  it("does the same, and covers and sweeps shortfalls, while the exchange is paused and the core switch is closed, which stop orders and funding", async () => {
    const { paused } = seats;
    await send(
      rollup,
      [
        next.setFeatures(admin.publicKey, 0),
        instructions.setPaused(admin.publicKey, true),
      ],
      admin,
    );
    expect(
      decodeExchange(await throughThePort(addresses.exchange)).paused,
    ).to.equal(true);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).gates,
    ).to.equal(0);
    await refuses(
      placed(seats.funding, PERP, bid(EDGE_PAUSED, 10n)),
      "FeatureGateClosed",
    );
    await refuses(
      send(rollup, next.updateFunding(UNFINISHED), stranger),
      "ExchangePaused",
    );

    await walkedTo(PERP, EDGE_PAUSED);
    await leftAlone(paused);
    await movedTo(PERP, EDGE_PAUSED - 1n);
    /*
     * At 121,199 the equity is 2,886,000 - 14,400,000 + 12,119,900 = 605,900, under
     * 605,995. ceil((100 * 121,199 * 600 - 605,900 * 10,000) / (121,199 * 600 - 1,212 * 10,000))
     *   = ceil(1,212,940,000 / 60,599,400) = 21 lots, at 121,199 less
     * ceil(1% of 121,199) = 1,212: 119,987, and floor(21 * 1,212 / 2) = 12,726 to the
     * insurance seat.
     */
    await tookOver(paused, {
      lots: 21n,
      price: 119_987n,
      toInsurance: 12_726n,
    });
    const held = (await ledgerThroughThePort()).seats;
    const row = await riskRowOnChain(PERP);
    await send(rollup, next.coverShortfall(PERP, paused.seat), stranger);
    await reconciledWhole();
    expect(
      (await ledgerThroughThePort()).seats,
      "a cover and a sweep run too, and with nothing owed change nothing",
    ).to.deep.equal(held);
    expect(await riskRowOnChain(PERP)).to.deep.equal(row);
    expect(positionOn(await seatOf(paused), PERP).quote).to.equal(
      -14_400_000n + 21n * 119_987n,
    );

    await send(
      rollup,
      [
        instructions.setPaused(admin.publicKey, false),
        next.setFeatures(admin.publicKey, CORE4),
      ],
      admin,
    );
  });

  it("pays a gap's bad debt from the insurance seat first, then from the fee seat, and records what is left on the market and in its row in the same transaction", async () => {
    const [small, large] = seats.gapped;
    adminUsd = await funded(admin, mints.nUSD, ADMIN_FUNDS);
    const start = await reserves();
    expect(start.fees > MOVED_FEES + FEES_LEFT).to.equal(true);
    await send(
      rollup,
      next.moveFeesToInsurance(admin.publicKey, MOVED_FEES),
      admin,
    );
    expect(await reserves()).to.deep.equal({
      insurance: start.insurance + MOVED_FEES,
      fees: start.fees - MOVED_FEES,
    });
    const collected = start.fees - MOVED_FEES - FEES_LEFT;
    const held = await balanceOf(adminUsd);
    await collecting(collected);
    expect((await balanceOf(adminUsd)) - held).to.equal(collected);
    await fundingInsurance(FUNDED_INSURANCE);
    const stocked = await reserves();
    expect(stocked).to.deep.equal({
      insurance: start.insurance + MOVED_FEES + FUNDED_INSURANCE,
      fees: FEES_LEFT,
    });

    await send(
      rollup,
      [
        next.resetPrice(
          admin.publicKey,
          PERP,
          GAP_MARK,
          BigInt(await rollupNow()),
        ),
        next.resumeMarket(admin.publicKey, PERP, [0]),
      ],
      admin,
    );
    const gapped = await riskRowOnChain(PERP);
    expect(gapped.mark).to.equal(GAP_MARK);
    expect(gapped.status).to.equal(MARKET_STATUS.active);

    /*
     * The small one owes 390,000 - 10 * 144,000 + 10 * 100,000 = -50,000: with no
     * equity it pays no penalty, so all 10 lots go at the mark, and the insurance seat
     * pays the 50,000.
     */
    const { result: smallResult } = await liquidation(small);
    expect(smallResult.status).to.equal(LIQUIDATION_STATUS.liquidated);
    expect(smallResult.filled).to.equal(GAPPED_LOTS[0]);
    expect(smallResult.filledNotional).to.equal(GAPPED_LOTS[0] * GAP_MARK);
    expect(smallResult.fee, "paid toward the debt").to.equal(50_000n);
    expect(smallResult.rested, "uncovered").to.equal(0n);
    expect(smallResult.orderSeq, "no penalty").to.equal(0n);
    expect((await seatOf(small)).collateral).to.equal(0n);
    expect(positionOn(await seatOf(small), PERP).base).to.equal(0n);
    const afterSmall = await reserves();
    expect(afterSmall).to.deep.equal({
      insurance: stocked.insurance - 50_000n,
      fees: FEES_LEFT,
    });
    expect((await riskRowOnChain(PERP)).uncoveredShortfall).to.equal(0n);

    /*
     * The large one owes 1,800,000 - 50 * 44,000 = -400,000. The insurance seat pays all
     * it has, the fee seat its 5,000, and the rest is recorded on PERP, which turns
     * reduce-only. It is swept as a keeper sweeps, by `liquidate_range_v4`.
     */
    const uncovered = 400_000n - afterSmall.insurance - FEES_LEFT;
    expect(uncovered > 0n).to.equal(true);
    const { clientOrderId, signature } = await attempted(
      seats.liquidator,
      (use, id, expiresAt) => {
        const { riskMarkets: _, ...keyed } = call(
          seats.liquidator,
          use,
          PERP,
          id,
          expiresAt,
        );
        return next.liquidateRange(
          { ...keyed, riskPages: [0] },
          {
            start: large.seat,
            count: 1,
            size: ALL,
            worstPrice: ANY_PRICE,
            maxTakeovers: 1,
          },
        );
      },
    );
    reportUnits(
      "liquidate_range_v4",
      await openSeats(),
      await computeUnits(signature),
    );
    const swept = await resultFor(seats.liquidator, clientOrderId);
    expect(swept.kind).to.equal(RESULT_KIND.liquidateRange);
    expect(swept.status).to.equal(RESULT_STATUS.done);
    expect(swept.code, "takeovers").to.equal(1);
    expect(swept.filled).to.equal(GAPPED_LOTS[1]);
    expect(swept.filledNotional).to.equal(GAPPED_LOTS[1] * GAP_MARK);
    expect(swept.fee, "paid toward the debt").to.equal(
      afterSmall.insurance + FEES_LEFT,
    );
    expect(swept.rested, "uncovered").to.equal(uncovered);
    expect(swept.orderSeq, "where the next sweep starts").to.equal(
      BigInt(large.seat + 1),
    );
    expect((await seatOf(large)).collateral).to.equal(-uncovered);
    expect(await reserves()).to.deep.equal({ insurance: 0n, fees: 0n });
    const market = await marketOf(PERP);
    expect(market.uncoveredShortfall).to.equal(uncovered);
    expect(market.status).to.equal(MARKET_STATUS.reduceOnly);
    const row = await riskRowOnChain(PERP);
    expect(row.uncoveredShortfall, "written by the sweep itself").to.equal(
      uncovered,
    );
    expect(row.status).to.equal(MARKET_STATUS.reduceOnly);
    await rowMatchesMarket(PERP);
  });

  it("refuses new risk on the market and every collateral payout while the shortfall stands, and opens both again once insurance covers it", async () => {
    const [, large] = seats.gapped;
    const recorded = (await marketOf(PERP)).uncoveredShortfall;
    await refuses(
      placed(seats.funding, PERP, bid(GAP_MARK, 20n)),
      "MarketReduceOnly",
    );
    await refuses(withdrawing(seats.maker, 1n), "ShortfallOutstanding");
    await refuses(collecting(1n), "ShortfallOutstanding");
    await refuses(
      send(rollup, next.resumeMarket(admin.publicKey, PERP, [0]), admin),
      "ShortfallOutstanding",
    );

    await reconciledWhole();
    expect(
      (await marketOf(PERP)).uncoveredShortfall,
      "a full sweep finds the same debt the record holds",
    ).to.equal(recorded);
    await rowMatchesMarket(PERP);

    const half = recorded / 2n;
    await fundingInsurance(half);
    await send(rollup, next.coverShortfallRange(PERP, large.seat, 1), stranger);
    expect((await riskRowOnChain(PERP)).uncoveredShortfall).to.equal(
      recorded - half,
    );
    expect((await seatOf(large)).collateral).to.equal(half - recorded);
    expect((await reserves()).insurance).to.equal(0n);
    await rowMatchesMarket(PERP);

    await fundingInsurance(recorded - half);
    await send(rollup, next.coverShortfall(PERP, large.seat), stranger);
    expect((await riskRowOnChain(PERP)).uncoveredShortfall).to.equal(0n);
    expect((await seatOf(large)).collateral).to.equal(0n);
    expect(await reserves()).to.deep.equal({ insurance: 0n, fees: 0n });

    await send(rollup, next.resumeMarket(admin.publicKey, PERP, [0]), admin);
    expect((await riskRowOnChain(PERP)).status).to.equal(MARKET_STATUS.active);
    const destination = tokenAccount(seats.maker, mints.nUSD);
    const paid = await balanceOf(destination);
    await withdrawing(seats.maker, 1n);
    expect((await balanceOf(destination)) - paid).to.equal(1n);
    await custodyMatchesLedger();
  });

  it("applies funding by the current rule and writes the index to the row, and a long on UNFINISHED that orders on PERP settles at the row's index", async () => {
    const { maker, funding: long } = seats;
    await send(rollup, next.updateFunding(UNFINISHED), stranger);
    const started = await fundingThroughThePort(UNFINISHED);
    expect(
      [started.index, started.carry, started.tradedSize],
      "the only fill so far was at the mark, so nothing moved, and a new interval starts",
    ).to.deep.equal([0n, 0n, 0n]);
    expect((await riskRowOnChain(UNFINISHED)).fundingIndex).to.equal(0n);

    expect(
      (
        await placed(
          maker,
          UNFINISHED,
          order(SIDE.ask, ORDER_TYPE.postOnly, FUNDED_PRICE, FUNDED_LOTS),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    expect(
      (await placed(long, UNFINISHED, bid(FUNDED_PRICE, FUNDED_LOTS))).status,
    ).to.equal(RESULT_STATUS.filled);
    const before = await fundingThroughThePort(UNFINISHED);
    expect(
      before.tradedPremium,
      "50 lots at 1,594 above the mark, each capped at 1% of 151,500 = 1,515",
    ).to.equal(75_750n);
    expect(before.tradedSize).to.equal(FUNDED_LOTS);
    expect(
      before.openInterest,
      "maker's 50 left of 100 and the 50 bought",
    ).to.equal(100n);

    const after = await until(
      async () => {
        await send(rollup, next.updateFunding(UNFINISHED), stranger);
        const now = await fundingThroughThePort(UNFINISHED);
        return now.lastTime > before.lastTime && now;
      },
      "UNFINISHED's 20-second funding interval to pass",
      60_000,
      1_000,
    );
    /*
     * The depth is the larger of 50 * 5 * 28,800 = 7,200,000 by volume and
     * 100 * 4 * 100 * 20 = 800,000 by open interest. The raw step,
     * 75,750 * 20 * 5 * 65,536 / 7,200,000 = 68,949 sixty-five-thousandths of an atom,
     * is over the cap of 149,906 * 100 * 20 * 65,536 / (10,000 * 28,800) = 68,223, so
     * the index moves by 68,223 / 65,536: one atom, and a carry of 2,687.
     */
    const units = (state: { index: bigint; carry: bigint }) =>
      state.index * 65_536n + state.carry;
    expect(units(after) - units(before)).to.equal(68_223n);
    expect([after.index, after.carry]).to.deep.equal([1n, 2_687n]);
    expect((await riskRowOnChain(UNFINISHED)).fundingIndex).to.equal(1n);

    const held = positionOn(await seatOf(long), UNFINISHED);
    expect([held.base, held.quote, held.fundingCheckpoint]).to.deep.equal([
      FUNDED_LOTS,
      -FUNDED_LOTS * FUNDED_PRICE,
      0n,
    ]);
    expect(
      (
        await placed(
          long,
          PERP,
          order(SIDE.bid, ORDER_TYPE.postOnly, 99_000n, 20n),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    const touched = positionOn(await seatOf(long), UNFINISHED);
    expect(touched.fundingCheckpoint).to.equal(1n);
    expect(touched.quote, "50 lots pay 50 * (1 - 0) out of the quote").to.equal(
      -FUNDED_LOTS * FUNDED_PRICE - 50n,
    );
  });

  it("schedules funding on the next layout for the admin alone, and the scheduler applies it", async () => {
    const schedule = (by: typeof admin, marketId: number, taskId: bigint) =>
      send(
        rollup,
        next.scheduleFunding(by.publicKey, marketId, taskId, 500n, 30n),
        by,
      );
    await refuses(schedule(stranger, NEXT_MARKET, 41n), "NotAdmin");
    await refuses(schedule(admin, SPOT, 42n), "NotPerpMarket");
    const before = await fundingThroughThePort(NEXT_MARKET);
    await schedule(admin, NEXT_MARKET, 43n);
    const appliedAfter = (earlier: { lastTime: bigint }, what: string) =>
      until(
        async () => {
          const now = await fundingThroughThePort(NEXT_MARKET);
          return now.lastTime > earlier.lastTime && now;
        },
        what,
        20_000,
        100,
      );
    const first = await appliedAfter(
      before,
      "the scheduler to apply one interval",
    );
    const second = await appliedAfter(first, "the scheduler to apply a second");
    expect(second.lastTime - first.lastTime >= 2n).to.equal(true);
    expect((await riskRowOnChain(NEXT_MARKET)).fundingIndex).to.equal(
      (await fundingThroughThePort(NEXT_MARKET)).index,
    );
  });

  it("refuses the current layout's liquidations, shortfall covers, treasury and funding with the layout error", async () => {
    const { liquidator, longA } = seats;
    await refuses(
      attempted(liquidator, (use, id, expiresAt) =>
        instructions.liquidate(
          call(liquidator, use, PERP, id, expiresAt),
          longA.seat,
          ALL,
          ANY_PRICE,
        ),
      ),
      "LayoutAlreadyActive",
      "liquidate",
    );
    await refuses(
      attempted(liquidator, (use, id, expiresAt) =>
        instructions.liquidateRange(
          call(liquidator, use, PERP, id, expiresAt),
          {
            start: longA.seat,
            count: 1,
            size: ALL,
            worstPrice: ANY_PRICE,
            maxTakeovers: 1,
          },
        ),
      ),
      "LayoutAlreadyActive",
      "liquidate_range",
    );
    const ids = await perpMarketIds();
    const usd = custodyOf(mints.nUSD);
    const current = [
      [
        "cover_shortfall",
        instructions.coverShortfall(PERP, longA.seat),
        stranger,
      ],
      [
        "cover_shortfall_range",
        instructions.coverShortfallRange(PERP, longA.seat, 1),
        stranger,
      ],
      [
        "reconcile_shortfall",
        instructions.reconcileShortfall(ids, 1),
        stranger,
      ],
      ["update_funding", instructions.updateFunding(PERP), stranger],
      [
        "schedule_funding",
        instructions.scheduleFunding(admin.publicKey, PERP, 44n, 500n, 1n),
        admin,
      ],
      [
        "fund_insurance",
        instructions.fundInsurance(admin.publicKey, adminUsd, usd, 1n),
        admin,
      ],
      [
        "move_fees_to_insurance",
        instructions.moveFeesToInsurance(admin.publicKey, 1n),
        admin,
      ],
      [
        "collect_fees",
        instructions.collectFees(
          admin.publicKey,
          adminUsd,
          usd,
          COLLATERAL,
          1n,
          ids,
        ),
        admin,
      ],
    ] as const;
    for (const [name, instruction, by] of current) {
      await refuses(send(rollup, instruction, by), "LayoutAlreadyActive", name);
    }
  });
});
