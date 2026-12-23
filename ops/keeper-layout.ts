/**
 * Which instructions the keeper sends, by the exchange's layout. On the
 * current layout they are the ones it has always sent, built the same way. On
 * the next layout the liquidation sweep, the unwind of a takeover, the sync of
 * its own view, the shortfall covers and the reconcile are their `_v4` forms,
 * valued against the risk pages that hold the row of every perp market; the
 * trigger sweep and the release sweep have no next-layout form, so the keeper
 * sends neither there. On neither layout does the keeper send a funding call:
 * the crank does (`ops/crank.ts`).
 */
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  Instructions,
  InstructionsV4,
  RISK_ROWS_PER_PAGE,
  type LiquidationRange,
  type OrderInput,
  type OrderKeyCall,
} from "../sdk/dist/index.js";

/** The pages that hold the risk rows of `marketIds`, rising, each once. */
export const riskPagesOf = (marketIds: number[]): number[] =>
  [...new Set(marketIds.map((id) => Math.floor(id / RISK_ROWS_PER_PAGE)))].sort(
    (a, b) => a - b,
  );

/**
 * The builders the keeper's client signs its order-key calls with on the
 * next layout: an order (the unwind), the sync of its view and the liquidation
 * sweep are their `_v4` forms, valued against `riskPages`.
 */
class NextLayoutKeyCalls extends Instructions {
  private readonly v4: InstructionsV4;

  constructor(
    programId: PublicKey,
    private readonly riskPages: number[],
  ) {
    super(programId);
    this.v4 = new InstructionsV4(programId);
  }

  override placeOrder(call: OrderKeyCall, order: OrderInput) {
    return this.v4.placeOrder({ ...call, riskPages: this.riskPages }, order);
  }

  override syncView(call: OrderKeyCall) {
    return this.v4.syncView(call);
  }

  override liquidateRange(call: OrderKeyCall, range: LiquidationRange) {
    return this.v4.liquidateRange(
      { ...call, riskPages: this.riskPages },
      range,
    );
  }
}

export type KeeperCalls = {
  /** What the keeper's client builds with; none on the current layout, where it builds its own. */
  client: Instructions | undefined;
  /**
   * One reconcile call over `count` seats. On the current layout it names the
   * perp markets `swept` gives, as it always has; on the next layout every perp
   * market of the root record, finished or not, which the program requires.
   */
  reconcileShortfall(swept: number[], count: number): TransactionInstruction;
  coverShortfallRange(
    marketId: number,
    start: number,
    count: number,
  ): TransactionInstruction;
  /** Whether the trigger sweep and the release sweep run on this layout. */
  upkeep: boolean;
};

/**
 * The keeper's instructions for an exchange whose layout word is `layout` and
 * whose perp markets, on that layout, are `perpIds`.
 */
export function keeperCalls(
  current: Instructions,
  layout: number,
  perpIds: number[],
): KeeperCalls {
  if (layout !== EXCHANGE_LAYOUT_NEXT) {
    return {
      client: undefined,
      reconcileShortfall: (swept, count) =>
        current.reconcileShortfall(swept, count),
      coverShortfallRange: (marketId, start, count) =>
        current.coverShortfallRange(marketId, start, count),
      upkeep: true,
    };
  }
  const riskPages = riskPagesOf(perpIds);
  const next = new InstructionsV4(current.programId);
  return {
    client: new NextLayoutKeyCalls(current.programId, riskPages),
    reconcileShortfall: (_swept, count) =>
      next.reconcileShortfall(perpIds, riskPages, count),
    coverShortfallRange: (marketId, start, count) =>
      next.coverShortfallRange(marketId, start, count),
    upkeep: false,
  };
}
