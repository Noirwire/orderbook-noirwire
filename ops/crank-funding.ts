/**
 * The funding updates the crank sends on the next layout: one `update_funding_v4`
 * for every finished perp market, each at most once every `FUNDING_EVERY_MS`,
 * naming the market's extension when the root record lists one. Anyone may send
 * the call. On a market whose funding clock runs, a call writes the steps that
 * have ended and nothing else, so the crank's pace changes when the funding index
 * is published, never what is charged; on a market without one, the current rule
 * charges a step once its interval has passed, and a call before then changes
 * nothing. On the current layout the crank sends no funding call, as before.
 *
 * While the exchange or a market is paused, a market whose funding clock does
 * not run (no extension, or `new_funding` closed) has its call refused by the
 * program, so the crank sends it none until the pause ends (`fundingSendable`).
 *
 * An update is started and not waited on. One that fails is logged on one line
 * and counted in the health file (`fundingFailures`, the market's failed updates
 * in a row), and never stops a round, since the next one catches up.
 */
import { type PublicKey, type TransactionInstruction } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  InstructionsV4,
  marketsWithExt,
} from "../sdk/dist/index.js";
import type { Health } from "./bot-health";
import { errorLine } from "./deployment";
import { startUntilSettled } from "./upkeep";

/** The least time between two funding updates of one market. */
export const FUNDING_EVERY_MS = 60_000;

/** A perp market the crank updates the funding of, and whether the root record lists its extension. */
export type FundingTarget = { marketId: number; withExt: boolean };

/** The markets the root record, whose data is `root4`, lists with an extension; none on the current layout or with no record. */
export function extendedMarkets(
  layout: number,
  root4: Uint8Array | null,
): number[] {
  return layout === EXCHANGE_LAYOUT_NEXT && root4 ? marketsWithExt(root4) : [];
}

/** One target for each of the finished perp markets `finished` of the next layout; none on the current layout. */
export function fundingTargets(
  layout: number,
  finished: number[],
  extended: number[],
): FundingTarget[] {
  if (layout !== EXCHANGE_LAYOUT_NEXT) return [];
  return finished.map((marketId) => ({
    marketId,
    withExt: extended.includes(marketId),
  }));
}

/**
 * The targets an update can move now: with `clockOn` (`new_funding` open) a
 * target with an extension runs its clock and is settled whatever the pause;
 * any other is refused while the exchange is paused or its market is, so it is
 * left out then.
 */
export function fundingSendable(
  targets: FundingTarget[],
  clockOn: boolean,
  exchangePaused: boolean,
  pausedMarkets: ReadonlySet<number>,
): FundingTarget[] {
  return targets.filter(
    ({ marketId, withExt }) =>
      (clockOn && withExt) || (!exchangePaused && !pausedMarkets.has(marketId)),
  );
}

/** Records in `health` how an update of `marketId` ended: its failures in a row, kept in `failures`, zero after a success. */
export function fundingSettled(
  health: Health,
  failures: Map<number, number>,
  marketId: number,
  failed: boolean,
): void {
  const count = failed ? (failures.get(marketId) ?? 0) + 1 : 0;
  failures.set(marketId, count);
  health.market(marketId, { fundingFailures: count });
}

/** The targets whose last update, by `sentAtMs`, was sent `FUNDING_EVERY_MS` or more before `nowMs`, or never. */
export function fundingDue(
  targets: FundingTarget[],
  sentAtMs: ReadonlyMap<number, number>,
  nowMs: number,
): FundingTarget[] {
  return targets.filter(
    ({ marketId }) =>
      nowMs - (sentAtMs.get(marketId) ?? -Infinity) >= FUNDING_EVERY_MS,
  );
}

/** The `update_funding_v4` of `target`. */
export const fundingUpdate = (
  programId: PublicKey,
  { marketId, withExt }: FundingTarget,
): TransactionInstruction =>
  new InstructionsV4(programId).updateFunding(marketId, withExt);

/** Starts the update of `target` through `sending` without waiting for it, under `deadlineSeconds`; a failure goes to `log`, and how it ended to `settled`. */
export function startFundingUpdate(
  programId: PublicKey,
  target: FundingTarget,
  deadlineSeconds: number,
  sending: (update: TransactionInstruction) => Promise<unknown>,
  log: (line: string) => void,
  settled: (failed: boolean) => void = () => {},
): void {
  const update = fundingUpdate(programId, target);
  startUntilSettled(
    `Market ${target.marketId} funding update`,
    deadlineSeconds,
    () => sending(update),
    (error) =>
      log(
        `market ${target.marketId} funding update failed: ${errorLine(error)}`,
      ),
    settled,
  );
}
