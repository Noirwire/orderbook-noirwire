/**
 * Sizing a perp market against the insurance fund on the next layout
 * (docs/next-layout/08-loss-bounds.md, section 2). Nothing is checked until the admin
 * sets the sizing bit, which it takes only over settings within their bounds. Then a perp
 * market is created only with margins a seat at maintenance outlasts the keeper's planned
 * latency with, and with a cap of one lot, since it has no mark yet. It moves to another
 * group only while its cap is one lot, and its cap rises only as far as its group's share
 * of the insurance seat covers what a gap of the group's planned size costs beyond the
 * penalty, summed over the group. A cap may always come down. With the bit clear no
 * account is read and nothing is refused. Runs after the deposit story.
 *
 * The story's market `Z` takes the test limits: 500 bps of maintenance, a 100 bps penalty,
 * a move limit of 250 bps, a funding cap of 10 bps on a two-second interval and one print
 * a second. A seat at maintenance outlasts one maximal print with them (250 + 102.5 of
 * penalty, and a fraction of a bp of funding, below 500) and not two (506.25 + 105 + 1.4
 * of two funding steps, above 500). `Z` is a metal market; before its cap first rises
 * the insurance seat is topped up, when it is short, so that the metals share covers four
 * of its lots.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  INSURANCE_SEAT,
  LAUNCH_SIZING,
  SESSIONS,
  SIZING,
  exposureLoss,
  groupOf,
  largestCap,
  sizingOf,
  type MarketExtSettings,
  type MarketLimits,
  type SizingSettings,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  admin,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  custodyOf,
  funded,
  limits,
  mints,
  perpMarket,
  refuses,
  stranger,
} from "../orderbook/world";
import { reportedUnits } from "./markets";
import { perpsOnChain } from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { gatesOnChain, next, nextAddresses, riskRowOnChain } from "./tracer";

const Z = 50;
const FIVE_DECIMALS = 5;
const PRICE = 150_000n;
const METALS = groupOf(ASSET_CLASS.metal);
const PENALTY = 100;
/** The cap the story raises `Z` to at least, topping the insurance seat up when it is short. */
const LOTS_COVERED = 4n;

/** The launch's gaps and shares with the one-step keeper the test limits outlast. */
const TEST_SIZING: SizingSettings = { ...LAUNCH_SIZING, keeperSteps: 1 };

const story = {} as { gates: number; pages: number[]; cap: bigint };

const zLimits = (over: Partial<MarketLimits> = {}) =>
  limits({ openInterestCap: 1n, positionCap: 1n, ...over });

const extSettings = (assetClass: number): MarketExtSettings => ({
  assetClass,
  baseMicroBp: 1_250_000,
  skewMaxMicroBp: 3_000_000,
  scaleAtoms: 1_000_000_000_000n,
  multPpm: 500_000,
});

const featuring = (bits: number) =>
  send(rollup, next.setFeatures(admin.publicKey, bits), admin);

const sizing = (settings: SizingSettings, signer = admin) =>
  send(rollup, next.setSizing(signer.publicKey, settings), signer);

const creatingZ = (over: Partial<MarketLimits> = {}) =>
  creating(Z, { ...perpMarket(), limits: zLimits(over) }, FIVE_DECIMALS);

/** `update_market_v4` on `Z`, which has an extension, naming the sizing pages unless `pages` is null. */
const updating = (
  over: Partial<MarketLimits>,
  pages: number[] | null = story.pages,
) =>
  send(
    rollup,
    next.updateMarket(
      admin.publicKey,
      Z,
      zLimits(over),
      true,
      pages ?? undefined,
    ),
    admin,
  );

/** The insurance seat's collateral, read as zero when it is below zero, as the check reads it. */
async function insuranceHeld(): Promise<bigint> {
  const held = (await ledgerThroughThePort()).seats[INSURANCE_SEAT].collateral;
  return held > 0n ? held : 0n;
}

/**
 * Tops the insurance seat up, when it is short, until the metals share covers `lots` of
 * `Z` beside what the group's other markets can cost.
 */
async function insuranceCovering(lots: bigint): Promise<void> {
  const wanted =
    (await othersInGroup(METALS)) +
    exposureLoss(
      {
        group: METALS,
        mark: PRICE,
        openInterestCap: lots,
        liqPenaltyBps: PENALTY,
      },
      TEST_SIZING.gapBps[METALS],
    );
  const share = BigInt(TEST_SIZING.shareBps[METALS]);
  const needed = (wanted * 10_000n + share - 1n) / share;
  const held = await insuranceHeld();
  if (held >= needed) return;
  const usd = await funded(admin, mints.nUSD, needed - held);
  await send(
    rollup,
    next.fundInsurance(
      admin.publicKey,
      usd,
      custodyOf(mints.nUSD),
      needed - held,
    ),
    admin,
  );
}

/** What every perp market of `group` but `Z` can cost the fund, from their risk rows. */
async function othersInGroup(group: number): Promise<bigint> {
  let loss = 0n;
  for (const id of await perpsOnChain()) {
    if (id === Z) continue;
    const row = await riskRowOnChain(id);
    if (groupOf(row.assetClass) !== group) continue;
    loss += exposureLoss(
      {
        group,
        mark: row.mark,
        openInterestCap: row.openInterestCap,
        liqPenaltyBps: row.liqPenaltyBps,
      },
      TEST_SIZING.gapBps[group],
    );
  }
  return loss;
}

