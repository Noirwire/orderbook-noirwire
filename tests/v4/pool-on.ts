/**
 * What the stories that run after the bots share. By then the pool is on, so every
 * collateral deposit names the sidecar and the seat's principal is kept (`seatedWith`
 * reads the root record for it); a deposit that does not name it is refused
 * `PrincipalUnnamed`. Each story makes its own markets, at ids no earlier story uses,
 * and prices them by the test network's reset.
 */
import { expect } from "chai";
import type { TransactionInstruction } from "@solana/web3.js";
import {
  ATTACHED_EXITS,
  POOL_PAGE_NUMBERS,
  positionOn,
  type MarketLimits,
} from "../../sdk/dist/index.js";
import { limitsOf } from "../../ops/limits";
import {
  addresses,
  admin,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
} from "../support";
import { perpMarket, type Trader } from "../orderbook/world";
import { grownForTheLedger, perpsOnChain } from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import {
  keyedCall,
  marketOf,
  next,
  riskRowOnChain,
  type KeyedBuild,
} from "./tracer";

const FIVE_DECIMALS = 5;

/** Runs `each` over `items`, `width` at a time. */
export async function inBatches<T>(
  items: T[],
  width: number,
  each: (item: T) => Promise<void>,
): Promise<void> {
  for (let at = 0; at < items.length; at += width) {
    await Promise.all(items.slice(at, at + width).map(each));
  }
}

/** `set_features_v4` to `bits`, as the admin. */
export const featuring = (bits: number) =>
  send(rollup, next.setFeatures(admin.publicKey, bits), admin);

/**
 * Grows every perp market's heap to two entries a ledger seat, which attached exits
 * need, then sets the gates to `gates` with attached exits open.
 */
export async function exitsOpened(gates: number): Promise<void> {
  for (const id of await perpsOnChain()) await grownForTheLedger(id);
  await featuring(gates | ATTACHED_EXITS);
}

/** Creates perp markets `ids`, each with `marketLimits`, grown and finalised; each id must be free. */
export async function createdMarkets(
  ids: number[],
  marketLimits: MarketLimits,
): Promise<void> {
  for (const id of ids) {
    expect(
      await rollup.getAccountInfo(addresses.market(id)),
      `market id ${id} is free`,
    ).to.equal(null);
    await creating(
      id,
      { ...perpMarket(), limits: marketLimits },
      FIVE_DECIMALS,
    );
    await grownAndFinalised(id);
  }
}

/**
 * Marks market `id` at `price`, published now, and makes it active, in one transaction
 * with `alsoSent` after them: the reset leaves a market reduce-only and the resume reads
 * every perp market's row from `pages`. Resolves to the publish time.
 */
export async function pricedAt(
  id: number,
  price: bigint,
  pages: number[],
  withExt = false,
  alsoSent: TransactionInstruction[] = [],
): Promise<bigint> {
  const now = BigInt(await rollupNow());
  await send(
    rollup,
    [
      next.resetPrice(admin.publicKey, id, price, now, withExt),
      next.resumeMarket(admin.publicKey, id, pages, withExt),
      ...alsoSent,
    ],
    admin,
  );
  expect((await riskRowOnChain(id)).mark, `market ${id}`).to.equal(price);
  return now;
}

/** `update_market_v4` of `id`: the limits it holds, with `change`. */
export async function updatingMarket(
  id: number,
  change: Partial<MarketLimits>,
  withExt = false,
): Promise<string> {
  const held = { ...limitsOf(await marketOf(id)), ...change };
  return send(
    rollup,
    next.updateMarket(admin.publicKey, id, held, withExt),
    admin,
  );
}

/** An order key's call on market `id`, valued against `pages`, naming the pool and, on a market with one, its extension. */
export const onMarket = (
  trader: Trader,
  id: number,
  pages: number[],
  extended: number[],
  [use, clientOrderId, expiresAt]: Parameters<KeyedBuild>,
) => ({
  ...keyedCall(trader, use, id, clientOrderId, expiresAt),
  riskPages: pages,
  poolPages: POOL_PAGE_NUMBERS,
  withExt: extended.includes(id),
});

/** Seat `seat`'s collateral and its base and quote on each of `ids`, as the ledger holds them. */
export async function holdings(seat: number, ids: number[]) {
  const held = (await ledgerThroughThePort()).seats[seat];
  return {
    collateral: held.collateral,
    legs: ids.map((id) => {
      const { base, quote } = positionOn(held, id);
      return { base, quote };
    }),
  };
}
