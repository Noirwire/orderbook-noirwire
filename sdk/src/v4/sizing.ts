/**
 * The sizing check of the next layout (docs/next-layout/08-loss-bounds.md, section 2):
 * the admin's sizing settings in the root record, and the margin rule and group rule the
 * program applies while gate bit 10 is set, in plain integers for the operator's reports.
 */
import { Reader } from "../bytes.js";
import { ASSET_CLASS } from "./funding.js";

/** Bit 10 of the root record's `gates`, `sizing`: a perp market's settings are checked at creation, at a limit change and at a change of group. */
export const SIZING = 1 << 10;

/** The groups of markets that gap together, by group number. */
export const SIZING_GROUPS = ["crypto", "stocks and index", "metals"] as const;
/** The most price steps a liquidation may be planned to lag. */
export const MAX_KEEPER_STEPS = 6;
/** The smallest gap a group may be planned for, in basis points. */
export const MIN_GAP_BPS = 500;
/** The open interest cap, in lots, of a market the group rule cannot place. */
export const UNPLACED_CAP = 1n;

const ROOT4_SIZING_AT = 72;
const BPS = 10_000n;
const FUNDING_PERIOD = 28_800n;

/** The sizing settings: three entries a group, crypto, stocks with the index, then metals. */
export type SizingSettings = {
  keeperSteps: number;
  gapBps: [number, number, number];
  shareBps: [number, number, number];
};

/**
 * The launch's sizing settings: three price steps of keeper latency, which the launch
 * margins outlast and four do not; gaps of 20% for crypto, 12% for stocks and the index
 * (the top of the measured event-day range) and 10% for metals; insurance shared 40%,
 * 40% and 20%.
 */
export const LAUNCH_SIZING: SizingSettings = {
  keeperSteps: 3,
  gapBps: [2_000, 1_200, 1_000],
  shareBps: [4_000, 4_000, 2_000],
};

/** The group of an asset class: crypto 0, stocks and the index 1, metals 2. */
export function groupOf(assetClass: number): number {
  switch (assetClass) {
    case ASSET_CLASS.crypto:
      return 0;
    case ASSET_CLASS.stock:
    case ASSET_CLASS.index:
      return 1;
    case ASSET_CLASS.metal:
      return 2;
    default:
      throw new Error(`asset class ${assetClass} has no sizing group`);
  }
}

/** The sizing settings from the root record's data. */
export function sizingOf(root4: Uint8Array): SizingSettings {
  const reader = new Reader(root4, ROOT4_SIZING_AT);
  const keeperSteps = reader.u8();
  reader.u8();
  const gapBps: [number, number, number] = [
    reader.u16(),
    reader.u16(),
    reader.u16(),
  ];
  const shareBps: [number, number, number] = [
    reader.u16(),
    reader.u16(),
    reader.u16(),
  ];
  return { keeperSteps, gapBps, shareBps };
}

/** Whether `settings` are within the bounds `setSizing` takes. */
export function sizingInBounds(settings: SizingSettings): boolean {
  const shares = settings.shareBps.reduce((sum, share) => sum + share, 0);
  return (
    settings.keeperSteps >= 1 &&
    settings.keeperSteps <= MAX_KEEPER_STEPS &&
    settings.gapBps.every((gap) => gap >= MIN_GAP_BPS && gap <= 10_000) &&
    settings.shareBps.every((share) => share >= 0) &&
    shares <= 10_000
  );
}

/** What the margin rule reads of a market's settings. */
export type MarginInputs = {
  mmBps: number;
  liqPenaltyBps: number;
  maxMoveBps: number;
  fundingCapBps: number;
  fundingInterval: bigint;
  minPublishGap: number;
};

/**
 * How far a market misses the margin rule with a keeper that lags `keeperSteps` price
 * steps, in the program's scaled units: zero when it fits.
 */
export function marginDeficit(
  market: MarginInputs,
  keeperSteps: number,
): bigint {
  const { worst, base } = marginWorst(market, keeperSteps);
  const deficit = worst + 1n - BigInt(market.mmBps) * FUNDING_PERIOD * base;
  return deficit > 0n ? deficit : 0n;
}

/**
 * The worst move a seat at maintenance takes over `keeperSteps` steps, with the funding
 * and the penalty, in basis points of its starting notional (two decimals), against its
 * maintenance margin.
 */
export function marginUsedBps(
  market: MarginInputs,
  keeperSteps: number,
): number {
  const { worst, base } = marginWorst(market, keeperSteps);
  return Number((worst * 100n) / (FUNDING_PERIOD * base)) / 100;
}

/** `worst` of the margin rule and the scale `base` it is measured in. */
function marginWorst(market: MarginInputs, keeperSteps: number) {
  const steps = BigInt(keeperSteps);
  const grown = (BPS + BigInt(market.maxMoveBps)) ** steps;
  const base = BPS ** steps;
  const fundingSteps =
    (steps * BigInt(market.minPublishGap)) / market.fundingInterval + 1n;
  const funding = BigInt(market.fundingCapBps) * market.fundingInterval;
  const worst =
    FUNDING_PERIOD * BPS * (grown - base) +
    fundingSteps * funding * grown +
    BigInt(market.liqPenaltyBps) * FUNDING_PERIOD * grown;
  return { worst, base };
}

/** One perp market as the group rule reads it. */
export type Exposure = {
  group: number;
  mark: bigint;
  openInterestCap: bigint;
  liqPenaltyBps: number;
};

/** What a market can cost the insurance fund when its group gaps `gapBps` at once, in quote atoms. */
export function exposureLoss(market: Exposure, gapBps: number): bigint {
  const beyond = BigInt(Math.max(gapBps - market.liqPenaltyBps, 0));
  return (market.openInterestCap * market.mark * beyond + BPS - 1n) / BPS;
}

/** What each group can cost the fund, summed over `markets`. */
export function groupLosses(
  settings: SizingSettings,
  markets: Exposure[],
): [bigint, bigint, bigint] {
  const losses: [bigint, bigint, bigint] = [0n, 0n, 0n];
  for (const market of markets) {
    losses[market.group] += exposureLoss(market, settings.gapBps[market.group]);
  }
  return losses;
}

/** What `group` may lose: its share of `insurance`, rounded down. */
export function groupAllowance(
  settings: SizingSettings,
  group: number,
  insurance: bigint,
): bigint {
  return (insurance * BigInt(settings.shareBps[group])) / BPS;
}

/**
 * The largest open interest cap of a market of `group` at `mark` that leaves its group's
 * loss inside the allowance, with `others` the group's loss from every other market.
 */
export function largestCap(
  settings: SizingSettings,
  group: number,
  insurance: bigint,
  others: bigint,
  mark: bigint,
  liqPenaltyBps: number,
): bigint {
  const room = groupAllowance(settings, group, insurance) - others;
  const beyond = BigInt(Math.max(settings.gapBps[group] - liqPenaltyBps, 0));
  if (room < 0n) return 0n;
  if (beyond === 0n || mark === 0n) return UNPLACED_CAP;
  return (room * BPS) / (mark * beyond);
}
