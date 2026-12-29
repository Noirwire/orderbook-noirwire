/**
 * The compute of every kind of work a metered call pays for, each on its own and in the
 * worst combinations (docs/next-layout/07-orders-seats-and-trader-calls.md, 3.6), on a
 * market with an extension, X, and one without, Y. The seats that are measured hold
 * eleven markets and reach the twelfth, so their twelfth position is in the pool. Every
 * measurement is one line, `COMPUTE|label|units|ceiling`, and the last test asserts that
 * none is over `COMPUTE_CEILING`. It measures: a place call and a vault place call with
 * the heap named; heap inserts, removals, a reused entry and a retry move with 0, 64 and
 * 512 entries under them; an order that parks eight exits, one whose eight are made at
 * once, and the fill that arms eight beside the same fill of a maker with none; a removal
 * of each reason, a hold and a skip; reduce-only fills, open and under a stop; a taker
 * with eight exits and eight stale ones against six arming makers and one removal, and
 * against removals and one fill, on X and on Y; fire passes of one fire; and a reap, and
 * seven in one transaction. Runs after the trigger passes over a full side, through
 * `make test-compute`.
 */
import { expect } from "chai";
import {
  ComputeBudgetProgram,
  Keypair,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  ASSET_CLASS,
  EXIT_KIND,
  EXIT_LIMIT,
  EXIT_WHOLE,
  ISOLATED_MARGIN,
  MAX_COMPUTE_UNITS,
  MAX_OPEN_ORDERS,
  MarginInstructionsV4,
  NEXT_LAYOUT_MAX_STEPS,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  RESULT_STATUS,
  SESSIONS,
  SHARED_BUDGET,
  SIDE,
  VaultInstructionsV4,
  heapBestEffortOf,
  homePageOf,
  marketsWithExt,
  positionOn,
  type ExitSpec,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  PROGRAM_ID,
  admin,
  computeUnits,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import { limits, order, stranger, type Trader } from "../orderbook/world";
import { computeLine, withinCeiling } from "./full-side-fires";
import { bid, offer } from "./markets";
import {
  createdMarkets,
  exitsOpened,
  featuring,
  inBatches,
  onMarket,
  pricedAt,
  updatingMarket,
} from "./pool-on";
import {
  SLOT_LIVE,
  heap,
  homePage,
  ledgerSeats,
  perpsOnChain,
  restingBid,
  resultsOnRollupOf,
  roomOnHomePage,
  sentOnRollup,
} from "./protection-support";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  heapedMarkets,
  keyedCall,
  next,
  nextAddresses,
  restricting,
  resultOf,
  seatOf,
} from "./tracer";

const X = 39;
const Y = 24;
/** The market whose mark is left to age, so a shared maker that holds it can fill nothing. */
const Z = 26;
/** The maker vault's first market, which `tests/v4/vault.ts` creates. */
const VAULT_MARKET = 52;
const OTHERS = [10, 11, 12, 13, 14, 15, 16, 18, 19, 22, 23];
const PRICE = 100_000n;
const VAULT_PRICE = 150_000n;
const ONE = 1n;
const LIMITS = limits({ minNotional: PRICE });
const SEAT_COLLATERAL = 3_000_000n;
const LIGHT_COLLATERAL = 200_000n;
const DEALER_COLLATERAL = 100_000_000n;
const TAKER_FUND = 600_000n;
const BATCH = 8;
/** The home page room a seat at twelve slots with a whole list of exits takes, and two to spare. */
const ROOM_EACH = 8 + EXIT_LIMIT + 2;
/** What an arming maker's bid asks: it takes one lot at once and rests the rest. */
const BID_LOTS = 4n;
const RESTED_LOTS = BID_LOTS - 1n;
const ARMING = 6;
/** The steps a place call of the class has on a market with an extension and without one. */
const STEPS_WITH_EXTENSION = NEXT_LAYOUT_MAX_STEPS - 3;
const STEPS_WITHOUT = NEXT_LAYOUT_MAX_STEPS - 2;
/** The removals of the removal-heavy row without an extension; the most any row needs. */
const MOST_REMOVALS = STEPS_WITHOUT - 2;
/** A removable bid's price: above every arming maker's. */
const REMOVABLE = 101_000n;
/** A bid's price that leaves the crossing band once the mark falls to `BAND_MARK`. */
const BANDED = 103_900n;
const BAND_MARK = 99_000n;
/** The long lots at which a lowered position cap stops a maker: the most a taker here sells. */
const CAPPED = RESTED_LOTS * BigInt(ARMING);
const EXPIRES_IN = 45n;
const STOP = 99_000n;
const DEPTHS = [0, 64, 512];

