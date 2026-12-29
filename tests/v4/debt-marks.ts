/**
 * Takeovers and settlements that leave a debt on a leg that may still act
 * (docs/next-layout/08-loss-bounds.md, 4.5), under the profit wait, and the compute
 * they take at twelve positions. Twelve markets with no taker fee, one of them with an
 * extension. A dealer offers each at 151,000; twenty seats buy 7 lots of each and stay
 * solvent, and four targets buy 7 lots of ten, 21 of SWEPT and 28 of ANCHOR. Every mark
 * then falls to 130,000, which leaves the targets below zero and the others well above
 * maintenance. A liquidation that names a risk page read only is refused before any seat
 * is valued. Range and account-wide sweeps then take one lot of SWEPT from each target a
 * call, which arms the owing mark of all twelve markets, and every call is measured with
 * at least 20,000 units to spare. Last, the market with the extension is wound down and
 * settled in ranges, and the largest range of twelve-position seats that lands is
 * reported. Runs after the bots, through `make test-debt-marks`; it leaves the profit
 * wait on.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  GROUP_CAPS,
  HOUSE_FIRST,
  LAUNCH_SIZING,
  LIQUIDATION_STATUS,
  MAX_COMPUTE_UNITS,
  MAX_POSITIONS,
  MIN_DEAD_AFTER,
  MIN_PROFIT_WAIT,
  POOL_GROW_SLOTS,
  POOL_PAGE_NUMBERS,
  PROFIT_WAIT,
  SIZING,
  WIND_DOWN,
  decodePoolPage,
  decodePriceFeed,
  homePageOf,
  marketExtAddress,
  marketsWithExt,
  settleWoundDownRange,
  startWindDown,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  afterAccountsCall,
  sweepOf,
  type AccountsLane,
} from "../../ops/keeper-accounts";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  isComputeFailure,
  restOfRange,
  worstPriceFor,
  type SeatRange,
} from "../../ops/upkeep";
import {
  PROGRAM_ID,
  addresses,
  admin,
  computeUnits,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  USD,
  attempted,
  limits,
  refuses,
  stranger,
  type Trader,
} from "../orderbook/world";
import { bid, measured, offer, reportedUnits } from "./markets";
import {
  createdMarkets,
  featuring,
  inBatches,
  onMarket,
  pricedAt,
} from "./pool-on";
import { perpsOnChain } from "./protection-support";
import { pageOf } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  resultOf,
  riskRowOnChain,
  type KeyedBuild,
} from "./tracer";

const MARKETS = [10, 11, 12, 13, 14, 15, 16, 18, 19, 41, 42, 43];
/** The market every sweep takes over on, the one the targets lose most on, and the one wound down. */
const [SWEPT, ANCHOR, ENDED] = MARKETS;
const ENTRY = 150_000n;
const ASK = 151_000n;
const FALLEN = 130_000n;
const LOTS = 7n;
const SWEPT_LOTS = 21n;
const ANCHOR_LOTS = 28n;
const PASSERS = 20;
const TARGETS = 4;
const PASSER_COLLATERAL = 4n * USD;
/** Above the initial margin of 119 lots bought at 151,000, below their loss of 21,000 a lot at 130,000. */
const TARGET_COLLATERAL = 2n * USD;
const DEALER_COLLATERAL = 100n * USD;
const LIQUIDATOR_COLLATERAL = 60n * USD;
const TAKEOVERS_PER_CALL = 4;
/** What every measured call must leave under the most a transaction may have. */
const HEADROOM = 20_000;
const BATCH = 8;
const MARKET_LIMITS = limits({ takerFeeBps: 0, maxPriceAge: 3_600n });

const story = {} as {
  pages: number[];
  extended: number[];
  passers: Trader[];
  targets: Trader[];
  liquidator: Trader;
};

const ordered = (trader: Trader, id: number, sample: OrderInput) =>
  resultOf(trader, (...call) =>
    next.placeOrder(
      onMarket(trader, id, story.pages, story.extended, call),
      sample,
    ),
  );

const lotsOf = (seat: Trader, id: number) => {
  if (!story.targets.includes(seat)) return LOTS;
  if (id === SWEPT) return SWEPT_LOTS;
  return id === ANCHOR ? ANCHOR_LOTS : LOTS;
};

