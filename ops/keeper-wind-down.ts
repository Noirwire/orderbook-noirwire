/**
 * The keeper's settlement of wound-down markets on the next layout, as plain
 * functions (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9).
 * Once a market's extension holds a settlement price, anyone may settle each
 * seat's position and resting orders on it at that price
 * (`settle_wound_down_range_v4`), and nothing trades the market again. So the
 * keeper walks its own run of the table (`shardSeats`) once, a range of seats a
 * call and one call a market a pass, from a cursor kept between passes: a call
 * that lands moves the cursor past its range, so a walk that reaches the end of
 * the run has settled every seat of it, orders included, which no public
 * account shows. A call that runs out of compute is sent again at half its
 * seats, won back after clean calls; a failure the next call would only repeat
 * waits before the same range is sent again, the pause doubling with each
 * failure in a row.
 *
 * A seat whose settlement the program refuses for its own numbers is passed
 * over by the range, which settles the rest and returns the seats it passed
 * over. The keeper reads them from each range's return data and keeps them on
 * the walk, so the walk goes on and ends done but for them; a range whose
 * return data cannot be read counts every seat of it as passed over. Each pass
 * it sends every passed-over seat its settlement alone
 * (`settle_wound_down_v4`), which is refused with the refusal's name, says
 * that name when it is new for the seat, and drops a seat whose settlement
 * alone lands. While any stands it says an ALERT naming the market and the
 * seats, again every three minutes, and a RECOVERED line once the last is
 * settled.
 */
import {
  afterSweepCall,
  backoffMs,
  errorCode,
  initialSweepWindow,
  isComputeFailure,
  standing,
  type SeatRange,
  type Standing,
  type SweepWindow,
} from "./upkeep";

/** The seats a settlement call asks for until one runs out of compute. */
export const SETTLE_RANGE_SEATS = 64;

/** The passed-over seats an alert and the health file name, at the most. */
export const PASSED_OVER_SHOWN = 8;

/** A seat a range settlement passed over, and what its settlement alone was last refused with; null before one was. */
export type PassedOver = { seat: number; refusal: string | null };

/** One keeper's walk over its run of the table on one wound-down market. */
export type SettleWalk = {
  marketId: number;
  /** The seat the next call starts at; the end of the run once the walk is done. */
  next: number;
  /** The seats the next call asks for. */
  window: SweepWindow;
  /** Calls in a row that failed. */
  failures: number;
  /** No call is sent before this time, in Unix milliseconds. */
  retryAtMs: number;
  /** The seats a range call passed over and no settlement alone has settled since, by rising seat. */
  passedOver: PassedOver[];
};

/**
 * The walks once a read found the markets `windingDown` wound down: each walk
 * goes on, and a market new to the list starts one at `from`, the first seat of
 * the keeper's run. A market is wound down for good, so none leaves the list.
 */
export function settleWalks(
  walks: SettleWalk[],
  windingDown: number[],
  from: number,
): SettleWalk[] {
  const started = windingDown
    .filter((marketId) => !walks.some((walk) => walk.marketId === marketId))
    .map((marketId) => ({
      marketId,
      next: from,
      window: initialSweepWindow(SETTLE_RANGE_SEATS),
      failures: 0,
      retryAtMs: 0,
      passedOver: [],
    }));
  return [...walks, ...started];
}

/** The range `walk` sends next at `nowMs` over a run that ends below `to`; null once it is done, or while it waits after a failure. */
export function settleRangeOf(
  walk: SettleWalk,
  to: number,
  nowMs: number,
): SeatRange | null {
  if (walk.next >= to || nowMs < walk.retryAtMs) return null;
  return {
    start: walk.next,
    count: Math.min(walk.window.slots, to - walk.next),
  };
}

/**
 * `walk` after its call over `range` landed (`failure` null) or failed with
 * the message `failure` at `nowMs`. A call that landed moves the walk past its
 * range. One that ran out of compute halves the seats the next asks for, sent
 * at once; any other failure, or one at a single seat, sends the same range
 * again after `backoffMs(everyMs, failures)`.
 */
export function afterSettleCall(
  walk: SettleWalk,
  range: SeatRange,
  failure: string | null,
  nowMs: number,
  everyMs: number,
): SettleWalk {
  const result =
    failure === null ? "ok" : isComputeFailure(failure) ? "compute" : "failed";
  const window = afterSweepCall(walk.window, result, SETTLE_RANGE_SEATS);
  if (result === "ok") {
    return {
      ...walk,
      next: range.start + range.count,
      window,
      failures: 0,
      retryAtMs: 0,
    };
  }
  const failures = walk.failures + 1;
  const halved = window.slots < walk.window.slots;
  return {
    ...walk,
    window,
    failures,
    retryAtMs: halved ? 0 : nowMs + backoffMs(everyMs, failures),
  };
}

/** The seats of a run that ends below `to` that `walk` has still to settle. */
export const seatsLeft = (walk: SettleWalk, to: number): number =>
  Math.max(0, to - walk.next);

/** Every seat of `range`. */
export const rangeSeats = ({ start, count }: SeatRange): number[] =>
  Array.from({ length: count }, (_, at) => start + at);

/**
 * The return data program `programId` left in a landed transaction, from its
 * log: the bytes of its last `Program return:` line, none when it left none.
 * Null for a truncated log, which may have lost that line.
 */