const REASONS = [
  "expired",
  "self_trade",
  "barred",
  "position_cap",
  "band",
] as const;
type Reason = (typeof REASONS)[number];

type Rig = {
  id: number;
  extended: boolean;
  steps: number;
  arming: Trader[];
  removable: Trader[];
  taker: Trader;
  isolated: Trader;
};

const vault = new VaultInstructionsV4(PROGRAM_ID);
const margin = new MarginInstructionsV4(PROGRAM_ID);
const secret = () => order(SIDE.bid, ORDER_TYPE.limit, ONE, ONE).secret;

const story = {} as {
  gates: number;
  pages: number[];
  extended: number[];
  dealer: Trader;
  /** Sells on the eleven other markets: a seat holds at most twelve, and the dealer has X and Y. */
  sponsor: Trader;
  x: Rig;
  y: Rig;
  costliest: Reason;
};

const callOn = (
  trader: Trader,
  id: number,
  keyed: Parameters<typeof onMarket>[4],
) => onMarket(trader, id, story.pages, story.extended, keyed);

const ordered = (trader: Trader, id: number, sample: OrderInput) =>
  resultOf(trader, (...keyed) =>
    next.placeOrder(callOn(trader, id, keyed), sample),
  );

const rests = async (trader: Trader, id: number, sample: OrderInput) =>
  expect((await ordered(trader, id, sample)).status).to.equal(
    RESULT_STATUS.rested,
  );

const ioc = (side: number, lots: bigint, price = PRICE): OrderInput =>
  order(side, ORDER_TYPE.immediateOrCancel, price, lots);

/** A place call of `trader` on `id`: its results and the compute it consumed. */
async function placing(
  trader: Trader,
  id: number,
  sample: OrderInput,
  exits: ExitSpec[] = [],
) {
  const { results, signature } = await resultsOnRollupOf(
    trader,
    (...keyed) => next.placeOrder(callOn(trader, id, keyed), sample, exits),
    1 + exits.length,
  );
  return { results, units: await computeUnits(signature) };
}

async function measuredPlace(
  label: string,
  trader: Trader,
  id: number,
  sample: OrderInput,
  exits: ExitSpec[] = [],
) {
  const call = await placing(trader, id, sample, exits);
  computeLine(label, call.units);
  return call;
}

/** `instructions` sent by the stranger with the most compute a transaction has, and what they consumed. */
async function sweptUnits(instructions: TransactionInstruction[]) {
  const signature = await sentOnRollup(
    [
      ComputeBudgetProgram.setComputeUnitLimit({ units: MAX_COMPUTE_UNITS }),
      ...instructions,
    ],
    stranger,
    [],
  );
  return computeUnits(signature);
}

const firing = async (label: string, rig: Rig) =>
  computeLine(
    label,
    await sweptUnits([
      next.fireTriggers(
        rig.id,
        1,
        story.pages,
        POOL_PAGE_NUMBERS,
        rig.extended,
      ),
    ]),
  );

const reaping = (trader: Trader, id: number) =>
  next.reapExits(trader.seat, id, REAP_MAX, [homePageOf(trader.seat)]);

/** The lots `trader` holds on `id`, in its own slots or on its home page. */
async function heldOn(trader: Trader, id: number): Promise<bigint> {
  const own = positionOn(await seatOf(trader), id).base;
  if (own !== 0n) return own;
  const pooled = (await homePage(trader)).slots.find(
    (each) =>
      each.tag === SLOT_LIVE &&
      each.kind === 1 &&
      each.ownerSeat === trader.seat &&
      each.position.marketId === id,
  );
  return pooled?.position.base ?? 0n;
}

const cancelledAll = (trader: Trader, id: number) =>
  resultOf(trader, (...keyed) =>
    next.cancelAll(callOn(trader, id, keyed), MAX_OPEN_ORDERS),
  );

