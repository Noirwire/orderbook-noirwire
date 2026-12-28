/**
 * What `ops/next-admin.ts` decides apart from the network, so it can be checked
 * without one: which admin step of the next layout a run asks for, with which
 * figures, and whether it sends. Every figure is refused unless it is plainly a
 * number in range; nothing is guessed.
 */
import type { PublicKey } from "@solana/web3.js";
import {
  ATTACHED_EXITS,
  CORE4,
  EXCHANGE_LAYOUT_NEXT,
  GROUP_CAPS,
  HOUSE_FIRST,
  INBOX_CREDIT,
  INBOX_MODE,
  ISOLATED_MARGIN,
  LAUNCH_MARKETS,
  MAX_PROFIT_WAIT,
  MIN_DEAD_AFTER,
  NEW_CLAIMS,
  NEW_FUNDING,
  ORACLE_HEALTH,
  PROFIT_WAIT,
  RECORD_STATE,
  SESSIONS,
  SHARED_BUDGET,
  SIZING,
  VAULT,
  WIND_DOWN,
  decodeView,
  lossSettingsInBounds,
  sizingInBounds,
  windDownBand,
  type CursorState,
  type InboxRecord,
  type InboxState,
  type LossSettings,
  type MeterState,
  type Root4,
  type SizingSettings,
} from "../sdk/dist/index.js";
import {
  RESUME_GAP_BPS,
  atomsPerLot,
  decimalPrice,
  gapBps,
  type DecimalPrice,
  type Lot,
} from "../sdk/dist/operator/index.js";
import {
  applyRequested,
  statusRequest,
  type StatusName,
} from "./administering";

type Settings = Record<string, string | undefined>;

export const NEXT_ADMIN_ACTIONS = [
  "features",
  "update-market",
  "market-status",
  "create-market",
  "heap",
  "market-ext",
  "custody-cap",
  "inbox-skip",
  "sizing",
  "loss-settings",
  "insurance-spent",
  "session-authority",
  "market-access",
  "seat-access",
  "fund-insurance",
  "shared-budget",
  "inbox-setup",
  "inbox",
  "inbox-mark",
  "inbox-sweep",
  "inbox-sweep-seen",
  "inbox-mode",
  "wind-down",
] as const;
export type NextAdminAction = (typeof NEXT_ADMIN_ACTIONS)[number];

const U64_MAX = (1n << 64n) - 1n;
const I64_MAX = (1n << 63n) - 1n;
const U32_MAX = 0xffff_ffffn;
const BPS_MAX = 10_000n;
const MARKET_IDS = 56;
/** The program's `MAX_PRICE_AGE`, the longest max price age a market takes, in seconds. */
const MAX_PRICE_AGE_SECONDS = 86_400n;
/** The most a restriction raises maintenance by (`MAX_MM_RISE_BPS`). */
const MAX_MM_RISE_BPS = 100;
/** A seat's access lists name perp markets of ids 0 to 7 alone. */
const LISTED_MARKET_IDS = 8;

export type NextAdminRequest = { apply: boolean } & (
  | { action: "features"; open: number; close: number }
  | {
      action: "update-market";
      marketId: number;
      openInterestCap: bigint | null;
      positionCap: bigint | null;
      maxPriceAge: bigint | null;
      imBps: number | null;
      mmBps: number | null;
    }
  | {
      action: "market-status";
      marketId: number;
      status: StatusName;
      /** The outside price a resume is checked against; present for `active` alone. */
      reference?: DecimalPrice;
    }
  | { action: "create-market"; marketId: number; openInterestCap: bigint }
  | { action: "heap"; marketId: number }
  | { action: "market-ext"; marketId: number }
  | { action: "custody-cap"; cap: bigint; stage: number | null }
  | { action: "inbox-skip"; depositor: string }
  | { action: "sizing"; settings: SizingSettings }
  | { action: "loss-settings"; settings: LossSettings }
  | { action: "insurance-spent"; marketId: number }
  | { action: "session-authority"; authority: string }
  | {
      action: "market-access";
      marketId: number;
      makersListed: boolean;
      takersListed: boolean;
    }
  | {
      action: "seat-access";
      owner: string;
      takerMarkets: bigint;
      blocked: boolean;
    }
  | { action: "fund-insurance"; usdc: bigint }
  | { action: "shared-budget"; seat: number; showCap: bigint }
  | { action: "inbox-setup"; sweepTo: string; minDeposit: bigint }
  | { action: "inbox"; open: boolean; minDeposit: bigint }
  /** `toSeq`: the last record marked, or null for the newest. */
  | { action: "inbox-mark"; toSeq: bigint | null }
  | { action: "inbox-sweep" }
  | { action: "inbox-sweep-seen" }
  /** `mode`: `INBOX_MODE`, 1 the rollup reading the inbox or 0 closed. */
  | { action: "inbox-mode"; mode: number }
  | { action: "wind-down"; marketId: number; price: bigint }
);

