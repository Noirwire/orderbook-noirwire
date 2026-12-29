/**
 * What each bot says of its own health, for alerts to read: a JSON file the
 * bot rewrites after each round or pass, off unless the bot's
 * `<BOT>_HEALTH_FILE` names a path. It holds when each duty last succeeded
 * and last failed, and what the bot reads of each market (the mark's age, the
 * funding clock's age, the session against the calendar), each group's
 * recorded shortfall and custody against its cap, as far as the bot reads
 * them, and what its fee payer spent on the rollup. The file carries no secret and is readable by every user; it is
 * written beside itself and renamed in, so a reader never sees half of it. A
 * write that fails is said once until one works again, and never stops a bot.
 */
import { filePublisher } from "./heartbeat";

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
  /** The crank's funding updates of the market that failed in a row. */
  fundingFailures?: number;
  session?: "open" | "closed";
  calendar?: "open" | "closed" | "unknown";
  hours?: "open" | "closed" | "reopening";
  /** On a wound-down market, the seats of the keeper's run it has still to settle. */
  settleSeatsLeft?: number;
  /** On a wound-down market, the seats of the keeper's run its range settlement passed over and none has settled since: how many, and the first few. */
  settlePassedOver?: { count: number; first: number[] };
};

/** What a bot's fee payer spent on the rollup, from its balance there read each round. */
export type RollupFeeHealth = {
  /** The balance as last read. */
  lamports: number;
  /** What it has fallen by since the bot started. */
  spentLamports: number;
  /** What it fell by in the last hour. */
  spentLastHourLamports: number;
  /** Whether the ALERT on it stands. */
  alerting: boolean;
};

/** What the crank last made of one price source: its outcome, its failed rounds in a row, and when a source backing off is tried again (null when it is not). */
export type SourceHealth = {
  outcome: string;
  failingRounds: number;
  retryAtMs: number | null;
};

/** The keeper's collateral against the margin of taking over the largest position the position caps allow, in quote atoms as decimal strings. */
export type KeeperDepositHealth = {
  collateral: string;
  needed: string;
  /** Whether the collateral covers that takeover. */
  enough: boolean;
};

/** One sizing group's loss at its planned gap against its room, in quote atoms as decimal strings; the room and `fits` are null while the fund is not known. */
export type GroupExposureHealth = {
  lossAtGap: string;
  room: string | null;
  fits: boolean | null;
};

export type HealthReport = {
  v: number;
  bot: string;
  network: string;
  writtenAtMs: number;
  duties: Record<string, DutyRecord>;
  markets: Record<string, MarketHealth>;
  /** The crank's price sources, by name. */
  sources?: Record<string, SourceHealth>;
  /** The keeper's signer's lamports, which pay its fees, as last read. */
  signerLamports?: number;
  /** How long the keeper's last pass took, in seconds. */
  lastPassSeconds?: number;
  /** Each sizing group's recorded shortfall, in quote atoms, as a decimal string. */
  groups?: Record<string, string>;
  /** What custody books against its cap, in collateral atoms, as decimal strings, and the share used in percent. */
  custody?: { booked: string; cap: string; usedPercent: number } | null;
  /** What the bot's fee payer spent on the rollup. */
  rollupFees?: RollupFeeHealth;
  /** The keeper's collateral against the largest takeover the position caps allow. */
  keeperDeposit?: KeeperDepositHealth;
  /** Each sizing group's loss at its planned gap against its room, by the group's name. */
  exposure?: Record<string, GroupExposureHealth>;
};

/** A bot's health as it goes: duties, markets, groups and custody, read out as one report. */
export class Health {
  private duties = new Map<string, DutyRecord>();
  private markets = new Map<number, MarketHealth>();
  private sources = new Map<string, SourceHealth>();
  private vitals:
    { signerLamports: number; lastPassSeconds: number } | undefined;
  private groups: Record<string, string> | undefined;
  private custody: HealthReport["custody"];
  private rollupFees: RollupFeeHealth | undefined;
  private deposit: KeeperDepositHealth | undefined;
  private groupExposure: Record<string, GroupExposureHealth> | undefined;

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

  /** The keeper's signer balance and its last pass's length. */
  keeper(vitals: { signerLamports: number; lastPassSeconds: number }): void {
    this.vitals = vitals;
  }

  /** What the crank last made of price source `name`. */
  source(name: string, health: SourceHealth): void {
    this.sources.set(name, health);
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

  /** What the bot's fee payer spent on the rollup, as last read. */
  fees(spent: RollupFeeHealth): void {
    this.rollupFees = spent;
  }

  /** The keeper's collateral against the largest takeover the position caps allow. */
  keeperDeposit(check: KeeperDepositHealth): void {
    this.deposit = check;
  }

  /** Each group's loss at its planned gap against its room, by group name. */
  exposure(byGroup: Record<string, GroupExposureHealth>): void {
    this.groupExposure = byGroup;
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
    if (this.sources.size > 0) {
      report.sources = Object.fromEntries(this.sources);
    }
    if (this.vitals !== undefined) Object.assign(report, this.vitals);
    if (this.groups !== undefined) report.groups = this.groups;
    if (this.custody !== undefined) report.custody = this.custody;
    if (this.rollupFees !== undefined) report.rollupFees = this.rollupFees;
    if (this.deposit !== undefined) report.keeperDeposit = this.deposit;
    if (this.groupExposure !== undefined) report.exposure = this.groupExposure;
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
  const publish = filePublisher(path, `health to ${name}`, "The bot", say);
  return (report) => publish(JSON.stringify(report));
}
