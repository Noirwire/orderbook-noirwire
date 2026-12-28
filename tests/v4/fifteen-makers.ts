/**
 * The costliest order a taker sends: eight exits on a market with an extension and a
 * house seat, its position taken into the pool in the order's own call, against fifteen
 * one-lot offers of fifteen makers, the house seat's shared quote first among them
 * (docs/next-layout/07-orders-seats-and-trader-calls.md, 3.6). The call gives up a step
 * for the extension and two that every order gives up, so it has
 * `NEXT_LAYOUT_MAX_STEPS` less three, twelve, and every fill costs a step and a half: of
 * the fifteen it fills eight and stops at the step limit; it lands in one transaction
 * under the compute a transaction may have, its units printed, and every exit is stored
 * and listed for its owner. A plain order of the taker then fills the last seven, which
 * fit its own eight, so every maker is credited one lot at the offer's price and pays
 * nothing, the taker pays 5 bps of each fill to the fee seat, and the seats' collateral
 * plus their quote on the market is the same before and after. Runs after the bots,
 * through `make test-fifteen-makers`.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  EXIT_KIND,
  EXIT_LIMIT,
  MAX_COMPUTE_UNITS,
  NEW_FUNDING,
  NEXT_LAYOUT_MAX_STEPS,
  ORDER_TYPE,
  RESULT_STATUS,
  SESSIONS,
  SHARED_BUDGET,
  SIDE,
  VaultInstructionsV4,
  decodeRoot4,
  exitsOfView,
  heapBestEffortOf,
  marketsWithExt,
  positionOn,
  type ExitSpec,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  PROGRAM_ID,
  addresses,
  admin,
  computeUnits,
  rollup,
  send,
  throughThePort,
} from "../support";
import { limits, order, type Trader } from "../orderbook/world";
import { bid, offer, reportedUnits, reserves } from "./markets";
import {
  createdMarkets,
  exitsOpened,
  featuring,
  onMarket,
  pricedAt,
} from "./pool-on";
import {
  SLOT_LIVE,
  heap,
  homePage,
  ledgerSeats,
  perpsOnChain,
  resultOnRollupOf,
  resultsOnRollupOf,
  roomOnHomePage,
} from "./protection-support";
import { seatedWith } from "./seats";
import { gatesOnChain, next, nextAddresses, resultOf, seatOf } from "./tracer";

/** The market of the measured order, with an extension, and the four the taker holds first, filling its own slots. */
const X = 39;
const FILLERS = [10, 11, 12, 13];
const PRICE = 100_000n;
const ONE = 1n;
const MAKERS = 15;
/** The steps the order gives up: one for the extension, two that every order gives up. */
const ORDER_STEPS = NEXT_LAYOUT_MAX_STEPS - 3;
/** A fill costs its step and half a step for the walk of its maker's exits, whatever they carry. */
const STEPS_A_FILL = 1.5;
const FILLS = Math.floor(ORDER_STEPS / STEPS_A_FILL);
const TAKER_FEE = 50n;
const LIMITS = limits({ minNotional: PRICE });
const TAKER_COLLATERAL = 1_000_000n;
const MAKER_COLLATERAL = 100_000n;
const HOUSE_COLLATERAL = 1_000_000n;
/** The most accounts a transaction may lock. */
const ACCOUNT_LIMIT = 64;
/** A pool slot that holds a position. */
const POSITION_SLOT = 1;
const TAKE_PROFIT_SHARE = 2_500;
const STOP_SHARE = 10_000;
const STEPS = [1n, 2n, 3n, 4n];

const vault = new VaultInstructionsV4(PROGRAM_ID);
const secret = () => order(SIDE.bid, ORDER_TYPE.limit, ONE, ONE).secret;

/** Four take profits of a quarter each above the price and four stop losses of the whole below it: eight. */
const SPECS: ExitSpec[] = [
  ...STEPS.map((step) => ({
    kind: EXIT_KIND.takeProfit,
    flags: 0,
    shareBps: TAKE_PROFIT_SHARE,
    trigger: PRICE + 1_000n * step,
    secret: secret(),
  })),
  ...STEPS.map((step) => ({
    kind: EXIT_KIND.stopLoss,
    flags: 0,
    shareBps: STOP_SHARE,
    trigger: PRICE - 1_000n * step,
    secret: secret(),
  })),
];

const story = {} as {
  gates: number;
  pages: number[];
  extended: number[];
  taker: Trader;
  house: Trader;
  makers: Trader[];
  money: bigint;
  handles: bigint[];
};

const onX = (trader: Trader, sample: OrderInput) =>
  resultOf(trader, (...call) =>
    next.placeOrder(
      onMarket(trader, X, story.pages, story.extended, call),
      sample,
    ),
  );