/** Cancels `trader`'s orders on `id`, closes what it holds there with the dealer at the price, and reaps. */
async function flat(trader: Trader, id: number) {
  await cancelledAll(trader, id);
  const base = await heldOn(trader, id);
  if (base > 0n) {
    await rests(story.dealer, id, restingBid(PRICE, base));
    expect((await ordered(trader, id, ioc(SIDE.ask, base))).filled).to.equal(
      base,
    );
  } else if (base < 0n) {
    await rests(story.dealer, id, offer(PRICE, -base));
    expect((await ordered(trader, id, bid(PRICE, -base))).filled).to.equal(
      -base,
    );
  }
  await send(rollup, reaping(trader, id), stranger);
}

/** `flat` for each of `traders`, once none of their orders rests to take another's closing order. */
async function flattened(traders: Trader[], id: number) {
  for (const trader of traders) await cancelledAll(trader, id);
  for (const trader of traders) await flat(trader, id);
}

/** `trader` buys `lots` from the dealer at the price. */
async function bought(trader: Trader, id: number, lots: bigint) {
  await rests(story.dealer, id, offer(PRICE, lots));
  expect((await ordered(trader, id, bid(PRICE, lots))).filled).to.equal(lots);
}

const spec = (kind: number, trigger: bigint, share?: number): ExitSpec =>
  share === undefined
    ? { kind, flags: EXIT_WHOLE, trigger, secret: secret() }
    : { kind, flags: 0, shareBps: share, trigger, secret: secret() };

const FOUR = [1n, 2n, 3n, 4n];

/** A long's four take profits of a quarter each above the price and four whole stops far below. */
const longExits = (): ExitSpec[] => [
  ...FOUR.map((at) => spec(EXIT_KIND.takeProfit, PRICE + 1_000n * at, 2_500)),
  ...FOUR.map((at) => spec(EXIT_KIND.stopLoss, 91_000n - 1_000n * at)),
];

/** Eight exits of a quarter each: a bid that opens one lot of four makes them all wait. */
const quarters = (): ExitSpec[] =>
  longExits().map((each) => ({ ...each, flags: 0, shareBps: 2_500 }));

/** Eight whole stops of a short, above the price. */
const shortStops = (): ExitSpec[] =>
  [...FOUR, 5n, 6n, 7n, 8n].map((at) =>
    spec(EXIT_KIND.stopLoss, PRICE + 4_000n + 500n * at),
  );

/** Eight whole stops of a long below `top`, each at its own trigger. */
const longStops = (top: bigint): ExitSpec[] =>
  [0n, 1n, 2n, 3n, 4n, 5n, 6n, 7n].map((at) =>
    spec(EXIT_KIND.stopLoss, top - 10n * at),
  );

/** `set_trigger_v4` of `specs` on `id` by `trader`; the handles. */
async function set(trader: Trader, id: number, specs: ExitSpec[]) {
  const { results, signature } = await resultsOnRollupOf(
    trader,
    (...keyed) => next.setTrigger(callOn(trader, id, keyed), ...specs),
    specs.length,
  );
  expect(results.map((result) => result.status)).to.deep.equal(
    specs.map(() => RESULT_STATUS.done),
  );
  return {
    handles: results.map((result) => result.orderSeq),
    units: await computeUnits(signature),
  };
}

/** The dealer offers one lot at `price` and `maker` bids `BID_LOTS` there: it opens one lot and rests three. */
async function openedOneResting(
  maker: Trader,
  id: number,
  price: bigint,
  exits: ExitSpec[],
) {
  await rests(story.dealer, id, offer(price, ONE));
  const call = await placing(
    maker,
    id,
    order(SIDE.bid, ORDER_TYPE.limit, price, BID_LOTS),
    exits,
  );
  expect(call.results[0].filled, `seat ${maker.seat}'s bid`).to.equal(ONE);
  return call;
}

async function seats(count: number, collateral: bigint): Promise<Trader[]> {
  const made: Trader[] = [];
  await inBatches(
    Array.from({ length: count }, () => collateral),
    BATCH,
    async (amount) => {
      made.push(await seatedWith(amount));
    },
  );
  return made;
}

/** Grows the home page of each of `traders` until it has `ROOM_EACH` slots of room for every one on it. */
async function roomForEvery(traders: Trader[]) {
  const onPage = new Map<number, Trader[]>();
  for (const trader of traders) {
    const page = homePageOf(trader.seat);
    onPage.set(page, [...(onPage.get(page) ?? []), trader]);
  }
  for (const sharing of onPage.values()) {
    await roomOnHomePage(sharing[0], sharing.length * ROOM_EACH);
  }
}