/** One line on each step for `ACTION=help`: its figures and what it does. */
export const NEXT_ADMIN_HELP: { [K in NextAdminAction]: string } = {
  features:
    "ACTION=features OPEN=<a feature> | CLOSE=<feature,feature>: opens one feature or closes some, by the contract's names (set_features_v4)",
  "update-market":
    "ACTION=update-market MARKET=<id> [OPEN_INTEREST_CAP=<lots>] [POSITION_CAP=<lots>] [MAX_PRICE_AGE=<seconds>] [IM_BPS=<bp>] [MM_BPS=<bp>] [OVERRIDE=yes]: writes a market's limits (update_market_v4)",
  "market-status":
    "ACTION=market-status MARKET=<id> STATUS=paused|reduce-only|active [REFERENCE=<USD of one whole base token>]: restricts a market, or resumes it within 100 bp of REFERENCE (restrict_market_v4, resume_market_v4)",
  "create-market":
    "ACTION=create-market MARKET=<launch market id> OPEN_INTEREST_CAP=<lots>: creates a launch market, grows its book and tape, and finalises it paused (create_market_v4)",
  heap: "ACTION=heap MARKET=<id>: creates a market's trigger heap, or grows it by a step (add_heap_v4, grow_heap_v4)",
  "market-ext":
    "ACTION=market-ext MARKET=<launch market id>: gives a launch market its extension with the launch's funding settings (attach_market_ext_v4)",
  "custody-cap":
    "ACTION=custody-cap CAP=<atoms> [STAGE=<the meter's stage, or one above>]: sets the custody meter's cap (set_custody_cap_v4)",
  "inbox-skip":
    "ACTION=inbox-skip DEPOSITOR=<public key> SKIP_CONFIRMED=yes: with the route closed, moves the deposit cursor past a record no credit can pass, to its depositor's claim, or past records it never read, to custody surplus (inbox_skip_v4)",
  sizing:
    "ACTION=sizing KEEPER_STEPS=<steps> GAPS=<bp,bp,bp> SHARES=<bp,bp,bp>: writes the sizing settings, printing every perp market against them first (set_sizing_v4)",
  "loss-settings":
    "ACTION=loss-settings PROFIT_WAIT=<seconds> DEAD_AFTER=<seconds>: writes the profit wait and the dead-feed age (set_loss_settings_v4)",
  "insurance-spent":
    "ACTION=insurance-spent MARKET=<id>: zeroes a market's insurance spend (clear_insurance_spent_v4)",
  "session-authority":
    "ACTION=session-authority AUTHORITY=<public key>: names the key that opens and closes sessions beside the admin (set_session_authority_v4)",
  "market-access":
    "ACTION=market-access MARKET=<0 to 7> MAKERS=listed|open TAKERS=listed|open: switches a market's maker and taker lists (set_market_access_v4)",
  "seat-access":
    "ACTION=seat-access OWNER=<public key> TAKER_MARKETS=<ids,ids>|none BLOCKED=yes|no: sets a seat's taker list and block, keeping its maker list (set_seat_access_v4)",
  "fund-insurance":
    "ACTION=fund-insurance AMOUNT=<whole USDC>: moves the admin's USDC into the insurance seat (fund_insurance_v4)",
  "shared-budget":
    "ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms>: gives that seat a shared budget and makes it the house seat (enable_shared_budget_v4)",
  "inbox-setup":
    "ACTION=inbox-setup SWEEP_TO=<token account> MIN_DEPOSIT=<atoms>: sets up the deposit inbox on Solana, closed (init_inbox)",
  inbox:
    "ACTION=inbox OPEN=yes|no MIN_DEPOSIT=<atoms>: opens or closes the deposit inbox to new deposits (configure_inbox)",
  "inbox-mark":
    "ACTION=inbox-mark [TO_SEQ=<seq>]: marks the pending deposits, 1 for a depositor the rollup shows with a usable view and 2 for every other (ack_inbox)",
  "inbox-sweep":
    "ACTION=inbox-sweep: pays the deposits bound for credit, no further than the cursor has decided, to the sweep owner (sweep_inbox)",
  "inbox-sweep-seen":
    "ACTION=inbox-sweep-seen: records in the rollup the sweeps the inbox shows (acknowledge_sweep_v4)",
  "inbox-mode":
    "ACTION=inbox-mode MODE=1|0: opens the deposit route, the rollup reading the inbox, or closes it (set_inbox_mode_v4)",
  "wind-down":
    "ACTION=wind-down MARKET=<id> PRICE=<settlement price, in the mark's units>: ends a perp market whose feed has been silent for the dead-feed age (start_wind_down_v4)",
};

/** What `inbox_skip_v4` does, shown before a skip, which is sent only once it is confirmed (docs/next-layout/03-deposits.md, 5.5). */
export const INBOX_SKIP_WARNING = [
  "inbox_skip_v4 runs only with the route closed (ACTION=inbox-mode MODE=0) and moves no token.",
  "With the cursor behind the ring's window, it moves the cursor to the window's start: each record bound for credit the cursor never read ends as custody surplus, credited to no seat, and its depositor loses it, though no key gains it.",
  "Otherwise it moves the cursor's next record, bound for credit and final, that waits on its depositor alone (no usable view, or no seat and less than the seat minimum) to the depositor's claim, booked in the meter, where the depositor credits it to a seat or takes it back, so nothing is forfeit. Anything else is refused (InboxNotStuck).",
];

/** How a depositor's view read in the rollup at finalized commitment: whether a credit can use it, and what was found. */
export type ViewRead = { usable: boolean; found: string };

