/**
 * A seat with a leg on a closed market and a losing leg on an open one, and the keeper's
 * account-wide pass over it (`liquidate_accounts_v4`;
 * docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.8, and
 * docs/next-layout/08-loss-bounds.md, 6.1). Two markets with no taker
 * fee and a quarter of each liquidation penalty to the insurance seat: L, open, and C, a
 * stock market with an extension. The victim is long 10 lots on each at 100,000 with
 * 220,000 of collateral. C closes with its mark fresh and then goes stale, so the only
 * mark a liquidation may value the C leg at is its frozen mark, 100,000, and no call may
 * act on C. L falls to 80,000: valued at the frozen mark the account holds 20,000 against
 * 90,000 of maintenance. The pass takes the whole L leg at 79,200 (a penalty of 800 a
 * lot, 2,000 of it to the insurance seat) and leaves the C leg as it was. C opens again
 * at 100,000: the pass, started on L, is named to C and takes the C leg at 99,000 (a
 * penalty of 1,000 a lot, 2,500 to the insurance seat). Every figure is exact, and the
 * seats' collateral plus their quote on both markets is the same before and after.
 * Runs after the bots, through `make test-closed-leg`.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  LIQUIDATION_STATUS,
  MAX_COMPUTE_UNITS,
  NEW_FUNDING,
  GROUP_CAPS,
  HOUSE_FIRST,
  SESSION,
  SESSIONS,
  accountsCursor,
  decodeRoot4,
  marketsWithExt,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  afterAccountsCall,
  sweepOf,
  type AccountsLane,
} from "../../ops/keeper-accounts";
import { riskPagesOf } from "../../ops/keeper-layout";
import { worstPriceFor } from "../../ops/upkeep";
import {
  admin,
  computeUnits,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import { limits, type Trader } from "../orderbook/world";
import { bid, measured, offer, reportedUnits, reserves } from "./markets";
import {
  createdMarkets,
  featuring,
  holdings,
  onMarket,
  pricedAt,
  updatingMarket,
} from "./pool-on";
import { perpsOnChain } from "./protection-support";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  next,
  nextAddresses,
  resultOf,
  riskRowOnChain,
} from "./tracer";

const L = 37;
const C = 38;
const ENTRY = 100_000n;
const FALLEN = 80_000n;
const LOTS = 10n;
const VICTIM_COLLATERAL = 220_000n;
const MAKER_COLLATERAL = 1_000_000n;
const LIQUIDATOR_COLLATERAL = 2_000_000n;
/** C's price age once closed: its mark goes stale this many seconds after the close. */
const CLOSED_PRICE_AGE = 5n;
const OPEN_PRICE_AGE = 3_600n;
const TAKEOVERS_PER_CALL = 4;
const LIMITS = limits({ takerFeeBps: 0, liqInsuranceShareBps: 2_500 });

/** The L leg taken at 80,000 less 1% (800 a lot); the victim keeps 220,000 - 1,000,000 + 792,000. */
const L_PRICE = 79_200n;
const VICTIM_AFTER_L = 12_000n;
const INSURANCE_FROM_L = 2_000n;
/** The C leg taken at 100,000 less 1% (1,000 a lot, under the 1,200 its equity pays); the victim keeps 12,000 - 1,000,000 + 990,000. */
const C_PRICE = 99_000n;
const VICTIM_AFTER_C = 2_000n;
const INSURANCE_FROM_C = 2_500n;

type Swept = {
  acting: number;
  takeovers: number;
  lots: bigint;
  named: boolean;
  nextMarket: number;
};

const story = {} as {
  gates: number;
  pages: number[];
  extended: number[];
  maker: Trader;
  victim: Trader;
  liquidator: Trader;
  insurance: bigint;
  fees: bigint;
};

const ordered = (trader: Trader, id: number, sample: OrderInput) =>
  resultOf(trader, (...call) =>
    next.placeOrder(
      onMarket(trader, id, story.pages, story.extended, call),
      sample,
    ),
  );

/** One `liquidate_accounts_v4` call of `lane`, by the liquidator, at the acting market's mark. */
async function sweeping(lane: AccountsLane) {
  const { mark } = await riskRowOnChain(lane.acting);
  return measured(story.liquidator, (...call) =>
    next.liquidateAccounts(
      onMarket(
        story.liquidator,
        lane.acting,
        story.pages,
        story.extended,
        call,
      ),
      sweepOf(lane, LOTS, worstPriceFor(mark), TAKEOVERS_PER_CALL),
    ),
  );
}

