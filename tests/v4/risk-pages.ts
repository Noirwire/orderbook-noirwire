/**
 * What every story that creates risk pages and markets past the first page does the same
 * way: the page that holds an id, the bytes of a page, a perp market's settings, its
 * creation, and its growth to full size and finalisation.
 */
import {
  ACCOUNT_LEN,
  GROW_KIND,
  RISK_ROWS_PER_PAGE,
  growToFullSize,
  type MarketLimits,
  type MarketSettings,
} from "../../sdk/dist/index.js";
import {
  addresses,
  admin,
  instructions,
  rollup,
  send,
  throughThePort,
} from "../support";
import { perpMarket } from "../orderbook/world";
import { next, nextAddresses } from "./tracer";

const PRICE_SOURCE = { baseDecimals: 9, quoteDecimals: 6 };

/** The risk page whose rows include `marketId`'s. */
export const pageOf = (marketId: number) =>
  Math.floor(marketId / RISK_ROWS_PER_PAGE);

export const pageBytes = (page: number) =>
  throughThePort(nextAddresses.riskPage(page));

/** A perp market's settings, priced from `feed`, with `marketLimits` when given. */
export const newMarket = (
  feed: number,
  marketLimits: MarketLimits = perpMarket().limits,
): MarketSettings => ({
  ...perpMarket(),
  limits: marketLimits,
  priceSource: { feed, ...PRICE_SOURCE },
});

export const creating = (
  marketId: number,
  settings: MarketSettings,
  decimals: number,
) =>
  send(
    rollup,
    next.createMarket(admin.publicKey, marketId, settings, decimals),
    admin,
  );

export async function grownAndFinalised(marketId: number): Promise<void> {
  await growToFullSize(
    rollup,
    admin,
    GROW_KIND.book,
    marketId,
    addresses.book(marketId),
    ACCOUNT_LEN.book,
  );
  await growToFullSize(
    rollup,
    admin,
    GROW_KIND.tape,
    marketId,
    addresses.tape(marketId),
    ACCOUNT_LEN.tape,
  );
  await send(
    rollup,
    instructions.finalizeMarket(admin.publicKey, marketId),
    admin,
  );
}