export function returnedBy(
  logs: readonly string[],
  programId: string,
): Uint8Array | null {
  if (logs.includes("Log truncated")) return null;
  const prefix = `Program return: ${programId} `;
  const line = logs.filter((each) => each.startsWith(prefix)).pop();
  if (line === undefined) return new Uint8Array(0);
  return new Uint8Array(Buffer.from(line.slice(prefix.length), "base64"));
}

/** `walk` with `seats`, which a range call passed over, among its passed-over seats, once each; a seat already there keeps what it was refused with. */
export function withPassedOver(
  walk: SettleWalk,
  seats: readonly number[],
): SettleWalk {
  const added = [...new Set(seats)]
    .filter((seat) => !walk.passedOver.some((held) => held.seat === seat))
    .map((seat) => ({ seat, refusal: null }));
  return {
    ...walk,
    passedOver: [...walk.passedOver, ...added].sort((a, b) => a.seat - b.seat),
  };
}

const ANCHOR_REFUSAL = /Error Code: (\w+)\. Error Number: (\d+)\./;

/** The program's refusal in a failed send's text: its error's name and number, or its number alone; null when the program gave none. */
export function refusalIn(message: string): string | null {
  const named = ANCHOR_REFUSAL.exec(message);
  if (named) return `${named[1]} (${named[2]})`;
  const code = errorCode(message);
  return code === null ? null : `error ${code}`;
}

/** `seats`, at least one, as a line names them: the first `PASSED_OVER_SHOWN`, then how many more. */
function seatsNamed(seats: number[]): string {
  if (seats.length === 1) return `seat ${seats[0]}`;
  const shown = seats.slice(0, PASSED_OVER_SHOWN);
  const more = seats.length - shown.length;
  return more > 0
    ? `seats ${shown.join(", ")} and ${more} more`
    : `seats ${shown.slice(0, -1).join(", ")} and ${shown[shown.length - 1]}`;
}

/**
 * `walk` after this pass's settlements alone of its passed-over seats,
 * `outcomes` giving each seat sent null when its settlement landed, or what it
 * was refused with; a seat not sent stays as it was. The lines say a refusal
 * new for its seat, and the seats settled.
 */
export function afterSingleSettles(
  walk: SettleWalk,
  outcomes: ReadonlyMap<number, string | null>,
): { walk: SettleWalk; lines: string[] } {
  const lines: string[] = [];
  const settled: number[] = [];
  const passedOver: PassedOver[] = [];
  for (const held of walk.passedOver) {
    const refusal = outcomes.get(held.seat);
    if (refusal === null) {
      settled.push(held.seat);
      continue;
    }
    if (refusal !== undefined && refusal !== held.refusal) {
      lines.push(
        `market ${walk.marketId}: seat ${held.seat} stays passed over: its settlement alone is refused with ${refusal}`,
      );
    }
    passedOver.push({ seat: held.seat, refusal: refusal ?? held.refusal });
  }
  if (settled.length > 0) {
    lines.push(
      `market ${walk.marketId}: ${seatsNamed(settled)}, which the range passed over, ${settled.length === 1 ? "is" : "are"} settled alone`,
    );
  }
  return { walk: { ...walk, passedOver }, lines };
}

/** The passed-over seats as the health file gives them: how many, and the first `PASSED_OVER_SHOWN`. */
export const passedOverHealth = ({ passedOver }: SettleWalk) => ({
  count: passedOver.length,
  first: passedOver.slice(0, PASSED_OVER_SHOWN).map(({ seat }) => seat),
});

/** The alert for market `marketId`, whose range settlement passed over `passedOver`. */
function passedOverAlert(marketId: number, passedOver: PassedOver[]): string {
  const named = passedOver
    .slice(0, PASSED_OVER_SHOWN)
    .map(
      ({ seat, refusal }) =>
        `seat ${seat} ${refusal === null ? "not yet tried alone" : `refused alone with ${refusal}`}`,
    );
  const more = passedOver.length - named.length;
  if (more > 0) named.push(`and ${more} more`);
  const seats =
    passedOver.length === 1 ? "1 seat" : `${passedOver.length} seats`;
  return (
    `ALERT market ${marketId} is wound down, but its range settlement passed over ${seats} of the keeper's run (${named.join("; ")}). ` +
    "The program refuses each for its own numbers and leaves it as it was, so the market stays settling and its withdrawals stay held. " +
    "The single-seat settlement (settle_wound_down_v4) shows the refusal's name: the keeper sends it for each of these seats every pass and logs what it is refused with"
  );
}

/**
 * The alerts on passed-over seats that stand after a pass over `walks` at
 * `nowMs`, and the lines to say: an ALERT once a market has seats passed
 * over, again every three minutes while any stands, and a RECOVERED line once
 * the last is settled.
 */
export function passedOverNotices(
  before: ReadonlyMap<number, Standing<PassedOver[]>>,
  walks: readonly SettleWalk[],
  nowMs: number,
): { after: Map<number, Standing<PassedOver[]>>; lines: string[] } {
  const after = new Map<number, Standing<PassedOver[]>>();
  const lines: string[] = [];
  for (const { marketId, passedOver } of walks) {
    const earlier = before.get(marketId);
    const { state, notice } = standing(
      earlier,
      passedOver.length > 0 ? passedOver : null,
      nowMs,
    );
    if (state) after.set(marketId, state);
    if (notice === "ended" && earlier) {
      lines.push(
        `RECOVERED market ${marketId}: every seat its range settlement passed over is settled, after about ${Math.round((nowMs - earlier.since) / 1_000)} s`,
      );
    } else if (notice && state) {
      lines.push(passedOverAlert(marketId, state.detail));
    }
  }
  return { after, lines };
}
