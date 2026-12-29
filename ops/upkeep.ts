/**
 * What the crank and the liquidation keeper decide, apart from the network so
 * it can be checked without one.
 */
import { createHash } from "crypto";
import type { PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  HEAP_GROW_ENTRIES,
  INSURANCE_SEAT,
  LIQUIDATION_STATUS,
  ORACLE_HEALTH,
  QUOTE_STATE,
  RECONCILE_SEATS_PER_CALL,
  SIDE,
  type MarketParams,
  type Root4,
} from "../sdk/dist/index.js";
import type { Health } from "./bot-health";
import { errorLine, type Target } from "./deployment";
import { at } from "./heartbeat";

/** The largest number the program keeps in 32 bits. */
export const U32_MAX = 0xffff_ffff;

/**
 * A setting read from a variable: a positive whole number up to `max`, or
 * `fallback` when it is not set. Anything else stops the process before it
 * starts, since a count that is not a number would never be reached, a pause
 * that is not one would not pause, and a number past what the program stores
 * would be cut to another one on the way.
 */
export function positiveInteger(
  name: string,
  value: string | undefined,
  fallback: number | null,
  max = Number.MAX_SAFE_INTEGER,
): number {
  if (value === undefined || value === "") {
    if (fallback === null) throw new Error(`Set ${name}.`);
    return fallback;
  }
  if (!/^[1-9]\d*$/.test(value)) {
    throw new Error(`${name} is ${value}, not a positive whole number.`);
  }
  if (BigInt(value) > BigInt(max)) {
    throw new Error(`${name} is ${value}, more than ${max}.`);
  }
  return Number(value);
}

/**
 * An error that means the setup is wrong, such as a missing key or seat, an
 * exchange that is not in the rollup or no market bound to a price: running
 * on would not help, so the process stops at once.
 */
export class SetupError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "SetupError";
  }
}

/**
 * What to do about an error caught at the end of a round. Only a setup that
 * is wrong stops the process: a `SetupError`, or the refusals the deployment
 * checks make ("Nothing was sent."). Every other error, such as a 5xx or 429
 * from an endpoint, a refused connection, a timeout or a fetch that failed,
 * is an outage that can end, so the round is counted as failed and retried.
 */
export function roundErrorKind(error: unknown): "fatal" | "retry" {
  if (error instanceof SetupError) return "fatal";
  if (error instanceof Error && error.message.includes("Nothing was sent.")) {
    return "fatal";
  }
  return "retry";
}

/** The longest pause after failed rounds, in milliseconds. */
export const MAX_BACKOFF_MS = 60_000;

/**
 * The pause before the next round: `everyMs` after a good round, doubled for
 * each round in a row that hit an error, but never beyond `MAX_BACKOFF_MS`
 * and never below `everyMs`.
 */
export function backoffMs(everyMs: number, erroredInARow: number): number {
  const doubled = everyMs * 2 ** Math.min(erroredInARow, 30);
  return Math.max(everyMs, Math.min(MAX_BACKOFF_MS, doubled));
}

/** The longest deadline a setting may name, in seconds: a timer holds 2^31 ms at most. */
export const MAX_DEADLINE_SECONDS = 3_600;

/**
 * Runs `work` and gives up on it after `seconds`: the promise rejects with an
 * error that names `what`, which `roundErrorKind` reads as an outage that can
 * end, so the round counts as failed and the loop goes on. A request that
 * never answers (a network outage can leave one pending for good) would
 * otherwise stop the loop for as long as it hangs. A request in flight cannot
 * be cancelled and its result is dropped, but `work` is handed a signal that
 * aborts with the deadline error when time is up: work that goes on to sign
 * more requests must check it (`signal.throwIfAborted()`) before each one, or
 * it keeps signing with the same keys while the next round starts.
 */
