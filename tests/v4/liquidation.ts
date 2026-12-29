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
import {
  LIQUIDATION_COLLATERAL,
  UNFINISHED_LIMITS,
  seats,
} from "./liquidation-seats";
import {
  NEXT_MARKET,
  cancelled,
  exchangeOnChain,
  TRADING,
  gatesOnChain,
  exchangePausing,
  keyedCall,
  marketOf,
  movedTo,
  next,
  nextAddresses,
  placed,
  placing,
  rested,
  restricting,
  resuming,
  riskRowOnChain,
  seatOf,
  walkedTo,
  withdrawing,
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

/** Where the admin resets `UNFINISHED` with a publish time past its max price age, which puts `crossed` under maintenance. */
const STALE_CROSS_MARK = 151_000n;
/** Where `PERP` is held while `UNFINISHED`'s row is stale: 121,262 less 1,362, within one publish. */
const HELD_MARK = 119_900n;
/** Where `maker` bids for 40 lots, which `paused` sells into reduce-only while the exchange is paused. */
const REDUCED_AT = 119_800n;
const REDUCED_LOTS = 40n;
/** Where `maker` bids for 20 lots that `paused` sells into in halves: 800 under the mark of 119,800, inside the 400 bps crossing band of 4,792. */
const BELOW_MARK = 119_000n;
const BELOW_LOTS = 10n;
/** 5 bps of 10 * 119,000 = 1,190,000, of which a fifth, 119, is insurance's. */
const BELOW_FEE = 595n;
const BELOW_FEE_TO_INSURANCE = 119n;
/** 4,800 under the mark: past the crossing band, where the lowest ask on the tick is 115,100. */
const PAST_BAND = 115_000n;
/**
 * Where the liquidator, long `PERP` from its takeovers, bids for 10 lots: one tick above
 * `maker`'s 119,000, so a sale meets it first, and 700 under the mark of 119,800, inside
 * the band. A fill would take the liquidator's long further from flat.
 */
const GROWING_BID = 119_100n;

/** The admin's nUSD token account, from the gap on. */
let adminUsd: PublicKey;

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
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(seats.liquidator, use, PERP, clientOrderId, expiresAt),
        riskPages,
      },
      target.seat,
      ALL,
      ANY_PRICE,
    );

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

/**
 * `tookOver` for a takeover of the target's whole long on `PERP`: the position closes, so
 * its quote is paid out to the target's collateral, and every other leg of the target
 * stays as it was.
 */
async function tookOverWhole(
  target: Trader,
  takeover: Takeover,
): Promise<void> {
  const { lots, price, toInsurance } = takeover;
  const held = await seatOf(target);
  const was = positionOn(held, PERP);
  expect(was.base, "the takeover is of the whole position").to.equal(lots);
  const liquidatorHeld = await seatOf(seats.liquidator);
  const reserved = await reserves();
  const { result } = await liquidation(target);
  expect(
    [
      result.kind,
      result.status,
      result.filled,
      result.filledNotional,
      result.orderSeq,
      result.fee,
      result.rested,
    ],
    "every lot at the price, the penalty's share for insurance, no debt, nothing uncovered",
  ).to.deep.equal([
    RESULT_KIND.liquidate,
    LIQUIDATION_STATUS.liquidated,
    lots,
    lots * price,
    toInsurance,
    0n,
    0n,
  ]);

  const left = await seatOf(target);
  const is = positionOn(left, PERP);
  expect([is.base, is.quote], "the position is closed").to.deep.equal([0n, 0n]);
  expect(left.collateral, "its quote is paid out").to.equal(
    held.collateral + was.quote + lots * price,
  );
  const others = (seat: Awaited<ReturnType<typeof seatOf>>) =>
    seat.positions
      .filter(({ marketId }) => marketId !== PERP)
      .map(({ marketId, base, quote }) => [marketId, base, quote]);
  expect(others(left), "every other leg as it was").to.deep.equal(others(held));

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
}

const collecting = (amount: bigint, riskPages = [0]) =>
  send(
    rollup,
    next.collectFees(
      admin.publicKey,
      adminUsd,
      custodyOf(mints.nUSD),
      COLLATERAL,
      amount,
      riskPages,
    ),
    admin,
  );

/** A reduce-only immediate-or-cancel order on `PERP` at 119,800. */
const reducing = (side: number, lots: bigint): OrderInput => ({
  ...order(side, ORDER_TYPE.immediateOrCancel, REDUCED_AT, lots),
  reduceOnly: true,
});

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