/** Grows each seat's home page until it has a slot for every position past the four inline. */
async function roomInThePool(seats: Trader[]): Promise<void> {
  const needed = new Map<number, number>();
  for (const { seat } of seats) {
    const page = homePageOf(seat);
    needed.set(page, (needed.get(page) ?? 0) + MAX_POSITIONS - 4);
  }
  for (const [page, slots] of needed) {
    const free = async () => {
      const held = decodePoolPage(
        await throughThePort(nextAddresses.poolPage(page)),
      );
      return held.free - held.reserve;
    };
    while ((await free()) < slots) {
      await send(
        rollup,
        next.growPoolPage(admin.publicKey, page, POOL_GROW_SLOTS),
        admin,
      );
    }
  }
}

/** The seats a range call names to reach every target: the last `passed` passers and the targets. */
const rangeOver = (passed: number): SeatRange => {
  const seats = [...story.passers.slice(PASSERS - passed), ...story.targets];
  const start = Math.min(...seats.map(({ seat }) => seat));
  const end = Math.max(...seats.map(({ seat }) => seat)) + 1;
  return { start, count: end - start };
};

const liquidationCall = (
  ...[use, clientOrderId, expiresAt]: Parameters<KeyedBuild>
) => ({
  ...keyedCall(story.liquidator, use, SWEPT, clientOrderId, expiresAt),
  riskPages: story.pages,
  poolPages: POOL_PAGE_NUMBERS,
});

/** Sends one sweep call, reports its compute and checks the headroom it left. */
async function measuredSweep(name: string, build: KeyedBuild) {
  const swept = await measured(story.liquidator, build);
  await reportedUnits(
    `${name}, ${swept.result.code} takeovers, ${swept.accounts} accounts`,
    swept.signature,
  );
  expect(await computeUnits(swept.signature), name).to.be.at.most(
    MAX_COMPUTE_UNITS - HEADROOM,
  );
  return swept.result;
}

async function expectArmed(): Promise<void> {
  for (const id of MARKETS) {
    expect((await riskRowOnChain(id)).owing, `market ${id}`).to.equal(1);
  }
}