/**
 * How the account at a depositor's view address reads, `account` being null where
 * the rollup shows nothing, and `permitted` whether the view's permission is open:
 * usable only as the program's ready view of the depositor (03, 5.4 rule 1). A
 * rollup that seals views shows another reader's nothing at the address, and the
 * view's permission, which is public, made with the view and closed with it,
 * shows that it is there.
 */
export function viewReadOf(
  account: { owner: PublicKey; data: Uint8Array } | null,
  permitted: boolean,
  depositor: PublicKey,
  programId: PublicKey,
): ViewRead {
  if (account === null) {
    return permitted
      ? {
          usable: true,
          found: "a view sealed from this reader, its permission open",
        }
      : { usable: false, found: "no view" };
  }
  if (!account.owner.equals(programId)) {
    return { usable: false, found: "an account the program does not own" };
  }
  let view;
  try {
    view = decodeView(account.data);
  } catch {
    return { usable: false, found: "an account that is not a view" };
  }
  if (!view.header.ready) {
    return { usable: false, found: "a view that is not ready" };
  }
  return view.owner.equals(depositor)
    ? { usable: true, found: "a ready view of the depositor" }
    : { usable: false, found: "a view of another owner" };
}

/** A pending record of the inbox, with how its depositor's view read. */
export type PendingRecord = Pick<
  InboxRecord,
  "seq" | "depositor" | "amount" | "time"
> & { view: ViewRead };

/**
 * The mark `ack_inbox` gives each record, in order: bound for credit only for a
 * depositor found with a usable view, refundable for every other
 * (docs/next-layout/03-deposits.md, 4.4).
 */
export const marksOf = (records: PendingRecord[]): number[] =>
  records.map(({ view }) =>
    view.usable ? RECORD_STATE.credited : RECORD_STATE.refundable,
  );

/** The table the inbox admin checks before signing: one line a record, with its mark and why. */
export function markLines(records: PendingRecord[]): [string, string][] {
  return records.map((record) => [
    `record ${record.seq}`,
    `${record.depositor.toBase58()}, ${record.amount} atoms, deposited ${new Date(Number(record.time) * 1_000).toISOString()}: ${record.view.usable ? "1, bound for credit" : "2, refundable"}: at finalized commitment the rollup shows ${record.view.found}`,
  ]);
}

/**
 * The last record `ack_inbox` marks: `toSeq`, or the newest when none is given.
 * A mark starts after the last one, as the program requires, and a range with
 * no record in it is refused.
 */
export function markedUpTo(
  inbox: Pick<InboxState, "creditAck" | "nextSeq">,
  toSeq: bigint | null,
): bigint {
  const newest = inbox.nextSeq - 1n;
  if (newest <= inbox.creditAck) {
    throw new Error(
      `Every record is marked already, to ${inbox.creditAck}. Nothing was sent.`,
    );
  }
  const upTo = toSeq ?? newest;
  if (upTo <= inbox.creditAck || upTo > newest) {
    throw new Error(
      `TO_SEQ is ${upTo}: the records to mark are ${inbox.creditAck + 1n} to ${newest}. Nothing was sent.`,
    );
  }
  return upTo;
}

/**
 * How far `sweep_inbox` goes: to the last record marked, and no further than the
 * last the cursor has decided as read at finalized commitment, so the ring never
 * laps the cursor (docs/next-layout/03-deposits.md, 4.5); null when that is not
 * past the last sweep.
 */
export function sweepUpTo(
  inbox: Pick<InboxState, "sweptSeq" | "creditAck">,
  cursorNextSeq: bigint,
): bigint | null {
  const decided = cursorNextSeq - 1n;
  const upTo = decided < inbox.creditAck ? decided : inbox.creditAck;
  return upTo > inbox.sweptSeq ? upTo : null;
}

/** The atoms a sweep to `upTo` pays: those of the records bound for credit after the last sweep. */
export const sweptAmount = (
  inbox: Pick<InboxState, "sweptSeq" | "records">,
  upTo: bigint,
): bigint =>
  inbox.records
    .filter(
      ({ seq, state }) =>
        seq > inbox.sweptSeq && seq <= upTo && state === RECORD_STATE.credited,
    )
    .reduce((sum, { amount }) => sum + amount, 0n);

/**
 * Why the `sweptTotal` atoms the inbox shows swept are not acknowledged in the
 * rollup, or null: nothing new since the cursor's last acknowledgment, or more
 * than the cursor has credited, which `acknowledge_sweep_v4` refuses
 * (docs/next-layout/03-deposits.md, 5.6).
 */
export function sweepSeenRefusal(
  sweptTotal: bigint,
  cursor: Pick<CursorState, "sweptAckedTotal" | "creditedTotal">,
): string | null {
  if (sweptTotal <= cursor.sweptAckedTotal) {
    return `The cursor has acknowledged ${cursor.sweptAckedTotal} atoms and the inbox shows ${sweptTotal} swept: nothing new to acknowledge.`;
  }
  if (sweptTotal > cursor.creditedTotal) {
    return `The inbox shows ${sweptTotal} atoms swept, more than the ${cursor.creditedTotal} the cursor has credited: a sweep went past the cursor. Acknowledge once the cursor has credited that far.`;
  }
  return null;
}