export async function withDeadline<T>(
  what: string,
  seconds: number,
  work: (signal: AbortSignal) => Promise<T>,
): Promise<T> {
  const abandoned = new AbortController();
  let timer: NodeJS.Timeout | undefined;
  const expired = new Promise<never>((_, reject) => {
    timer = setTimeout(() => {
      const error = new Error(`${what} did not finish within ${seconds} s`);
      abandoned.abort(error);
      reject(error);
    }, seconds * 1_000);
  });
  try {
    return await Promise.race([work(abandoned.signal), expired]);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Starts `work` under a deadline without waiting for it. A pass that fails or
 * overruns is reported at once through `failed`, so a caller can withhold a
 * heartbeat; but the pass stays the caller's to keep in flight until the work
 * itself ends, because a send that outlived its deadline may still land. Then
 * `settled` is called once, with whether the work really failed: a late
 * success is a success. A request that never answers would hold the pass for
 * good, so after a second deadline it settles as failed and the next pass may
 * start; a fire that lands after that does no harm, as a later pass reads the
 * book it left. The caller starts no second pass before `settled`.
 */
export function startUntilSettled(
  what: string,
  seconds: number,
  work: (signal: AbortSignal) => Promise<unknown>,
  failed: (error: unknown) => void,
  settled: (failed: boolean) => void,
): void {
  let underlying: Promise<unknown> = Promise.resolve();
  void withDeadline(what, seconds, (signal) => {
    underlying = (async () => work(signal))();
    return underlying;
  }).then(
    () => settled(false),
    async (error) => {
      failed(error);
      let timer: NodeJS.Timeout | undefined;
      const givenUp = new Promise<boolean>((done) => {
        timer = setTimeout(() => done(true), seconds * 1_000);
      });
      const outcome = await Promise.race([
        underlying.then(
          () => false,
          () => true,
        ),
        givenUp,
      ]);
      clearTimeout(timer);
      settled(outcome);
    },
  );
}

/**
 * Why the keeper must not start on its seat, or null. A takeover needs the
 * keeper's own margin: a seat with no collateral would find every
 * liquidatable seat and be unable to take it.
 */
export function emptySeatRefusal(
  seat: number,
  collateral: bigint,
): string | null {
  if (collateral > 0n) return null;
  return `The keeper's seat ${seat} holds no collateral, so it could not take over a liquidatable seat. Fund it first: run the setup target with KEEPER_DEPOSIT, or, where the admin key is gone, the keeper-deposit target from any funded wallet.`;
}

/**
 * Slack on top of the keeper's pause for the rest of a sweep and the
 * rollup's lag: a sweep syncs the keeper's view first and then reads, and a
 * paused market is skipped, so this is a few round trips, not a sweep of the
 * table.
 */
const KEEPER_SWEEP_ALLOWANCE_MS = 30_000;

/**
 * How long a keeper may go between two writes of its view and still be
 * running. It writes once at the start of each sweep, so the gap holds a whole
 * sweep (up to its deadline, `KEEPER_DEADLINE` seconds, and a blind sweep of a
 * full table takes about 100 s), then its pause between sweeps
 * (`KEEPER_EVERY` seconds), the longest the pause grows to while it backs off
 * after errors, and the allowance. A keeper that has written nothing for
 * longer than this is not running, or is too hurt to be relied on.
 */
export const keeperLiveWindowMs = (
  everySeconds: number,
  sweepDeadlineSeconds = 180,
) =>
  sweepDeadlineSeconds * 1_000 +
  everySeconds * 1_000 +
  MAX_BACKOFF_MS +
  KEEPER_SWEEP_ALLOWANCE_MS;

/**
 * Whether the keeper wrote its view between two reads of it. Every sweep
 * syncs the view before it looks at any market, and a sync records a
 * result, so a running keeper moves this counter even while the market is
 * paused, and nothing else writes the keeper's view.
 */
export const keeperWrote = (
  before: { resultsWritten: number },
  after: { resultsWritten: number },
) => after.resultsWritten > before.resultsWritten;

/** What a run knows of the keeper before it relies on it. */
export type KeeperSeen = {
  /** The collateral in the keeper's view, null while it has no seat. */
  collateral: bigint | null;
  /** The run's own record says the keeper's deposit landed; a seat funded before records existed has none. */
  deposited: boolean;
  /** The view was written while this run watched it, or null if it did not watch. */
  wrote: boolean | null;
  /** The seconds the run watched for. */
  watchedSeconds: number;
};

/**
 * Why the keeper cannot be relied on to liquidate once the market opens, or
 * null: it has a seat, the seat is funded, and the view was written while
 * this run watched. The seat is funded when the deployment records the
 * deposit or the keeper's own view already shows collateral: the view lags the
 * seat but never exceeds it, so collateral above zero is proof of a deposit
 * even where nothing recorded it.
 */
export function keeperNotReady(seen: KeeperSeen): string | null {
  if (seen.collateral === null) {
    return "the keeper has no seat: run setup with KEEPER_DEPOSIT, which opens and funds it, then start the keeper (make mainnet-keeper or make rehearsal-keeper) and run this again";
  }
  if (!seen.deposited && seen.collateral <= 0n) {
    return "the keeper's seat is not funded: run setup with KEEPER_DEPOSIT, then start the keeper and run this again";
  }
  if (seen.wrote === null) return null;
  if (!seen.wrote) {
    return (
      `no keeper is running on the keeper's seat: its view was not written in the ${seen.watchedSeconds} s this run watched it, ` +
      "and a running keeper writes it every sweep, KEEPER_EVERY seconds apart and up to a minute more while it backs off. " +
      "Start the keeper (make mainnet-keeper or make rehearsal-keeper), wait for its first sweep to log, " +
      "give this run the same KEEPER_EVERY, and run this again"
    );
  }
  if (seen.collateral <= 0n) {
    return "the keeper's seat holds no collateral: run setup with KEEPER_DEPOSIT, wait for the keeper's next sweep, and run this again";
  }
  return null;
}

/**
 * What one sync of one source came to. `raced` is a refusal for an
 * observation that is not newer than the one recorded, or too soon after it:
 * another crank got there first, which is what two cranks are for.
 * `silent` is an oracle that has published nothing newer within the source's
 * max age (the newest observation is older than that, or the program refused
 * it as too old): the crank is healthy and cannot mend it, so it is not a
 * failure, and `afterSilence` raises the alert for it.
 * `future` is an observation stamped after the rollup's own clock (the
 * program's `PriceFromTheFuture`): the oracle's stamp or the clocks are ahead,
 * the program refuses it and keeps its mark, and the crank retries it in a
 * second with an alert line, so it is not a failure.
 * `dislocated`, `settling` and `depegged` are a sync the program took that
 * left a price incident open (RULES 9 and 9a): a sync that succeeds can be
 * the one that starts it.
 */
export type SyncOutcome =
  | "synced"
  | "unchanged"
  | "raced"
  | "silent"
  | "future"
  | "refused"
  | "unreadable"
  | "dislocated"
  | "settling"
  | "depegged";

const FAILURES: ReadonlySet<SyncOutcome> = new Set([
  "refused",
  "unreadable",
  "dislocated",
  "settling",
  "depegged",
]);

/** The name `value` has in a table of the program's codes, such as `MARKET_STATUS`, or the number itself. */
export const nameIn = (table: Record<string, number>, value: number) =>
  Object.keys(table).find((name) => table[name] === value) ?? `${value}`;

/** The incident a market's `oracleHealth` records, or null while it is healthy. */
export function marketIncident(oracleHealth: number): SyncOutcome | null {
  if (oracleHealth === ORACLE_HEALTH.dislocated) return "dislocated";
  if (oracleHealth === ORACLE_HEALTH.settling) return "settling";
  return null;
}

/** The incident the USDC guard's state records, or null while it is healthy. */
export const guardIncident = (state: number): SyncOutcome | null =>
  state === QUOTE_STATE.healthy ? null : "depegged";

/**
 * A round's outcome once the source's state is read: an open incident outranks
 * anything but a failure, and a silent oracle, which the incident would only
 * repeat.
 */
export const withIncident = (
  outcome: SyncOutcome,
  incident: SyncOutcome | null,
): SyncOutcome =>
  incident === null ||
  FAILURES.has(outcome) ||
  outcome === "silent" ||
  outcome === "future"
    ? outcome
    : incident;

/**
 * What to do about one source: send a sync for a newer observation, or say
 * why not. An observation older than the source's `max_age` is the oracle's
 * silence: the program would refuse it and everything that needs a fresh price
 * waits, but nothing the crank does brings a newer one.
 */
export function syncDecision(
  publishTime: number | null,
  recorded: number,
  clock: number,
  maxAge: number,
): "send" | SyncOutcome {
  if (publishTime === null) return "unreadable";
  if (clock - publishTime > maxAge) return "silent";
  return publishTime > recorded ? "send" : "unchanged";
}

/** RULES 9, checks 12 and the gap rule: `PriceTimeWentBackwards` and `PricePublishedTooSoon`. */
const RACED_CODES = [6070, 6073];
/** RULES 9, check 11: `PriceTooOld`. */
const SILENT_CODES = [6079];
/** RULES 9: `PriceFromTheFuture`. */
const FUTURE_CODES = [6074];

/** The program's error number in a failed send's text, or null. */
export function errorCode(message: string): number | null {
  const found = /"Custom":(\d+)/.exec(message);
  return found ? Number(found[1]) : null;
}

/** `ExchangePaused`: the exchange was paused between the sweep's read and its call. */
const EXCHANGE_PAUSED = 6030;

/**
 * Whether a refused sweep call met a paused exchange: every call of the sweep
 * would be refused the same way until the unpause, so it is expected and is not
 * a failure that counts toward the give-up.
 */
export const pausedRefusal = (message: string) =>
  errorCode(message) === EXCHANGE_PAUSED;

/** `RiskPageMismatch`: the risk pages a call named are not those of every perp market the root record holds. */
export const RISK_PAGE_MISMATCH = 6192;

/** `NoShortfallRecorded`: no market a next-layout reconcile call names records a shortfall now. */
const NO_SHORTFALL_RECORDED = 6202;

/**
 * Whether a refused reconcile call says its range has nothing left to lower: no
 * market it names records a shortfall any more, so its other calls would be
 * refused the same way and are not sent. Any other refusal is a failure.
 */
export const rangeIsClear = (message: string) =>
  errorCode(message) === NO_SHORTFALL_RECORDED;

/**
 * A keeper call built from the root record as the sweep read it: `call`, and
 * where the program refuses it `RiskPageMismatch`, since a perp market was
 * created meanwhile on a page the call does not name, `reread` reads the root
 * record again and the call is sent once more. Any other failure, and a second
 * refusal, are the caller's.
 */
export async function retriedOnPageMismatch<T>(
  call: () => Promise<T>,
  reread: () => Promise<void>,
): Promise<T> {
  try {
    return await call();
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    if (errorCode(message) !== RISK_PAGE_MISMATCH) throw error;
    await reread();
    return call();
  }
}

/** What a refused sync came to, by the program's error. */
export function refusalOutcome(message: string): SyncOutcome {
  const code = errorCode(message);
  if (code !== null && RACED_CODES.includes(code)) return "raced";
  if (code !== null && SILENT_CODES.includes(code)) return "silent";
  if (code !== null && FUTURE_CODES.includes(code)) return "future";
  return "refused";
}

/**
 * The rollup clock minus an observation's publish time, in seconds, signed: a
 * negative age is a print stamped after the clock, which is logged as it is
 * and never clamped to zero.
 */
export const signedAgeSeconds = (clock: number, publishTime: number) =>
  clock - publishTime;

/** The alert line for an observation stamped after the rollup's clock, or null for a print that is not. */
export function futurePrintAlert(
  source: string,
  ageSeconds: number | null,
): string | null {
  if (ageSeconds === null || ageSeconds >= 0) return null;
  return `ALERT ${source}: the oracle's newest print is ${-ageSeconds} s ahead of the rollup's clock (clock - publish ${ageSeconds} s). The program refuses a print from the future, so the crank sends it again in a second; if this goes on, the oracle's stamp or a clock is wrong`;
}

/**
 * Consecutive failures per source after `outcome`: a failure adds one, and
 * anything else starts that source again at zero. Counted per source, so one
 * healthy feed does not hide another that keeps failing.
 */
export function afterOutcome(
  streaks: ReadonlyMap<string, number>,
  source: string,
  outcome: SyncOutcome,
): Map<string, number> {
  const next = new Map(streaks);
  next.set(source, FAILURES.has(outcome) ? (streaks.get(source) ?? 0) + 1 : 0);
  return next;
}

/** When, in milliseconds, each source's present run of failures began; a source that is not failing has none. */
export function failingSince(
  since: ReadonlyMap<string, number>,
  streaks: ReadonlyMap<string, number>,
  now: number,
): Map<string, number> {
  const next = new Map<string, number>();
  for (const [source, rounds] of streaks) {
    if (rounds > 0) next.set(source, since.get(source) ?? now);
  }
  return next;
}

/** The fewest failed rounds in a row the crank gives up after, however short its pace makes the time. */
const GIVE_UP_MIN_ROUNDS = 3;

/**
 * The first source that has failed for at least `budgetMs` and `minRounds`
 * rounds in a row, or null. The give-up is a time budget, not a round count, so
 * it means the same at 200 ms between rounds as at 1,000 ms.
 */
export function givenUp(
  streaks: ReadonlyMap<string, number>,
  since: ReadonlyMap<string, number>,
  now: number,
  budgetMs: number,
  minRounds = GIVE_UP_MIN_ROUNDS,
): string | null {
  for (const [source, rounds] of streaks) {
    const began = since.get(source);
    if (rounds >= minRounds && began !== undefined && now - began >= budgetMs) {
      return source;
    }
  }
  return null;
}

/**
 * Whether a round is good enough to tell a dead-man's switch the crank is
 * alive: no part of it hit an error, and no source is failing or in an
 * incident.
 */
export const roundWasGood = (
  streaks: ReadonlyMap<string, number>,
  errored: boolean,
) => !errored && [...streaks.values()].every((rounds) => rounds === 0);

/**
 * The most time between two rounds, when no account changes: the safety tick.
 * A round also runs whenever a watched account changes, so this only has to
 * be often enough that ages and staleness are judged on time and a quiet
 * socket is noticed. A tick reads nothing from the network (the accounts and
 * the clock are held in memory), so five a second cost nothing. MagicBlock's
 * oracle prints about ten times a second, so a quiet socket is noticed within
 * a fraction of a second.
 */
const CRANK_TICK_MS = 200;
/** The least a tick may be, so a setting cannot turn the crank into a busy loop. */
const CRANK_LEAST_EVERY_MS = 50;

/**
 * The tick the operator set, in milliseconds, or null for the default
 * (`crankEveryMs`). `CRANK_EVERY_MS` wins; `CRANK_EVERY`, whole seconds, is
 * what deployments set before the crank went sub-second and is still
 * honoured.
 */
export function configuredEveryMs(
  milliseconds: string | undefined,
  seconds: string | undefined,
): number | null {
  if (milliseconds !== undefined && milliseconds !== "") {
    const every = positiveInteger("CRANK_EVERY_MS", milliseconds, null, 60_000);
    if (every < CRANK_LEAST_EVERY_MS) {
      throw new Error(
        `CRANK_EVERY_MS is ${every}, less than ${CRANK_LEAST_EVERY_MS}.`,
      );
    }
    return every;
  }
  if (seconds !== undefined && seconds !== "") {
    return positiveInteger("CRANK_EVERY", seconds, null, 60) * 1_000;
  }
  return null;
}

/** The tick: the operator's, else 200 ms. */
export const crankEveryMs = (configured: number | null) =>
  configured ?? CRANK_TICK_MS;

/** The widest the delay before a round can be (`crankPhaseMs`): short enough to cost a sync almost nothing. */
export const CRANK_DELAY_SPAN_MS = 50;

/**
 * How long this crank waits after something changed before it decides and
 * sends, in `[0, spanMs)`, from its key and an optional seed
 * (`CRANK_PHASE_SEED`), the same on every start. Two cranks on the same
 * markets, with their own keys or seeds, wake together on the same change; the
 * one with the shorter delay sends, and the other then reads the mark it
 * moved and finds nothing to send, with nothing passed between them.
 */
export function crankPhaseMs(
  key: Uint8Array,
  seed: string,
  spanMs: number,
): number {
  const digest = createHash("sha256").update(key).update(seed).digest();
  return digest.readUInt32BE(0) % spanMs;
}

/** How long the crank waits before sending a sync for an observation the program already refused. */
const RESEND_AFTER_MS = 1_000;

/** Whether a sync for an observation refused at `refusedAtMs` may be sent again: the same observation is not hammered at the round rate. */
export const resendDue = (refusedAtMs: number, now: number) =>
  now - refusedAtMs >= RESEND_AFTER_MS;

/** How often a source whose outcome has not changed is logged. */
const SAME_LINE_EVERY_MS = 10_000;

/**
 * Whether a source's round is logged: a sync was sent, its outcome differs
 * from the last one logged, or the last line is old, so rounds at a few a
 * second do not fill the log with the same line.
 */
export const roundLineDue = (
  last: { outcome: SyncOutcome; atMs: number } | undefined,
  outcome: SyncOutcome,
  sent: boolean,
  now: number,
) =>
  sent ||
  last === undefined ||
  last.outcome !== outcome ||
  now - last.atMs >= SAME_LINE_EVERY_MS;

/** How often a condition that lasts is said again. */
const NOTICE_REPEAT_MS = 180_000;

/** A condition that has begun: when, and when it was last said. */
export type Standing<T> = { since: number; saidAt: number; detail: T };

/** What to say about a condition this round: that it began, that it goes on, or that it ended. */
export type Notice = "began" | "repeat" | "ended" | null;

/**
 * A condition that is on or off, said once when it begins, once when it ends,
 * and again at most every `NOTICE_REPEAT_MS` while it lasts.
 */
export function standing<T>(
  before: Standing<T> | undefined,
  detail: T | null,
  now: number,
): { state: Standing<T> | undefined; notice: Notice } {
  if (detail === null) {
    return { state: undefined, notice: before ? "ended" : null };
  }
  if (!before) {
    return { state: { since: now, saidAt: now, detail }, notice: "began" };
  }
  const repeat = now - before.saidAt >= NOTICE_REPEAT_MS;
  return {
    state: { ...before, detail, saidAt: repeat ? now : before.saidAt },
    notice: repeat ? "repeat" : null,
  };
}

/** What is wrong with a source's oracle: who it is and how old its newest observation is. */
export type Silent = {
  oracle: string;
  seconds: number;
};

/**
 * The alert for a source whose oracle is silent. The crank is healthy and
 * restarting it cannot bring a price, so the line says to look at the oracle.
 */
const oracleSilentAlert = (
  source: string,
  { oracle, seconds }: Silent,
  again: boolean,
) =>
  `ALERT ${source}: ${oracle} has published nothing newer for ${seconds} s${again ? ", still" : ""}. ` +
  "The crank is running and syncs the moment the oracle publishes again; until then nothing that needs a fresh price can go ahead, and restarting the crank does not help";

/** The line for a source whose oracle is back. */
const oracleBackLine = (source: string, { oracle }: Silent, silentMs: number) =>
  `RECOVERED ${source}: ${oracle} is accepted again after about ${Math.round(silentMs / 1_000)} s`;

/**
 * The silences standing after a round, and the lines to print for them: one
 * alert when a source's oracle falls silent, one line when it is back, and
 * the alert again every `NOTICE_REPEAT_MS` while it lasts. `silent` has an
 * entry for each source the round read (null when its oracle is publishing);
 * a source the round could not read keeps what stood before.
 */
export function afterSilence(
  before: ReadonlyMap<string, Standing<Silent>>,
  silent: ReadonlyMap<string, Silent | null>,
  now: number,
): { after: Map<string, Standing<Silent>>; lines: string[] } {
  const after = new Map<string, Standing<Silent>>();
  const lines: string[] = [];
  for (const name of new Set([...before.keys(), ...silent.keys()])) {
    const earlier = before.get(name);
    if (!silent.has(name)) {
      if (earlier) after.set(name, earlier);
      continue;
    }
    const { state, notice } = standing(earlier, silent.get(name) ?? null, now);
    if (state) after.set(name, state);
    if (notice === "ended" && earlier) {
      lines.push(oracleBackLine(name, earlier.detail, now - earlier.since));
    } else if (notice && state) {
      lines.push(oracleSilentAlert(name, state.detail, notice === "repeat"));
    }
  }
  return { after, lines };
}

/** The seats a sweep starts at: the fee seat and the insurance seat hold no positions. */
const FIRST_TRADER_SEAT = INSURANCE_SEAT + 1;

/** A run of seats, `count` of them from `start`, as one ranged call takes them. */
export type SeatRange = { start: number; count: number };

/**
 * The ranges that cover the trader seats below `capacity`, `size` seats at the
 * most in each. A seat is given back and taken again at any index, so the
 * whole table is swept, not the part of it the gate has opened. The program
 * passes over the keeper's own seat and every seat that cannot be taken.
 */
export function seatRanges(capacity: number, size: number): SeatRange[] {
  const ranges: SeatRange[] = [];
  for (let start = FIRST_TRADER_SEAT; start < capacity; start += size) {
    ranges.push({ start, count: Math.min(size, capacity - start) });
  }
  return ranges;
}

/**
 * The seats each `liquidate_range` call of one market's sweep is asked for. On
 * the next layout (`metered`) a call ends at the first seat its compute cannot
 * pay for and says where (`next_start`), so the trader seats below `capacity`
 * are split once into `orderKeys` parts, one call each in flight, and each part
 * goes on from where its call ended (`restOfRange`); elsewhere `rangeSeats`.
 */
export function sweepRangeSeats(
  metered: boolean,
  capacity: number,
  rangeSeats: number,
  orderKeys: number,
): number {
  if (!metered) return rangeSeats;
  return Math.max(1, Math.ceil((capacity - FIRST_TRADER_SEAT) / orderKeys));
}

/** What the result of a `liquidate_range` call says about where the sweep stood. */
export type RangeResult = { orderSeq: bigint; status: number; code: number };

/**
 * The part of `range` a call left unvisited, or null when it ran through. A
 * call ends early after its takeover limit, or at a stale price, a takeover the
 * keeper's margin could not carry or one it has no slot for; `orderSeq` is
 * the first seat it did not finish with. The seat the margin could not carry
 * is passed over, so the next call does not stop at it again, and a call that
 * made no progress still moves on by one seat.
 */
export function restOfRange(
  range: SeatRange,
  result: RangeResult,
): SeatRange | null {
  const end = range.start + range.count;
  const skip =
    result.status === LIQUIDATION_STATUS.liquidatorMarginInsufficient;
  const from = Math.max(
    Number(result.orderSeq) + (skip ? 1 : 0),
    range.start + 1,
  );
  return from >= end ? null : { start: from, count: end - from };
}

/**
 * What a `liquidate_range` call that failed with `message` is sent again as:
 * its two halves, the lower first, when it ran out of compute and holds more
 * than one seat, else nothing, and the failure stands. Such a call reverted
 * whole, so sending the same range again would fail the same way. On the next
 * layout a call ends where its compute ends instead, so none should run out;
 * one seat with a takeover always fits, so halving reaches a call that goes
 * through either way.
 */
export function rangesAfterFailure(
  range: SeatRange,
  message: string,
): SeatRange[] {
  if (range.count < 2 || !isComputeFailure(message)) return [];
  const lower = Math.floor(range.count / 2);
  return [
    { start: range.start, count: lower },
    { start: range.start + lower, count: range.count - lower },
  ];
}

/** Whether a release sweep is due: none has run, or `everyMs` has passed since the last began. */
export const releaseDue = (
  lastBeganAt: number | null,
  now: number,
  everyMs: number,
) => lastBeganAt === null || now - lastBeganAt >= everyMs;

/**
 * When each market began ending its sweep at "stale price", for the markets
 * this sweep ended so: a market keeps the time it began while it stays stale,
 * and leaves the map on the first sweep that does not end so.
 */
export function staleSince(
  before: ReadonlyMap<number, number>,
  stale: number[],
  now: number,
): Map<number, number> {
  return new Map(stale.map((id) => [id, before.get(id) ?? now]));
}

/** The first market that has read "stale price" for longer than `limitSeconds`, or null. */
export function staleTooLong(
  since: ReadonlyMap<number, number>,
  now: number,
  limitSeconds: number,
): number | null {
  for (const [id, began] of since) {
    if (now - began > limitSeconds * 1_000) return id;
  }
  return null;
}

/**
 * The worst liquidation price the keeper states, blind to the target's side
 * (RULES 8.3). A long target is taken at the mark less the penalty and a
 * short one at the mark plus it, so the mark itself accepts either, and a
 * bankrupt target, taken at the mark, too.
 */
export const worstPriceFor = (mark: bigint) => mark;

export type Attempt =
  | "liquidated"
  | "stale price"
  | "margin insufficient"
  | "slots full"
  | "nothing to liquidate";

export function attemptOf(status: number): Attempt {
  switch (status) {
    case LIQUIDATION_STATUS.liquidated:
      return "liquidated";
    case LIQUIDATION_STATUS.stalePrice:
      return "stale price";
    case LIQUIDATION_STATUS.liquidatorMarginInsufficient:
      return "margin insufficient";
    case LIQUIDATION_STATUS.liquidatorSlotsFull:
      return "slots full";
    default:
      return "nothing to liquidate";
  }
}

/**
 * "Stale price" is decided before the target is read (RULES 8), so every
 * other seat would get it too: the sweep of that market ends there. So does
 * a keeper seat with no slot left for it: it could take no seat on that market.
 */
export const endsSweep = (attempt: Attempt) =>
  attempt === "stale price" || attempt === "slots full";

/**
 * The alert line for a market the keeper cannot take over positions on: its
 * seat has no slot for it. On the current layout, and on the next one while
 * its pool is off, that means positions or orders on four other markets. With
 * the pool on, a fifth to twelfth market goes into the seat's home pool page,
 * so it means twelve markets held, or a home page with no free slot (none
 * above the reserve, and none of the reserve while the seat holds one).
 */
export const slotsFullAlert = (marketId: number) =>
  `market ${marketId}: ALERT, the keeper's seat has no slot for this market, so it cannot take over a liquidation here: ` +
  "it holds positions or orders on four other markets (on the next layout with the pool on: on twelve, or its home pool page has no free slot). " +
  "Close the positions it holds (the keeper unwinds them on its next sweeps) or grow its home pool page (the pool-pages target), and while there is no pool keep each keeper key to at most four markets: " +
  "a fifth perp market needs a second keeper key with its own funded seat";

/**
 * Whether a sweep went wrong: an attempt that failed to send. A liquidatable
 * seat the keeper's own margin could not take is not one: it is an alert
 * (`marginAlert`) the operator answers by funding the keeper, and counting it
 * as a failed sweep would end the keeper after `KEEPER_GIVE_UP` of them, which
 * leaves nobody liquidating at all.
 */
export const sweepFailed = (counts: ReadonlyMap<string, number>) =>
  (counts.get("failed") ?? 0) > 0;

/** The alert line for a liquidatable seat the keeper's own margin cannot carry. */
export const marginAlert = (seat: number) =>
  `seat ${seat}: ALERT, liquidatable but the keeper's margin cannot carry its position, so nobody takes it and insurance pays its deficit if the price keeps moving. ` +
  "Deposit more collateral into the keeper's seat now: make mainnet-keeper-deposit MAINNET_PROGRAM_ID=<program id> KEYFILE=<a funded wallet's key file> AMOUNT=<whole USDC> " +
  "(make rehearsal-keeper-deposit on the rehearsal), signed by any funded wallet, not the admin's; " +
  "the keeper keeps sweeping and takes the seat on the first sweep its margin can carry it";

/**
 * What the keeper does about the position it holds on a market, as the
 * program lets it: a reduce-only order, which never rests (a reduce-only
 * order together with post only is refused, RULES 2), needs no listing, no
 * margin and no fresh feed (RULES 3, checks 1a and 4), and its size is
 * capped to the position by the program. `dust` is a position under the
 * market's minimum size or notional, which no order can close.
 */
export type Unwind =
  | { kind: "flat" }
  | { kind: "dust" }
  | { kind: "order"; side: number; size: bigint; price: bigint };

const BPS = 10_000n;

/**
 * The price an unwind accepts, inside the band: half the crossing band
 * (`band_bps`) from the mark, on the tick and at least one tick, rounded
 * towards the mark. A fill happens at each resting order's own price, so this
 * is only the worst the keeper gives up for getting out.
 */
export function unwindPrice(
  side: number,
  mark: bigint,
  params: Pick<MarketParams, "tick" | "bandBps">,
): bigint {
  const { tick, bandBps } = params;
  const halfBand = ((mark * BigInt(bandBps)) / BPS / 2n / tick) * tick;
  const reach = halfBand > tick ? halfBand : tick;
  if (side === SIDE.ask) return ((mark - reach + tick - 1n) / tick) * tick;
  return ((mark + reach) / tick) * tick;
}

/** The order that closes `base` lots (negative for a short), at the mark. */
export function unwindOrder(
  base: bigint,
  mark: bigint,
  params: Pick<MarketParams, "tick" | "bandBps" | "minSize" | "minNotional">,
): Unwind {
  if (base === 0n) return { kind: "flat" };
  const side = base > 0n ? SIDE.ask : SIDE.bid;
  const size = base > 0n ? base : -base;
  const price = unwindPrice(side, mark, params);
  if (size < params.minSize || price * size < params.minNotional) {
    return { kind: "dust" };
  }
  return { kind: "order", side, size, price };
}

/**
 * The alert line for a position the keeper could not close, or not close in
 * full: what is left and what to do. The keeper tries again on its next
 * sweep, so the alert stands until the position is flat.
 */
export const unwindAlert = (marketId: number, left: bigint, why: string) =>
  `market ${marketId}: ALERT, the keeper holds ${left > 0n ? left : -left} lots ${left > 0n ? "long" : "short"} it could not close (${why}). ` +
  "It tries again on every sweep. If this goes on, close the position from the keeper's seat by hand or bring orders to that side of the book, " +
  "since a position left to grow is liquidated and its deficit lands on insurance";

/**
 * The alert line for a position the keeper holds that is under the market's
 * minimum order size or notional, so no order of its own closes it. It is
 * printed on every sweep that finds the position, not once after the takeover,
 * and the sweep holds back its healthy ping while it stands: the position is
 * exposed, and a price move can liquidate it and put its deficit on insurance.
 */
export const dustAlert = (marketId: number, held: bigint, took: boolean) =>
  `market ${marketId}: ALERT, the keeper holds ${held > 0n ? held : -held} lots ${held > 0n ? "long" : "short"}${took ? " after a takeover" : ""}, under the market's minimum order size or notional, so no order closes it. ` +
  'It stays an alert on every sweep until the position is flat: a later takeover on the other side offsets it, or the operator offsets it by hand (docs/LAUNCH.md, "A position the keeper cannot close"). ' +
  "A position left to grow is liquidated and its deficit lands on insurance";

/**
 * Whether a sweep is healthy enough to send the dead-man's switch its ping:
 * nothing failed, no market ended at "stale price" and no alert stands (a
 * seat the keeper's margin cannot carry, a position it could not close, one
 * too small for any order to close, a checkpoint it could not keep).
 */
export const sweepHealthy = (failed: boolean, stale: number, alert: boolean) =>
  !failed && stale === 0 && !alert;

/**
 * How long a keeper pass may take. A named `explicit` deadline (`KEEPER_DEADLINE`)
 * wins. Otherwise a pass is given `floor` seconds, or, on a large table, two
 * seconds for each round of `orderKeys` ranges of `rangeSeats` seats on each
 * perp market, whichever is more, up to `MAX_DEADLINE_SECONDS`. A round measured
 * about 0.83 s, so two seconds leave room for a slower rollup.
 */
export function passDeadlineSeconds(
  explicit: number | null,
  floor: number,
  capacity: number,
  rangeSeats: number,
  orderKeys: number,
  perpMarkets: number,
): number {
  if (explicit !== null) return explicit;
  const rounds = Math.ceil(capacity / (orderKeys * rangeSeats));
  return Math.min(
    MAX_DEADLINE_SECONDS,
    Math.max(floor, 2 * rounds * perpMarkets),
  );
}

/** Whether a pass that took `tookMs` used more than half of its `deadlineSeconds`. */
export function passIsSlow(tookMs: number, deadlineSeconds: number): boolean {
  return tookMs * 2 > deadlineSeconds * 1_000;
}

/**
 * The perp markets that still record a shortfall in `after`, a fresh read taken
 * once the reconcile step has run, out of `owed`, the markets that recorded one
 * before it. A market the reconcile brought to zero is not covered.
 */
export function stillOwed(
  owed: number[],
  after: { id: number; uncoveredShortfall: bigint }[],
): number[] {
  const now = new Set(marketsOwed(after));
  return owed.filter((id) => now.has(id));
}

/**
 * The `reconcile_shortfall` calls that read a whole table of `capacity` seats,
 * each of `RECONCILE_SEATS_PER_CALL`. The sweep's cursor is kept on chain, so a
 * sweep begun earlier is finished by these calls and the next one begins after
 * it: a sweep advances with every pass and completes within one pass from idle.
 */
export function reconcileCalls(capacity: number): number {
  return Math.ceil(capacity / RECONCILE_SEATS_PER_CALL);
}

/** The steps of a keeper pass, in the order it takes them. */
export type PassStep = "reconcile" | "liquidate" | "cover";

/**
 * The order of a pass. While a market records a shortfall the reconcile comes
 * first, so a liquidation sweep or a cover loop that runs into the pass's
 * deadline can never keep it from running.
 */
export function passSteps(owed: number[]): PassStep[] {
  return owed.length > 0 ? ["reconcile", "liquidate", "cover"] : ["liquidate"];
}

/** The perp markets with a recorded shortfall, which `cover_shortfall` may lower. */
export function marketsOwed(
  markets: { id: number; uncoveredShortfall: bigint }[],
): number[] {
  return markets
    .filter(({ uncoveredShortfall }) => uncoveredShortfall > 0n)
    .map(({ id }) => id);
}

/**
 * A source after a round's sync: the perp market it feeds, or null for the
 * USDC guard, whether its sync landed, which moved the mark, and whether a
 * trigger pass went in the sync's transaction, which is then the market's
 * pass for the round.
 */
export type SyncedSource = {
  marketId: number | null;
  moved: boolean;
  passed?: boolean;
};

/**
 * The least time between two trigger passes on a perp market whose mark did
 * not move. The book and the heap are sealed and on the next layout no public
 * byte says what a pass fired, so a pass cannot say whether it left triggers
 * behind (a cascade, a retry that came due, the fairness cursor's turn); a
 * pass a second drains them with no new price.
 */
export const FIRE_EVERY_MS = 1_000;

/**
 * The perp markets that get one trigger pass this round: those whose sync
 * landed, which moved the mark, and those whose last pass was at least
 * `FIRE_EVERY_MS` ago (`firedAtMs` holds the start of each market's last pass;
 * a market with none is due), except a market whose pass went in its sync's
 * transaction this round. The guard has no triggers. Each market appears once.
 */
export function marketsToFire(
  sources: SyncedSource[],
  firedAtMs: ReadonlyMap<number, number>,
  nowMs: number,
): number[] {
  const due = new Set<number>();
  for (const { marketId, moved, passed } of sources) {
    if (marketId === null || passed) continue;
    const last = firedAtMs.get(marketId);
    if (moved || last === undefined || nowMs - last >= FIRE_EVERY_MS) {
      due.add(marketId);
    }
  }
  return [...due];
}

/**
 * The trigger passes a crank round starts on an exchange whose layout word is
 * `layout`: each market `marketsToFire` gives that has no pass in flight. On the
 * next layout only the markets of `heaped`, whose trigger heap exists with the
 * pool on: a pass anywhere else is refused, and a refused pass would hold the
 * crank's ping back.
 */
export function firesToStart(
  layout: number,
  sources: SyncedSource[],
  firedAtMs: ReadonlyMap<number, number>,
  nowMs: number,
  inFlight: ReadonlySet<number>,
  heaped: readonly number[] = [],
): number[] {
  return marketsToFire(sources, firedAtMs, nowMs).filter(
    (marketId) =>
      !inFlight.has(marketId) &&
      (layout !== EXCHANGE_LAYOUT_NEXT || heaped.includes(marketId)),
  );
}

const messageOf = (error: unknown) =>
  error instanceof Error ? error.message : String(error);

/**
 * One trigger pass on the next layout, sent as one transaction by `send`:
 * `build(max)` gives its instructions for at most `max` fires. A pass that runs
 * out of compute changed nothing and is sent again at half its `max`, down to
 * one fire. Resolves to the `max` that went through; any other failure, or a
 * pass of one fire still out of compute, throws.
 */
export async function passHalving<T>(
  send: (instructions: T[]) => Promise<unknown>,
  build: (max: number) => T[],
  max: number,
): Promise<number> {
  for (let fires = max; ; fires = Math.floor(fires / 2)) {
    try {
      await send(build(fires));
      return fires;
    } catch (error) {
      if (fires <= 1 || !isComputeFailure(messageOf(error))) throw error;
    }
  }
}

/**
 * The price sync of a perp market and a trigger pass on it, in one transaction
 * (`bundle`), so that nobody acts between the mark the sync sets and the pass
 * that fires on it. The transaction is sent once. On any failure of it, the
 * program's refusal of the pass, the pass running out of compute or a send that
 * got no answer within `waitMs`, `sync` is sent alone at once, so a price never
 * waits on a pass longer than that, and the transaction's error is returned:
 * the pass is then the caller's to send on its own, after the round's syncs
 * (`passHalving`). Null when the transaction landed, which was the market's
 * pass. A failure of the sync sent alone throws, as the sync's own outcome. A
 * transaction given up on may still land later; then the sync sent alone finds
 * its observation taken, or lands first and the late one is refused whole.
 */
export async function syncedWithPass<T>(
  send: (instructions: T[]) => Promise<unknown>,
  sync: T,
  bundle: T[],
  waitMs: number,
): Promise<string | null> {
  let timer: NodeJS.Timeout | undefined;
  const sent = send(bundle);
  sent.catch(() => {});
  const unanswered = new Promise<never>((_, reject) => {
    timer = setTimeout(
      () =>
        reject(
          new Error(
            `The sync with its trigger pass got no answer within ${waitMs} ms`,
          ),
        ),
      waitMs,
    );
  });
  try {
    await Promise.race([sent, unanswered]);
    return null;
  } catch (error) {
    await send([sync]);
    return messageOf(error);
  } finally {
    clearTimeout(timer);
  }
}

/**
 * How long a round waits on a market's sync sent with its trigger pass before it
 * sends the sync alone: half the round's deadline, so the sync alone still has the
 * other half.
 */
export const bundleWaitMs = (deadlineSeconds: number) =>
  (deadlineSeconds * 1_000) / 2;

/** The instruction a failed transaction's error names (`{"InstructionError":[n,...]}`), or null. */
export function failedInstruction(message: string): number | null {
  const found = /"InstructionError":\[(\d+),/.exec(message);
  return found ? Number(found[1]) : null;
}

/**
 * What the crank keeps of one market's trigger passes between rounds: the fires
 * its next pass asks for, the count its last pass that landed asked for, with its
 * sync or on its own (the most a pass may before any has); and whether its last
 * pass sent with its sync failed, so its next sync goes alone at once and the pass
 * follows on its own, until one on its own lands.
 */
export type PassMemory = { fires: number; withSyncFailed: boolean };

/** The memory of a market none of whose passes has landed yet (the most fires a pass may ask for), or of one whose last pass to land asked for `fires`. */
export const passMemoryAt = (fires: number): PassMemory => ({
  fires,
  withSyncFailed: false,
});

/** The memory once a pass sent with its sync failed for the pass: the sync went alone. */
export const passWithSyncFailed = (memory: PassMemory): PassMemory => ({
  ...memory,
  withSyncFailed: true,
});

/**
 * Starts `reaps` and returns at once, so a reap that fails, throws or never
 * answers neither stops nor delays what the caller does next (the keeper's
 * liquidation sweep). Its failure goes to `failed`.
 */
export function startReaps(
  reaps: () => Promise<void>,
  failed: (error: unknown) => void,
): void {
  void Promise.resolve().then(reaps).catch(failed);
}

/**
 * A gate for sends that must not stack up while one hangs: the function it returns
 * runs `send` unless an earlier one is still in flight, and otherwise returns at once
 * and sends nothing. A send that fails frees the gate as one that lands does, and its
 * failure goes to the caller.
 */
export function oneAtATime(): (send: () => Promise<void>) => Promise<void> {
  let inFlight = false;
  return async (send) => {
    if (inFlight) return;
    inFlight = true;
    try {
      await send();
    } finally {
      inFlight = false;
    }
  };
}

/**
 * The perp markets whose last trigger pass failed, after a pass on `marketId`
 * settled: the market joins them when the pass failed and leaves them when it
 * succeeded, and no other market's standing changes. A failure stays until
 * that market's next successful pass, whatever rounds come between.
 */
export function afterFire(
  failing: ReadonlySet<number>,
  marketId: number,
  failed: boolean,
): Set<number> {
  const after = new Set(failing);
  if (failed) after.add(marketId);
  else after.delete(marketId);
  return after;
}

/**
 * Whether the crank may tell its dead-man's switch it is alive: the round was
 * good (`roundWasGood`) and no market's trigger pass is failing.
 */
export const mayPing = (roundGood: boolean, failing: ReadonlySet<number>) =>
  roundGood && failing.size === 0;

/**
 * The most trigger passes one round sends on one market: the first, and
 * up to this many minus one more while each one may have left work. A
 * pass with nothing due succeeds and changes nothing, so a pass too many
 * costs a fee and nothing else.
 */
export const MAX_PASSES_PER_ROUND = 4;

/**
 * What to do after a current-layout trigger pass of `full` fires, from the
 * stats account's orders read around it (`Stats.orders`), which every order a
 * pass places counts. The book is sealed, so the counter is all a crank sees.
 * Other passes and orders in the same moment count too, which can only send
 * one more pass than needed: `again` while the pass may have left work and
 * fewer than `MAX_PASSES_PER_ROUND` have gone, `saturated` when the last
 * allowed pass may have left work too (more is due than a round may send, so
 * an alert is logged and the next round carries on), `done` otherwise.
 */
export function afterPass(
  countedBefore: bigint,
  countedAfter: bigint,
  passesSent: number,
  full: number,
): "done" | "again" | "saturated" {
  const counted = countedAfter - countedBefore;
  if (counted < BigInt(full)) return "done";
  return passesSent < MAX_PASSES_PER_ROUND ? "again" : "saturated";
}

/**
 * One round's trigger passes on a market: `pass` sends one of `maxFires`
 * fires. With `counter`, which reads the public counter `afterPass` reads (the
 * current layout), it sends a pass, then another while `afterPass` says the
 * last one may have left work, and reports a saturated round through `alert`.
 * With no counter (the next layout, where no public byte says what a pass
 * fired) it sends the one pass, so the passes a round sends say nothing either.
 * Resolves to the passes sent in all. A send that throws ends it and the error
 * goes to the caller, so a failing pass is never sent again in a loop.
 */
export async function firePasses(
  pass: () => Promise<unknown>,
  counter: (() => Promise<bigint>) | null,
  maxFires: number,
  alert: (passes: number) => void,
  beforeEach: () => void = () => {},
): Promise<number> {
  if (counter === null) {
    beforeEach();
    await pass();
    return 1;
  }
  for (let passes = 1; ; passes += 1) {
    beforeEach();
    const before = await counter();
    await pass();
    const next = afterPass(before, await counter(), passes, maxFires);
    if (next === "saturated") alert(passes);
    if (next !== "again") return passes;
  }
}

/** The alert line for a market whose trigger passes were all saturated in one round. */
export const saturatedPassAlert = (marketId: number, passes: number) =>
  `ALERT market ${marketId}: ${passes} trigger passes in a row each may have left work, so more triggers are due than one round fires. The next round sends more; if this goes on, look at the market's resting triggers`;

/**
 * Entries a perp market's trigger heap keeps beyond two a ledger seat before the
 * keeper warns: one growth step, room for 98 more seats.
 */
export const HEAP_SPARE_MARGIN = HEAP_GROW_ENTRIES;

/**
 * One ALERT line for each perp market of the root record whose trigger heap, by the
 * capacity the root record publishes, has fewer than `HEAP_SPARE_MARGIN` entries beyond
 * two a seat of a ledger of `seats` seats. At two a seat or fewer, attached exits cannot
 * be turned on and an exit on that market is refused `HeapShort`.
 */
export function heapRoomAlerts(
  root: Pick<Root4, "createdMask" | "perpMask" | "heapCapacities">,
  seats: number,
): string[] {
  const perps = root.createdMask & root.perpMask;
  return root.heapCapacities.flatMap((capacity, id) => {
    if (((perps >> BigInt(id)) & 1n) === 0n) return [];
    const spare = capacity - 2 * seats;
    if (spare >= HEAP_SPARE_MARGIN) return [];
    return [
      `market ${id} trigger heap: ALERT, ${capacity} entries for ${seats} seats, ${spare} beyond two a seat, under ${HEAP_SPARE_MARGIN}: ` +
        `${spare < 0 ? "its exits are refused HeapShort. " : ""}Grow it with grow_heap_v4, ${HEAP_GROW_ENTRIES} entries a call`,
    ];
  });
}

/** The slots a `sweep_triggers` call reads when the keeper starts: the most a call may. */
export type SweepWindow = {
  /** The slots the next call asks for, 1 to `SWEEP_TRIGGER_SLOTS_PER_CALL`. */
  slots: number;
  /** Calls in a row that read their window and finished, which win the window back. */
  clean: number;
};

/** Good calls in a row at a halved window before the window doubles again. */
export const SWEEP_CLEAN_BEFORE_GROWING = 8;

export const initialSweepWindow = (full: number): SweepWindow => ({
  slots: full,
  clean: 0,
});

/**
 * Whether a failed send ran out of compute. Such a call reverted whole and
 * changed nothing, so sending the same window again would fail the same way:
 * the next call asks for half of it.
 */
export const isComputeFailure = (message: string) =>
  /ComputationalBudgetExceeded|exceeded CUs meter|exceeded maximum number of instructions|exceeded compute|Computational budget exceeded/i.test(
    message,
  );

/**
 * The window after one sweep call. A compute failure halves it (never below
 * one slot) and starts the count again; any other failure leaves it; a call
 * that went through counts toward winning the window back, doubling it, up
 * to `full`, after `SWEEP_CLEAN_BEFORE_GROWING` in a row. Exactly one call is
 * sent per market per pass whatever the result, so a reverted window is never
 * sent again in a loop.
 */
export function afterSweepCall(
  window: SweepWindow,
  result: "ok" | "compute" | "failed",
  full: number,
): SweepWindow {
  if (result === "compute") {
    return { slots: Math.max(1, Math.floor(window.slots / 2)), clean: 0 };
  }
  if (result === "failed") return { slots: window.slots, clean: 0 };
  const clean = window.clean + 1;
  if (window.slots < full && clean >= SWEEP_CLEAN_BEFORE_GROWING) {
    return { slots: Math.min(full, window.slots * 2), clean: 0 };
  }
  return { slots: window.slots, clean };
}

/**
 * Where a sweep call stood, from the book's sweep cursor before and after it
 * (null where the book cannot be read): it read `read` slots from `from`, and
 * `early` says it stopped before the `asked` slots (its budget of heap changes
 * was spent), leaving the cursor at the first slot it did not finish, where the
 * next call resumes. A cursor that went back to the start after the end of the
 * table is a whole turn, not an early stop.
 */
export function sweepProgress(
  before: number | null,
  after: number | null,
  asked: number,
  capacity: number,
): { from: number; read: number; early: boolean } | null {
  if (before === null || after === null) return null;
  const wrapped = after < before;
  const read = wrapped ? capacity - before + after : after - before;
  const reachedEnd = wrapped || after >= capacity;
  return { from: before, read, early: read < asked && !reachedEnd };
}

/**
 * One sweep call on one market and what it leaves behind: the window for the
 * next pass and whether the call failed. Exactly one `send` goes out, so a
 * window that ran out of compute is never sent again in a loop: the next
 * pass sends half of it. `cursor` reads the book's sweep cursor (null where
 * the book cannot be read) before and after a call that went through, and
 * `say` takes the line for a call that stopped early or failed.
 */
export async function sweepOnce(call: {
  marketId: number;
  window: SweepWindow;
  full: number;
  capacity: number;
  send: (slots: number) => Promise<void>;
  cursor: () => Promise<number | null>;
  say: (line: string) => void;
}): Promise<{ window: SweepWindow; failed: boolean }> {
  const { marketId, window, full, capacity } = call;
  const before = await call.cursor();
  let result: "ok" | "compute" | "failed" = "ok";
  let reason = "";
  await call.send(window.slots).catch((error: Error) => {
    result = isComputeFailure(error.message) ? "compute" : "failed";
    reason = error.message.split("\n")[0];
  });
  const next = afterSweepCall(window, result, full);
  if (result !== "ok") {
    call.say(
      `market ${marketId} trigger sweep failed: ${reason}${result === "compute" ? `; the next call asks for ${next.slots} slots` : ""}`,
    );
    return { window: next, failed: true };
  }
  const early = earlySweepLine(
    marketId,
    sweepProgress(before, await call.cursor(), window.slots, capacity),
    window.slots,
    capacity,
  );
  if (early) call.say(early);
  return { window: next, failed: false };
}

/** The line for a sweep call that stopped before its window, or null when it did not. */
function earlySweepLine(
  marketId: number,
  progress: ReturnType<typeof sweepProgress>,
  asked: number,
  capacity: number,
): string | null {
  if (!progress?.early) return null;
  return `market ${marketId} trigger sweep read ${progress.read} of ${asked} slots and stopped at ${progress.from + progress.read} of ${capacity}; the next call resumes there`;
}

/**
 * The alert for an exchange float on the rollup below `floor` lamports
 * (`KEEPER_FLOAT_FLOOR_LAMPORTS`), or null at or above it. The float pays the rent of
 * every view the gate opens and of the ledger's growth, and only a funded
 * wallet can top it up, so the keeper says it and never sends one.
 */
export function floatAlert(lamports: bigint, floor: bigint): string | null {
  if (lamports >= floor) return null;
  return (
    `ALERT the exchange's float on the rollup is ${lamports} lamports, under the floor of ${floor}: ` +
    "a view the gate opens or a ledger growth it cannot pay is refused. Top it up from a funded wallet with the float-topup target"
  );
}

/** How long a read of a fee payer's balance on the rollup may take. */
const FEE_READ_SECONDS = 10;
const HOUR_MS = 3_600_000;

/** The reads after a send paid elsewhere in which its fee may still show in the rollup's copy of the key. */
const PAID_FEE_READS = 3;

/** A fall of a fee payer's balance between two reads: when it was read, by how much, and whether only calls meant to be free were sent across it. */
type Fall = { atMs: number; lamports: number; free: boolean };

const lamportsIn = (falls: Fall[]) =>
  falls.reduce((sum, { lamports }) => sum + lamports, 0);

/**
 * What a bot's fee payer spends on the rollup. The bots skip preflight there
 * and send again every round, which is sound only while the rollup charges
 * nothing for their calls, so each bot reads the payer's balance each round
 * and this checks it. Every fall of the balance counts as spent. It alerts
 * for an hour after the balance falls at all between two reads with only
 * calls meant to be free sent between them, whatever `alertPerHour`, and
 * while the last hour's spend is over `alertPerHour` lamports. A send the bot
 * paid for elsewhere (a refund on Solana, whose fee may show in the rollup's
 * copy of the key, which may show it a read or two late) is marked with
 * `paidElsewhere`, and a fall in the next `PAID_FEE_READS` reads counts toward
 * the hour's spend only. The alert is said when it begins,
 * every `NOTICE_REPEAT_MS` while it lasts and once when it ends, and each
 * read goes to the bot's health.
 */
export class RollupFees {
  private last: number | null = null;
  private paidReadsLeft = 0;
  private spent = 0;
  private falls: Fall[] = [];
  private alert: Standing<string> | undefined;
  private reading: Promise<boolean> | null = null;
  private readFailing = false;

  constructor(
    private readonly payer: string,
    private readonly read: () => Promise<number>,
    private readonly alertPerHour: number,
    private readonly health: Health,
    private readonly say: (line: string) => void,
  ) {}

  /** The balance as last read; null before a read has worked. */
  get lamports(): number | null {
    return this.last;
  }

  get alerting(): boolean {
    return this.alert !== undefined;
  }

  /** Marks a send the bot paid for outside the rollup since the last read. */
  paidElsewhere(): void {
    this.paidReadsLeft = PAID_FEE_READS;
  }

  /**
   * Reads the balance at `nowMs`, or waits for the read already out, and
   * resolves to whether the alert stands. A read that fails is said once
   * until one works, and changes nothing.
   */
  check(nowMs: number): Promise<boolean> {
    this.reading ??= this.read()
      .then(
        (lamports) => {
          if (this.readFailing) {
            this.say(`${this.health.bot}: its rollup balance read works again`);
          }
          this.readFailing = false;
          this.took(lamports, nowMs);
        },
        (error: unknown) => {
          if (!this.readFailing) {
            this.say(
              `${this.health.bot}: its rollup balance read failed: ${errorLine(error)}. It reads again next round`,
            );
          }
          this.readFailing = true;
        },
      )
      .then(() => this.alerting)
      .finally(() => {
        this.reading = null;
      });
    return this.reading;
  }

  private took(lamports: number, nowMs: number): void {
    if (this.last !== null && lamports < this.last) {
      const fell = this.last - lamports;
      this.spent += fell;
      this.falls.push({
        atMs: nowMs,
        lamports: fell,
        free: this.paidReadsLeft === 0,
      });
      this.paidReadsLeft = 0;
    } else {
      this.paidReadsLeft = Math.max(0, this.paidReadsLeft - 1);
    }
    this.last = lamports;
    this.falls = this.falls.filter(({ atMs }) => nowMs - atMs < HOUR_MS);
    const lastHour = lamportsIn(this.falls);
    const free = lamportsIn(this.falls.filter((fall) => fall.free));
    const bot = this.health.bot;
    const left = `${this.spent} since it started, ${lamports} left`;
    const detail =
      free > 0
        ? `ALERT ${bot}: its fee payer ${this.payer} lost ${free} lamports on the rollup in the last hour across rounds that sent only calls meant to be free (${lastHour} in the last hour in all, ${left}). ` +
          "The bots skip preflight on the rollup and send again every round because it charges nothing for their calls: find out what it charges, and fund the key before it runs dry"
        : lastHour > this.alertPerHour
          ? `ALERT ${bot}: its fee payer ${this.payer} spent ${lastHour} lamports in the last hour on the rollup, over ROLLUP_SPEND_ALERT_PER_HOUR (${this.alertPerHour}); ${left}. ` +
            "Find out what it pays for, and fund the key before it runs dry"
          : null;
    const before = this.alert;
    const { state, notice } = standing(before, detail, nowMs);
    this.alert = state;
    if (notice === "ended" && before) {
      this.say(
        `RECOVERED ${bot}: no fall of its fee payer's balance on the rollup alerts any more (${lastHour} lamports in the last hour), after about ${Math.round((nowMs - before.since) / 1_000)} s`,
      );
    } else if (notice && state) {
      this.say(state.detail);
    }
    this.health.fees({
      lamports,
      spentLamports: this.spent,
      spentLastHourLamports: lastHour,
      alerting: this.alerting,
    });
  }
}

/**
 * The rollup fees of the bot `health` is for, whose fee payer is `payer`: its
 * balance read on the rollup as the keeper reads its signer's, for at most
 * `FEE_READ_SECONDS`, alerting past `ROLLUP_SPEND_ALERT_PER_HOUR` lamports an
 * hour (unset, any spend), its lines said with the time.
 */
export function rollupFees(
  on: Pick<Target, "rollup">,
  payer: PublicKey,
  health: Health,
): RollupFees {
  return new RollupFees(
    payer.toBase58(),
    () =>
      withDeadline("The rollup balance read", FEE_READ_SECONDS, () =>
        on.rollup.getBalance(payer),
      ),
    positiveInteger(
      "ROLLUP_SPEND_ALERT_PER_HOUR",
      process.env.ROLLUP_SPEND_ALERT_PER_HOUR,
      0,
    ),
    health,
    (line) => console.log(`${at()} ${line}`),
  );
}
