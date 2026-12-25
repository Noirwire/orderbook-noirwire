/**
 * What each bot says of its own health, for alerts to read: a JSON file the
 * bot rewrites after each round or pass, off unless the bot's
 * `<BOT>_HEALTH_FILE` names a path. It holds when each duty last succeeded
 * and last failed, and what the bot reads of each market (the mark's age, the
 * funding clock's age, the session against the calendar), each group's
 * recorded shortfall and custody against its cap, as far as the bot reads
 * them. The file carries no secret and is readable by every user; it is
 * written beside itself and renamed in, so a reader never sees half of it. A
 * write that fails is said once until one works again, and never stops a bot.
 */
import { chmodSync, renameSync, writeFileSync } from "fs";
import { at } from "./heartbeat";

export const HEALTH_VERSION = 1;

/** When a duty last succeeded and last failed, in Unix milliseconds; null for never. */
export type DutyRecord = {
  lastSuccessMs: number | null;
  lastFailureMs: number | null;
};

/** What a bot reads of one market; a field it does not read is left out. */
export type MarketHealth = {
  markAgeSeconds?: number | null;
  fundingAgeSeconds?: number | null;
  session?: "open" | "closed";
  calendar?: "open" | "closed" | "unknown";
  hours?: "open" | "closed" | "reopening";
};

export type HealthReport = {
  v: number;
  bot: string;
  network: string;
  writtenAtMs: number;
  duties: Record<string, DutyRecord>;
  markets: Record<string, MarketHealth>;
  /** Each sizing group's recorded shortfall, in quote atoms, as a decimal string. */
  groups?: Record<string, string>;
  /** What custody books against its cap, in collateral atoms, as decimal strings, and the share used in percent. */
  custody?: { booked: string; cap: string; usedPercent: number } | null;
};

/** A bot's health as it goes: duties, markets, groups and custody, read out as one report. */
export class Health {
  private duties = new Map<string, DutyRecord>();
  private markets = new Map<number, MarketHealth>();
  private groups: Record<string, string> | undefined;
  private custody: HealthReport["custody"];

  constructor(
    readonly bot: string,
    readonly network: string,
  ) {}

  /** Records that `duty` succeeded or failed at `nowMs`. */
  duty(name: string, ok: boolean, nowMs: number): void {
    const before = this.duties.get(name) ?? {
      lastSuccessMs: null,
      lastFailureMs: null,
    };
    this.duties.set(
      name,
      ok
        ? { ...before, lastSuccessMs: nowMs }
        : { ...before, lastFailureMs: nowMs },
    );
  }

  /** Merges `fields` into what is held for market `marketId`. */
  market(marketId: number, fields: MarketHealth): void {
    this.markets.set(marketId, {
      ...(this.markets.get(marketId) ?? {}),
      ...fields,
    });
  }

  /** Each group's recorded shortfall, by group name. */
  shortfalls(byGroup: ReadonlyMap<string, bigint>): void {
    this.groups = Object.fromEntries(
      [...byGroup].map(([group, atoms]) => [group, atoms.toString()]),
    );
  }

  /** Custody's booked amount against its cap; null when there is no meter. */
  custodyOf(booked: bigint | null, cap: bigint | null): void {
    this.custody =
      booked === null || cap === null
        ? null
        : {
            booked: booked.toString(),
            cap: cap.toString(),
            usedPercent: usedPercent(booked, cap),
          };
  }

  report(nowMs: number): HealthReport {
    const report: HealthReport = {
      v: HEALTH_VERSION,
      bot: this.bot,
      network: this.network,
      writtenAtMs: nowMs,
      duties: Object.fromEntries(this.duties),
      markets: Object.fromEntries([...this.markets].sort(([a], [b]) => a - b)),
    };
    if (this.groups !== undefined) report.groups = this.groups;
    if (this.custody !== undefined) report.custody = this.custody;
    return report;
  }
}

/** `booked` as a share of `cap`, in whole percent rounded down; 100 for a cap of zero with anything booked. */
export function usedPercent(booked: bigint, cap: bigint): number {
  if (cap === 0n) return booked === 0n ? 0 : 100;
  return Number((booked * 100n) / cap);
}

/**
 * A function that writes a report to `path`; with no `path` it does nothing.
 * The report is written beside the file and renamed in.
 */
export function healthFile(
  path: string | undefined,
  name: string,
  say: (line: string) => void = console.log,
): (report: HealthReport) => void {
  let failing = false;
  return (report) => {
    if (path === undefined || path === "") return;
    const partial = `${path}.tmp`;
    try {
      writeFileSync(partial, JSON.stringify(report), { mode: 0o644 });
      chmodSync(partial, 0o644);
      renameSync(partial, path);
    } catch (error) {
      if (!failing) {
        say(
          `${at()} health to ${name} failed: ${error instanceof Error ? error.message.split("\n")[0] : String(error)}. The bot goes on; check the file's directory.`,
        );
      }
      failing = true;
      return;
    }
    if (failing) {
      say(`${at()} health to ${name} works again`);
      failing = false;
    }
  };
}