const NO_CURSOR =
  "There is no inbox cursor here: the move's meter step creates it.";

/**
 * Why the deposit cursor's `mode` is not set, 1 the rollup reading the inbox or
 * 0 closed, or null: no cursor, the mode it has, or for mode 1 a cursor or a
 * custody meter that is not ready, since every credit moves both
 * (docs/next-layout/03-deposits.md, 5.2 and 5.7).
 */
export function inboxModeRefusal(
  mode: number,
  cursor: Pick<CursorState, "ready" | "mode"> | null,
  meter: Pick<MeterState, "ready"> | null,
): string | null {
  if (cursor === null) return NO_CURSOR;
  if (cursor.mode === mode) return `The cursor's mode is ${mode} already.`;
  if (mode === INBOX_MODE.closed) return null;
  if (!cursor.ready) {
    return "The inbox cursor is not ready, and every credit moves it: the route stays closed.";
  }
  if (meter === null || !meter.ready) {
    return "The custody meter is not ready, and every credit books in it: the route stays closed until the move's meter step has run.";
  }
  return null;
}

/** Why no skip is built, in the dry run too: no cursor, or the route open (docs/next-layout/03-deposits.md, 5.5). */
export function inboxSkipRefusal(
  cursor: Pick<CursorState, "mode"> | null,
): string | null {
  if (cursor === null) return NO_CURSOR;
  return cursor.mode === INBOX_MODE.closed
    ? null
    : `The deposit route is open (mode ${cursor.mode}), and a skip runs only with it closed: ACTION=inbox-mode MODE=0 first.`;
}

/** `MIN_DEPOSIT`, the inbox's smallest deposit in atoms, at least 1 as the program asks. */
function minDepositOf(settings: Settings): bigint {
  const found = wholeNumber("MIN_DEPOSIT", settings.MIN_DEPOSIT, U64_MAX);
  if (found === 0n) {
    throw new Error(
      "MIN_DEPOSIT is 0: the inbox takes deposits of at least 1 atom. Nothing was sent.",
    );
  }
  return found;
}

/** `name`, which must be one of the two words given: true for the first. */
function eitherOf(
  name: string,
  value: string | undefined,
  yes: string,
  no: string,
): boolean {
  if (value === yes) return true;
  if (value === no) return false;
  throw new Error(
    `Set ${name} to ${yes} or ${no}${value ? `, not ${value}` : ""}. Nothing was sent.`,
  );
}

/** A whole number of `name` above zero and at most `most`. */
function aboveZero(name: string, value: string | undefined, most: bigint) {
  const found = wholeNumber(name, value, most);
  if (found === 0n) {
    throw new Error(
      `${name} is 0: give a figure above zero. Nothing was sent.`,
    );
  }
  return found;
}

/** `MARKET`, refused unless a seat's or a market's access list can name it. */
function listedMarketOf(settings: Settings): number {
  const marketId = marketOf(settings);
  if (marketId >= LISTED_MARKET_IDS) {
    throw new Error(
      `MARKET is ${marketId}: the access lists name perp markets of ids 0 to 7 alone. Nothing was sent.`,
    );
  }
  return marketId;
}

/** The taker list `TAKER_MARKETS` names, comma separated ids 0 to 7, or `none`, as the program's bit mask. */
function takerMarketsOf(value: string | undefined): bigint {
  if (value === "none") return 0n;
  if (value === undefined || value.trim() === "") {
    throw new Error(
      "Set TAKER_MARKETS to the market ids the seat may take on, comma separated, or none. Nothing was sent.",
    );
  }
  return value.split(",").reduce((mask, part) => {
    const id = Number(wholeNumber("TAKER_MARKETS", part.trim(), 255n));
    if (id >= LISTED_MARKET_IDS) {
      throw new Error(
        `TAKER_MARKETS names ${id}: the access lists name perp markets of ids 0 to 7 alone. Nothing was sent.`,
      );
    }
    return mask | (1n << BigInt(id));
  }, 0n);
}

/** `OVERRIDE=yes`, which lets a cap more than double; anything else but nothing is refused. */
export function overrideRequested({ OVERRIDE }: Settings): boolean {
  if (OVERRIDE === undefined || OVERRIDE === "") return false;
  if (OVERRIDE !== "yes") {
    throw new Error(
      `OVERRIDE is ${OVERRIDE}: use OVERRIDE=yes or leave it out. Nothing was sent.`,
    );
  }
  return true;
}

/** The limits of a market `update-market` may change. */
export type CheckedLimits = {
  openInterestCap: bigint;
  positionCap: bigint;
  maxPriceAge: bigint;
  imBps: number;
  mmBps: number;
};

/**
 * Why `update-market` would not send `next` over `kept`, or null: a figure that makes
 * no sense, a margin change the program refuses (on an active market, a rise of
 * maintenance past 100 bp, or any rise while the exchange is paused, when no seat can
 * add margin or reduce), and a cap more than doubled unless `override`, since the cap
 * is sized from insurance and a slip of a digit is likelier than a doubling.
 */