/**
 * The keeper's pass over the victim's seat alone, as the keeper runs a lane: it starts
 * on the first of `usable` and goes where each call's cursor says, until the seat is done.
 */
async function passOverVictim(usable: number[]): Promise<Swept[]> {
  const calls: Swept[] = [];
  let lane: AccountsLane | null = {
    start: story.victim.seat,
    count: 1,
    fromMarket: 0,
    acting: usable[0],
  };
  while (lane !== null) {
    expect(calls.length, "the pass ends").to.be.below(usable.length + 1);
    const swept = await sweeping(lane);
    const units = await computeUnits(swept.signature);
    expect(units).to.be.at.most(MAX_COMPUTE_UNITS);
    await reportedUnits(
      `liquidate_accounts_v4 acting on ${lane.acting === L ? "the open market" : "the reopened market"}, a seat with a leg on each`,
      swept.signature,
    );
    const cursor = accountsCursor(swept.result.orderSeq);
    calls.push({
      acting: lane.acting,
      takeovers: swept.result.code,
      lots: swept.result.filled,
      named: cursor.named,
      nextMarket: cursor.nextMarket,
    });
    lane = afterAccountsCall(lane, swept.result, usable);
  }
  return calls;
}

/** The collateral plus the quote on both markets of every seat the story moves money between. */
async function moneyHeld(): Promise<bigint> {
  let total = 0n;
  for (const trader of [story.maker, story.victim, story.liquidator]) {
    const held = await holdings(trader.seat, [L, C]);
    total += held.collateral + held.legs[0].quote + held.legs[1].quote;
  }
  const { insurance, fees } = await reserves();
  return total + insurance + fees;
}

const leg = (base: bigint, quote: bigint) => ({ base, quote });

