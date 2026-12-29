/**
 * The trigger passes over a full side of the book
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, 12.4). Forty-one strangers
 * first rest a one-lot bid each at 95,000 on Y carrying a stop at 97,000, which waits for
 * its order to fill, and thirty-two makers then rest one-lot bids at 98,000 until the side
 * holds `ORDERS_PER_SIDE` and a bid more is cancelled for a full book. Sixteen holders,
 * each long 5 lots bought at 100,000, set a stop of the whole position at 97,000. The mark
 * falls to 96,000, crossing all sixteen and every stranger's trigger, and passes are sent
 * of `NEXT_LAYOUT_FIRES_PER_PASS` fires, as the crank sends them,
 * until no holder is long. Every landed pass fires a holder's stop, so the passes are the
 * stops; each fired order spends its whole fill budget, the 5 one-lot bids its
 * `FIRED_ORDER_STEPS` buy at two steps a fill, and the worst pass's compute is printed and
 * under what a transaction may have. No stop is lost or fired twice: every holder is flat,
 * every holder's record is released, the strangers' stay and hold no heap entry, the
 * public counters rose by one order a stop and one fill a lot, and every lot a holder sold
 * is a bid a maker no longer rests. The money is exact: each fill pays its maker 98,000
 * and the fee seat 49, and the seats' collateral plus their quote on Y is the same before
 * and after. Runs after the bots, through `make test-full-side-fires`.
 */
import { expect } from "chai";
import type { TransactionInstruction } from "@solana/web3.js";
import {
  FIRED_ORDER_STEPS,
  MAX_COMPUTE_UNITS,
  ORDERS_PER_SIDE,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  positionOn,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  NEXT_LAYOUT_FIRES_PER_PASS,
  riskPagesOf,
} from "../../ops/keeper-layout";
import { computeUnits, ledgerThroughThePort, rollup, send } from "../support";
import { limits, stranger, type Trader } from "../orderbook/world";
import { bid, offer, reportedUnits, reserves } from "./markets";
import {
  createdMarkets,
  exitsOpened,
  featuring,
  inBatches,
  onMarket,
  pricedAt,
} from "./pool-on";
import {
  heap,
  perpsOnChain,
  publicCounters,
  restingBid,
  resultsOnRollupOf,
  roomOnHomePage,
  stopLoss,
} from "./protection-support";
import { seatedWith } from "./seats";
import { gatesOnChain, next, resultOf } from "./tracer";

/** What a transaction may consume, less the room kept. */
export const COMPUTE_CEILING = MAX_COMPUTE_UNITS - 50_000;
const over: string[] = [];

/** One measurement, one line: `COMPUTE|label|units|ceiling`. */
export function computeLine(label: string, units: number): void {
  console.log(`      COMPUTE|${label}|${units}|${COMPUTE_CEILING}`);
  if (units > COMPUTE_CEILING) over.push(`${label}: ${units}`);
}

/** Fails naming every measurement so far that is over the ceiling. */
export function withinCeiling(): void {
  expect(over.splice(0), "measurements over the ceiling").to.deep.equal([]);
}

const Y = 46;
const PRICE = 100_000n;
const BID = 98_000n;
const TRIGGER = 97_000n;
const FALLEN = 96_000n;
const ONE = 1n;
const MAKER_SEATS = 32;
const HOLDERS = 16;
/** Enough waiting exits to spend every look a pass could once afford on a full side. */
const STRANGERS = 41;
/** Below the makers' bids, so no fired order ever reaches it. */
const STRANGER_BID = 95_000n;
const STRANGER_COLLATERAL = 40_000n;
/** A fill costs two steps: its own and one for the walk and arms of its maker's exits, whatever they carry. */
const STEPS_A_FILL = 2;
/** The fills of a fired order's steps: 5. */
const FIRED_ORDER_FILLS = Math.floor(FIRED_ORDER_STEPS / STEPS_A_FILL);
const HOLDER_LOTS = BigInt(FIRED_ORDER_FILLS);
const SOLD = BigInt(HOLDERS) * HOLDER_LOTS;
/** 5 bps of a one-lot fill at 98,000. */
const FEE_PER_FILL = 49n;
const LIMITS = limits({ minNotional: 1_000n });
const MAKER_COLLATERAL = 400_000n;
const HOLDER_COLLATERAL = 200_000n;
const DEALER_COLLATERAL = 2_000_000n;
const BATCH = 8;