export function limitsRefusal(
  kept: CheckedLimits,
  next: CheckedLimits,
  { active, exchangePaused }: { active: boolean; exchangePaused: boolean },
  override: boolean,
): string | null {
  if (next.openInterestCap === 0n) {
    return "An open interest cap of 0 takes no position at all; restrict the market instead.";
  }
  if (next.positionCap === 0n) {
    return "A position cap of 0 takes no position at all; restrict the market instead.";
  }
  if (next.positionCap > next.openInterestCap) {
    return `The position cap ${next.positionCap} is above the open interest cap ${next.openInterestCap}.`;
  }
  if (next.maxPriceAge < 1n || next.maxPriceAge > MAX_PRICE_AGE_SECONDS) {
    return `The max price age ${next.maxPriceAge} s is not from 1 to ${MAX_PRICE_AGE_SECONDS} s.`;
  }
  if (next.mmBps === 0) {
    return "A maintenance margin of 0 bp would never liquidate anyone.";
  }
  if (next.imBps > Number(BPS_MAX)) {
    return `The initial margin ${next.imBps} bp is not at most ${BPS_MAX} bp.`;
  }
  if (next.imBps <= next.mmBps) {
    return `The initial margin ${next.imBps} bp must be above the maintenance margin ${next.mmBps} bp.`;
  }
  const marginsChange = next.imBps !== kept.imBps || next.mmBps !== kept.mmBps;
  if (marginsChange && active) {
    return "The program changes a market's margins only while it is restricted: first ACTION=market-status MARKET=<id> STATUS=reduce-only.";
  }
  if (next.mmBps > kept.mmBps + MAX_MM_RISE_BPS) {
    return `Maintenance rises by ${MAX_MM_RISE_BPS} bp a restriction at most, not ${next.mmBps - kept.mmBps} bp.`;
  }
  if (next.mmBps > kept.mmBps && exchangePaused) {
    return "Maintenance does not rise while the exchange is paused: no seat can add margin or reduce then. Unpause first, and announce the rise a day ahead.";
  }
  const doubled = (before: bigint, after: bigint) => after > 2n * before;
  if (
    !override &&
    (doubled(kept.openInterestCap, next.openInterestCap) ||
      doubled(kept.positionCap, next.positionCap))
  ) {
    return "A cap more than doubles. Check that insurance covers it (make mainnet-markcheck), then run again with OVERRIDE=yes.";
  }
  return null;
}

/** What a resume is checked on: the market's mark, its age and max age, in seconds, and its price health. */
export type ResumeFacts = {
  mark: bigint;
  ageSeconds: bigint;
  maxPriceAge: bigint;
  oracleHealth: number;
};

/**
 * Why a market should not be resumed at its mark, or null: the mark is more than
 * `RESUME_GAP_BPS` from `reference`, an outside price in USD of one whole base token
 * read as the market's quote atoms per `lot`; the mark is older than the market's max
 * price age; or a price incident is open. The figure the operator gives is the check:
 * nothing is fetched.
 */
export function resumeCheckRefusal(
  facts: ResumeFacts,
  reference: DecimalPrice,
  lot: Lot,
): string | null {
  if (facts.oracleHealth !== ORACLE_HEALTH.healthy) {
    return "A price incident is open on the market; resume once the crank shows it healthy.";
  }
  if (facts.ageSeconds > facts.maxPriceAge) {
    return `The mark is ${facts.ageSeconds} s old, past its max price age of ${facts.maxPriceAge} s; check the crank.`;
  }
  const outside = atomsPerLot(reference, lot);
  const gap = gapBps(facts.mark, outside);
  if (gap > RESUME_GAP_BPS) {
    return `The mark ${facts.mark} is ${gap} bp from the outside price, ${outside} quote atoms a lot: more than ${RESUME_GAP_BPS} bp. Check the market's feed and the price you gave.`;
  }
  return null;
}

/**
 * Why the exchange is not unpaused on the next layout while no house seat has a
 * shared budget, or null: the house maker would have nothing to quote with when
 * trading opens, and the first users would meet an empty book.
 */
export function houseRefusal(
  layout: number,
  root: Pick<Root4, "houseSeat"> | null,
): string | null {
  if (layout !== EXCHANGE_LAYOUT_NEXT) return null;
  if (root === null) {
    return "The root record is not readable here, so the house seat could not be checked.";
  }
  if (root.houseSeat !== null) return null;
  return "There is no house seat with a shared budget, so no maker quotes when trading opens. Give the house maker's seat one first: make mainnet-next-admin ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms> APPLY=yes.";
}

/**
 * Why market `marketId` is not resumed, or null: a market without its
 * extension cannot be closed for a session, and one without its trigger heap
 * takes no take profit or stop loss, so neither trades.
 */
export function readinessRefusal(
  marketId: number,
  hasExt: boolean,
  heapEntries: number,
): string | null {
  if (!hasExt) {
    return `Market ${marketId} has no extension, so it could not be closed for a session or given funding: give it one first with ACTION=market-ext MARKET=${marketId}.`;
  }
  if (heapEntries === 0) {
    return `Market ${marketId} has no trigger heap, so no take profit or stop loss could be set on it: create it first with ACTION=heap MARKET=${marketId}.`;
  }
  return null;
}

/** What a wind-down's checks read of its market: whether it is a perp with an extension, its settlement price (0 until wound down), its mark and its move band. */
export type WindDownFound = {
  perp: boolean;
  hasExt: boolean;
  woundDownAt: bigint;
  mark: bigint;
  maxMoveBps: number;
};

