/**
 * What the operator and the keeper say about the next layout's pool pages, and
 * how a request to grow one is read. A page holds the positions beyond a
 * seat's four inline markets, and its supply is the free slots above its
 * reserve: an open the page cannot fit is refused, so a page is grown before
 * that supply runs low, one `grow_pool_page_v4` of at most `POOL_GROW_SLOTS`
 * slots a call. A page is sealed: only the program reads it on a hosted
 * rollup, so only a network whose port serves it (the local one) shows its
 * supply, and anything else says it cannot be read instead of guessing.
 */
import {
  POOL_GROW_SLOTS,
  POOL_PAGES,
  decodePoolPage,
} from "../sdk/dist/index.js";
import { applyRequested } from "./administering";

/** Grow a page while fewer than this percent of its slots are free above its reserve: 70 percent used. */
export const POOL_ALERT_FREE_PERCENT = 30;

export type PageSupply = {
  page: number;
  capacity: number;
  reserve: number;
  /** Free slots above the reserve: what every claim but a liquidation takeover's may take. */
  open: number;
};

/** What a page's account says, or null when the network does not serve it. */
export function pageSupply(
  page: number,
  data: Uint8Array | null,
): PageSupply | null {
  if (data === null) return null;
  const read = decodePoolPage(data);
  return {
    page,
    capacity: read.capacity,
    reserve: read.reserve,
    open: Math.max(0, read.free - read.reserve),
  };
}

const percentOpen = ({ open, capacity }: PageSupply) =>
  capacity === 0 ? 0 : Math.floor((open * 100) / capacity);

/** Whether a page's supply is below `POOL_ALERT_FREE_PERCENT` of its slots. */
export const pageRunsLow = (supply: PageSupply) =>
  supply.open * 100 < POOL_ALERT_FREE_PERCENT * supply.capacity;

/** One line for page `page`, from what was read of it. */
export function pageLine(page: number, supply: PageSupply | null): string {
  if (supply === null) {
    return `page ${page}: not readable here (a pool page is sealed: only the program reads it, so only a network whose port serves it shows its free slots)`;
  }
  const line = `page ${page}: ${supply.open} of ${supply.capacity} slots free above a reserve of ${supply.reserve} (${percentOpen(supply)}%)`;
  return pageRunsLow(supply)
    ? `${line}, under ${POOL_ALERT_FREE_PERCENT}%: grow it`
    : line;
}

/** The alert line for a page whose supply runs low, or null. */
export function pageAlert(supply: PageSupply): string | null {
  if (!pageRunsLow(supply)) return null;
  return (
    `pool page ${supply.page}: ALERT, ${supply.open} of ${supply.capacity} slots free above its reserve, under ${POOL_ALERT_FREE_PERCENT}%: ` +
    `an open the page cannot fit is refused. Grow it with the pool-pages target, PAGE=${supply.page} APPLY=yes, up to ${POOL_GROW_SLOTS} slots a call`
  );
}

type Settings = Record<string, string | undefined>;

export type GrowRequest = {
  /** The page to grow, or null to only show every page. */
  page: number | null;
  slots: number;
  apply: boolean;
};

function wholeIn(name: string, value: string, low: number, high: number) {
  const parsed = /^\d+$/.test(value) ? Number(value) : Number.NaN;
  if (!Number.isSafeInteger(parsed) || parsed < low || parsed > high) {
    throw new Error(
      `${name} is ${value}: give a whole number from ${low} to ${high}. Nothing was sent.`,
    );
  }
  return parsed;
}

/**
 * `PAGE=<1 to 8>` grows that page by `SLOTS=<1 to 80>` (80 unless given) and
 * sends only with `APPLY=yes`; without `PAGE` every page is shown and nothing
 * is sent, and `SLOTS` or `APPLY` alone is refused.
 */
export function growRequest(env: Settings): GrowRequest {
  const apply = applyRequested(env);
  if (!env.PAGE) {
    if (env.SLOTS || apply) {
      throw new Error(
        "SLOTS and APPLY grow a page: name it with PAGE=<1 to 8>. Nothing was sent.",
      );
    }
    return { page: null, slots: POOL_GROW_SLOTS, apply: false };
  }
  return {
    page: wholeIn("PAGE", env.PAGE, 1, POOL_PAGES),
    slots: env.SLOTS
      ? wholeIn("SLOTS", env.SLOTS, 1, POOL_GROW_SLOTS)
      : POOL_GROW_SLOTS,
    apply,
  };
}