const story = {} as {
  gates: number;
  pages: number[];
  makers: Trader[];
  rested: Map<Trader, bigint>;
  strangers: Trader[];
  holders: Trader[];
  dealer: Trader;
  holderCollateral: Map<Trader, bigint>;
  money: bigint;
};

const onY = (trader: Trader, sample: OrderInput) =>
  resultOf(trader, (...call) =>
    next.placeOrder(onMarket(trader, Y, story.pages, [], call), sample),
  );

const seated = async (count: number, collateral: bigint) => {
  const seats: Trader[] = [];
  await inBatches(
    Array.from({ length: count }, () => collateral),
    BATCH,
    async (amount) => {
      seats.push(await seatedWith(amount));
    },
  );
  return seats;
};

/** A one-lot bid of `stranger` below the makers, carrying a whole stop that waits for it to fill. */
async function restedWithAWaitingStop(waiting: Trader) {
  await roomOnHomePage(waiting);
  const { results } = await resultsOnRollupOf(
    waiting,
    (...call) =>
      next.placeOrder(
        onMarket(waiting, Y, story.pages, [], call),
        restingBid(STRANGER_BID, ONE),
        [stopLoss(TRIGGER)],
      ),
    2,
  );
  const [placed, attached] = results;
  expect(
    [placed.status, placed.filled, attached.status],
    `seat ${waiting.seat}'s bid and the stop it carries`,
  ).to.deep.equal([RESULT_STATUS.rested, 0n, RESULT_STATUS.done]);
}

/** The collateral plus the quote on Y of every seat the story moves money between. */
async function moneyHeld(): Promise<bigint> {
  const { seats } = await ledgerThroughThePort();
  let total = 0n;
  for (const trader of [...story.makers, ...story.holders, story.dealer]) {
    const seat = seats[trader.seat];
    total += seat.collateral + positionOn(seat, Y).quote;
  }
  const { insurance, fees } = await reserves();
  return total + insurance + fees;
}

const holdersLong = async () => {
  const { seats } = await ledgerThroughThePort();
  return story.holders.filter(
    (holder) => positionOn(seats[holder.seat], Y).base !== 0n,
  ).length;
};