/** Each of `traders` buys one lot of `id` from the seat that sells there. */
async function eachBoughtOne(traders: Trader[], id: number) {
  const seller = OTHERS.includes(id) ? story.sponsor : story.dealer;
  await rests(seller, id, offer(PRICE, BigInt(traders.length)));
  await inBatches(traders, BATCH, async (trader) => {
    expect((await ordered(trader, id, bid(PRICE, ONE))).filled).to.equal(ONE);
  });
}

/** Puts `id` in isolated margin for `trader`, which holds nothing there, and funds it. */
async function isolatedOn(trader: Trader, id: number) {
  await resultOf(trader, (use, clientOrderId, expiresAt) =>
    margin.setMarginMode(
      {
        ...keyedCall(trader, use, id, clientOrderId, expiresAt),
        poolPages: [],
      },
      true,
    ),
  );
  await resultOf(trader, (use, clientOrderId, expiresAt) =>
    margin.moveIsolated(
      {
        ...keyedCall(trader, use, id, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: [],
      },
      TAKER_FUND,
    ),
  );
}

/** The seats of a market's rows: each at eleven positions, its twelfth slot `id`'s. */
async function rigOf(id: number, extended: boolean): Promise<Rig> {
  const all = await seats(ARMING + MOST_REMOVALS + 2, SEAT_COLLATERAL);
  await roomForEvery(all);
  const rig: Rig = {
    id,
    extended,
    steps: extended ? STEPS_WITH_EXTENSION : STEPS_WITHOUT,
    arming: all.slice(0, ARMING),
    removable: all.slice(ARMING, ARMING + MOST_REMOVALS),
    taker: all[ARMING + MOST_REMOVALS],
    isolated: all[ARMING + MOST_REMOVALS + 1],
  };
  await isolatedOn(rig.isolated, id);
  for (const other of OTHERS) await eachBoughtOne(all, other);
  await eachBoughtOne(rig.removable, id);
  return rig;
}

/** Marks every market the story trades at its price, so none ages past what may act. */
async function refreshed() {
  for (const id of [...OTHERS, X, Y]) {
    await pricedAt(id, PRICE, story.pages, story.extended.includes(id));
  }
}

async function bestEffortRoom(id: number, wanted: number) {
  const all = await ledgerSeats();
  for (;;) {
    const data = await throughThePort(nextAddresses.heap(id));
    const { capacity } = await heap(id);
    if (capacity - 2 * all - heapBestEffortOf(data) >= wanted) return;
    await send(rollup, next.growHeap(admin.publicKey, id), admin);
  }
}

/**
 * Rests `count` bids on the rig's market that the next order reaching them removes for
 * `reason`, `makes` doing what makes them removable and `undone` taking it back. A
 * `self_trade` bid is `taker`'s own; every other rests with one of the removable makers.
 */
async function removableBids(
  rig: Rig,
  reason: Reason,
  count: number,
  taker: Trader,
) {
  const makers = rig.removable.slice(0, count);
  const price = reason === "band" ? BANDED : REMOVABLE;
  const expiry = BigInt(await rollupNow()) + EXPIRES_IN;
  if (reason === "position_cap") {
    for (const maker of makers) {
      const short = CAPPED - (await heldOn(maker, rig.id));
      if (short > 0n) await bought(maker, rig.id, short);
    }
  }
  for (let at = 0; at < count; at += 1) {
    const maker = reason === "self_trade" ? taker : makers[at];
    await rests(maker, rig.id, {
      ...restingBid(price, ONE),
      ...(reason === "expired" ? { expiry } : {}),
    });
  }
  const capped = (positionCap: bigint) =>
    updatingMarket(rig.id, { positionCap }, rig.extended);
  const blocked = async (block: boolean) => {
    for (const maker of makers) {
      await send(
        rollup,
        next.setSeatAccess(
          admin.publicKey,
          maker.owner.publicKey,
          0n,
          block,
          POOL_PAGE_NUMBERS,
        ),
        admin,
      );
    }
  };
  return {
    makes: async () => {
      if (reason === "expired") {
        await until(
          async () => BigInt(await rollupNow()) > expiry,
          "the bids to expire",
          90_000,
          1_000,
        );
      }
      if (reason === "barred") await blocked(true);
      if (reason === "position_cap") await capped(CAPPED);
      if (reason === "band") {
        await pricedAt(rig.id, BAND_MARK, story.pages, rig.extended);
      }
    },
    limit: reason === "band" ? BAND_MARK : PRICE,
    undone: async () => {
      if (reason === "barred") await blocked(false);
      if (reason === "position_cap") await capped(LIMITS.positionCap);
      if (reason === "band") {
        await pricedAt(rig.id, PRICE, story.pages, rig.extended);
      }
      for (const maker of [...makers, taker]) {
        await cancelledAll(maker, rig.id);
      }
    },
  };
}

/** The isolated taker flat on the rig's market with eight stale armed records, its list full. */
async function withEightStale(rig: Rig) {
  const taker = rig.isolated;
  await flat(taker, rig.id);
  await bought(taker, rig.id, ONE);
  await set(taker, rig.id, longStops(90_000n));
  await rests(story.dealer, rig.id, restingBid(PRICE, ONE));
  expect((await ordered(taker, rig.id, ioc(SIDE.ask, ONE))).filled).to.equal(
    ONE,
  );
}

/** `count` arming makers of the rig, flat, each resting three lots with eight parked exits. */
async function armingRested(rig: Rig, count: number) {
  await flattened(rig.arming, rig.id);
  for (const [at, maker] of rig.arming.slice(0, count).entries()) {
    await openedOneResting(
      maker,
      rig.id,
      PRICE + 100n * BigInt(at + 1),
      quarters(),
    );
  }
}

/** The freeze row: `removals` removable bids ahead of `makers` arming makers, a taker with eight exits and eight stale ones. */
async function combinedRow(rig: Rig, removals: number, makers: number) {
  await refreshed();
  await withEightStale(rig);
  await armingRested(rig, makers);
  const removable = await removableBids(
    rig,
    story.costliest,
    removals,
    rig.isolated,
  );
  await removable.makes();
  const fills = Math.min(makers, Math.floor((rig.steps - removals) / 2));
  const market = rig.extended ? "with_extension" : "without_extension";
  const call = await measuredPlace(
    `row.${market}.removals_${removals}_${story.costliest}.fills_${fills}.exits_8.stale_8`,
    rig.isolated,
    rig.id,
    ioc(SIDE.ask, RESTED_LOTS * BigInt(makers), removable.limit),
    shortStops(),
  );
  expect(call.results[0].filled, "the fills of the step bound").to.equal(
    RESTED_LOTS * BigInt(fills),
  );
  await removable.undone();
  for (const maker of rig.arming) await cancelledAll(maker, rig.id);
}

describe("the compute of each kind of metered work, alone and combined", () => {
  before(async function () {
    this.timeout(7_200_000);
    story.gates = await gatesOnChain();
    story.costliest = "expired";
    await featuring(story.gates | SESSIONS | SHARED_BUDGET);
    await createdMarkets([X, Y, Z, ...OTHERS], LIMITS);
    story.pages = riskPagesOf(await perpsOnChain());
    story.extended = [];
    await refreshed();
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
    await exitsOpened(story.gates | SESSIONS | SHARED_BUDGET | ISOLATED_MARGIN);
    await bestEffortRoom(X, 40 * EXIT_LIMIT);
    await bestEffortRoom(Y, DEPTHS[DEPTHS.length - 1] + 40 * EXIT_LIMIT);
    story.dealer = await seatedWith(DEALER_COLLATERAL);
    story.sponsor = await seatedWith(DEALER_COLLATERAL);
    await roomForEvery([story.dealer, story.sponsor]);
    story.x = await rigOf(X, true);
    story.y = await rigOf(Y, false);
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("an order that fills nothing, the heap named, a trader's and the vault's", async function () {
    this.timeout(1_800_000);
    await refreshed();
    await measuredPlace(
      "place.fills_nothing",
      story.x.taker,
      X,
      ioc(SIDE.ask, ONE),
    );

    const bot = Keypair.generate();
    await send(rollup, vault.setBot(admin.publicKey, bot.publicKey), admin);
    await pricedAt(VAULT_MARKET, VAULT_PRICE, story.pages);
    const signature = await sentOnRollup(
      [
        ComputeBudgetProgram.setComputeUnitLimit({ units: MAX_COMPUTE_UNITS }),
        vault.vaultPlace(
          {
            botKey: bot.publicKey,
            expiresAt: BigInt(await rollupNow()) + 60n,
            clientOrderId: BigInt(await rollupNow()),
            marketId: VAULT_MARKET,
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
            withHeap: heapedMarkets.has(VAULT_MARKET),
          },
          ioc(SIDE.bid, ONE, (VAULT_PRICE * 97n) / 100n),
        ),
      ],
      admin,
      [bot],
    );
    computeLine("vault_place.fills_nothing", await computeUnits(signature));
  });

  it("heap inserts, a removal, a reused entry and a retry move with 0, 64 and 512 entries under them", async function () {
    this.timeout(7_200_000);
    await refreshed();
    const probe = await seatedWith(LIGHT_COLLATERAL);
    await roomOnHomePage(probe, ROOM_EACH);
    await bought(probe, Y, ONE);
    let under = 0;
    for (const depth of DEPTHS) {
      const fillers = await seats((depth - under) / 8, LIGHT_COLLATERAL);
      await roomForEvery(fillers);
      if (fillers.length > 0) await eachBoughtOne(fillers, Y);
      for (const [at, filler] of fillers.entries()) {
        await set(filler, Y, longStops(80_000n - 100n * BigInt(under + at)));
      }
      under = depth;
      await refreshed();
      const root = () => [spec(EXIT_KIND.stopLoss, STOP)];
      const first = await set(probe, Y, root());
      computeLine(`heap.insert_root.under_${depth}`, first.units);
      const [handle] = first.handles;
      const cancel = await resultsOnRollupOf(
        probe,
        (...keyed) => next.cancelTrigger(callOn(probe, Y, keyed), handle),
        1,
      );
      computeLine(
        `heap.remove_root.under_${depth}`,
        await computeUnits(cancel.signature),
      );
      const reused = await set(probe, Y, root());
      computeLine(`heap.insert_reused.under_${depth}`, reused.units);
      await pricedAt(Y, 98_500n, story.pages);
      await firing(`heap.retry_move.under_${depth}`, story.y);
      await resultOf(probe, (...keyed) =>
        next.cancelTrigger(callOn(probe, Y, keyed), reused.handles[0]),
      );
      await refreshed();
    }
  });

  it("an order that parks eight exits, one that makes eight at once, and the fill that arms eight beside one that arms none", async function () {
    this.timeout(1_800_000);
    await refreshed();
    const [waiting, bare] = story.x.arming;
    const { taker } = story.x;
    const parked = await openedOneResting(waiting, X, PRICE + 100n, quarters());
    computeLine("attach.parks_8", parked.units);
    await measuredPlace(
      "fill.arms_8",
      taker,
      X,
      ioc(SIDE.ask, RESTED_LOTS, PRICE + 100n),
    );
    await openedOneResting(bare, X, PRICE + 200n, []);
    await measuredPlace(
      "fill.no_exits",
      taker,
      X,
      ioc(SIDE.ask, RESTED_LOTS, PRICE + 200n),
    );
    await flat(taker, X);
    await rests(story.dealer, X, offer(PRICE, 4n));
    await measuredPlace(
      "attach.makes_8_filled_at_once",
      taker,
      X,
      ioc(SIDE.bid, 4n),
      longExits(),
    );
    await flat(taker, X);
  });

  it("a removal of each reason, each by itself, beside a fill with dust and a shared remainder", async function () {
    this.timeout(3_600_000);
    await refreshed();
    const { taker } = story.x;
    await flat(taker, X);
    const single = (
      await measuredPlace(
        "remove.baseline_no_removal",
        taker,
        X,
        ioc(SIDE.ask, ONE),
      )
    ).units;
    let most = 0;
    for (const reason of REASONS) {
      const removable = await removableBids(story.x, reason, 1, taker);
      await removable.makes();
      const call = await measuredPlace(
        `remove.${reason}`,
        taker,
        X,
        ioc(SIDE.ask, ONE, removable.limit),
      );
      expect(call.results[0].filled, reason).to.equal(0n);
      await removable.undone();
      if (call.units - single > most) {
        most = call.units - single;
        story.costliest = reason;
      }
    }
    console.log(`      the costliest removal reached: ${story.costliest}`);

    const maker = story.x.removable[0];
    await rests(maker, X, restingBid(99_000n, 2n));
    await measuredPlace("remove.dust", taker, X, ioc(SIDE.ask, ONE, 99_000n));
    await flat(taker, X);

    const house = await seatedWith(SEAT_COLLATERAL);
    await roomForEvery([house]);
    await send(
      rollup,
      vault.enableSharedBudget(admin.publicKey, house.seat, PRICE * 20n),
      admin,
    );
    const quoted = async () => {
      const result = await resultOf(house, (...keyed) =>
        vault.placeSharedOrder(
          callOn(house, X, keyed),
          house.seat,
          restingBid(PRICE, 2n),
        ),
      );
      expect(result.status).to.equal(RESULT_STATUS.rested);
    };
    await quoted();
    await measuredPlace(
      "remove.shared_remainder",
      taker,
      X,
      ioc(SIDE.ask, ONE),
    );
    await flat(taker, X);

    const seller = await seatedWith(SEAT_COLLATERAL);
    await roomForEvery([seller]);
    await updatingMarket(Z, { maxPriceAge: 20n });
    await pricedAt(Z, PRICE, story.pages);
    await rests(seller, Z, offer(PRICE, ONE));
    expect((await ordered(house, Z, bid(PRICE, ONE))).filled).to.equal(ONE);
    await quoted();
    const stale = BigInt(await rollupNow()) + 21n;
    await until(
      async () => BigInt(await rollupNow()) > stale,
      "the mark of the house seat's other market to age",
    );
    await measuredPlace(
      "remove.shared_clip_zero",
      taker,
      X,
      ioc(SIDE.ask, ONE),
    );
  });

  it("reduce-only fills that each hold back or skip a wall, and fills that arm or only shrink", async function () {
    this.timeout(3_600_000);
    await refreshed();
    const taker = story.x.taker;
    const makers = story.x.arming.slice(0, 5);
    const sold = RESTED_LOTS * BigInt(makers.length);
    await flattened(makers, X);
    await flat(taker, X);
    await bought(taker, X, sold);
    await armingRested(story.x, makers.length);
    const closing = (lots: bigint): OrderInput => ({
      ...ioc(SIDE.ask, lots),
      reduceOnly: true,
    });
    await measuredPlace(
      "reduce_only.open.fills_5_arming",
      taker,
      X,
      closing(sold),
    );

    await bought(taker, X, sold);
    await flattened(makers, X);
    for (const [at, maker] of makers.entries()) {
      const resting = await placing(
        maker,
        X,
        restingBid(PRICE + 100n * BigInt(at), BID_LOTS),
        quarters(),
      );
      expect(resting.results[0].status).to.equal(RESULT_STATUS.rested);
      await rests(story.dealer, X, restingBid(PRICE + 700n, RESTED_LOTS));
      expect(
        (await ordered(maker, X, ioc(SIDE.ask, RESTED_LOTS, PRICE + 700n)))
          .filled,
      ).to.equal(RESTED_LOTS);
    }
    await restricting(X, 2);
    await measuredPlace(
      "reduce_only.stopped.fills_5_shrinking",
      taker,
      X,
      closing(sold),
    );
    await refreshed();
    for (const maker of makers) await cancelledAll(maker, X);

    const [wall, other, short] = story.x.removable;
    await flat(wall, X);
    await flat(other, X);
    await flat(short, X);
    await rests(story.dealer, X, restingBid(PRICE, 3n));
    expect((await ordered(short, X, ioc(SIDE.ask, 3n))).filled).to.equal(3n);
    for (let at = 0; at < 3; at += 1) {
      await rests(short, X, restingBid(PRICE, ONE));
    }
    await bought(taker, X, 3n);
    const through = async (label: string) => {
      await restricting(X, 2);
      const call = await measuredPlace(label, taker, X, closing(ONE));
      expect(call.results[0].filled, label).to.equal(ONE);
      await refreshed();
    };
    await through("hold.none");
    for (let at = 0; at < 10; at += 1) {
      await rests(wall, X, restingBid(PRICE + 500n, ONE));
    }
    await through("hold.10");
    for (let at = 0; at < 10; at += 1) {
      await rests(other, X, restingBid(PRICE + 400n, ONE));
    }
    await through("hold.10.skip.10");
    await cancelledAll(wall, X);
    await cancelledAll(other, X);
    await cancelledAll(short, X);
  });

  it("the freeze rows with an extension: one removal and six arming makers, and removals and one fill", async function () {
    this.timeout(7_200_000);
    await combinedRow(story.x, 1, ARMING);
    await combinedRow(story.x, story.x.steps - 2, 1);
  });

  it("the freeze rows without an extension: one removal and six arming makers, and removals and one fill", async function () {
    this.timeout(7_200_000);
    await combinedRow(story.y, 1, ARMING);
    await combinedRow(story.y, story.y.steps - 2, 1);
  });

  it("a fire pass of one fire: five arming makers beside four promotions and eight stale pops, ten holds, and ten removals", async function () {
    this.timeout(7_200_000);
    await refreshed();
    const rig = story.y;
    await flattened([...rig.arming, ...rig.removable], Y);
    const retried = await seats(4, LIGHT_COLLATERAL);
    const stale = await seats(8, LIGHT_COLLATERAL);
    await roomForEvery([...retried, ...stale]);
    for (const trader of retried) {
      await bought(trader, Y, ONE);
      await set(trader, Y, [spec(EXIT_KIND.stopLoss, 95_000n)]);
    }
    await pricedAt(Y, 94_000n, story.pages);
    for (let at = 0; at < retried.length; at += 1) {
      await sweptUnits([
        next.fireTriggers(Y, 1, story.pages, POOL_PAGE_NUMBERS),
      ]);
    }
    await refreshed();

    const holder = rig.taker;
    await flat(holder, Y);
    const lots = 5n * BID_LOTS;
    await bought(holder, Y, lots);
    await set(holder, Y, [spec(EXIT_KIND.stopLoss, STOP)]);
    for (const trader of stale) {
      await bought(trader, Y, ONE);
      await set(trader, Y, [
        spec(EXIT_KIND.stopLoss, 99_500n),
        spec(EXIT_KIND.takeProfit, 101_000n),
      ]);
    }
    await rests(story.dealer, Y, restingBid(PRICE, BigInt(stale.length)));
    for (const trader of stale) {
      expect((await ordered(trader, Y, ioc(SIDE.ask, ONE))).filled).to.equal(
        ONE,
      );
    }
    for (const maker of rig.arming.slice(0, 5)) {
      const resting = await placing(
        maker,
        Y,
        restingBid(98_000n, BID_LOTS),
        longExits(),
      );
      expect(resting.results[0].status).to.equal(RESULT_STATUS.rested);
    }
    await pricedAt(Y, 98_000n, story.pages);
    await firing("fire.fills_5_arming.promotions_4.stale_8", rig);
    expect(await heldOn(holder, Y), "the fired order closed").to.equal(0n);
    await refreshed();

    const [wall, short] = await seats(2, SEAT_COLLATERAL);
    await roomForEvery([wall, short]);
    for (const maker of rig.arming) await cancelledAll(maker, Y);
    await rests(story.dealer, Y, restingBid(PRICE, ONE));
    expect((await ordered(short, Y, ioc(SIDE.ask, ONE))).filled).to.equal(ONE);
    await bought(holder, Y, ONE);
    await set(holder, Y, [spec(EXIT_KIND.stopLoss, STOP)]);
    for (let at = 0; at < 10; at += 1) {
      await rests(wall, Y, restingBid(98_500n, ONE));
    }
    await rests(short, Y, restingBid(98_000n, ONE));
    await pricedAt(Y, 98_500n, story.pages);
    await restricting(Y, 2);
    await firing("fire.stopped.holds_10", rig);
    expect(await heldOn(holder, Y), "closed through the wall").to.equal(0n);
    await refreshed();
    await cancelledAll(wall, Y);

    await flat(holder, Y);
    await bought(holder, Y, ONE);
    await set(holder, Y, [spec(EXIT_KIND.stopLoss, STOP)]);
    const removable = await removableBids(rig, story.costliest, 10, holder);
    await rests(short, Y, restingBid(98_000n, ONE));
    await removable.makes();
    if (story.costliest !== "band") {
      await pricedAt(Y, 98_500n, story.pages);
    }
    await firing(`fire.removals_10_${story.costliest}`, rig);
    await removable.undone();
  });

  it("a reap of eight stale armed records, and seven reaps in one transaction", async function () {
    this.timeout(3_600_000);
    await refreshed();
    const traders = await seats(8, LIGHT_COLLATERAL);
    await roomForEvery(traders);
    for (const trader of traders) {
      await bought(trader, X, ONE);
      await set(trader, X, longStops(90_000n));
      await rests(story.dealer, X, restingBid(PRICE, ONE));
      expect((await ordered(trader, X, ioc(SIDE.ask, ONE))).filled).to.equal(
        ONE,
      );
    }
    const [first, ...seven] = traders;
    computeLine("reap.stale_8", await sweptUnits([reaping(first, X)]));
    computeLine(
      "reap.seven_in_one_transaction",
      await sweptUnits(seven.map((trader) => reaping(trader, X))),
    );
  });

  it("measured nothing over the ceiling", () => {
    withinCeiling();
  });
});
