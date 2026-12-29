/**
 * What the session bot sends and says, and what the crank and the keeper read
 * of a market's hours, as plain functions of what the chain holds and what the
 * calendar says (`ops/session-calendar.ts`). A market of a class that never
 * closes, crypto and the index, is always open here and is never named in a
 * `set_session_v4` (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.8).
 */
import { PublicKey } from "@solana/web3.js";
import { ORACLE_HEALTH, SESSION, type RiskRow } from "../sdk/dist/index.js";
import {
  openedWithin,
  scheduleOf,
  sessionAt,
  type Calendar,
  type CalendarSession,
  type Schedule,
} from "./session-calendar";

/** How a market's hours read to the crank and the keeper. */
export type Hours = "open" | "closed" | "reopening";

/**
 * Seconds after a market opens in which a price incident there is the gap of
 * its reopening (`CRANK_REOPEN_GRACE`): said, and not counted as a failure.
 * Two of the launch's 900 s settling windows, so a gap confirmed a few prints
 * after the open has run its window out before the bots count it again.
 */
export const REOPEN_GRACE_SECONDS = 1_800;

/** What the bots read of one market with an extension. */
export type MarketSessionState = {
  marketId: number;
  assetClass: number;
  /** `SESSION.open` or `SESSION.closed`, as the market's extension holds it. */
  session: number;
  /** When the session last changed, in rollup seconds, from the market's risk row; 0 when never. */
  sessionChangedAt: number;
  /** Whether the market is wound down: its session can no longer change, so the bot leaves it alone. */
  woundDown?: boolean;
};

/**
 * A market's hours: closed while its session on chain is closed or its
 * schedule says closed (the feed of a closed market may fall silent, which is
 * then no fault); reopening for `graceSeconds` after either turned open; open
 * otherwise. `clock` is the rollup's, in seconds; `nowMs` the wall clock the
 * calendar is read at.
 */
export function marketHours(
  market: MarketSessionState,
  calendar: Calendar,
  clock: number,
  nowMs: number,
  graceSeconds: number,
): Hours {
  const name = scheduleOf(market.assetClass);
  const schedule = name === null ? null : calendar[name];
  if (
    market.session === SESSION.closed ||
    (schedule !== null && sessionAt(schedule, nowMs) === "closed")
  ) {
    return "closed";
  }
  const chainOpened =
    market.sessionChangedAt > 0 &&
    clock - market.sessionChangedAt < graceSeconds;
  if (
    chainOpened ||
    (schedule !== null && openedWithin(schedule, nowMs, graceSeconds))
  ) {
    return "reopening";
  }
  return "open";
}

/**
 * How long before its scheduled time a close is due (two rounds), so that it
 * lands while the closing market's feed still prints and the market gets a
 * frozen mark: a later close is recorded all the same, with none until a print
 * reaches its row. An open is due at its scheduled time.
 */
const CLOSE_LEAD_MS = 30_000;

/** What the schedule wants at `nowMs`, a close counting from `CLOSE_LEAD_MS` before it. */
function wantedAt(schedule: Schedule, nowMs: number): CalendarSession {
  const now = sessionAt(schedule, nowMs);
  return now === "open" &&
    sessionAt(schedule, nowMs + CLOSE_LEAD_MS) === "closed"
    ? "closed"
    : now;
}

/** One `set_session_v4` the bot sends. */
export type SessionStep = { marketId: number; to: number };

/** What the bot does in one round: the calls to send and the lines to say. */
export type SessionPlan = {
  steps: SessionStep[];
  lines: string[];
  /** What the calendar says of each market that can close; a market that never closes is absent. */
  wanted: Map<number, CalendarSession>;
};

const sessionName = (session: number) =>
  session === SESSION.closed ? "closed" : "open";

/**
 * The calls that bring each market's session on chain to what its schedule
 * says at `nowMs`. A market that never closes is passed over. An unknown
 * answer (past the calendar's dates) sends nothing. A close waits while the
 * `sessions` bit is clear, which the program would refuse; an open never
 * waits, since the program never gates it. A market already where its
 * schedule says is left alone, so a round sends nothing at all in steady state
 * and a restart at any moment sends only what is still due. A market in `held`
 * (the override file's, closed by the admin by hand) is wanted closed whatever
 * its schedule says.
 */