describe("trigger passes over a side of the book that holds 1,024 orders", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    await createdMarkets([Y], LIMITS);
    story.pages = riskPagesOf(await perpsOnChain());
    await pricedAt(Y, PRICE, story.pages);
    await exitsOpened(story.gates);

    story.makers = await seated(MAKER_SEATS, MAKER_COLLATERAL);
    story.strangers = await seated(STRANGERS, STRANGER_COLLATERAL);
    story.holders = await seated(HOLDERS, HOLDER_COLLATERAL);
    story.dealer = await seatedWith(DEALER_COLLATERAL);
    await inBatches(story.strangers, BATCH, restedWithAWaitingStop);
    story.rested = new Map();
    await inBatches(story.makers, BATCH, async (maker) => {
      let lots = 0n;
      for (let at = 0; at < ORDERS_PER_SIDE / MAKER_SEATS; at += 1) {
        const { status } = await onY(maker, restingBid(BID, ONE));
        if (status === RESULT_STATUS.remainderCancelledBookFull) break;
        expect(status, `seat ${maker.seat}'s bid ${at}`).to.equal(
          RESULT_STATUS.rested,
        );
        lots += ONE;
      }
      story.rested.set(maker, lots);
    });
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("holds 1,024 bids on one side and cancels a bid more for a full book", async () => {
    const { seats } = await ledgerThroughThePort();
    expect(
      [...story.makers, ...story.strangers].reduce(
        (sum, trader) => sum + positionOn(seats[trader.seat], Y).openBidLots,
        0n,
      ),
    ).to.equal(BigInt(ORDERS_PER_SIDE));
    expect((await onY(story.dealer, restingBid(BID, ONE))).status).to.equal(
      RESULT_STATUS.remainderCancelledBookFull,
    );
  });

  it(`sets a stop of the whole position for each of sixteen holders long ${HOLDER_LOTS} lots`, async () => {
    expect(
      (await onY(story.dealer, offer(PRICE, SOLD))).status,
      "the dealer's offer",
    ).to.equal(RESULT_STATUS.rested);
    story.holderCollateral = new Map();
    for (const holder of story.holders) {
      expect((await onY(holder, bid(PRICE, HOLDER_LOTS))).filled).to.equal(
        HOLDER_LOTS,
      );
      const stop = await resultOf(holder, (...call) =>
        next.setTrigger(
          onMarket(holder, Y, story.pages, [], call),
          stopLoss(TRIGGER),
        ),
      );
      expect(stop.status, `seat ${holder.seat}'s stop`).to.equal(
        RESULT_STATUS.done,
      );
    }
    const { seats } = await ledgerThroughThePort();
    for (const holder of story.holders) {
      story.holderCollateral.set(holder, seats[holder.seat].collateral);
    }
    const { records, lengths } = await heap(Y);
    expect(records, "the strangers' records and the holders'").to.equal(
      STRANGERS + HOLDERS,
    );
    expect(
      lengths.reduce((sum, length) => sum + length, 0),
      "a waiting record holds no heap entry",
    ).to.equal(HOLDERS);
    story.money = await moneyHeld();
  });

  it("fires one holder's stop a pass, each order spending its fill budget, whatever the strangers' waiting stops, the worst within a transaction's compute", async () => {
    const { fees, insurance } = await reserves();
    const counted = await publicCounters(Y);
    await pricedAt(Y, FALLEN, story.pages);

    let landed = 0;
    let worst = { units: 0, signature: "" };
    while ((await holdersLong()) > 0) {
      expect(landed, "the passes stay within one a stop").to.be.below(HOLDERS);
      const before = (await publicCounters(Y)).orders;
      const signature = await send(
        rollup,
        [
          next.fireTriggers(
            Y,
            NEXT_LAYOUT_FIRES_PER_PASS,
            story.pages,
            POOL_PAGE_NUMBERS,
          ),
        ],
        stranger,
      );
      landed += 1;
      const units = await computeUnits(signature);
      if (units > worst.units) worst = { units, signature };
      expect(
        (await publicCounters(Y)).orders > before,
        `pass ${landed} fires a stop`,
      ).to.equal(true);
    }
    await reportedUnits(
      `fire_triggers_v4, the costliest of ${landed} passes over a side of ${ORDERS_PER_SIDE} one-lot bids, ${HOLDERS} crossed stops each filling ${HOLDER_LOTS} of them`,
      worst.signature,
    );
    console.log(
      `      ${HOLDERS} crossed stops fired in ${landed} passes, the worst ${worst.units} units`,
    );
    expect(worst.units).to.be.below(MAX_COMPUTE_UNITS);
    expect(landed, "one stop a pass").to.equal(HOLDERS);

    const after = await publicCounters(Y);
    expect(after.orders - counted.orders, "one order a stop").to.equal(
      BigInt(HOLDERS),
    );
    expect(after.fills - counted.fills, "one fill a lot sold").to.equal(SOLD);
    const left = await heap(Y);
    expect(left.records, "every holder's stop released").to.equal(STRANGERS);
    expect(left.lengths, "no stranger's stop was ever armed").to.deep.equal([
      0, 0, 0, 0, 0,
    ]);

    const { seats } = await ledgerThroughThePort();
    for (const holder of story.holders) {
      const seat = seats[holder.seat];
      const { base, quote } = positionOn(seat, Y);
      expect(
        { collateral: seat.collateral, base, quote },
        `holder ${holder.seat}`,
      ).to.deep.equal({
        collateral:
          (story.holderCollateral.get(holder) as bigint) -
          (PRICE - BID) * HOLDER_LOTS -
          FEE_PER_FILL * HOLDER_LOTS,
        base: 0n,
        quote: 0n,
      });
    }
    let bought = 0n;
    for (const maker of story.makers) {
      const seat = seats[maker.seat];
      const { base, quote, openBidLots } = positionOn(seat, Y);
      expect(
        {
          collateral: seat.collateral,
          resting: base + openBidLots,
          quote,
        },
        `maker ${maker.seat}`,
      ).to.deep.equal({
        collateral: MAKER_COLLATERAL,
        resting: story.rested.get(maker) as bigint,
        quote: -BID * base,
      });
      bought += base;
    }
    expect(bought, "every lot sold is a bid filled").to.equal(SOLD);
    expect(await reserves()).to.deep.equal({
      fees: fees + FEE_PER_FILL * SOLD,
      insurance,
    });
    expect(await moneyHeld()).to.equal(story.money);
    computeLine("fire.full_side.worst_pass", worst.units);
  });
});

