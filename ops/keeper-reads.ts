/**
 * What the keeper reads of the rollup's public accounts each sweep: the
 * exchange, every perp market and its price feed, and on the next layout the
 * root record and the risk pages. They come from an `AccountWatch`
 * (`ops/watching.ts`), which holds them current from websocket notifications,
 * so a sweep reads nothing over RPC for them.
 */
import { PublicKey } from "@solana/web3.js";
import {
  AddressesV4,
  EXCHANGE_LAYOUT_NEXT,
  HOME_PAGES_ON,
  MARKET_IDS,
  RISK_ROWS_PER_PAGE,
  decodeExchange,
  decodeHeader,
  decodeMarket,
  decodePriceFeed,
  decodeRiskPage,
  decodeRoot4,
  liveSeatCapacity,
  perpMarketIdsOf,
  type Exchange,
  type MarketParams,
  type Root4,
} from "../sdk/dist/index.js";
import type { Target } from "./deployment";
import type { RowAge } from "./keeper-layout";
import { SetupError } from "./upkeep";
import type { AccountWatch } from "./watching";

export type Held = Pick<AccountWatch, "get" | "fresh" | "markBusy">;
type Addresses = Pick<
  Target["instructions"]["addresses"],
  "programId" | "exchange" | "market" | "priceFeed"
>;

export type PerpMarket = { id: number; params: MarketParams; mark: bigint };

/**
 * The seats the exchange's ledger holds, read from the exchange: the bound of
 * every sweep. An exchange without the current layout or the next one, whose
 * seats are the current layout's, has no ledger to sweep, which is a wrong
 * setup and stops the keeper.
 */
export async function seatCapacity(
  addresses: Addresses,
  held: Held,
): Promise<number> {
  const account = await held.get(addresses.exchange);
  if (!account) throw new SetupError("The exchange is not in the rollup.");
  try {
    return liveSeatCapacity(decodeExchange(account.data));
  } catch (error) {
    throw new SetupError(
      error instanceof Error ? error.message : String(error),
    );
  }
}

/**
 * Every perp market of the exchange's layout, by rising id: the exchange's own
 * on the current layout. On the next layout a market is a perp from its
 * creation, before it is finished, and the root record holds the mask.
 */
export function perpIdsOfLayout(
  exchange: Pick<Exchange, "layout" | "perpMarkets">,
  root4: Pick<Root4, "perpMask"> | null,
): number[] {
  if (exchange.layout !== EXCHANGE_LAYOUT_NEXT)
    return perpMarketIdsOf(exchange);
  if (!root4) {
    throw new SetupError(
      "The exchange is on the next layout, but its root record is not in the rollup.",
    );
  }
  return Array.from({ length: MARKET_IDS }, (_, id) => id).filter(
    (id) => (root4.perpMask >> BigInt(id)) & 1n,
  );
}

/**
 * The exchange's layout word, every perp market of that layout (`perpIdsOfLayout`),
 * and whether the root record turns the pool on.
 */
export async function perpMarketIds(
  addresses: Addresses,
  held: Held,
): Promise<{ layout: number; ids: number[]; poolOn: boolean }> {
  const account = await held.get(addresses.exchange);
  if (!account) throw new SetupError("The exchange is not in the rollup.");
  const exchange = decodeExchange(account.data);
  if (exchange.layout !== EXCHANGE_LAYOUT_NEXT) {
    return {
      layout: exchange.layout,
      ids: perpIdsOfLayout(exchange, null),
      poolOn: false,
    };
  }
  const held4 = await held.get(new AddressesV4(addresses.programId).root4);
  const root4 = held4 && decodeRoot4(held4.data);
  return {
    layout: exchange.layout,
    ids: perpIdsOfLayout(exchange, root4),
    poolOn: root4 !== null && root4.homePages === HOME_PAGES_ON,
  };
}

/** How many perp markets the exchange has, which sets how long a sweep of a large table takes. */
export async function perpMarketCount(
  addresses: Addresses,
  held: Held,
): Promise<number> {
  return (await perpMarketIds(addresses, held)).ids.length;
}

export const markOf = async (
  addresses: Addresses,
  held: Held,
  id: number,
): Promise<bigint> => {
  const feed = await held.get(addresses.priceFeed(id));
  if (!feed) throw new Error(`market ${id}'s price feed is unreadable`);
  return decodePriceFeed(feed.data).price;
};

/**
 * On the next layout, the risk row of each market in `ids` with the price
 * account its feed is bound to. A market whose page, row or feed cannot be
 * read is left out: the sweep says so where it reads the market.
 */
export async function rowAges(
  addresses: Addresses,
  held: Held,
  ids: number[],
): Promise<RowAge[]> {
  const next = new AddressesV4(addresses.programId);
  const ages: RowAge[] = [];
  for (const marketId of ids) {
    const [page, feed] = await Promise.all([
      held.get(next.riskPageOf(marketId)),
      held.get(addresses.priceFeed(marketId)),
    ]);
    const row =
      page && decodeRiskPage(page.data).rows[marketId % RISK_ROWS_PER_PAGE];
    if (!row || !feed) continue;
    ages.push({
      marketId,
      publishTime: row.publishTime,
      maxPriceAge: row.maxPriceAge,
      boundTo: decodePriceFeed(feed.data).binding.account,
    });
  }
  return ages;
}

/**
 * Every perp market with its public settings and mark, as the rollup serves
 * them, and the id of each perp market whose market or price feed account
 * could not be read, which a sweep cannot cover. On the next layout a perp
 * market the admin has not finished holds no position yet and is in neither
 * list. Where `fresh` is set the market and feed accounts are read by hand
 * first, ahead of their notifications: after sends that changed them.
 */
export async function perpMarkets(
  addresses: Addresses,
  held: Held,
  fresh = false,
): Promise<{ markets: PerpMarket[]; unreadable: number[] }> {
  const { layout, ids } = await perpMarketIds(addresses, held);
  if (fresh) {
    await held.fresh(
      ids.flatMap((id) => [addresses.market(id), addresses.priceFeed(id)]),
    );
  }
  const markets: PerpMarket[] = [];
  const unreadable: number[] = [];
  for (const id of ids) {
    const [market, feed] = await Promise.all([
      held.get(addresses.market(id)),
      held.get(addresses.priceFeed(id)),
    ]);
    if (!market || !feed) {
      unreadable.push(id);
      continue;
    }
    if (layout === EXCHANGE_LAYOUT_NEXT && !decodeHeader(market.data).ready) {
      continue;
    }
    const { params } = decodeMarket(market.data);
    const { price, binding } = decodePriceFeed(feed.data);
    if (!binding.account.equals(PublicKey.default)) {
      held.markBusy(binding.account);
    }
    markets.push({ id, params, mark: price });
  }
  return { markets, unreadable };
}
