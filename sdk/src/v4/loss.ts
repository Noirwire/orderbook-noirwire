/**
 * The loss bounds of the next layout (docs/next-layout/08-loss-bounds.md, sections 3 to
 * 6): the gate bits, the root record's loss settings, a seat's principal in its sidecar
 * row and a group's room, in plain integers for the operator's reports.
 */
import { Reader } from "../bytes.js";
import { SIDECAR_PREFIX_LEN, SIDECAR_ROW_LEN } from "./accounts.js";

/** Bit 11, `group_caps`: the insurance seat spends at most its group's share on a market's shortfalls, a dislocated market holds only its group's seats, and a liquidation may act on a settling mark. Needs `SIZING`. */
export const GROUP_CAPS = 1 << 11;
/** Bit 12, `profit_wait`: a withdrawal above the seat's principal waits after an incident. Needs `GROUP_CAPS` and the pool. */
export const PROFIT_WAIT = 1 << 12;
/** Bit 13, `house_first`: the house seat takes a bankrupt position at its bankruptcy price before insurance pays. */
export const HOUSE_FIRST = 1 << 13;

/**
 * Bit 15, `group_wait`: profit waits only for the market groups a seat traded in during
 * their wait, and for every seat while a market has an incident or records a loss. Needs
 * `PROFIT_WAIT`, and opens only while nothing waits.
 */
export const GROUP_WAIT = 1 << 15;

/** The longest profit wait, in seconds. */
export const MAX_PROFIT_WAIT = 7 * 24 * 3_600;
/** The shortest profit wait that applies, in seconds: a setting below it, zero by default, waits this long. */
export const MIN_PROFIT_WAIT = 3_600;
/** The shortest and the longest stale span the dead feed limit may name, in seconds. */
export const MIN_DEAD_AFTER = 3_600;
export const MAX_DEAD_AFTER = 7 * 24 * 3_600;

const ROOT4_PROFIT_WAIT_AT = 88;
const ROOT4_DEAD_AFTER_AT = 92;
const PRINCIPAL_LOW_AT = 116;
const PRINCIPAL_HIGH_AT = 124;
const BPS = 10_000n;

export type LossSettings = { profitWait: number; deadAfter: number };

/** The loss settings `set_loss_settings_v4` writes in the root record. */
export function lossSettingsOf(root4: Uint8Array): LossSettings {
  const reader = new Reader(root4, ROOT4_PROFIT_WAIT_AT);
  const profitWait = reader.u32();
  return { profitWait, deadAfter: reader.seek(ROOT4_DEAD_AFTER_AT).u32() };
}

/** Whether `set_loss_settings_v4` accepts the settings. */
export function lossSettingsInBounds(settings: LossSettings): boolean {
  const { profitWait, deadAfter } = settings;
  return (
    Number.isInteger(profitWait) &&
    profitWait >= 0 &&
    profitWait <= MAX_PROFIT_WAIT &&
    Number.isInteger(deadAfter) &&
    deadAfter >= MIN_DEAD_AFTER &&
    deadAfter <= MAX_DEAD_AFTER
  );
}

/** A seat's principal: what its owner paid in net of what it took out, from the sidecar account's data. */
export function principalOf(sidecar: Uint8Array, seat: number): bigint {
  const row = SIDECAR_PREFIX_LEN + seat * SIDECAR_ROW_LEN;
  const reader = new Reader(sidecar, row + PRINCIPAL_LOW_AT);
  const low = BigInt(reader.u32());
  const high = BigInt(reader.seek(row + PRINCIPAL_HIGH_AT).u32());
  return (high << 32n) | low;
}

/**
 * A group's room: its share of the fund as it stood before any counted spend, less what
 * its markets have spent, never below zero.
 */
export function groupRoom(
  shareBps: number,
  insurance: bigint,
  spentByGroup: bigint[],
  group: number,
): bigint {
  const fund =
    (insurance > 0n ? insurance : 0n) +
    spentByGroup.reduce((sum, spent) => sum + spent, 0n);
  const share = (BigInt(shareBps) * fund) / BPS;
  const spent = spentByGroup[group] ?? 0n;
  return share > spent ? share - spent : 0n;
}