/** The taker's position on X, which it holds in the pool: none of its own slots is free. */
async function takerInThePool() {
  const slot = (await homePage(story.taker)).slots.find(
    (each) =>
      each.tag === SLOT_LIVE &&
      each.kind === POSITION_SLOT &&
      each.ownerSeat === story.taker.seat &&
      each.position.marketId === X,
  );
  return { base: slot?.position.base ?? 0n, quote: slot?.position.quote ?? 0n };
}

/** A maker's collateral and its position on X, held in its own slots. */
async function makerOnX(maker: Trader) {
  const seat = await seatOf(maker);
  const { base, quote } = positionOn(seat, X);
  return { collateral: seat.collateral, base, quote };
}

/** The collateral plus the quote on X of the taker, every maker, the fee seat and the insurance seat. */
async function moneyHeld(): Promise<bigint> {
  let total = (await seatOf(story.taker)).collateral;
  total += (await takerInThePool()).quote;
  for (const maker of story.makers) {
    const { collateral, quote } = await makerOnX(maker);
    total += collateral + quote;
  }
  const { insurance, fees } = await reserves();
  return total + insurance + fees;
}

/** Grows X's heap until it has best-effort room for `wanted` records beside every seat's two. */
async function bestEffortRoomOnX(wanted: number) {
  const seats = await ledgerSeats();
  for (;;) {
    const data = await throughThePort(nextAddresses.heap(X));
    const { capacity } = await heap(X);
    if (capacity - 2 * seats - heapBestEffortOf(data) >= wanted) return;
    await send(rollup, next.growHeap(admin.publicKey, X), admin);
  }
}

const byTrigger = (a: { trigger: bigint }, b: { trigger: bigint }) =>
  a.trigger < b.trigger ? -1 : a.trigger > b.trigger ? 1 : 0;