/** An order whose result the story only checks the status of. */
const placedAs = async (
  status: number,
  trader: Trader,
  marketId: number,
  sample: OrderInput,
  message?: string,
) =>
  expect((await placed(trader, marketId, sample)).status, message).to.equal(
    status,
  );

/** The compute units the signed call used, reported against the seat table's size. */
async function reportedUnits(name: string, signature: string) {
  reportUnits(
    name,
    (await ledgerThroughThePort()).openSeats,
    await computeUnits(signature),
  );
}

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
    await placedAs(
      RESULT_STATUS.rested,
      maker,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, ENTRY, 360n),
      "300 lots for the three longs and 60 for the gapped ones",
    );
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
        await reportedUnits("place_order_v4", signature);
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
    await placedAs(
      RESULT_STATUS.rested,
      maker,
      UNFINISHED,
      order(SIDE.bid, ORDER_TYPE.postOnly, CROSS_ENTRY, CROSS_LOTS),
    );
    await placedAs(
      RESULT_STATUS.filled,
      crossed,
      UNFINISHED,
      order(SIDE.ask, ORDER_TYPE.immediateOrCancel, CROSS_ENTRY, CROSS_LOTS),
    );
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
    await reportedUnits("liquidate_v4", signature);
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

  it("holds a seat with a position on a market whose row is older than its max price age: no withdrawal and no order that is not reduce-only until the row is fresh, while seats that hold nothing there go on; the stale leg never shields the seat, which is liquidated on PERP at once with that leg counted at the edge of its group's gap", async () => {
    const { crossed, longA, funding } = seats;
    const old = BigInt(await rollupNow()) - UNFINISHED_LIMITS.maxPriceAge - 1n;
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, UNFINISHED, STALE_CROSS_MARK, old),
        next.resumeMarket(admin.publicKey, UNFINISHED, [0]),
      ],
      admin,
    );
    const row = await riskRowOnChain(UNFINISHED);
    expect([row.mark, row.publishTime, row.status]).to.deep.equal([
      STALE_CROSS_MARK,
      old,
      MARKET_STATUS.active,
    ]);

    /*
     * `crossed` holds 60 lots of PERP (quote -14,400,000 + 40 * 120,049 = -9,598,040)
     * and is short 100 of UNFINISHED (quote 15,000,000) on 3,500,000. UNFINISHED's mark
     * may not act, so the liquidation counts that leg at the edge of its group's planned
     * gap, here none set and so `MIN_GAP_BPS` (500): 151,000 + 7,550 = 158,550 against
     * the short, its loss in full, 15,000,000 - 15,855,000 = -855,000. At 121,262 the
     * counted equity is 3,500,000 - 9,598,040 + 7,275,720 - 855,000 = 322,680, against a
     * maintenance at the stored marks of 5% of (7,275,720 + 15,100,000) = 1,118,786. Back
     * to maintenance plus the buffer on PERP would take
     * ceil((1,118,786 * 10,000 + 60 * 121,262 * 100 - 322,680 * 10,000) / 60,627,200)
     *   = ceil(8,688,632,000 / 60,627,200) = 144 lots,
     * more than the 60 it holds, so the whole position goes at 120,049, and
     * floor(60 * 1,213 / 2) = 36,390 to the insurance seat. The stale leg is untouched.
     */
    await tookOverWhole(crossed, {
      lots: 60n,
      price: 120_049n,
      toInsurance: 36_390n,
    });
    await refuses(withdrawing(crossed, 1n), "StalePrice", "its withdrawal");
    await refuses(
      placed(
        crossed,
        PERP,
        order(SIDE.bid, ORDER_TYPE.postOnly, 110_000n, 10n),
      ),
      "StalePrice",
      "its order",
    );

    const destination = tokenAccount(funding, mints.nUSD);
    const paid = await balanceOf(destination);
    await withdrawing(funding, 1n);
    expect((await balanceOf(destination)) - paid).to.equal(1n);
    await cancelled(
      funding,
      await rested(
        funding,
        PERP,
        order(SIDE.bid, ORDER_TYPE.postOnly, 110_000n, 10n),
      ),
    );

    await movedTo(PERP, HELD_MARK);
    /*
     * `longA` holds 79 lots of PERP alone (quote -11,878,971) on 2,880,015: at 119,900
     * its equity is 2,880,015 - 11,878,971 + 9,472,100 = 473,144, under 5% of 9,472,100
     * = 473,605. Back to maintenance plus the buffer takes
     * ceil((79 * 119,900 * 600 - 473,144 * 10,000) / (119,900 * 600 - 1,199 * 10,000))
     *   = ceil(951,820,000 / 59,950,000) = 16 lots,
     * at 119,900 less ceil(1% of 119,900) = 1,199: 118,701, and floor(16 * 1,199 / 2) =
     * 9,592 to the insurance seat.
     */
    await tookOver(longA, { lots: 16n, price: 118_701n, toInsurance: 9_592n });

    await movedTo(UNFINISHED, STALE_CROSS_MARK);
    expect((await riskRowOnChain(UNFINISHED)).publishTime > old).to.equal(true);
    /*
     * Fresh, the row values the short in full at 151,000. `crossed` holds no PERP now,
     * only 3,500,000 - 9,598,040 + 60 * 120,049 = 1,104,900 and the short: its equity is
     * 1,104,900 + 15,000,000 - 15,100,000 = 1,004,900 against 5% of 15,100,000 = 755,000,
     * so there is nothing left to liquidate.
     */
    await leftAlone(crossed);
    expect(
      positionOn(await seatOf(crossed), UNFINISHED).base,
      "the short on UNFINISHED stays",
    ).to.equal(-CROSS_LOTS);
    await movedTo(UNFINISHED, CROSS_LOSS_MARK);
    expect((await riskRowOnChain(UNFINISHED)).mark).to.equal(CROSS_LOSS_MARK);
  });

  it("does the same, and covers and sweeps shortfalls, while the exchange is paused and the core switch is closed, which stop orders and funding", async () => {
    const { paused } = seats;
    await placedAs(
      RESULT_STATUS.rested,
      seats.maker,
      PERP,
      order(SIDE.bid, ORDER_TYPE.postOnly, REDUCED_AT, REDUCED_LOTS),
      "the bid `paused` sells into reduce-only below",
    );
    await send(
      rollup,
      [
        next.setFeatures(admin.publicKey, 0),
        instructions.setPaused(admin.publicKey, true),
      ],
      admin,
    );
    expect((await exchangeOnChain()).paused).to.equal(true);
    expect(await gatesOnChain()).to.equal(0);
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
    await refuses(
      reconciledWhole(),
      "NoShortfallRecorded",
      "a sweep is refused only because no market records a shortfall",
    );
    expect(
      (await ledgerThroughThePort()).seats,
      "a cover runs too, and with nothing owed changes nothing",
    ).to.deep.equal(held);
    expect(await riskRowOnChain(PERP)).to.deep.equal(row);
    expect(positionOn(await seatOf(paused), PERP).quote).to.equal(
      -14_400_000n + 21n * 119_987n,
    );

    await movedTo(PERP, REDUCED_AT);
    /*
     * At 119,800 `paused` is liquidatable again: 79 lots, quote -11,880,273, equity
     * 2,886,000 - 11,880,273 + 79 * 119,800 = 469,927 under 5% of 9,464,200 = 473,210.
     * Its own order that only reduces lands first; one that does not is refused. The
     * refused ones are 10 lots, 1,198,000 of notional, above the 1,000,000 minimum.
     */
    await refuses(
      placed(paused, PERP, bid(REDUCED_AT, 10n)),
      "FeatureGateClosed",
      "an order that is not reduce-only",
    );
    await refuses(
      placed(paused, PERP, reducing(SIDE.bid, 10n)),
      "ReduceOnlyWouldIncrease",
      "a reduce-only bid on a long",
    );
    const beforeReducing = await seatOf(paused);
    const makerShort = positionOn(await seatOf(seats.maker), PERP).base;
    const reserved = await reserves();
    const reduced = await placed(
      paused,
      PERP,
      reducing(SIDE.ask, REDUCED_LOTS),
    );
    expect(reduced.status).to.equal(RESULT_STATUS.filled);
    expect(reduced.filled).to.equal(REDUCED_LOTS);
    expect(reduced.filledNotional).to.equal(REDUCED_LOTS * REDUCED_AT);
    /* 5 bps of 40 * 119,800 = 4,792,000 is 2,396, of which floor(2,396 / 5) = 479 is insurance's. */
    expect(reduced.fee).to.equal(2_396n);
    const after = await seatOf(paused);
    expect(after.collateral).to.equal(beforeReducing.collateral - 2_396n);
    expect(positionOn(after, PERP).base).to.equal(79n - REDUCED_LOTS);
    expect(positionOn(after, PERP).quote).to.equal(
      positionOn(beforeReducing, PERP).quote + REDUCED_LOTS * REDUCED_AT,
    );
    expect(await reserves()).to.deep.equal({
      insurance: reserved.insurance + 479n,
      fees: reserved.fees + 2_396n - 479n,
    });
    expect(
      [
        makerShort <= -REDUCED_LOTS,
        positionOn(await seatOf(seats.maker), PERP).base,
      ],
      "the maker is short and buys 40 lots of it back, nearer flat, as a stop allows",
    ).to.deep.equal([true, makerShort + REDUCED_LOTS]);
    /*
     * 2,883,604 - 7,088,273 + 39 * 119,800 = 467,531 of equity against 5% of 4,672,200
     * = 233,610: nothing is left to liquidate.
     */
    await leftAlone(paused);
    await rowMatchesMarket(PERP);

    await send(
      rollup,
      [
        await exchangePausing(false),
        next.setFeatures(admin.publicKey, CORE4),
        next.setFeatures(admin.publicKey, TRADING),
      ],
      admin,
    );
  });

  it("stops new risk under the pause alone and under the closed switch alone, never a reduce, a liquidation or a cover, and a reduce-only sell below the mark fills at its own price, there and on a reduce-only market, past a bid that would grow its maker", async () => {
    const { paused, maker, funding } = seats;
    expect((await riskRowOnChain(PERP)).mark).to.equal(REDUCED_AT);
    await placedAs(
      RESULT_STATUS.rested,
      maker,
      PERP,
      order(SIDE.bid, ORDER_TYPE.postOnly, BELOW_MARK, 3n * BELOW_LOTS),
      "the bid `paused` sells into below the mark",
    );
    const equityAtTheMark = async () => {
      const seat = await seatOf(paused);
      const { base, quote } = positionOn(seat, PERP);
      return seat.collateral + base * REDUCED_AT + quote;
    };
    const sellingBelowTheMark = async (expected: bigint, when: string) => {
      const before = await equityAtTheMark();
      const reserved = await reserves();
      const makerShort = positionOn(await seatOf(maker), PERP).base;
      const sold = await placed(paused, PERP, {
        ...order(
          SIDE.ask,
          ORDER_TYPE.immediateOrCancel,
          BELOW_MARK,
          BELOW_LOTS,
        ),
        reduceOnly: true,
      });
      expect(
        [sold.status, sold.filled, sold.filledNotional, sold.fee],
        `${when}: 10 lots at the bid's 119,000, not at the mark`,
      ).to.deep.equal([
        RESULT_STATUS.filled,
        BELOW_LOTS,
        BELOW_LOTS * BELOW_MARK,
        BELOW_FEE,
      ]);
      const after = await equityAtTheMark();
      expect(
        after,
        `${when}: the equity falls by 800 on each of 10 lots and by the fee`,
      ).to.equal(before - BELOW_LOTS * (REDUCED_AT - BELOW_MARK) - BELOW_FEE);
      expect(after).to.equal(expected);
      expect(await reserves()).to.deep.equal({
        insurance: reserved.insurance + BELOW_FEE_TO_INSURANCE,
        fees: reserved.fees + BELOW_FEE - BELOW_FEE_TO_INSURANCE,
      });
      expect(
        [makerShort <= -BELOW_LOTS, positionOn(await seatOf(maker), PERP).base],
        `${when}: the maker is short and buys 10 lots of it back, nearer flat`,
      ).to.deep.equal([true, makerShort + BELOW_LOTS]);
    };
    /*
     * The liquidator's bid, which a fill would grow, is skipped under a stop: the sale
     * meets it first, passes it and sells into the maker's bid behind it. The
     * liquidator's seat does not change, its 10 lots stay open, and its cancel shows the
     * bid still on the book whole.
     */
    const sellingPastTheGrowingBid = async (
      expected: bigint,
      when: string,
      bidSeq: bigint,
    ) => {
      const before = await seatOf(seats.liquidator);
      await sellingBelowTheMark(expected, when);
      expect(
        await seatOf(seats.liquidator),
        `${when}: the skipped bid's maker is untouched`,
      ).to.deep.equal(before);
      await cancelled(seats.liquidator, bidSeq);
      expect(
        positionOn(await seatOf(seats.liquidator), PERP).openBidLots,
        `${when}: the cancel frees the skipped bid's whole 10 lots`,
      ).to.equal(positionOn(before, PERP).openBidLots - BELOW_LOTS);
    };
    const growingBid = () =>
      rested(
        seats.liquidator,
        PERP,
        order(SIDE.bid, ORDER_TYPE.postOnly, GROWING_BID, BELOW_LOTS),
      );
    const coverChangesNothing = async () => {
      const held = (await ledgerThroughThePort()).seats;
      await send(rollup, next.coverShortfall(PERP, paused.seat), stranger);
      expect((await ledgerThroughThePort()).seats).to.deep.equal(held);
    };
    /*
     * The rules: an order that is not reduce-only is refused with ExchangePaused while
     * the exchange is paused and with FeatureGateClosed while the core switch is closed;
     * funding stops while the exchange is paused and reads no switch; a reduce-only
     * order, a liquidation and a cover stop for neither. A reduce-only order fills at
     * the price it meets, which may be worse than the mark by up to the crossing band and
     * no further: at 119,800 the band's 4,792 puts the lowest ask at 115,008.
     *
     * `paused` holds 39 lots (quote -7,088,273) on 2,883,604: at 119,800 its equity is
     * 2,883,604 - 7,088,273 + 4,672,200 = 467,531. Each sale of 10 lots at 119,000 takes
     * 10 * 800 + 595 = 8,595 off it: 458,936, then 450,341, then 441,746, each well
     * above the maintenance of 5% of 29, 19 or 9 lots at 119,800 (173,710, 113,810 and
     * 53,910). A reduce-only market stops new risk as a stop does: its reduce-only sale
     * passes the growing bid too.
     */
    const pausedBid = await growingBid();
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    expect((await exchangeOnChain()).paused).to.equal(true);
    expect(await gatesOnChain()).to.equal(TRADING);
    await refuses(
      placed(funding, PERP, bid(REDUCED_AT, 10n)),
      "ExchangePaused",
      "an order that is not reduce-only, while paused with the switch open",
    );
    await refuses(
      send(rollup, next.updateFunding(UNFINISHED), stranger),
      "ExchangePaused",
      "funding while paused with the switch open",
    );
    await refuses(
      placed(paused, PERP, {
        ...order(SIDE.ask, ORDER_TYPE.immediateOrCancel, PAST_BAND, BELOW_LOTS),
        reduceOnly: true,
      }),
      "PriceOutsideBand",
      "a reduce-only ask past the crossing band",
    );
    await sellingPastTheGrowingBid(458_936n, "while paused", pausedBid);
    await leftAlone(paused);
    await coverChangesNothing();

    await send(rollup, await exchangePausing(false), admin);
    const closedBid = await growingBid();
    await send(rollup, next.setFeatures(admin.publicKey, 0), admin);
    expect((await exchangeOnChain()).paused).to.equal(false);
    expect(await gatesOnChain()).to.equal(0);
    await refuses(
      placed(funding, PERP, bid(REDUCED_AT, 10n)),
      "FeatureGateClosed",
      "an order that is not reduce-only, with the switch closed and the exchange running",
    );
    const { index } = await fundingThroughThePort(UNFINISHED);
    await send(rollup, next.updateFunding(UNFINISHED), stranger);
    expect(
      (await fundingThroughThePort(UNFINISHED)).index,
      "funding runs with the switch closed, and with no fill off the mark it moves nothing",
    ).to.equal(index);
    await sellingPastTheGrowingBid(
      450_341n,
      "with the switch closed",
      closedBid,
    );
    await leftAlone(paused);
    await coverChangesNothing();
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
    expect(await gatesOnChain()).to.equal(TRADING);

    const restrictedBid = await growingBid();
    await restricting(PERP, MARKET_STATUS.reduceOnly);
    expect((await riskRowOnChain(PERP)).status).to.equal(
      MARKET_STATUS.reduceOnly,
    );
    await refuses(
      placed(funding, PERP, bid(REDUCED_AT, 10n)),
      "MarketReduceOnly",
      "an order that is not reduce-only, on a reduce-only market of a running exchange",
    );
    await sellingPastTheGrowingBid(
      441_746n,
      "on a reduce-only market",
      restrictedBid,
    );
    await leftAlone(paused);
    await resuming(PERP);
    expect((await riskRowOnChain(PERP)).status).to.equal(MARKET_STATUS.active);
  });

  it("pays a gap's bad debt from the insurance seat first, then from the fee seat, and records what is left on the market and in its row in the same transaction", async () => {
    const [small, large] = seats.gapped;
    adminUsd = await funded(admin, mints.nUSD, ADMIN_FUNDS);
    const start = await reserves();
    expect(start.fees > MOVED_FEES + FEES_LEFT).to.equal(true);
    const usd = custodyOf(mints.nUSD);
    const byStranger = [
      [
        "fund_insurance_v4",
        next.fundInsurance(stranger.publicKey, adminUsd, usd, 1n),
      ],
      [
        "move_fees_to_insurance_v4",
        next.moveFeesToInsurance(stranger.publicKey, 1n),
      ],
      [
        "collect_fees_v4",
        next.collectFees(
          stranger.publicKey,
          adminUsd,
          usd,
          COLLATERAL,
          1n,
          [0],
        ),
      ],
    ] as const;
    for (const [name, instruction] of byStranger) {
      await refuses(send(rollup, instruction, stranger), "NotAdmin", name);
    }
    await refuses(collecting(1n, []), "RiskPageMismatch", "no risk page");
    expect(await reserves()).to.deep.equal(start);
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
     * pays the 50,000. It is liquidated while the exchange is paused and the core
     * switch open, and the large one below while the switch is closed and the exchange
     * not paused: each alone stops no liquidation.
     */
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    expect((await exchangeOnChain()).paused).to.equal(true);
    expect(await gatesOnChain()).to.equal(TRADING);
    const { result: smallResult } = await liquidation(small);
    await send(
      rollup,
      [await exchangePausing(false), next.setFeatures(admin.publicKey, 0)],
      admin,
    );
    expect((await exchangeOnChain()).paused).to.equal(false);
    expect(await gatesOnChain()).to.equal(0);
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
      (use, id, expiresAt) =>
        next.liquidateRange(
          {
            ...keyedCall(seats.liquidator, use, PERP, id, expiresAt),
            riskPages: [0],
          },
          {
            start: large.seat,
            count: 1,
            size: ALL,
            worstPrice: ANY_PRICE,
            maxTakeovers: 1,
          },
        ),
    );
    await reportedUnits("liquidate_range_v4", signature);
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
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
    await refuses(resuming(PERP), "ShortfallOutstanding");

    await send(
      rollup,
      [
        next.setFeatures(admin.publicKey, 0),
        instructions.setPaused(admin.publicKey, true),
      ],
      admin,
    );
    expect((await seatOf(large)).collateral).to.equal(-recorded);
    await reconciledWhole();
    expect(
      (await marketOf(PERP)).uncoveredShortfall,
      "a full sweep while paused and closed finds the same debt the record holds",
    ).to.equal(recorded);
    await rowMatchesMarket(PERP);

    const half = recorded / 2n;
    await fundingInsurance(half);
    await send(rollup, next.coverShortfallRange(PERP, large.seat, 1), stranger);
    expect(
      (await riskRowOnChain(PERP)).uncoveredShortfall,
      "a cover while paused and closed pays the seat that owes",
    ).to.equal(recorded - half);
    expect((await seatOf(large)).collateral).to.equal(half - recorded);
    expect((await reserves()).insurance).to.equal(0n);
    await rowMatchesMarket(PERP);
    await send(
      rollup,
      [
        await exchangePausing(false),
        next.setFeatures(admin.publicKey, CORE4),
        next.setFeatures(admin.publicKey, TRADING),
      ],
      admin,
    );

    await fundingInsurance(recorded - half);
    await send(rollup, next.coverShortfall(PERP, large.seat), stranger);
    expect((await riskRowOnChain(PERP)).uncoveredShortfall).to.equal(0n);
    expect((await seatOf(large)).collateral).to.equal(0n);
    expect(await reserves()).to.deep.equal({ insurance: 0n, fees: 0n });

    await resuming(PERP);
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

    await placedAs(
      RESULT_STATUS.rested,
      maker,
      UNFINISHED,
      order(SIDE.ask, ORDER_TYPE.postOnly, FUNDED_PRICE, FUNDED_LOTS),
    );
    await placedAs(
      RESULT_STATUS.filled,
      long,
      UNFINISHED,
      bid(FUNDED_PRICE, FUNDED_LOTS),
    );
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
    await placedAs(
      RESULT_STATUS.rested,
      long,
      PERP,
      order(SIDE.bid, ORDER_TYPE.postOnly, 99_000n, 20n),
    );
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