/** Above the strangers' bids and below the makers'. */
const PARENT_BID = 96_000n;
const PARENT_ASK = 103_000n;
/** Above the strangers' bids, so on a full side it takes the place of one. */
const EVICTING_BID = 97_500n;

/** A place call of `trader` on Y, measured under `label`. */
async function measuredOnY(
  label: string,
  trader: Trader,
  sample: OrderInput,
  exits: ReturnType<typeof stopLoss>[] = [],
  written = 1,
) {
  const { results, signature } = await resultsOnRollupOf(
    trader,
    (...call) =>
      next.placeOrder(
        onMarket(trader, Y, story.pages, [], call),
        sample,
        exits,
      ),
    written,
  );
  computeLine(label, await computeUnits(signature));
  return results[0];
}

/** `count` one-lot orders of `trader` at `sample`'s price, each with one stop of `trigger` that waits for it. */
async function restedParents(
  trader: Trader,
  sample: OrderInput,
  trigger: bigint,
  count: number,
) {
  for (let at = 0; at < count; at += 1) {
    const { results } = await resultsOnRollupOf(
      trader,
      (...call) =>
        next.placeOrder(onMarket(trader, Y, story.pages, [], call), sample, [
          stopLoss(trigger),
        ]),
      2,
    );
    expect(
      results.map((result) => result.status),
      `seat ${trader.seat}'s parent ${at}`,
    ).to.deep.equal([RESULT_STATUS.rested, RESULT_STATUS.done]);
  }
}

describe("what a place call costs beside a side of the book that holds 1,024 orders", () => {
  before(async () => {
    await exitsOpened(story.gates);
    await pricedAt(Y, PRICE, story.pages);
    for (const maker of story.makers) {
      let status: number = RESULT_STATUS.rested;
      while (status === RESULT_STATUS.rested) {
        status = (await onY(maker, restingBid(BID, ONE))).status;
      }
    }
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("an order that takes a worse order's place", async () => {
    const result = await measuredOnY(
      "remove.evicted.full_side",
      story.dealer,
      restingBid(EVICTING_BID, ONE),
    );
    expect(result.status).to.equal(RESULT_STATUS.rested);
  });

  it("an order with exits of a seat with eight parents resting, on the full side and on the side with next to nothing", async () => {
    const [onFull, onEmpty] = await seated(2, HOLDER_COLLATERAL);
    await roomOnHomePage(onFull, 12);
    await roomOnHomePage(onEmpty, 12);
    await restedParents(onFull, restingBid(PARENT_BID, ONE), 90_000n, 8);
    await restedParents(onEmpty, offer(PARENT_ASK, ONE), 110_000n, 8);
    await measuredOnY(
      "search.8_parents.full_side",
      onFull,
      restingBid(PARENT_BID, ONE),
      [stopLoss(90_000n)],
    );
    await measuredOnY(
      "search.8_parents.empty_side",
      onEmpty,
      offer(PARENT_ASK, ONE),
      [stopLoss(110_000n)],
    );
  });

  it("an order with four exits of a holder with four stale records and four parents resting on the full side", async () => {
    const [holder] = await seated(1, HOLDER_COLLATERAL);
    await roomOnHomePage(holder, 12);
    await restedParents(holder, restingBid(PARENT_BID, ONE), 90_000n, 4);
    expect((await onY(story.dealer, offer(PRICE, ONE))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect((await onY(holder, bid(PRICE, ONE))).filled).to.equal(ONE);
    for (let at = 0n; at < 4n; at += 1n) {
      const stop = await resultOf(holder, (...call) =>
        next.setTrigger(
          onMarket(holder, Y, story.pages, [], call),
          stopLoss(90_000n - 10n * at),
        ),
      );
      expect(stop.status).to.equal(RESULT_STATUS.done);
    }
    const sold = await resultOf(holder, (...call) =>
      next.placeOrder(onMarket(holder, Y, story.pages, [], call), {
        ...offer(BID, ONE),
        reduceOnly: true,
        orderType: ORDER_TYPE.immediateOrCancel,
      }),
    );
    expect(sold.filled).to.equal(ONE);
    await measuredOnY(
      "attach.stale_4.parents_4.full_side",
      holder,
      restingBid(PARENT_BID, ONE),
      [0n, 1n, 2n, 3n].map((at) => stopLoss(90_000n - 10n * at)),
      5,
    );
  });

  it("measured nothing over the ceiling", () => {
    withinCeiling();
  });
});
