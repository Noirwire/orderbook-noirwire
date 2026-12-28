/**
 * The trigger passes over a full side of the book
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, 12.4). Thirty-two makers
 * rest 32 one-lot bids each at 98,000 on Y, `ORDERS_PER_SIDE` in all, and a bid more is
 * cancelled for a full book. Sixteen holders, each long 6 lots bought at 100,000, set a
 * stop of the whole position at 97,000. The mark falls to 96,000, crossing all sixteen,
 * and passes are sent as the crank sends them on its own (`passHalving` from
 * `MAX_FIRES_PER_PASS`) until no holder is long. Every landed pass fires at least one
 * stop, so the passes are at most the stops; each fired order spends its whole fill
 * budget, the 6 one-lot bids its `FIRED_ORDER_STEPS` buy at a step and a half a fill,
 * and the worst pass's compute is printed and
 * under what a transaction may have. No stop is lost or fired twice: every holder is
 * flat, every record is released, the public counters rose by one order a stop and one
 * fill a lot, and every lot a holder sold is a bid a maker no longer rests. The money is
 * exact: each fill pays its maker 98,000 and the fee seat 49, and the seats' collateral
 * plus their quote on Y is the same before and after. Runs after the bots, through
 * `make test-full-side-fires`.
 */
import { expect } from "chai";
import type { TransactionInstruction } from "@solana/web3.js";
import {
  FIRED_ORDER_STEPS,
  MAX_COMPUTE_UNITS,
  MAX_FIRES_PER_PASS,
  ORDERS_PER_SIDE,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  positionOn,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import { passHalving } from "../../ops/upkeep";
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
  stopLoss,
} from "./protection-support";
import { seatedWith } from "./seats";
import { gatesOnChain, next, resultOf } from "./tracer";

const Y = 46;
const PRICE = 100_000n;
const BID = 98_000n;
const TRIGGER = 97_000n;
const FALLEN = 96_000n;
const ONE = 1n;
const MAKER_SEATS = 32;
const ORDERS_EACH = ORDERS_PER_SIDE / MAKER_SEATS;
const HOLDERS = 16;
/** A fill costs its step and half a step for the walk of its maker's exits, whatever they carry. */
const STEPS_A_FILL = 1.5;
/** The fills of a fired order's steps: 6. */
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
    story.holders = await seated(HOLDERS, HOLDER_COLLATERAL);
    story.dealer = await seatedWith(DEALER_COLLATERAL);
    await inBatches(story.makers, BATCH, async (maker) => {
      for (let at = 0; at < ORDERS_EACH; at += 1) {
        expect(
          (await onY(maker, restingBid(BID, ONE))).status,
          `seat ${maker.seat}'s bid ${at}`,
        ).to.equal(RESULT_STATUS.rested);
      }
    });
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("holds 1,024 bids on one side and cancels a bid more for a full book", async () => {
    const { seats } = await ledgerThroughThePort();
    expect(
      story.makers.reduce(
        (sum, maker) => sum + positionOn(seats[maker.seat], Y).openBidLots,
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
    expect((await heap(Y)).records).to.equal(HOLDERS);
    story.money = await moneyHeld();
  });

  it("fires every crossed stop once, each order spending its fill budget, in passes no more than the stops, the worst within a transaction's compute", async () => {
    const { fees, insurance } = await reserves();
    const counted = await publicCounters(Y);
    await pricedAt(Y, FALLEN, story.pages);

    let landed = 0;
    let sent = 0;
    let worst = { units: 0, signature: "" };
    while ((await holdersLong()) > 0) {
      expect(landed, "the passes stay within one a stop").to.be.below(HOLDERS);
      const before = (await publicCounters(Y)).orders;
      let signature = "";
      await passHalving<TransactionInstruction>(
        async (instructions) => {
          sent += 1;
          signature = await send(rollup, instructions, stranger);
        },
        (max) => [next.fireTriggers(Y, max, story.pages, POOL_PAGE_NUMBERS)],
        MAX_FIRES_PER_PASS,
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
      `      ${HOLDERS} crossed stops fired in ${landed} passes, ${sent} sent with the halving, the worst ${worst.units} units`,
    );
    expect(worst.units).to.be.below(MAX_COMPUTE_UNITS);
    expect(landed).to.be.at.least(Math.ceil(HOLDERS / MAX_FIRES_PER_PASS));

    const after = await publicCounters(Y);
    expect(after.orders - counted.orders, "one order a stop").to.equal(
      BigInt(HOLDERS),
    );
    expect(after.fills - counted.fills, "one fill a lot sold").to.equal(SOLD);
    expect((await heap(Y)).records, "every stop released").to.equal(0);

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
        resting: BigInt(ORDERS_EACH),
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
  });
});