describe("sizing a market against the insurance fund on the next layout", () => {
  before(async () => {
    story.gates = await gatesOnChain();
  });

  after(async () => {
    if ((await gatesOnChain()) !== story.gates) await featuring(story.gates);
  });

  it("sets the sizing bit only over settings within their bounds, which only the admin writes", async () => {
    expect(story.gates & SIZING, "off by default").to.equal(0);
    expect(sizingOf(await throughThePort(nextAddresses.root4))).to.deep.equal({
      keeperSteps: 0,
      gapBps: [0, 0, 0],
      shareBps: [0, 0, 0],
    });
    await refuses(featuring(story.gates | SIZING), "SizingSettingsInvalid");
    await refuses(
      sizing({ ...TEST_SIZING, keeperSteps: 7 }),
      "SizingSettingsInvalid",
    );
    await refuses(
      sizing({ ...TEST_SIZING, gapBps: [499, 1_200, 1_000] }),
      "SizingSettingsInvalid",
    );
    await refuses(
      sizing({ ...TEST_SIZING, shareBps: [4_000, 4_000, 2_001] }),
      "SizingSettingsInvalid",
    );
    await refuses(sizing(TEST_SIZING, stranger), "NotAdmin");
    await reportedUnits("set_sizing_v4", await sizing(TEST_SIZING));
    expect(sizingOf(await throughThePort(nextAddresses.root4))).to.deep.equal(
      TEST_SIZING,
    );
    await featuring(story.gates | SIZING);
    expect(await gatesOnChain()).to.equal(story.gates | SIZING);
  });

  it("creates a perp market only with margins that outlast the keeper's latency and a cap of one lot", async () => {
    await sizing({ ...TEST_SIZING, keeperSteps: 2 });
    await refuses(creatingZ(), "SizingMarginUnfit");
    await sizing(TEST_SIZING);
    await refuses(creatingZ({ openInterestCap: 2n }), "SizingCapUnplaced");
    await creatingZ();
    await grownAndFinalised(Z);
    story.pages = riskPagesOf(await perpsOnChain());
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, Z, PRICE, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, Z, story.pages),
      ],
      admin,
    );
    const row = await riskRowOnChain(Z);
    expect([row.mark, row.openInterestCap, row.liqPenaltyBps]).to.deep.equal([
      PRICE,
      1n,
      PENALTY,
    ]);
  });

  it("moves a market to another group only while its cap is one lot", async () => {
    await featuring(story.gates | SIZING | SESSIONS);
    await send(
      rollup,
      next.attachMarketExt(admin.publicKey, Z, extSettings(ASSET_CLASS.metal)),
      admin,
    );
    expect((await riskRowOnChain(Z)).assetClass).to.equal(ASSET_CLASS.metal);
    await insuranceCovering(LOTS_COVERED);
    await updating({ openInterestCap: 2n });
    await refuses(
      send(
        rollup,
        next.updateMarketExt(
          admin.publicKey,
          Z,
          extSettings(ASSET_CLASS.crypto),
        ),
        admin,
      ),
      "SizingCapUnplaced",
    );
    await updating({ openInterestCap: 1n });
    await send(
      rollup,
      next.updateMarketExt(admin.publicKey, Z, extSettings(ASSET_CLASS.stock)),
      admin,
    );
    await send(
      rollup,
      next.updateMarketExt(admin.publicKey, Z, extSettings(ASSET_CLASS.metal)),
      admin,
    );
  });

  it("raises a cap only as far as the group's share of the insurance seat covers, and always lowers it", async () => {
    story.cap = largestCap(
      TEST_SIZING,
      METALS,
      await insuranceHeld(),
      await othersInGroup(METALS),
      PRICE,
      PENALTY,
    );
    expect(story.cap >= LOTS_COVERED, "insurance covers the lots").to.equal(
      true,
    );
    await refuses(
      updating({ openInterestCap: story.cap + 1n }),
      "SizingGroupUnfit",
    );
    await refuses(
      updating({ openInterestCap: story.cap }, null),
      "AccountNotEnoughKeys",
    );
    await reportedUnits(
      `update_market_v4 with the sizing check over ${story.pages.length} risk pages`,
      await updating({ openInterestCap: story.cap }),
    );
    expect((await riskRowOnChain(Z)).openInterestCap).to.equal(story.cap);
    await updating({ openInterestCap: story.cap - 1n });
    await updating({ openInterestCap: story.cap });
  });

  it("refuses a change that makes a market's margins miss the rule by more, and takes one that does not", async () => {
    await sizing({ ...TEST_SIZING, keeperSteps: 2 });
    await refuses(
      updating({ openInterestCap: story.cap, maxMoveBps: 260 }),
      "SizingMarginUnfit",
    );
    await updating({ openInterestCap: story.cap, maxMoveBps: 240 });
    await updating({ openInterestCap: story.cap - 1n, maxMoveBps: 240 });
    await sizing(TEST_SIZING);
    await updating({ openInterestCap: story.cap });
  });

  it("reads no account and refuses nothing with the bit clear", async () => {
    await featuring(story.gates);
    await reportedUnits(
      "update_market_v4 with the sizing bit clear",
      await updating(
        { openInterestCap: 1_000_000n, positionCap: 1_000_000n },
        null,
      ),
    );
    expect((await riskRowOnChain(Z)).openInterestCap).to.equal(1_000_000n);
  });
});
