/**
 * What the stories that trade many markets on the next layout share: the orders they
 * place, a market's limits changed in place, the reserves' collateral, a call measured
 * by its accounts and its compute, and funding applied once an interval has passed.
 */
import type {
  AccountMeta,
  PublicKey,
  TransactionInstruction,
} from "@solana/web3.js";
import {
  FEE_SEAT,
  INSURANCE_SEAT,
  ORDER_TYPE,
  SIDE,
  type MarketLimits,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { limitsOf } from "../../ops/limits";
import {
  admin,
  computeUnits,
  fundingThroughThePort,
  ledgerThroughThePort,
  reportUnits,
  rollup,
  send,
  until,
} from "../support";
import {
  attempted,
  order,
  resultFor,
  stranger,
  type Trader,
} from "../orderbook/world";
import { marketOf, next, type KeyedBuild } from "./tracer";

/** The permission each sealed account carries, as the permission program stores one with no member: 68 bytes (measured). */
export const SEALED_PERMISSION_LEN = 68;

/** A bid that takes what it can at `price` and cancels the rest. */
export const bid = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.immediateOrCancel, price, lots);

/** An offer that only rests. */
export const offer = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.ask, ORDER_TYPE.postOnly, price, lots);

/** `update_market_v4` of `marketId`: the limits the market holds, with `change`. */
export async function updating(
  marketId: number,
  change: Partial<MarketLimits>,
): Promise<string> {
  const held = { ...limitsOf(await marketOf(marketId)), ...change };
  return send(
    rollup,
    next.updateMarket(admin.publicKey, marketId, held),
    admin,
  );
}

/** The collateral of the insurance seat and of the fee seat. */
export async function reserves() {
  const all = (await ledgerThroughThePort()).seats;
  return {
    insurance: all[INSURANCE_SEAT].collateral,
    fees: all[FEE_SEAT].collateral,
  };
}

/** Sends `build` by `trader`; its result, its signature, and the accounts it named and how. */
export async function measured(trader: Trader, build: KeyedBuild) {
  let keys: AccountMeta[] = [];
  const { clientOrderId, signature } = await attempted(
    trader,
    (use, clientOrderId, expiresAt) => {
      const built = build(use, clientOrderId, expiresAt);
      keys = built.keys;
      return built;
    },
  );
  return {
    result: await resultFor(trader, clientOrderId),
    signature,
    accounts: keys.length,
    keys,
  };
}

/** Reports the compute a call used against the seat table's size. */
/** The accounts `instructions` write, sent as one transaction `payer` pays for, the payer counted once. */
export const writableWithPayer = (
  instructions: TransactionInstruction[],
  payer: PublicKey,
): number =>
  new Set([
    payer.toBase58(),
    ...instructions.flatMap(({ keys }) =>
      keys.filter((key) => key.isWritable).map((key) => key.pubkey.toBase58()),
    ),
  ]).size;

export async function reportedUnits(
  name: string,
  signature: string,
): Promise<void> {
  reportUnits(
    name,
    (await ledgerThroughThePort()).openSeats,
    await computeUnits(signature),
  );
}

/** `update_funding_v4` on `marketId`, sent until it applies an interval past `after`. */
export const fundingApplied = (marketId: number, after: { lastTime: bigint }) =>
  until(
    async () => {
      await send(rollup, next.updateFunding(marketId), stranger);
      const now = await fundingThroughThePort(marketId);
      return now.lastTime > after.lastTime && now;
    },
    `market ${marketId}'s funding interval to pass`,
    60_000,
    1_000,
  );
