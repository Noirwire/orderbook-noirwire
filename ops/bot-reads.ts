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
  exposureLoss,
  groupOf,
  marketExtAddress,
  type RiskRow,
  type SizingSettings,
} from "../sdk/dist/index.js";
import type { GroupExposureHealth } from "./bot-health";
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

/** Each market's session state from its risk row, with the markets of `woundDown` marked as such. */
export const sessionStatesOf = (
  rows: ReadonlyMap<number, RiskRow>,
  woundDown: ReadonlySet<number> = new Set(),
): MarketSessionState[] =>
  [...rows].map(([marketId, row]) => ({
    marketId,
    assetClass: row.assetClass,
    session: row.session,
    sessionChangedAt: Number(row.sessionChangedAt),
    ...(woundDown.has(marketId) ? { woundDown: true } : {}),
  }));

/** The markets of `extended` whose extension holds a settlement price: wound down for good. A market whose extension cannot be read is left out. */
export async function woundDownMarkets(
  programId: PublicKey,
  reader: AccountReader,
  extended: number[],
): Promise<Set<number>> {
  const found = new Set<number>();
  for (const id of extended) {
    const account = await reader.get(marketExtAddress(programId, id));
    if (account && decodeMarketExt(account.data).windDown.price !== 0n) {
      found.add(id);
    }
  }
  return found;
}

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
 * Each sizing group's loss at its planned gap against its room, in quote
 * atoms, from the markets' risk rows (docs/next-layout/08-loss-bounds.md, 2
 * and 3.1): the loss is what the group's open interest caps cost the fund at
 * their marks when the group gaps `settings.gapBps`, and the room is the
 * group's share of `fund`, the insurance as it stood before any recorded
 * spend, plus all that has been spent, less what the group has spent. With
 * `fund` unknown the room and `fits` are null. A group is outside its room
 * when `fits` is false.
 */
export function groupExposure(
  rows: ReadonlyMap<number, RiskRow>,
  settings: SizingSettings,
  fund: bigint | null,
): Record<string, GroupExposureHealth> {
  const losses: [bigint, bigint, bigint] = [0n, 0n, 0n];
  const spent: [bigint, bigint, bigint] = [0n, 0n, 0n];
  for (const row of rows.values()) {
    const group = groupOfClass(row.assetClass);
    losses[group] += exposureLoss(
      {
        group,
        mark: row.mark,
        openInterestCap: row.openInterestCap,
        liqPenaltyBps: row.liqPenaltyBps,
      },
      settings.gapBps[group],
    );
    spent[group] += row.insuranceSpent;
  }
  const everSpent = spent[0] + spent[1] + spent[2];
  return Object.fromEntries(
    SIZING_GROUPS.map((name, group) => {
      if (fund === null) {
        return [
          name,
          { lossAtGap: losses[group].toString(), room: null, fits: null },
        ];
      }
      const share = BigInt(settings.shareBps[group]);
      const left = ((fund + everSpent) * share) / 10_000n - spent[group];
      const room = left > 0n ? left : 0n;
      return [
        name,
        {
          lossAtGap: losses[group].toString(),
          room: room.toString(),
          fits: losses[group] <= room,
        },
      ];
    }),
  );
}

/** A class with no group counts with crypto, as the program counts a market with no extension. */
function groupOfClass(assetClass: number): number {
  try {
    return groupOf(assetClass);
  } catch {
    return 0;
  }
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
    const name = SIZING_GROUPS[groupOfClass(row.assetClass)];
    sums.set(name, (sums.get(name) ?? 0n) + row.uncoveredShortfall);
  }
  return sums;
}