export function sessionPlan(
  markets: MarketSessionState[],
  calendar: Calendar,
  nowMs: number,
  sessionsBitOpen: boolean,
  held: ReadonlySet<number> = new Set(),
): SessionPlan {
  const steps: SessionStep[] = [];
  const lines: string[] = [];
  const wanted = new Map<number, CalendarSession>();
  for (const market of markets) {
    const name = scheduleOf(market.assetClass);
    if (name === null || market.woundDown) continue;
    const scheduled = wantedAt(calendar[name], nowMs);
    const isHeld = held.has(market.marketId);
    if (isHeld && scheduled === "open" && market.session === SESSION.closed) {
      lines.push(
        `market ${market.marketId}: held closed by the override file, though the ${name} calendar says open`,
      );
    }
    const want = isHeld ? "closed" : scheduled;
    wanted.set(market.marketId, want);
    if (want === "unknown") {
      lines.push(
        `market ${market.marketId}: the ${name} calendar has no answer for now, so its session (${sessionName(market.session)}) is left as it is`,
      );
      continue;
    }
    const to = want === "closed" ? SESSION.closed : SESSION.open;
    if (to === market.session) continue;
    if (to === SESSION.closed && !sessionsBitOpen) {
      lines.push(
        `market ${market.marketId}: the ${name} calendar says closed, but the sessions bit is clear, so the program would refuse the close: it waits for the bit`,
      );
      continue;
    }
    steps.push({ marketId: market.marketId, to });
  }
  return { steps, lines, wanted };
}

/**
 * The line to say, once for each market, that a wound-down market is left
 * alone: its session is final, so the program would refuse every change.
 * `said` holds the markets already said, and comes back with the new ones.
 */
export function announceWoundDown(
  said: ReadonlySet<number>,
  markets: MarketSessionState[],
): { said: Set<number>; lines: string[] } {
  const after = new Set(said);
  const lines: string[] = [];
  for (const { marketId, woundDown } of markets) {
    if (!woundDown || after.has(marketId)) continue;
    after.add(marketId);
    lines.push(
      `market ${marketId} is wound down: its session is final, so the bot sets nothing on it and says nothing more of it`,
    );
  }
  return { said: after, lines };
}

/** How the chain and the calendar disagree on a market. */
export type Disagreement = { chain: number; calendar: CalendarSession };

/** A disagreement that has begun: when, and when it was last said, null before the first alert. */
export type Standing = {
  since: number;
  saidAt: number | null;
  detail: Disagreement;
};

/** How often a disagreement that lasts is said again. */
const SAY_AGAIN_MS = 180_000;

/** Seconds a market's session may differ from its calendar before the bot says so (`SESSIONS_ALERT_AFTER`). */
export const DISAGREE_ALERT_SECONDS = 120;

/** Each market's disagreement now, from what the chain holds and what the calendar wants, or null where they agree. */
export function disagreements(
  markets: MarketSessionState[],
  wanted: ReadonlyMap<number, CalendarSession>,
): Map<number, Disagreement | null> {
  const now = new Map<number, Disagreement | null>();
  for (const market of markets) {
    const want = wanted.get(market.marketId);
    if (want === undefined) continue;
    const agree =
      want !== "unknown" &&
      (want === "closed") === (market.session === SESSION.closed);
    now.set(
      market.marketId,
      agree ? null : { chain: market.session, calendar: want },
    );
  }
  return now;
}

/**
 * The disagreements standing after a round, and the lines to say: nothing
 * while one is younger than `boundMs`, one alert once it is older, the alert
 * again every three minutes while it lasts, and one line when it ends after an
 * alert. A market the round did not read keeps what stood.
 */