/**
 * Why market `marketId` is not wound down at `price`, or null: it must be a
 * perp market with an extension, not wound down already, with a mark, and
 * `price` within the market's own move band of that mark, as the program
 * checks it. The program alone checks that the feed has been silent long
 * enough.
 */
export function windDownRefusal(
  marketId: number,
  price: bigint,
  found: WindDownFound,
): string | null {
  if (!found.perp) return `Market ${marketId} is not a perp market.`;
  if (!found.hasExt) {
    return `Market ${marketId} has no extension, so it holds no wind-down record and cannot be wound down.`;
  }
  if (found.woundDownAt !== 0n) {
    return `Market ${marketId} is wound down already, at ${found.woundDownAt}.`;
  }
  const band = windDownBand(found.mark, found);
  if (band === null) {
    return `Market ${marketId} has no mark, so no settlement price can be checked against it.`;
  }
  if (price < band.low || price > band.high) {
    return `PRICE ${price} is outside the band of market ${marketId}: ${band.low} to ${band.high}, within ${found.maxMoveBps} bp of its last mark ${found.mark}.`;
  }
  return null;
}

/**
 * What users are told before the wind-down of market `market` at `price`,
 * which the admin chose at `chosenAt` within `maxMoveBps` of the last mark
 * `mark`, published at `markAt`
 * (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9).
 */
export function windDownNotice(
  market: string,
  price: bigint,
  { mark, maxMoveBps }: Pick<WindDownFound, "mark" | "maxMoveBps">,
  { markAt, chosenAt }: { markAt: Date; chosenAt: Date },
): string[] {
  return [
    `${market} is wound down at the settlement price ${price}, in the units of its mark (quote atoms per lot). Its feed has stopped: its last price, ${mark}, was published at ${markAt.toISOString()}. The price was chosen at ${chosenAt.toISOString()} from where the asset trades elsewhere, and the program checks that it lies within ${maxMoveBps} bp of that last price.`,
    `Trading on ${market} has ended, for good.`,
    `Every position on it is closed at ${price}, with funding as it stood when the feed went stale and no fee. Anyone, a keeper included, may send the settlement for any seat.`,
    `Resting orders and exits on ${market} are cancelled.`,
    `Collateral withdrawals are held for every seat until the last position on ${market} is settled, so that no winner settled first takes its gain out before a loser's debt is recorded.`,
    `A loss beyond a seat's money is paid by the insurance fund, then by the fee seat, as far as they reach; the rest is recorded as a shortfall, which holds withdrawals until it is covered.`,
  ];
}

/** The loss settings `PROFIT_WAIT` and `DEAD_AFTER` ask for, refused unless within the program's bounds. */
function lossSettingsFrom(settings: Settings): LossSettings {
  const loss: LossSettings = {
    profitWait: Number(
      wholeNumber("PROFIT_WAIT", settings.PROFIT_WAIT, 0xffff_ffffn),
    ),
    deadAfter: Number(
      wholeNumber("DEAD_AFTER", settings.DEAD_AFTER, 0xffff_ffffn),
    ),
  };
  if (!lossSettingsInBounds(loss)) {
    throw new Error(
      `The loss settings are outside the program's bounds: PROFIT_WAIT 0 to ${MAX_PROFIT_WAIT} seconds, DEAD_AFTER 0 or at least ${MIN_DEAD_AFTER} seconds. Nothing was sent.`,
    );
  }
  return loss;
}

/** A public key named by `name`, refused unless it reads as one. */
function publicKeyNamed(
  name: string,
  value: string | undefined,
  what: string,
): string {
  const key = value ?? "";
  if (!/^[1-9A-HJ-NP-Za-km-z]{32,44}$/.test(key)) {
    throw new Error(
      `Set ${name} to the public key of ${what}${key ? `, not ${key}` : ""}. Nothing was sent.`,
    );
  }
  return key;
}

/** Three whole numbers, comma separated, each at most `most`: one a sizing group. */
function perGroup(
  name: string,
  value: string | undefined,
  most: bigint,
): [number, number, number] {
  const parts = (value ?? "").split(",");
  if (parts.length !== 3) {
    throw new Error(
      `Set ${name} to three numbers, comma separated: crypto, stocks and index, metals. Nothing was sent.`,
    );
  }
  const [crypto, stocks, metals] = parts.map((part) =>
    Number(wholeNumber(name, part.trim(), most)),
  );
  return [crypto, stocks, metals];
}

/** The sizing settings `KEEPER_STEPS`, `GAPS` and `SHARES` ask for, refused unless within the program's bounds. */
function sizingOf(settings: Settings): SizingSettings {
  const sizing: SizingSettings = {
    keeperSteps: Number(
      wholeNumber("KEEPER_STEPS", settings.KEEPER_STEPS, 255n),
    ),
    gapBps: perGroup("GAPS", settings.GAPS, BPS_MAX),
    shareBps: perGroup("SHARES", settings.SHARES, BPS_MAX),
  };
  if (!sizingInBounds(sizing)) {
    throw new Error(
      "The sizing settings are outside the program's bounds: KEEPER_STEPS 1 to 6, each gap 500 to 10,000 bp, shares summing to 10,000 bp at most. Nothing was sent.",
    );
  }
  return sizing;
}

