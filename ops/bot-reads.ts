/**
 * What the bots read of each market's session and clocks on the next layout,
 * from its risk row (session, when it changed, asset class, the mark's publish
 * time, the recorded shortfall) and its extension (the funding clock's last
 * step). A market whose row cannot be read is left out, and its reader says
 * nothing of it.
 */
import { PublicKey } from "@solana/web3.js";
import {
  AddressesV4,
  RISK_ROWS_PER_PAGE,
  SIZING_GROUPS,
  decodeMarketExt,
  decodeRiskPage,
  groupOf,
  marketExtAddress,
  type RiskRow,
} from "../sdk/dist/index.js";
import type { MarketSessionState } from "./session-plan";

/** Anything that hands out an account's data: the bots' account watch, or a plain read. */
export type AccountReader = {
  get(address: PublicKey): Promise<{ data: Uint8Array } | null>;
};

/** A plain reader over a connection's `getAccountInfo`. */
export const readerOf = (connection: {
  getAccountInfo(address: PublicKey): Promise<{ data: Uint8Array } | null>;
}): AccountReader => ({
  get: (address) => connection.getAccountInfo(address),
});

/** The risk row of each market of `ids` that can be read, by id. */
export async function riskRows(
  programId: PublicKey,
  reader: AccountReader,
  ids: number[],
): Promise<Map<number, RiskRow>> {
  const next = new AddressesV4(programId);
  const rows = new Map<number, RiskRow>();
  const pages = new Map<number, (RiskRow | null)[] | null>();
  for (const id of ids) {
    const page = Math.floor(id / RISK_ROWS_PER_PAGE);
    if (!pages.has(page)) {
      const account = await reader.get(next.riskPageOf(id));
      pages.set(page, account ? decodeRiskPage(account.data).rows : null);
    }
    const row = pages.get(page)?.[id % RISK_ROWS_PER_PAGE];
    if (row) rows.set(id, row);
  }
  return rows;
}

/** Each market's session state from its risk row. */
export const sessionStatesOf = (
  rows: ReadonlyMap<number, RiskRow>,
): MarketSessionState[] =>
  [...rows].map(([marketId, row]) => ({
    marketId,
    assetClass: row.assetClass,
    session: row.session,
    sessionChangedAt: Number(row.sessionChangedAt),
  }));

/** The age of each market's mark at `clock`, in seconds, from its row's publish time; null for a market with no mark yet. */
export const markAges = (
  rows: ReadonlyMap<number, RiskRow>,
  clock: number,
): Map<number, number | null> =>
  new Map(
    [...rows].map(([id, row]) => [
      id,
      row.mark === 0n ? null : clock - Number(row.publishTime),
    ]),
  );

/**
 * The age of each extended market's funding clock at `clock`, in seconds,
 * from its last step; null for a clock that has never stepped. A market with
 * no extension, or whose extension cannot be read, is left out.
 */
export async function fundingAges(
  programId: PublicKey,
  reader: AccountReader,
  extended: number[],
  clock: number,
): Promise<Map<number, number | null>> {
  const ages = new Map<number, number | null>();
  for (const id of extended) {
    const account = await reader.get(marketExtAddress(programId, id));
    if (!account) continue;
    const last = decodeMarketExt(account.data).lastFundingTime;
    ages.set(id, last === 0n ? null : clock - Number(last));
  }
  return ages;
}

/**
 * Each sizing group's recorded shortfall, summed over the markets of `rows`,
 * by the group's name (docs/next-layout/08-loss-bounds.md, 2). A class with no
 * group counts with crypto, as the program counts a market with no extension.
 */
export function groupShortfalls(
  rows: ReadonlyMap<number, RiskRow>,
): Map<string, bigint> {
  const sums = new Map<string, bigint>(SIZING_GROUPS.map((name) => [name, 0n]));
  for (const row of rows.values()) {
    let group = 0;
    try {
      group = groupOf(row.assetClass);
    } catch {
      group = 0;
    }
    const name = SIZING_GROUPS[group];
    sums.set(name, (sums.get(name) ?? 0n) + row.uncoveredShortfall);
  }
  return sums;
}