export function afterDisagreement(
  before: ReadonlyMap<number, Standing>,
  now: ReadonlyMap<number, Disagreement | null>,
  nowMs: number,
  boundMs: number,
): { after: Map<number, Standing>; lines: string[] } {
  const after = new Map<number, Standing>();
  const lines: string[] = [];
  for (const id of new Set([...before.keys(), ...now.keys()])) {
    const earlier = before.get(id);
    if (!now.has(id)) {
      if (earlier) after.set(id, earlier);
      continue;
    }
    const detail = now.get(id) ?? null;
    if (detail === null) {
      if (earlier?.saidAt != null) {
        lines.push(
          `RECOVERED market ${id}: its session and its calendar agree again after about ${Math.round((nowMs - earlier.since) / 1_000)} s`,
        );
      }
      continue;
    }
    const since = earlier?.since ?? nowMs;
    let saidAt = earlier?.saidAt ?? null;
    const due =
      nowMs - since >= boundMs &&
      (saidAt === null || nowMs - saidAt >= SAY_AGAIN_MS);
    if (due) {
      saidAt = nowMs;
      lines.push(
        `ALERT market ${id}: its session on chain is ${sessionName(detail.chain)} but the calendar says ${detail.calendar}, for ${Math.round((nowMs - since) / 1_000)} s. Check the session bot's log and key, and the sessions bit`,
      );
    }
    after.set(id, { since, saidAt, detail });
  }
  return { after, lines };
}

/**
 * Why the bot cannot set sessions with `key`, or null when it can: the root
 * record must name it as the session authority (`set_session_authority_v4`,
 * which only the admin sends).
 */
export function authorityRefusal(
  named: PublicKey | null,
  key: PublicKey,
): string | null {
  if (named?.equals(key)) return null;
  return (
    `ALERT the root record names ${named ? named.toBase58() : "no session authority"}, not this bot's key ${key.toBase58()}, ` +
    "so every set_session_v4 it sent would be refused SessionSignerInvalid. Nothing is sent until the admin names this key with set_session_authority_v4"
  );
}

/** `SessionTransitionInvalid`: the market already has the session asked for. */
export const SESSION_TRANSITION_INVALID = 6222;

/**
 * What a refused `set_session_v4` means: whether the market has the session
 * asked for all the same, and the line to say.
 */
export function refusedCall(
  { marketId, to }: SessionStep,
  code: number | null,
  why: string,
): { landed: boolean; line: string } {
  if (code !== SESSION_TRANSITION_INVALID) {
    return {
      landed: false,
      line: `market ${marketId}: set_session_v4 failed: ${why}`,
    };
  }
  return {
    landed: true,
    line: `market ${marketId}: already ${to === SESSION.closed ? "closed" : "opened"}`,
  };
}

/** What a close leaves in the market's risk row, as far as its frozen mark depends on it. */
export type ClosedRow = Pick<
  RiskRow,
  | "session"
  | "mark"
  | "publishTime"
  | "sessionChangedAt"
  | "maxPriceAge"
  | "oracleHealth"
  | "woundDown"
>;

const healthName = (health: number) =>
  Object.entries(ORACLE_HEALTH).find(([, value]) => value === health)?.[0] ??
  `unknown (${health})`;

/** Why the close recorded in `row` found no frozen mark, or null where it found one. */
function noFrozenMark(row: ClosedRow): string | null {
  if (row.mark === 0n) return "it had no mark";
  if (row.oracleHealth !== ORACLE_HEALTH.healthy) {
    return `its health was ${healthName(row.oracleHealth)}`;
  }
  const age = row.sessionChangedAt - row.publishTime;
  return age > BigInt(row.maxPriceAge) ? `its mark was ${age} s old` : null;
}

/**
 * The line to say for a market closed with no frozen mark, or null for one that
 * is open, wound down or holds one (05 7.1).
 */
export function lateCloseLine(marketId: number, row: ClosedRow): string | null {
  if (row.session !== SESSION.closed || row.woundDown !== 0) return null;
  const why = noFrozenMark(row);
  if (why === null) return null;
  return `ALERT market ${marketId}: closed with no frozen mark (${why} at the close). Its holders' withdrawals are refused until its feed publishes again, at the open at the latest`;
}

/**
 * The lines to say, once for each close, of the markets closed with no frozen
 * mark. `said` holds the close (`sessionChangedAt`) already said of each
 * market, and comes back with the new ones.
 */
export function announceLateCloses(
  said: ReadonlyMap<number, number>,
  rows: ReadonlyMap<number, ClosedRow>,
): { said: Map<number, number>; lines: string[] } {
  const after = new Map(said);
  const lines: string[] = [];
  for (const [marketId, row] of rows) {
    const line = lateCloseLine(marketId, row);
    const closedAt = Number(row.sessionChangedAt);
    if (line === null || after.get(marketId) === closedAt) continue;
    after.set(marketId, closedAt);
    lines.push(line);
  }
  return { said: after, lines };
}