describe("an order with eight exits across fifteen makers, the house seat among them", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    expect(story.gates & NEW_FUNDING, "no funding clock runs").to.equal(0);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).houseSeat,
      "no house seat yet",
    ).to.equal(null);
    await featuring(story.gates | SESSIONS | SHARED_BUDGET);
    await createdMarkets([X, ...FILLERS], LIMITS);
    const perps = await perpsOnChain();
    story.pages = riskPagesOf(perps);
    story.extended = [];
    for (const id of [X, ...FILLERS]) await pricedAt(id, PRICE, story.pages);
    await send(
      rollup,
      next.attachMarketExt(admin.publicKey, X, {
        assetClass: ASSET_CLASS.crypto,
        baseMicroBp: 1_250_000,
        skewMaxMicroBp: 3_000_000,
        scaleAtoms: 1_000_000_000_000n,
        multPpm: 500_000,
      }),
      admin,
    );
    story.extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    expect(story.extended).to.include(X);
    await exitsOpened(story.gates | SESSIONS | SHARED_BUDGET);
    await bestEffortRoomOnX(EXIT_LIMIT);

    story.taker = await seatedWith(TAKER_COLLATERAL);
    story.house = await seatedWith(HOUSE_COLLATERAL);
    const dealer = await seatedWith(TAKER_COLLATERAL);
    for (const id of FILLERS) {
      const call = (trader: Trader, sample: OrderInput) =>
        resultOf(trader, (...keyed) =>
          next.placeOrder(
            onMarket(trader, id, story.pages, story.extended, keyed),
            sample,
          ),
        );
      expect((await call(dealer, offer(PRICE, ONE))).status).to.equal(
        RESULT_STATUS.rested,
      );
      expect((await call(story.taker, bid(PRICE, ONE))).filled).to.equal(ONE);
    }
    expect(
      (await seatOf(story.taker)).positions.filter(
        (position) => position.base !== 0n,
      ).length,
      "the taker's own slots are all in use",
    ).to.equal(FILLERS.length);
    await roomOnHomePage(story.taker, EXIT_LIMIT + 1);

    await send(
      rollup,
      vault.enableSharedBudget(admin.publicKey, story.house.seat, PRICE * 2n),
      admin,
    );
    const shared = await resultOf(story.house, (...call) =>
      vault.placeSharedOrder(
        onMarket(story.house, X, story.pages, story.extended, call),
        story.house.seat,
        offer(PRICE, ONE),
      ),
    );
    expect(shared.status, "the house seat's quote rests first").to.equal(
      RESULT_STATUS.rested,
    );
    story.makers = [story.house];
    while (story.makers.length < MAKERS) {
      const maker = await seatedWith(MAKER_COLLATERAL);
      expect((await onX(maker, offer(PRICE, ONE))).status).to.equal(
        RESULT_STATUS.rested,
      );
      story.makers.push(maker);
    }
    story.money = await moneyHeld();
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("fills eight of the fifteen in one transaction with its eight exits, the house seat's quote first, and stops at the step limit, within the compute and accounts a transaction may have", async () => {
    const { fees, insurance } = await reserves();
    const records = (await heap(X)).records;
    let accounts = 0;
    const { results, signature } = await resultsOnRollupOf(
      story.taker,
      (...call) => {
        const built = next.placeOrder(
          onMarket(story.taker, X, story.pages, story.extended, call),
          bid(PRICE, BigInt(MAKERS)),
          SPECS,
        );
        accounts = built.keys.length;
        return built;
      },
      1 + SPECS.length,
    );
    const units = await computeUnits(signature);
    await reportedUnits(
      `place_order_v4 with ${SPECS.length} exits on a market with an extension, its position claimed in the pool, filling ${FILLS} one-lot makers of ${MAKERS}, the house seat's shared quote first, and stopping at the step limit, ${accounts} accounts`,
      signature,
    );
    expect(units).to.be.below(MAX_COMPUTE_UNITS);
    expect(accounts).to.be.at.most(ACCOUNT_LIMIT);

    const [placed, ...set] = results;
    expect([placed.status, placed.filled]).to.deep.equal([
      RESULT_STATUS.remainderCancelledStepLimit,
      BigInt(FILLS),
    ]);
    expect(
      set.map((result) => result.status),
      "every exit stored",
    ).to.deep.equal(SPECS.map(() => RESULT_STATUS.done));
    story.handles = set.map((result) => result.orderSeq);
    expect(
      story.handles.every((handle) => handle !== 0n),
      "each exit has its handle",
    ).to.equal(true);
    expect(new Set(story.handles).size).to.equal(SPECS.length);
    expect((await heap(X)).records - records).to.equal(SPECS.length);

    expect(positionOn(await seatOf(story.taker), X).base).to.equal(0n);
    expect(await takerInThePool()).to.deep.equal({
      base: BigInt(FILLS),
      quote: -PRICE * BigInt(FILLS),
    });
    for (const [at, maker] of story.makers.entries()) {
      const credited = at < FILLS;
      expect(await makerOnX(maker), `maker ${at}`).to.deep.equal({
        collateral: maker === story.house ? HOUSE_COLLATERAL : MAKER_COLLATERAL,
        base: credited ? -ONE : 0n,
        quote: credited ? PRICE : 0n,
      });
    }
    expect(await reserves()).to.deep.equal({
      fees: fees + TAKER_FEE * BigInt(FILLS),
      insurance,
    });
    expect(await moneyHeld()).to.equal(story.money);
  });

  it("lists every exit the order carried for its owner, with its handle", async () => {
    const listed = await resultOnRollupOf(story.taker, (...call) =>
      next.listExits(
        onMarket(story.taker, X, story.pages, story.extended, call),
      ),
    );
    expect(listed.status).to.equal(RESULT_STATUS.done);
    const view = exitsOfView(
      await throughThePort(addresses.view(story.taker.owner.publicKey)),
    );
    expect(view?.marketId).to.equal(X);
    const lines = view?.exits ?? [];
    expect(lines.length).to.equal(SPECS.length);
    expect(
      [...lines.map((line) => line.handle)].sort(),
      "the handles the order's results gave",
    ).to.deep.equal([...story.handles].sort());
    expect(
      [...lines]
        .sort(byTrigger)
        .map(({ kind, trigger, shareBps }) => ({ kind, trigger, shareBps })),
    ).to.deep.equal(
      [...SPECS]
        .sort(byTrigger)
        .map(({ kind, trigger, shareBps }) => ({ kind, trigger, shareBps })),
    );
  });

  it("credits the last seven makers with a plain order, so every maker is credited one lot and money is the same", async () => {
    const { fees, insurance } = await reserves();
    const left = BigInt(MAKERS - FILLS);
    const rest = await onX(story.taker, bid(PRICE, left));
    expect([rest.status, rest.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      left,
    ]);
    expect(await takerInThePool()).to.deep.equal({
      base: BigInt(MAKERS),
      quote: -PRICE * BigInt(MAKERS),
    });
    for (const [at, maker] of story.makers.entries()) {
      expect(await makerOnX(maker), `maker ${at}`).to.deep.equal({
        collateral: maker === story.house ? HOUSE_COLLATERAL : MAKER_COLLATERAL,
        base: -ONE,
        quote: PRICE,
      });
    }
    expect(await reserves()).to.deep.equal({
      fees: fees + TAKER_FEE * left,
      insurance,
    });
    expect((await seatOf(story.taker)).collateral).to.equal(
      TAKER_COLLATERAL - TAKER_FEE * (BigInt(FILLERS.length) + BigInt(MAKERS)),
    );
    expect(await moneyHeld()).to.equal(story.money);
  });
});
