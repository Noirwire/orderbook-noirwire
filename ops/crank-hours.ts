/**
 * How the crank counts a source by its market's hours (`marketHours`,
 * `ops/session-plan.ts`). The program syncs a closed market's price like an
 * open one's (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.8),
 * so the crank goes on syncing it; what changes is what counts toward its
 * give-up and what it says:
 *
 * - closed: a silent feed is expected and is said once, not alerted every
 *   three minutes; a price incident is alerted, but not counted, so a gap
 *   while closed never restarts the crank and stops every other market's sync;
 * - reopening: a price incident is the gap of the open (the first print past
 *   `max_move_bps` dislocates, a confirming one settles and leaves the market
 *   reduce-only until the admin resumes it), alerted and not counted for the
 *   grace;
 * - open: every failure counts, and so does an incident (a market's or the
 *   USDC guard's depeg), which is alerted too: it holds the dead-man's switch
 *   while it lasts, but like any one source's trouble it never stops the crank
 *   (`ops/crank-sources.ts`).
 *
 * A refused or unreadable source counts whatever the hours: that is a fault
 * the hours do not explain.
 */
import type { Hours } from "./session-plan";
import {
  standing,
  type Notice,
  type Standing,
  type SyncOutcome,
} from "./upkeep";

/** What the hours explain of a source's round. */
export type Held = {
  kind: "quiet" | "closed incident" | "reopening gap" | "open incident";
  outcome: SyncOutcome;
};

/** A source's round once its market's hours are read: what counts, whether its silence is alerted, and what the hours hold. */
export type Counted = {
  counted: SyncOutcome;
  silent: boolean;
  held: Held | null;
};

const INCIDENTS: ReadonlySet<SyncOutcome> = new Set([
  "dislocated",
  "settling",
  "depegged",
]);

const INCIDENT_BY_HOURS: Record<Hours, Held["kind"]> = {
  closed: "closed incident",
  reopening: "reopening gap",
  open: "open incident",
};

export function countedByHours(outcome: SyncOutcome, hours: Hours): Counted {
  if (hours === "closed" && outcome === "silent") {
    return {
      counted: "unchanged",
      silent: false,
      held: { kind: "quiet", outcome },
    };
  }
  if (INCIDENTS.has(outcome)) {
    return {
      counted: hours === "open" ? outcome : "unchanged",
      silent: false,
      held: { kind: INCIDENT_BY_HOURS[hours], outcome },
    };
  }
  return { counted: outcome, silent: outcome === "silent", held: null };
}

const heldLine = (
  source: string,
  { kind, outcome }: Held,
  graceSeconds: number,
  again: boolean,
) => {
  if (kind === "quiet") {
    return `${source}: closed, and its feed publishes nothing newer: expected while closed, so not counted; the crank syncs whatever it publishes`;
  }
  if (kind === "closed incident") {
    return `ALERT ${source}: closed, and its price is ${outcome}${again ? ", still" : ""}. Not counted while closed; the crank keeps syncing, and once the price is healthy the admin resumes the market with resume_market_v4`;
  }
  if (kind === "open incident") {
    const after =
      outcome === "depegged"
        ? "every perp takes only orders that reduce risk until the guard passes again"
        : "a settled incident leaves the market reduce-only until the admin resumes it, once its price is healthy, with ACTION=market-status MARKET=<its id> STATUS=active of the admin tool (make mainnet-next-admin)";
    return `ALERT ${source}: ${outcome}${again ? ", still" : ""}. The crank goes on syncing it and every other source; the dead-man's switch is held while it lasts; ${after}`;
  }
  return `ALERT ${source}: ${outcome} at its open${again ? ", still" : ""}: the reopening gap. Not counted for ${graceSeconds} s after the open (CRANK_REOPEN_GRACE); a settled gap leaves the market reduce-only until the admin resumes it with resume_market_v4`;
};

/**
 * What the hours hold after a round, and the lines to say: a quiet feed once
 * when it begins and once when it ends, an incident they explain when it
 * begins, every three minutes while it lasts, and when it ends. A source the
 * round did not read keeps what stood.
 */
export function afterHeld(
  before: ReadonlyMap<string, Standing<Held>>,
  now: ReadonlyMap<string, Held | null>,
  nowMs: number,
  graceSeconds: number,
): { after: Map<string, Standing<Held>>; lines: string[] } {
  const after = new Map<string, Standing<Held>>();
  const lines: string[] = [];
  for (const name of new Set([...before.keys(), ...now.keys()])) {
    const earlier = before.get(name);
    if (!now.has(name)) {
      if (earlier) after.set(name, earlier);
      continue;
    }
    const detail = now.get(name) ?? null;
    const changed =
      earlier !== undefined &&
      detail !== null &&
      earlier.detail.kind !== detail.kind;
    const { state, notice } = standing(
      changed ? undefined : earlier,
      detail,
      nowMs,
    );
    if (state) after.set(name, state);
    const line = noticeLine(name, notice, state, earlier, nowMs, graceSeconds);
    if (line) lines.push(line);
  }
  return { after, lines };
}

function noticeLine(
  name: string,
  notice: Notice,
  state: Standing<Held> | undefined,
  earlier: Standing<Held> | undefined,
  nowMs: number,
  graceSeconds: number,
): string | null {
  if (notice === "ended" && earlier) {
    return `${name}: ${earlier.detail.kind} ended after about ${Math.round((nowMs - earlier.since) / 1_000)} s`;
  }
  if (!state || notice === null) return null;
  if (notice === "repeat" && state.detail.kind === "quiet") return null;
  return heldLine(name, state.detail, graceSeconds, notice === "repeat");
}