function wholeNumber(
  name: string,
  value: string | undefined,
  most: bigint,
): bigint {
  if (value === undefined || value === "") {
    throw new Error(`Set ${name}. Nothing was sent.`);
  }
  if (!/^(0|[1-9]\d*)$/.test(value) || BigInt(value) > most) {
    throw new Error(
      `${name} is ${value}, which is not a whole number from 0 to ${most}. Nothing was sent.`,
    );
  }
  return BigInt(value);
}

function marketOf(settings: Settings): number {
  return Number(wholeNumber("MARKET", settings.MARKET, BigInt(MARKET_IDS - 1)));
}

/** `MARKET`, refused unless it is one of the launch markets, whose settings the command takes. */
function launchMarketOf(settings: Settings): number {
  const marketId = marketOf(settings);
  if (!LAUNCH_MARKETS.some((market) => market.id === marketId)) {
    throw new Error(
      `MARKET is ${marketId}, which is not a launch market (${LAUNCH_MARKETS.map((market) => market.id).join(", ")}). Nothing was sent.`,
    );
  }
  return marketId;
}

/** The feature bits of the root record's gates, by the names the contract gives them. */
export const FEATURE_BITS: Record<string, number> = {
  core4: CORE4,
  new_claims: NEW_CLAIMS,
  attached_exits: ATTACHED_EXITS,
  new_funding: NEW_FUNDING,
  isolated_margin: ISOLATED_MARGIN,
  vault: VAULT,
  shared_budget: SHARED_BUDGET,
  inbox_credit: INBOX_CREDIT,
  sessions: SESSIONS,
  sizing: SIZING,
  group_caps: GROUP_CAPS,
  profit_wait: PROFIT_WAIT,
  house_first: HOUSE_FIRST,
  wind_down: WIND_DOWN,
};

const featureNames = () => Object.keys(FEATURE_BITS).join(", ");

/** The bits the comma separated feature names of `name` set; a name that is not a feature is refused. */
function bitsNamed(name: string, value: string | undefined): number {
  if (value === undefined || value.trim() === "") return 0;
  return value.split(",").reduce((bits, part) => {
    const feature = part.trim();
    if (!Object.prototype.hasOwnProperty.call(FEATURE_BITS, feature)) {
      throw new Error(
        `${name} names ${feature || "nothing"}, which is not a feature: ${featureNames()}. Nothing was sent.`,
      );
    }
    return bits | FEATURE_BITS[feature];
  }, 0);
}

/**
 * The features `OPEN` and `CLOSE` name. Only the bits named change, so a run
 * never clears a bit it did not name; the program opens one newly set bit a
 * call, so `OPEN` names one feature. The whole gate word is not taken.
 */
function featureChange(settings: Settings): { open: number; close: number } {
  if (settings.GATES !== undefined && settings.GATES !== "") {
    throw new Error(
      `GATES is not read: name the feature to open with OPEN=<name>, or those to close with CLOSE=<name,name>, from ${featureNames()}. Nothing was sent.`,
    );
  }
  const open = bitsNamed("OPEN", settings.OPEN);
  const close = bitsNamed("CLOSE", settings.CLOSE);
  if (open === 0 && close === 0) {
    throw new Error(
      `Set OPEN=<a feature> or CLOSE=<features>, from ${featureNames()}. Nothing was sent.`,
    );
  }
  if ((open & (open - 1)) !== 0) {
    throw new Error(
      "OPEN names one feature a run: the program opens one newly set bit a call. Nothing was sent.",
    );
  }
  if ((open & close) !== 0) {
    throw new Error("OPEN and CLOSE name the same feature. Nothing was sent.");
  }
  return { open, close };
}

/** The gate word once `change` is made on `current`: only the bits it names differ. */
export const gatesAfter = (
  current: number,
  change: { open: number; close: number },
): number => (current | change.open) & ~change.close;

/** The names of the bits set in `gates`, in bit order. */
export function gateNames(gates: number): string[] {
  return Object.entries(FEATURE_BITS)
    .filter(([, bit]) => (gates & bit) !== 0)
    .sort(([, a], [, b]) => a - b)
    .map(([name]) => name);
}

