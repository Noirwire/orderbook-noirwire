/**
 * What the operator and the keeper say about the next layout's pool pages, and
 * how a request to grow one is read. A page holds the positions beyond a
 * seat's four inline markets, and its supply is the free slots above its
 * reserve: an open the page cannot fit is refused, so a page is grown before
 * that supply runs low, one `grow_pool_page_v4` of at most `POOL_GROW_SLOTS`
 * slots a call. A page is sealed: only the program reads it on a hosted
 * rollup, so its supply is read from the page where the network serves it (the
 * local one) and otherwise from the root record, where `publish_pool_supply_v4`
 * copies it; with neither, it says it cannot be read instead of guessing.
 */
import {
  POOL_GROW_SLOTS,
  POOL_PAGES,
  decodePoolPage,
  type Root4,
} from "../sdk/dist/index.js";
import { applyRequested } from "./administering";

/** Grow a page while fewer than this percent of its slots are free above its reserve: 70 percent used. */
export const POOL_ALERT_FREE_PERCENT = 30;

export type PageSupply = {
  page: number;
  capacity: number;
  /** The page's reserve, or null when the supply was read from the root record, which does not publish it. */
  reserve: number | null;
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

/**
 * What the root record publishes of page `page`, or null before the first
 * `publish_pool_supply_v4`, when every page reads as no slots at all.
 */
export function publishedSupply(
  page: number,
  root: Root4 | null,
): PageSupply | null {
  const published = root?.poolSupply[page - 1];
  if (!published || published.capacity === 0) return null;
  return {
    page,
    capacity: published.capacity,
    reserve: null,
    open: published.open,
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
    return `page ${page}: not readable here (a pool page is sealed: only the program reads it, so only a network whose port serves it shows its free slots, and the root record holds none published for it)`;
  }
  const above =
    supply.reserve === null
      ? "its reserve, as last published"
      : `a reserve of ${supply.reserve}`;
  const line = `page ${page}: ${supply.open} of ${supply.capacity} slots free above ${above} (${percentOpen(supply)}%)`;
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

/**
 * The alert lines while the pool is on, from what was read of each page: one
 * for each page that runs low, and one of their own when no page could be
 * read, so a keeper that cannot watch the pages never reads as one whose pages
 * are fine.
 */
export function poolAlerts(supplies: (PageSupply | null)[]): string[] {
  const read = supplies.filter(
    (supply): supply is PageSupply => supply !== null,
  );
  if (read.length === 0) {
    return [
      "pool pages: ALERT, the pool is on and no page's supply can be read (publish_pool_supply_v4 failed, or the root record holds none), so an open a full page cannot fit may already be refused",
    ];
  }
  return read.flatMap((supply) => {
    const line = pageAlert(supply);
    return line === null ? [] : [line];
  });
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