describe("a seat with a leg on a closed market, liquidated account-wide", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    expect(
      story.gates & (NEW_FUNDING | GROUP_CAPS | HOUSE_FIRST),
      "no funding clock runs, no group cap holds a leg back and the house takes nothing",
    ).to.equal(0);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).houseSeat,
      "no house seat",
    ).to.equal(null);
    await featuring(story.gates | SESSIONS);
    await createdMarkets([L, C], LIMITS);
    story.pages = riskPagesOf(await perpsOnChain());
    story.extended = [];
    await pricedAt(L, ENTRY, story.pages);
    await pricedAt(C, ENTRY, story.pages);
    await send(
      rollup,
      next.attachMarketExt(admin.publicKey, C, {
        assetClass: ASSET_CLASS.stock,
        baseMicroBp: 1_250_000,
        skewMaxMicroBp: 3_000_000,
        scaleAtoms: 1_000_000_000_000n,
        multPpm: 500_000,
      }),
      admin,
    );
    story.extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    expect(story.extended).to.include(C).and.not.include(L);
    story.maker = await seatedWith(MAKER_COLLATERAL);
    story.liquidator = await seatedWith(LIQUIDATOR_COLLATERAL);
    story.victim = await seatedWith(VICTIM_COLLATERAL);
    for (const id of [L, C]) {
      expect(
        (await ordered(story.maker, id, offer(ENTRY, LOTS))).filled,
      ).to.equal(0n);
      expect(
        (await ordered(story.victim, id, bid(ENTRY, LOTS))).filled,
      ).to.equal(LOTS);
    }
    ({ insurance: story.insurance, fees: story.fees } = await reserves());
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("opens with the victim long on both markets and the maker short, no fee taken", async () => {
    expect(await holdings(story.victim.seat, [L, C])).to.deep.equal({
      collateral: VICTIM_COLLATERAL,
      legs: [leg(LOTS, -ENTRY * LOTS), leg(LOTS, -ENTRY * LOTS)],
    });
    expect(await holdings(story.maker.seat, [L, C])).to.deep.equal({
      collateral: MAKER_COLLATERAL,
      legs: [leg(-LOTS, ENTRY * LOTS), leg(-LOTS, ENTRY * LOTS)],
    });
    expect(await moneyHeld()).to.equal(
      VICTIM_COLLATERAL +
        MAKER_COLLATERAL +
        LIQUIDATOR_COLLATERAL +
        story.insurance +
        story.fees,
    );
  });

  it("closes C with a fresh mark and lets that mark go stale: the frozen mark is all a liquidation may value the leg at", async () => {
    const closedAt = await pricedAt(C, ENTRY, story.pages, true, [
      next.setSession(admin.publicKey, C, SESSION.closed),
    ]);
    await updatingMarket(C, { maxPriceAge: CLOSED_PRICE_AGE }, true);
    await until(
      async () => BigInt(await rollupNow()) > closedAt + CLOSED_PRICE_AGE,
      "C's mark to go stale",
    );
    const row = await riskRowOnChain(C);
    expect(row.session).to.equal(SESSION.closed);
    expect(row.mark, "the frozen mark").to.equal(ENTRY);
    expect(row.publishTime).to.equal(closedAt);
    expect(
      row.sessionChangedAt - row.publishTime <= CLOSED_PRICE_AGE,
      "fresh when it closed",
    ).to.equal(true);
    expect(
      BigInt(await rollupNow()) - row.publishTime > CLOSED_PRICE_AGE,
      "stale now",
    ).to.equal(true);
  });

  it("refuses to act on the closed market while its mark is stale, and changes nothing", async () => {
    await pricedAt(L, FALLEN, story.pages);
    const before = await holdings(story.victim.seat, [L, C]);
    const stale = await sweeping({
      start: story.victim.seat,
      count: 1,
      fromMarket: 0,
      acting: C,
    });
    expect(stale.result.status).to.equal(LIQUIDATION_STATUS.stalePrice);
    expect(stale.result.code).to.equal(0);
    expect(await holdings(story.victim.seat, [L, C])).to.deep.equal(before);
    expect((await reserves()).insurance).to.equal(story.insurance);
  });

  it("takes the open leg whole, valuing the closed leg at its frozen mark, and leaves the closed leg as it was", async () => {
    const calls = await passOverVictim([L]);
    expect(calls).to.deep.equal([
      { acting: L, takeovers: 1, lots: LOTS, named: false, nextMarket: 0 },
    ]);
    expect(await holdings(story.victim.seat, [L, C])).to.deep.equal({
      collateral: VICTIM_AFTER_L,
      legs: [leg(0n, 0n), leg(LOTS, -ENTRY * LOTS)],
    });
    expect(await holdings(story.liquidator.seat, [L, C])).to.deep.equal({
      collateral: LIQUIDATOR_COLLATERAL - INSURANCE_FROM_L,
      legs: [leg(LOTS, -L_PRICE * LOTS), leg(0n, 0n)],
    });
    expect(await holdings(story.maker.seat, [L, C])).to.deep.equal({
      collateral: MAKER_COLLATERAL,
      legs: [leg(-LOTS, ENTRY * LOTS), leg(-LOTS, ENTRY * LOTS)],
    });
    expect(await reserves()).to.deep.equal({
      insurance: story.insurance + INSURANCE_FROM_L,
      fees: story.fees,
    });
    expect(await moneyHeld()).to.equal(
      VICTIM_COLLATERAL +
        MAKER_COLLATERAL +
        LIQUIDATOR_COLLATERAL +
        story.insurance +
        story.fees,
    );
  });

  it("takes the remaining leg once the closed market opens again: the pass is named from the open market to it", async () => {
    await send(
      rollup,
      next.setSession(admin.publicKey, C, SESSION.open),
      admin,
    );
    await updatingMarket(C, { maxPriceAge: OPEN_PRICE_AGE }, true);
    await pricedAt(C, ENTRY, story.pages, true);
    expect((await riskRowOnChain(C)).session).to.equal(SESSION.open);

    const calls = await passOverVictim([L, C]);
    expect(calls).to.deep.equal([
      { acting: L, takeovers: 0, lots: 0n, named: true, nextMarket: C },
      { acting: C, takeovers: 1, lots: LOTS, named: false, nextMarket: 0 },
    ]);
    expect(await holdings(story.victim.seat, [L, C])).to.deep.equal({
      collateral: VICTIM_AFTER_C,
      legs: [leg(0n, 0n), leg(0n, 0n)],
    });
    expect(await holdings(story.liquidator.seat, [L, C])).to.deep.equal({
      collateral: LIQUIDATOR_COLLATERAL - INSURANCE_FROM_L - INSURANCE_FROM_C,
      legs: [leg(LOTS, -L_PRICE * LOTS), leg(LOTS, -C_PRICE * LOTS)],
    });
    expect(await reserves()).to.deep.equal({
      insurance: story.insurance + INSURANCE_FROM_L + INSURANCE_FROM_C,
      fees: story.fees,
    });
    expect(await moneyHeld()).to.equal(
      VICTIM_COLLATERAL +
        MAKER_COLLATERAL +
        LIQUIDATOR_COLLATERAL +
        story.insurance +
        story.fees,
    );
  });
});