/** The run `ACTION` and the figures it needs ask for, refused unless each is plainly given. */
export function nextAdminRequest(settings: Settings): NextAdminRequest {
  const action = NEXT_ADMIN_ACTIONS.find((name) => name === settings.ACTION);
  if (!action) {
    throw new Error(
      `Set ACTION to one of ${NEXT_ADMIN_ACTIONS.join(", ")}${settings.ACTION ? `, not ${settings.ACTION}` : ""} (ACTION=help prints one line on each). Nothing was sent.`,
    );
  }
  const apply = applyRequested(settings);
  const optional = (name: string, most: bigint) =>
    settings[name] === undefined || settings[name] === ""
      ? null
      : wholeNumber(name, settings[name], most);
  switch (action) {
    case "features":
      return { action, apply, ...featureChange(settings) };
    case "update-market": {
      const change = {
        openInterestCap: optional("OPEN_INTEREST_CAP", U64_MAX),
        positionCap: optional("POSITION_CAP", U64_MAX),
        maxPriceAge: optional("MAX_PRICE_AGE", I64_MAX),
        imBps: optional("IM_BPS", BPS_MAX),
        mmBps: optional("MM_BPS", BPS_MAX),
      };
      if (Object.values(change).every((value) => value === null)) {
        throw new Error(
          "Set OPEN_INTEREST_CAP, POSITION_CAP, MAX_PRICE_AGE, IM_BPS or MM_BPS. Nothing was sent.",
        );
      }
      return {
        action,
        apply,
        marketId: marketOf(settings),
        ...change,
        imBps: change.imBps === null ? null : Number(change.imBps),
        mmBps: change.mmBps === null ? null : Number(change.mmBps),
      };
    }
    case "market-status": {
      const { status } = statusRequest(settings);
      const request = { action, apply, marketId: marketOf(settings), status };
      if (status !== "active") return request;
      if (settings.REFERENCE === undefined || settings.REFERENCE === "") {
        throw new Error(
          "Set REFERENCE=<the price in USD of one whole base token, from a public exchange, now>: a market is resumed only within 100 bp of it. Nothing was sent.",
        );
      }
      let reference: DecimalPrice;
      try {
        reference = decimalPrice(settings.REFERENCE);
      } catch {
        throw new Error(
          `REFERENCE is ${settings.REFERENCE}: give a decimal price in USD, such as 180.25. Nothing was sent.`,
        );
      }
      return { ...request, reference };
    }
    case "market-access":
      return {
        action,
        apply,
        marketId: listedMarketOf(settings),
        makersListed: eitherOf("MAKERS", settings.MAKERS, "listed", "open"),
        takersListed: eitherOf("TAKERS", settings.TAKERS, "listed", "open"),
      };
    case "seat-access":
      return {
        action,
        apply,
        owner: publicKeyNamed("OWNER", settings.OWNER, "the seat's owner"),
        takerMarkets: takerMarketsOf(settings.TAKER_MARKETS),
        blocked: eitherOf("BLOCKED", settings.BLOCKED, "yes", "no"),
      };
    case "fund-insurance":
      return {
        action,
        apply,
        usdc: aboveZero("AMOUNT", settings.AMOUNT, U64_MAX),
      };
    case "shared-budget":
      return {
        action,
        apply,
        seat: Number(wholeNumber("SEAT", settings.SEAT, U32_MAX)),
        showCap: aboveZero("SHOW_CAP", settings.SHOW_CAP, U64_MAX),
      };
    case "inbox-setup":
      return {
        action,
        apply,
        sweepTo: publicKeyNamed(
          "SWEEP_TO",
          settings.SWEEP_TO,
          "the token account of USDC that sweeps pay",
        ),
        minDeposit: minDepositOf(settings),
      };
    case "inbox":
      return {
        action,
        apply,
        open: eitherOf("OPEN", settings.OPEN, "yes", "no"),
        minDeposit: minDepositOf(settings),
      };
    case "heap":
      return { action, apply, marketId: marketOf(settings) };
    case "market-ext":
      return { action, apply, marketId: launchMarketOf(settings) };
    case "create-market": {
      const marketId = launchMarketOf(settings);
      const openInterestCap = wholeNumber(
        "OPEN_INTEREST_CAP",
        settings.OPEN_INTEREST_CAP,
        U64_MAX,
      );
      if (openInterestCap === 0n) {
        throw new Error(
          "OPEN_INTEREST_CAP is 0: a market needs a cap above zero. Nothing was sent.",
        );
      }
      return { action, apply, marketId, openInterestCap };
    }
    case "custody-cap": {
      const stage = optional("STAGE", 255n);
      return {
        action,
        apply,
        cap: wholeNumber("CAP", settings.CAP, U64_MAX),
        stage: stage === null ? null : Number(stage),
      };
    }
    case "inbox-skip": {
      const depositor = publicKeyNamed(
        "DEPOSITOR",
        settings.DEPOSITOR,
        "the stuck record's depositor",
      );
      if (apply && settings.SKIP_CONFIRMED !== "yes") {
        throw new Error(
          `${INBOX_SKIP_WARNING.join(" ")} Run again with SKIP_CONFIRMED=yes once that is what you mean. Nothing was sent.`,
        );
      }
      return { action, apply, depositor };
    }
    case "inbox-mark":
      return { action, apply, toSeq: optional("TO_SEQ", U64_MAX) };
    case "inbox-sweep":
      return { action, apply };
    case "inbox-sweep-seen":
      return { action, apply };
    case "inbox-mode":
      return {
        action,
        apply,
        mode: eitherOf("MODE", settings.MODE, "1", "0")
          ? INBOX_MODE.readsInbox
          : INBOX_MODE.closed,
      };
    case "sizing":
      return { action, apply, settings: sizingOf(settings) };
    case "loss-settings":
      return { action, apply, settings: lossSettingsFrom(settings) };
    case "insurance-spent":
      return { action, apply, marketId: marketOf(settings) };
    case "session-authority":
      return {
        action,
        apply,
        authority: publicKeyNamed(
          "AUTHORITY",
          settings.AUTHORITY,
          "the session key",
        ),
      };
    case "wind-down":
      return {
        action,
        apply,
        marketId: marketOf(settings),
        price: aboveZero("PRICE", settings.PRICE, U64_MAX),
      };
  }
}