describe("debts left on legs that may still act, under the profit wait", () => {
  before(async function () {
    this.timeout(1_800_000);
    const base =
      (await gatesOnChain()) & ~(SIZING | GROUP_CAPS | PROFIT_WAIT | WIND_DOWN);
    expect(base & HOUSE_FIRST, "the house takes nothing").to.equal(0);
    await featuring(base);
    await createdMarkets(MARKETS, MARKET_LIMITS);
    story.pages = riskPagesOf(await perpsOnChain());
    story.extended = [];
    for (const id of MARKETS) await pricedAt(id, ENTRY, story.pages);
    await send(
      rollup,
      next.attachMarketExt(
        admin.publicKey,
        ENDED,
        {
          assetClass: ASSET_CLASS.crypto,
          baseMicroBp: 1_250_000,
          skewMaxMicroBp: 3_000_000,
          scaleAtoms: 1_000_000_000_000n,
          multPpm: 500_000,
        },
        POOL_PAGE_NUMBERS,
      ),
      admin,
    );
    story.extended = marketsWithExt(
      await throughThePort(nextAddresses.root4),
    ).filter((id) => id === ENDED);
    await pricedAt(ENDED, ENTRY, story.pages, true);

    const dealer = await seatedWith(DEALER_COLLATERAL);
    story.liquidator = await seatedWith(LIQUIDATOR_COLLATERAL);
    story.passers = [];
    story.targets = [];
    while (story.passers.length < PASSERS) {
      story.passers.push(await seatedWith(PASSER_COLLATERAL));
    }
    while (story.targets.length < TARGETS) {
      story.targets.push(await seatedWith(TARGET_COLLATERAL));
    }
    const buyers = [...story.passers, ...story.targets];
    await roomInThePool([dealer, story.liquidator, ...buyers]);
    for (const id of MARKETS) {
      const offered = buyers.reduce((sum, seat) => sum + lotsOf(seat, id), 0n);
      await ordered(dealer, id, offer(ASK, offered));
      await inBatches(buyers, BATCH, async (seat) => {
        const lots = lotsOf(seat, id);
        expect(
          (await ordered(seat, id, bid(ASK, lots))).filled,
          `seat ${seat.seat} on ${id}`,
        ).to.equal(lots);
      });
    }

    await send(rollup, next.setSizing(admin.publicKey, LAUNCH_SIZING), admin);
    await send(
      rollup,
      next.setLossSettings(admin.publicKey, MIN_PROFIT_WAIT, MIN_DEAD_AFTER),
      admin,
    );
    let gates = base;
    for (const bit of [SIZING, GROUP_CAPS, PROFIT_WAIT, WIND_DOWN]) {
      gates |= bit;
      await featuring(gates);
    }
    for (const id of MARKETS) {
      await pricedAt(id, FALLEN, story.pages, id === ENDED);
    }
  });

  it("refuses a liquidation of a solvent seat that names a risk page read only, and finds nothing to take with the page writable", async () => {
    const [solvent] = story.passers;
    const unswept = story.pages.find((page) => page !== pageOf(SWEPT))!;
    const liquidating =
      (writable: boolean): KeyedBuild =>
      (...keyed) => {
        const built = next.liquidate(
          liquidationCall(...keyed),
          solvent.seat,
          1n,
          worstPriceFor(FALLEN),
        );
        if (!writable) {
          const page = built.keys.find(({ pubkey }) =>
            pubkey.equals(nextAddresses.riskPage(unswept)),
          )!;
          page.isWritable = false;
        }
        return built;
      };
    await refuses(
      attempted(story.liquidator, liquidating(false)),
      "DebtMarkUnnamed",
    );
    const { result } = await measured(story.liquidator, liquidating(true));
    expect(result.status).to.equal(LIQUIDATION_STATUS.nothingToLiquidate);
  });

  it("takes a lot from each target in range calls that pass twelve-position seats first, arming all twelve markets", async function () {
    this.timeout(600_000);
    for (const passed of [PASSERS, 17, 15, 13]) {
      let range: SeatRange | null = rangeOver(passed);
      let taken = 0;
      while (range !== null) {
        const { start, count } = range;
        const result = await measuredSweep(
          `liquidate_range_v4 over ${passed} twelve-position passes and ${TARGETS} bankrupt targets, from seat ${start}`,
          (...keyed) =>
            next.liquidateRange(liquidationCall(...keyed), {
              start,
              count,
              size: 1n,
              worstPrice: worstPriceFor(FALLEN),
              maxTakeovers: TAKEOVERS_PER_CALL,
            }),
        );
        taken += result.code;
        range = restOfRange(range, result);
      }
      expect(taken, `after ${passed} passes`).to.equal(TARGETS);
    }
    await expectArmed();
  });

  it("does the same by the account-wide sweep", async function () {
    this.timeout(600_000);
    const run = rangeOver(PASSERS);
    let lane: AccountsLane | null = { ...run, fromMarket: 0, acting: SWEPT };
    let taken = 0;
    while (lane !== null) {
      const sweeping = lane;
      const result = await measuredSweep(
        `liquidate_accounts_v4 over twelve-position passes and ${TARGETS} bankrupt targets, from seat ${sweeping.start}`,
        (...keyed) =>
          next.liquidateAccounts(
            liquidationCall(...keyed),
            sweepOf(sweeping, 1n, worstPriceFor(FALLEN), TAKEOVERS_PER_CALL),
          ),
      );
      taken += result.code;
      lane = afterAccountsCall(sweeping, result, [SWEPT]);
    }
    expect(taken).to.equal(TARGETS);
    await expectArmed();
  });

  it("settles the wound-down market over twelve-leg seats, reporting the largest range that lands", async function () {
    this.timeout(600_000);
    const silentSince = BigInt(await rollupNow()) - 3_660n;
    await send(
      rollup,
      next.resetPrice(admin.publicKey, ENDED, FALLEN, silentSince, true),
      admin,
    );
    await send(
      rollup,
      startWindDown(ENDED, FALLEN, {
        starter: admin.publicKey,
        oraclePrice: decodePriceFeed(
          await throughThePort(addresses.priceFeed(ENDED)),
        ).binding.account,
        programId: PROGRAM_ID,
      }),
      admin,
    );
    expect(
      await throughThePort(marketExtAddress(PROGRAM_ID, ENDED)),
    ).to.not.equal(null);
    const all = rangeOver(PASSERS);
    let count = all.count;
    for (;;) {
      const sent = await send(
        rollup,
        settleWoundDownRange(ENDED, all.start + all.count - count, count, {
          riskPages: story.pages,
          poolPages: POOL_PAGE_NUMBERS,
          programId: PROGRAM_ID,
        }),
        stranger,
      ).then(
        (signature) => ({ signature, failure: null }),
        (error: Error) => ({ signature: null, failure: error.message }),
      );
      if (sent.signature !== null) {
        await reportedUnits(
          `settle_wound_down_range_v4 over ${count} twelve-position seats, the largest of a halving search from ${all.count}`,
          sent.signature,
        );
        break;
      }
      expect(isComputeFailure(sent.failure), sent.failure).to.equal(true);
      expect(count, "one seat always lands").to.be.above(1);
      count = Math.ceil(count / 2);
    }
  });
});
