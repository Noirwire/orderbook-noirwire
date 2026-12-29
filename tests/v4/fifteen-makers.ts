/**
 * The costliest order a taker sends: eight exits on a market with an extension and a
 * house seat, its position taken into the pool in the order's own call, against fifteen
 * one-lot offers of fifteen makers, the house seat's shared quote first among them
 * (docs/next-layout/07-orders-seats-and-trader-calls.md, 3.6). The call gives up a step
 * for the extension and two that every order gives up, so it has
 * `NEXT_LAYOUT_MAX_STEPS` less three, twelve, and every fill costs two steps: of the
 * fifteen it fills six and stops at the step limit; it lands in one transaction under the
 * compute a transaction may have, its units printed, and every exit is stored and listed
 * for its owner. One more order with an exit, its list full, is refused at its exits and
 * moves no public account. Two plain orders of the taker then fill the last nine, six and
 * three, so every maker is credited one lot at the offer's price and pays nothing, the
 * taker pays 5 bps of each fill to the fee seat, and the seats' collateral plus their
 * quote on the market is the same before and after. Then six makers at twelve slots that
 * hold the market in isolated margin, each with eight exits there and a one-lot bid that
 * carries one of them, are sold to twice, each time by a taker with eight exits on its
 * order: an isolated taker at twelve slots, then a cross taker at eleven that claims its
 * twelfth in the pool. Each fills six and leaves at least `MARGIN` units of the compute a
 * transaction may have, its units printed. Runs after the bots, through
 * `make test-fifteen-makers`.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  EXIT_KIND,
  EXIT_LIMIT,
  EXIT_WHOLE,
  ISOLATED_MARGIN,
  MAX_COMPUTE_UNITS,
  MAX_POSITIONS,
  MarginInstructionsV4,
  NEW_FUNDING,
  NEXT_LAYOUT_MAX_STEPS,
  ORDER_TYPE,
  RESULT_MARGIN_MODE,
  RESULT_MOVE_ISOLATED,
  RESULT_STATUS,
  SESSIONS,
  SHARED_BUDGET,
  SIDE,
  VaultInstructionsV4,
  decodeRoot4,
  exitsOfView,
  heapBestEffortOf,
  homePageOf,
  marketExtAddress,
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
  inBatches,
  onMarket,
  pricedAt,
} from "./pool-on";
import {
  SLOT_LIVE,
  heap,
  homePage,
  ledgerSeats,
  perpsOnChain,
  restingBid,
  resultOnRollupOf,
  resultsOnRollupOf,
  roomOnHomePage,
} from "./protection-support";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  resultOf,
  seatOf,
} from "./tracer";

/** The market of the measured order, with an extension, and the four the taker holds first, filling its own slots. */
const X = 39;
const FILLERS = [10, 11, 12, 13];
const PRICE = 100_000n;
const ONE = 1n;
const MAKERS = 15;
/** The steps the order gives up: one for the extension, two that every order gives up. */
const ORDER_STEPS = NEXT_LAYOUT_MAX_STEPS - 3;
/** A fill costs two steps: its own and one for the walk and arms of its maker's exits, whatever they carry. */
const STEPS_A_FILL = 2;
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
const EXIT_LIMIT_CODE = 204;
/** Long enough for the rollup's clock to pass a second. */
const CLOCK_TICK_MS = 1_500;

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
    await featuring(story.gates | SESSIONS);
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

  it("fills six of the fifteen in one transaction with its eight exits, the house seat's quote first, and stops at the step limit, within the compute and accounts a transaction may have", async () => {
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

  it("refuses at its exits an order whose list is full, and the call moves no public account, the extension's clock and the market's risk row included", async () => {
    const watched = [
      addresses.exchange,
      nextAddresses.root4,
      nextAddresses.stats4,
      addresses.market(X),
      addresses.tape(X),
      marketExtAddress(PROGRAM_ID, X),
      ...story.pages.map((page) => nextAddresses.riskPage(page)),
    ];
    const bytes = () =>
      Promise.all(watched.map((address) => throughThePort(address)));
    const before = await bytes();
    await new Promise((resolve) => setTimeout(resolve, CLOCK_TICK_MS));
    const refused = await resultOnRollupOf(story.taker, (...call) =>
      next.placeOrder(
        onMarket(story.taker, X, story.pages, story.extended, call),
        bid(PRICE, ONE),
        [{ ...SPECS[0], secret: secret() }],
      ),
    );
    expect([refused.status, refused.code], "a ninth exit").to.deep.equal([
      RESULT_STATUS.refused,
      EXIT_LIMIT_CODE,
    ]);
    expect(await bytes(), "every public account as it was").to.deep.equal(
      before,
    );
  });

  it("credits the last nine makers with two plain orders, so every maker is credited one lot and money is the same", async () => {
    const { fees, insurance } = await reserves();
    const left = BigInt(MAKERS - FILLS);
    const stopped = await onX(story.taker, bid(PRICE, left));
    expect([stopped.status, stopped.filled]).to.deep.equal([
      RESULT_STATUS.remainderCancelledStepLimit,
      BigInt(FILLS),
    ]);
    const rest = await onX(story.taker, bid(PRICE, left - BigInt(FILLS)));
    expect([rest.status, rest.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      left - BigInt(FILLS),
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

/** The markets that bring a seat to twelve slots with X and the four fillers. */
const MORE = [14, 15, 16, 18, 19, 22, 23];
const OTHERS = [...FILLERS, ...MORE];
const INLINE_SLOTS = 4;
/** The places each market slot claims on its seat's home page while attached exits are open. */
const PLACES_EACH = 2;
/**
 * The home page room a seat at twelve slots with a whole list of exits takes, and two to
 * spare: its eight positions in the pool, the places of all twelve slots, and the exits
 * of the list beyond the two that fill X's places.
 */
const ROOM_EACH =
  MAX_POSITIONS -
  INLINE_SLOTS +
  MAX_POSITIONS * PLACES_EACH +
  EXIT_LIMIT -
  PLACES_EACH +
  2;
const ISOLATED_MAKERS = FILLS;
const SET_BESIDE = EXIT_LIMIT - 1;
const SEAT_COLLATERAL = 2_000_000n;
const DEALER_COLLATERAL = 20_000_000n;
const MAKER_FUND = 100_000n;
const TAKER_FUND = 400_000n;
const MAKER_STOP = PRICE - 10_000n;
const MAKER_TAKE_PROFIT = PRICE + 10_000n;
/** What the costliest order must leave of the compute a transaction may have (docs/next-layout/07-orders-seats-and-trader-calls.md, 3.6). */
const MARGIN = 50_000;
const BATCH = 8;

/** `SPECS` for a short: four take profits of a quarter below the price and four stop losses of the whole above it. */
const SHORT_SPECS: ExitSpec[] = SPECS.map((spec) => ({
  ...spec,
  trigger: 2n * PRICE - spec.trigger,
  secret: secret(),
}));

const wholeExit = (kind: number, trigger: bigint): ExitSpec => ({
  kind,
  flags: EXIT_WHOLE,
  trigger,
  secret: secret(),
});

const margin = new MarginInstructionsV4(PROGRAM_ID);

const atTwelve = {} as {
  gates: number;
  pages: number[];
  extended: number[];
  dealer: Trader;
  makers: Trader[];
  isolatedTaker: Trader;
  crossTaker: Trader;
  stops: Map<Trader, bigint>;
};

const callOn = (
  trader: Trader,
  id: number,
  keyed: Parameters<typeof onMarket>[4],
) => onMarket(trader, id, atTwelve.pages, atTwelve.extended, keyed);

const orderedOn = (trader: Trader, id: number, sample: OrderInput) =>
  resultOf(trader, (...keyed) =>
    next.placeOrder(callOn(trader, id, keyed), sample),
  );

/** The lots each maker holds on X. */
const makersOnX = () =>
  Promise.all(
    atTwelve.makers.map(
      async (maker) => positionOn(await seatOf(maker), X).base,
    ),
  );

/** Puts X in isolated margin for `trader`, which holds nothing there, and funds its bucket with `fund`. */
async function isolatedOnX(trader: Trader, fund: bigint) {
  const moded = await resultOf(trader, (use, clientOrderId, expiresAt) =>
    margin.setMarginMode(
      { ...keyedCall(trader, use, X, clientOrderId, expiresAt), poolPages: [] },
      true,
    ),
  );
  expect(
    [moded.kind, moded.filled],
    `seat ${trader.seat} holds X in isolated margin`,
  ).to.deep.equal([RESULT_MARGIN_MODE, 1n]);
  const funded = await resultOf(trader, (use, clientOrderId, expiresAt) =>
    margin.moveIsolated(
      {
        ...keyedCall(trader, use, X, clientOrderId, expiresAt),
        riskPages: atTwelve.pages,
        poolPages: [],
      },
      fund,
    ),
  );
  expect(
    [funded.kind, funded.filled],
    `seat ${trader.seat}'s bucket`,
  ).to.deep.equal([RESULT_MOVE_ISOLATED, fund]);
}

/** Grows the home page of each of `seats` until it has `each` slots of room for every one of them on it. */
async function roomForEvery(seats: Trader[], each: number) {
  const onPage = new Map<number, Trader[]>();
  for (const seat of seats) {
    const page = homePageOf(seat.seat);
    onPage.set(page, [...(onPage.get(page) ?? []), seat]);
  }
  for (const sharing of onPage.values()) {
    await roomOnHomePage(sharing[0], sharing.length * each);
  }
}

/** The slots of `trader` that hold a position: its own and those on its home page. */
async function positionsHeld(trader: Trader) {
  const own = (await seatOf(trader)).positions.filter(
    (position) => position.base !== 0n,
  ).length;
  const pooled = (await homePage(trader)).slots.filter(
    (each) =>
      each.tag === SLOT_LIVE &&
      each.kind === POSITION_SLOT &&
      each.ownerSeat === trader.seat &&
      each.position.base !== 0n,
  ).length;
  return own + pooled;
}

/** The dealer offers one lot on market `id` for each of `seats`, and each buys one. */
async function eachBoughtOne(seats: Trader[], id: number) {
  expect(
    (await orderedOn(atTwelve.dealer, id, offer(PRICE, BigInt(seats.length))))
      .status,
    `the dealer's offer on ${id}`,
  ).to.equal(RESULT_STATUS.rested);
  await inBatches(seats, BATCH, async (seat) => {
    expect(
      (await orderedOn(seat, id, bid(PRICE, ONE))).filled,
      `seat ${seat.seat} on ${id}`,
    ).to.equal(ONE);
  });
}

/** A one-lot bid of `maker` on X at the price, carrying a whole stop, whose handle is kept. */
async function restedWithAStop(maker: Trader) {
  const { results } = await resultsOnRollupOf(
    maker,
    (...keyed) =>
      next.placeOrder(callOn(maker, X, keyed), restingBid(PRICE, ONE), [
        wholeExit(EXIT_KIND.stopLoss, MAKER_STOP),
      ]),
    2,
  );
  const [placed, attached] = results;
  expect(
    [placed.status, placed.filled, attached.status],
    `seat ${maker.seat}'s bid and the stop it carries`,
  ).to.deep.equal([RESULT_STATUS.rested, 0n, RESULT_STATUS.done]);
  atTwelve.stops.set(maker, attached.orderSeq);
}

/** Seven whole exits of `maker` on X beside the stop its bid carries: its whole list. */
async function setBeside(maker: Trader) {
  const specs = Array.from({ length: SET_BESIDE }, (_, at) =>
    at % 2 === 0
      ? wholeExit(EXIT_KIND.takeProfit, MAKER_TAKE_PROFIT + 1_000n * BigInt(at))
      : wholeExit(EXIT_KIND.stopLoss, MAKER_STOP - 1_000n * BigInt(at)),
  );
  const { results } = await resultsOnRollupOf(
    maker,
    (...keyed) => next.setTrigger(callOn(maker, X, keyed), ...specs),
    SET_BESIDE,
  );
  expect(
    results.map((result) => result.status),
    `seat ${maker.seat}'s exits beside its bid's`,
  ).to.deep.equal(specs.map(() => RESULT_STATUS.done));
}

/** `taker` sells one lot to each maker's bid with eight exits on its order, measured: fills `FILLS` and leaves `MARGIN` units. */
async function soldWithEightExits(taker: Trader, label: string) {
  const before = await makersOnX();
  let accounts = 0;
  const { results, signature } = await resultsOnRollupOf(
    taker,
    (...keyed) => {
      const built = next.placeOrder(
        callOn(taker, X, keyed),
        order(
          SIDE.ask,
          ORDER_TYPE.immediateOrCancel,
          PRICE,
          BigInt(ISOLATED_MAKERS),
        ),
        SHORT_SPECS,
      );
      accounts = built.keys.length;
      return built;
    },
    1 + SHORT_SPECS.length,
  );
  const units = await computeUnits(signature);
  const named = `${label}, ${accounts} accounts`;
  await reportedUnits(named, signature);
  console.log(
    `      CU | ${named}: ${MAX_COMPUTE_UNITS - units} units to spare of ${MAX_COMPUTE_UNITS}, at least ${MARGIN} asked`,
  );
  expect(units, `at least ${MARGIN} units to spare`).to.be.at.most(
    MAX_COMPUTE_UNITS - MARGIN,
  );
  expect(accounts).to.be.at.most(ACCOUNT_LIMIT);

  const [placed, ...set] = results;
  expect([placed.status, placed.filled]).to.deep.equal([
    RESULT_STATUS.filled,
    BigInt(FILLS),
  ]);
  expect(
    set.map((result) => result.status),
    "every exit stored",
  ).to.deep.equal(SHORT_SPECS.map(() => RESULT_STATUS.done));
  expect(
    (await makersOnX()).map((base, at) => base - before[at]),
    "one lot to each maker",
  ).to.deep.equal(atTwelve.makers.map(() => ONE));
  expect(await positionsHeld(taker), "the taker at twelve slots").to.equal(
    MAX_POSITIONS,
  );
}

describe("six fills of makers at twelve slots in isolated margin, each with eight exits, for an isolated and a cross taker with eight exits", () => {
  before(async function () {
    this.timeout(3_600_000);
    atTwelve.gates = await gatesOnChain();
    await createdMarkets(MORE, LIMITS);
    atTwelve.pages = riskPagesOf(await perpsOnChain());
    atTwelve.extended = marketsWithExt(
      await throughThePort(nextAddresses.root4),
    );
    expect(atTwelve.extended).to.include(X);
    for (const id of MORE) await pricedAt(id, PRICE, atTwelve.pages);

    atTwelve.dealer = await seatedWith(DEALER_COLLATERAL);
    atTwelve.makers = [];
    while (atTwelve.makers.length < ISOLATED_MAKERS) {
      atTwelve.makers.push(await seatedWith(SEAT_COLLATERAL));
    }
    atTwelve.isolatedTaker = await seatedWith(SEAT_COLLATERAL);
    atTwelve.crossTaker = await seatedWith(SEAT_COLLATERAL);
    atTwelve.stops = new Map();
    const isolated = [...atTwelve.makers, atTwelve.isolatedTaker];
    const buyers = [...isolated, atTwelve.crossTaker];
    await featuring(atTwelve.gates | ISOLATED_MARGIN);
    await exitsOpened(atTwelve.gates | ISOLATED_MARGIN);
    await bestEffortRoomOnX((ISOLATED_MAKERS + 2) * EXIT_LIMIT);
    await roomForEvery([atTwelve.dealer, ...buyers], ROOM_EACH);

    await inBatches(isolated, BATCH, async (seat) =>
      isolatedOnX(
        seat,
        seat === atTwelve.isolatedTaker ? TAKER_FUND : MAKER_FUND,
      ),
    );
    for (const id of OTHERS) await eachBoughtOne(buyers, id);
    await eachBoughtOne(atTwelve.makers, X);
    for (const maker of atTwelve.makers) {
      expect(await positionsHeld(maker), `maker ${maker.seat}`).to.equal(
        MAX_POSITIONS,
      );
    }
    for (const taker of [atTwelve.isolatedTaker, atTwelve.crossTaker]) {
      expect(await positionsHeld(taker), `taker ${taker.seat}`).to.equal(
        OTHERS.length,
      );
    }

    await inBatches(atTwelve.makers, BATCH, restedWithAStop);
    await inBatches(atTwelve.makers, BATCH, setBeside);
  });

  after(async () => {
    await featuring(atTwelve.gates);
  });

  it("an isolated taker at twelve slots sells to six of them with eight exits on its order, leaving the margin of the worst case", async function () {
    this.timeout(600_000);
    await soldWithEightExits(
      atTwelve.isolatedTaker,
      `place_order_v4 of an isolated taker at eleven positions and its slot of X, with ${SHORT_SPECS.length} exits, on a market with an extension, filling ${FILLS} one-lot bids of makers at twelve positions holding X in isolated margin, each with ${EXIT_LIMIT} exits there`,
    );
    expect(
      positionOn(await seatOf(atTwelve.isolatedTaker), X).base,
      "short in its bucket",
    ).to.equal(-BigInt(FILLS));
  });

  it("a cross taker at eleven slots that claims its twelfth in the pool sells to the same six, bids again with a stop each, leaving the margin of the worst case", async function () {
    this.timeout(600_000);
    await inBatches(atTwelve.makers, BATCH, async (maker) => {
      const handle = atTwelve.stops.get(maker) ?? 0n;
      const cancelled = await resultOf(maker, (...keyed) =>
        next.cancelTrigger(callOn(maker, X, keyed), handle),
      );
      expect(
        cancelled.status,
        `seat ${maker.seat}'s credited stop taken back, which frees a place on its list`,
      ).to.equal(RESULT_STATUS.done);
      await restedWithAStop(maker);
    });
    await soldWithEightExits(
      atTwelve.crossTaker,
      `place_order_v4 of a cross taker at eleven positions, its slot of X claimed in the pool, with ${SHORT_SPECS.length} exits, on a market with an extension, filling ${FILLS} one-lot bids of makers at twelve positions holding X in isolated margin, each with ${EXIT_LIMIT} exits there`,
    );
  });
});
