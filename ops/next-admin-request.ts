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
  FEE_SEAT,
  GROUP_CAPS,
  GROUP_WAIT,
  HOUSE_FIRST,
  INBOX_CREDIT,
  INBOX_MODE,
  INSURANCE_SEAT,
  ISOLATED_MARGIN,
  LAUNCH_MARKETS,
  MARKET_STATUS,
  MAX_PROFIT_WAIT,
  MAX_DEAD_AFTER,
  MIN_DEAD_AFTER,
  MIN_PROFIT_WAIT,
  NEW_CLAIMS,
  NEW_FUNDING,
  ORACLE_HEALTH,
  PROFIT_WAIT,
  RECORD_STATE,
  SESSION,
  SESSIONS,
  SHARED_BUDGET,
  SIZING,
  VAULT,
  VAULT_MODE,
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
  type RiskRow,
  type Root4,
  type Seat,
  type SizingSettings,
  type VaultLimits,
} from "../sdk/dist/index.js";
import {
  decimalPrice,
  resumeVerdict,
  type DecimalPrice,
} from "../sdk/dist/operator/index.js";
import {
  applyRequested,
  statusRequest,
  type StatusName,
} from "./administering";
import {
  CALENDAR,
  scheduleOf,
  sessionAt,
  shortestFullSession,
  type ScheduleName,
} from "./session-calendar";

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
  "vault-init",
  "vault-mode",
  "vault-bot",
  "vault-allow",
  "vault-limits",
  "vault-bootstrap",
  "inbox-setup",
  "inbox",
  "inbox-mark",
  "inbox-sweep",
  "inbox-sweep-seen",
  "inbox-mode",
  "inbox-refund",
  "claim-book",
  "legacy-claims",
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
/** The program's bounds on a vault's limits (docs/next-layout/04-vault.md, R18). */
const VAULT_CAP_MAX = 1n << 40n;
const VAULT_EPOCH_MIN = 3_600n;
const VAULT_WINDOW_MAX = 604_800n;
const VAULT_MARK_AGE_MAX = 120n;
/** The most a bootstrap moves into the vault, in atoms: its shares are locked for ever (R5). */
const VAULT_BOOT_EQUITY_MAX = 10_000_000n;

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
      /**
       * For `active` alone: the outside price the operator typed in place of
       * the one the resume fetches (`REFERENCE` with `REFERENCE_OVERRIDE=yes`),
       * or null to fetch it.
       */
      referenceOverride?: DecimalPrice | null;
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
  | { action: "vault-init"; limits: VaultLimits }
  /** `mode`: `VAULT_MODE`, the door closed or an allowlist. */
  | { action: "vault-mode"; mode: number }
  /** `key`: the bot key, or null to revoke it. */
  | { action: "vault-bot"; key: string | null }
  | { action: "vault-allow"; owner: string; allowed: boolean }
  | { action: "vault-limits"; limits: VaultLimits }
  /** `funderKeyFile`: the key file of `funder`, which signs beside the admin; null on a dry run. */
  | {
      action: "vault-bootstrap";
      funder: string;
      funderSeat: number;
      bootEquity: bigint;
      bootLocked: bigint;
      funderKeyFile: string | null;
    }
  | { action: "inbox-setup"; sweepTo: string; minDeposit: bigint }
  | { action: "inbox"; open: boolean; minDeposit: bigint }
  /** `toSeq`: the last record marked, or null for the newest. */
  | { action: "inbox-mark"; toSeq: bigint | null }
  | { action: "inbox-sweep" }
  | { action: "inbox-sweep-seen" }
  /** `mode`: `INBOX_MODE`, 1 the rollup reading the inbox or 0 closed. */
  | { action: "inbox-mode"; mode: number }
  /** `to`: the depositor's token account the refund pays, in place of its associated one. */
  | { action: "inbox-refund"; seq: bigint; to: string | null }
  /** `close`: the decommissioning close in place of creating and growing. */
  | { action: "claim-book"; close: boolean }
  | { action: "legacy-claims" }
  | { action: "wind-down"; marketId: number; price: bigint }
);

/** One line on each step for `ACTION=help`: its figures and what it does. */
export const NEXT_ADMIN_HELP: { [K in NextAdminAction]: string } = {
  features:
    "ACTION=features OPEN=<a feature> | CLOSE=<feature,feature>: opens one feature or closes some, by the contract's names (set_features_v4)",
  "update-market":
    "ACTION=update-market MARKET=<id> [OPEN_INTEREST_CAP=<lots>] [POSITION_CAP=<lots>] [MAX_PRICE_AGE=<seconds>] [IM_BPS=<bp>] [MM_BPS=<bp>] [OVERRIDE=yes]: writes a market's limits, a rise of MM_BPS announced by one send and applied by the same line sent again a full day later in which nothing was paused (update_market_v4)",
  "market-status":
    "ACTION=market-status MARKET=<id> STATUS=paused|reduce-only|active [REFERENCE=<USD of one whole base token> REFERENCE_OVERRIDE=yes]: restricts a market, or resumes it once the mark check's checks pass, within 100 bp of the outside price it fetches or, as an override, of REFERENCE (restrict_market_v4, resume_market_v4)",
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
  "vault-init":
    "ACTION=vault-init CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms> FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds> MARK_AGE=<seconds>: creates the vault closed, with the vault gate open (vault_init_v4)",
  "vault-mode":
    "ACTION=vault-mode MODE=closed|allowlist: sets the vault's door (vault_set_mode_v4)",
  "vault-bot":
    "ACTION=vault-bot BOT=<public key>|none: names the one key that may trade the vault seat, or revokes it (vault_set_bot_v4)",
  "vault-allow":
    "ACTION=vault-allow OWNER=<public key> ALLOWED=yes|no: lets a holder request deposits while the door is an allowlist, or takes that away, keeping its shares and claim (vault_allow_v4)",
  "vault-limits":
    "ACTION=vault-limits CAP_TOTAL=<atoms> CAP_HOLDER=<atoms> MIN_DEPOSIT=<atoms> FLOOR=<atoms> EPOCH_SECONDS=<seconds> IMPAIR_GRACE=<seconds> MARK_AGE=<seconds>: writes every limit of the vault, moving no cutoff (vault_set_limits_v4)",
  "vault-bootstrap":
    "ACTION=vault-bootstrap FUNDER=<public key> FUNDER_SEAT=<its seat> BOOT_EQUITY=<atoms> BOOT_LOCKED=<shares> [FUNDER_KEY=<its key file, with APPLY=yes>]: once, moves a token amount from the funder's seat into the vault for shares locked for ever (vault_bootstrap_v4)",
  "inbox-setup":
    "ACTION=inbox-setup SWEEP_TO=<token account> MIN_DEPOSIT=<atoms>: sets up the deposit inbox on Solana, closed (init_inbox)",
  inbox:
    "ACTION=inbox OPEN=yes|no MIN_DEPOSIT=<atoms>: opens or closes the deposit inbox to new deposits (configure_inbox)",
  "inbox-mark":
    "ACTION=inbox-mark [TO_SEQ=<seq>]: marks the pending deposits, 1 for a depositor the rollup shows with a usable view whose credit it would make now, within the custody cap and the seat minimum, and 2 for every other (ack_inbox)",
  "inbox-sweep":
    "ACTION=inbox-sweep: pays the deposits bound for credit, no further than the cursor has decided, to the sweep owner (sweep_inbox)",
  "inbox-sweep-seen":
    "ACTION=inbox-sweep-seen: records in the rollup the sweeps the inbox shows (acknowledge_sweep_v4)",
  "inbox-mode":
    "ACTION=inbox-mode MODE=1|0: opens the deposit route, the rollup reading the inbox, or closes it (set_inbox_mode_v4)",
  "inbox-refund":
    "ACTION=inbox-refund SEQ=<seq> [TO=<token account>]: pays a deposit marked refundable to another token account of the inbox's mint its depositor owns, with no delegate, the admin paying only the fee (refund_deposit); with TO left out, to one the depositor already holds, and it refuses when there is none, so no account is made for a depositor who already has one",
  "claim-book":
    "ACTION=claim-book [CLOSE=yes]: creates the claim book and grows it to its most, one call a transaction, taking up a run stopped half way; with CLOSE=yes closes an empty book once the route and the intake are closed and every deposit is reconciled (add_claim_book_v4, grow_claim_book_v4, close_claim_book_v4)",
  "legacy-claims":
    "ACTION=legacy-claims: prints every deposit claim account left from before the claim book, and sends nothing",
  "wind-down":
    "ACTION=wind-down MARKET=<id> PRICE=<settlement price, in the mark's units>: ends a perp market whose feed has been silent for the dead-feed age (start_wind_down_v4)",
};

/** What `inbox_skip_v4` does, shown before a skip, which is sent only once it is confirmed (docs/next-layout/03-deposits.md, 5.5). */
export const INBOX_SKIP_WARNING = [
  "inbox_skip_v4 runs only with the route closed (ACTION=inbox-mode MODE=0) and moves no token.",
  "With the cursor behind the ring's window, it moves the cursor to the window's start: each record bound for credit the cursor never read ends as custody surplus, credited to no seat, and its depositor loses it, though no key gains it.",
  "Otherwise it moves the cursor's next record, bound for credit and final, that waits on its depositor alone (no usable view, or no seat and less than the seat minimum) to the depositor's claim, booked in the meter, where the depositor credits it to a seat or takes it back, so nothing is forfeit. Anything else is refused (InboxNotStuck).",
];

/**
 * How a depositor's view read in the rollup at finalized commitment: whether a
 * credit can use it, what was found, and the seat index a readable view
 * records, null where the view is sealed from this reader or unusable.
 */
export type ViewRead = { usable: boolean; found: string; seat: number | null };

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
  const unusable = (found: string): ViewRead => ({
    usable: false,
    found,
    seat: null,
  });
  if (account === null) {
    return permitted
      ? {
          usable: true,
          found: "a view sealed from this reader, its permission open",
          seat: null,
        }
      : unusable("no view");
  }
  if (!account.owner.equals(programId)) {
    return unusable("an account the program does not own");
  }
  let view;
  try {
    view = decodeView(account.data);
  } catch {
    return unusable("an account that is not a view");
  }
  if (!view.header.ready) return unusable("a view that is not ready");
  return view.owner.equals(depositor)
    ? { usable: true, found: "a ready view of the depositor", seat: view.seat }
    : unusable("a view of another owner");
}

/** A pending record of the inbox, with how its depositor's view read. */
export type PendingRecord = Pick<
  InboxRecord,
  "seq" | "depositor" | "amount" | "time"
> & { view: ViewRead };

/** The engine's `BALANCE_CAP`, which bounds the meter's `booked` as the custody cap does. */
const BALANCE_CAP = 1n << 62n;

/** The first seat a trader holds: the seats below it are reserved, and a view naming one holds no seat (`is_seated`). */
const FIRST_TRADER_SEAT = INSURANCE_SEAT + 1;

/** A seat's `status` while it is held. */
const SEAT_OPEN = 1;

/**
 * What a credit checks beside the view, as the rollup shows it at finalized
 * commitment (docs/next-layout/03-deposits.md, 5.4 rules 2 and 3).
 */
export type CreditRead = {
  /** The meter's `booked`, with every record bound for credit the cursor has not decided yet. */
  booked: bigint;
  cap: bigint;
  minSeatDeposit: bigint;
  /** The ledger's seats, or null where the ledger is sealed from this reader. */
  seats: Pick<Seat, "owner" | "status">[] | null;
  /** The seats on the free list, or null where the ledger is sealed. */
  free: number | null;
  /** The records that may still be bound for credit, one slot of the claim book each (`claimSlots`); no limit where it is left out. */
  claimSlots?: number;
};

/** The meter's `booked` with the amounts of the records bound for credit from the cursor's next record on, which a credit books before any record marked now. */
export const bookedAhead = (
  booked: bigint,
  records: Pick<InboxRecord, "seq" | "state" | "amount">[],
  cursorNextSeq: bigint,
): bigint =>
  records
    .filter(
      ({ seq, state }) =>
        seq >= cursorNextSeq && state === RECORD_STATE.credited,
    )
    .reduce((sum, { amount }) => sum + amount, booked);

type Mark = { mark: number; waitsOn: string | null };

/** Whether the view names an open seat of the depositor's (`is_seated`); null where the view or the ledger is sealed. */
function seatHeld(record: PendingRecord, seats: CreditRead["seats"]) {
  const { seat } = record.view;
  if (seat === null || seats === null) return null;
  const held = seat >= FIRST_TRADER_SEAT ? seats[seat] : undefined;
  return (
    held !== undefined &&
    held.status === SEAT_OPEN &&
    held.owner.equals(record.depositor)
  );
}

/**
 * The mark `ack_inbox` gives each record, in order, and for a refundable one
 * with a usable view, what its credit would wait on: bound for credit only for
 * a depositor found with a usable view whose credit 5.4 would make now, after
 * the records before it in the same mark, and refundable for every other
 * (docs/next-layout/03-deposits.md, 4.4).
 */
function marked(records: PendingRecord[], credit: CreditRead): Mark[] {
  let booked = credit.booked;
  let taken = 0;
  let slotted = 0;
  const credited = new Set<string>();
  const refundable = (waitsOn: string | null): Mark => ({
    mark: RECORD_STATE.refundable,
    waitsOn,
  });
  return records.map((record) => {
    if (!record.view.usable) return refundable(null);
    const capped = credit.cap < BALANCE_CAP ? credit.cap : BALANCE_CAP;
    if (booked + record.amount > capped) {
      return refundable(
        `the custody cap: ${booked} atoms booked or bound for credit before it and ${record.amount} more pass the cap of ${credit.cap}`,
      );
    }
    const key = record.depositor.toBase58();
    const held = credited.has(key) || seatHeld(record, credit.seats);
    if (held !== true && record.amount < credit.minSeatDeposit) {
      return refundable(
        `the seat minimum: ${held === null ? "the depositor's seat is sealed from this reader" : "the depositor holds no seat"}, and ${record.amount} atoms is below the ${credit.minSeatDeposit} that takes one`,
      );
    }
    if (held === false && credit.free !== null && credit.free <= taken) {
      return refundable(
        "a free seat: the depositor holds no seat, and the seat table has none left for it",
      );
    }
    if (credit.claimSlots !== undefined && slotted >= credit.claimSlots) {
      return refundable(
        "a slot in the claim book: the claim book has none for it",
      );
    }
    slotted += 1;
    booked += record.amount;
    if (held === false) taken += 1;
    credited.add(key);
    return { mark: RECORD_STATE.credited, waitsOn: null };
  });
}

/** The mark `ack_inbox` gives each record, in order (`marked`). */
export const marksOf = (
  records: PendingRecord[],
  credit: CreditRead,
): number[] => marked(records, credit).map(({ mark }) => mark);

/** The table the inbox admin checks before signing: one line a record, with its mark and why. */
export function markLines(
  records: PendingRecord[],
  credit: CreditRead,
): [string, string][] {
  const marks = marked(records, credit);
  return records.map((record, at) => {
    const { mark, waitsOn } = marks[at];
    return [
      `record ${record.seq}`,
      `${record.depositor.toBase58()}, ${record.amount} atoms, deposited ${new Date(Number(record.time) * 1_000).toISOString()}: ${mark === RECORD_STATE.credited ? "1, bound for credit" : "2, refundable"}: at finalized commitment the rollup shows ${record.view.found}${waitsOn ? `, but a credit would wait on ${waitsOn}` : ""}`,
    ];
  });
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

/**
 * Why the route (`mode` 1) or the intake is not opened for want of a claim book,
 * or null: a record bound for credit that cannot be credited leaves the queue
 * only for the book. Closing needs none.
 */
export function claimBookRefusal(
  mode: number,
  book: object | null,
): string | null {
  return mode === INBOX_MODE.closed || book !== null
    ? null
    : "There is no claim book here, and a record no credit can pass would hold the queue: ACTION=claim-book APPLY=yes first.";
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

/** What a refund's token account reads on Solana; null where no token account is. */
export type RefundAccount = {
  mint: PublicKey;
  owner: PublicKey;
  delegate: PublicKey | null;
  isInitialized: boolean;
  isFrozen: boolean;
} | null;

/**
 * Why `refund_deposit` of record `seq` to the token account `to` is not sent,
 * or null: the ring does not hold the record, it is not marked refundable, or
 * the account is not an initialised, unfrozen token account of the inbox's
 * `mint` owned by the record's depositor with no delegate, as the program
 * requires (docs/next-layout/03-deposits.md, 4.6).
 */
export function refundToRefusal(
  seq: bigint,
  record: Pick<InboxRecord, "seq" | "depositor" | "state"> | undefined,
  mint: PublicKey,
  to: string,
  account: RefundAccount,
): string | null {
  if (record === undefined || record.seq !== seq) {
    return `The inbox ring does not hold record ${seq}.`;
  }
  if (record.state === RECORD_STATE.refunded) {
    return `Record ${seq} is refunded already.`;
  }
  if (record.state !== RECORD_STATE.refundable) {
    return `Record ${seq} is not marked refundable (its state is ${record.state}): only a record marked 2 is refunded.`;
  }
  if (account === null) return `${to} is not a token account on Solana.`;
  if (!account.mint.equals(mint)) {
    return `${to} holds another mint than the inbox's ${mint.toBase58()}.`;
  }
  if (!account.owner.equals(record.depositor)) {
    return `${to} is owned by ${account.owner.toBase58()}, not the record's depositor ${record.depositor.toBase58()}: a refund pays the depositor alone.`;
  }
  if (!account.isInitialized) return `${to} is not initialised.`;
  if (account.isFrozen) return `${to} is frozen, so no transfer reaches it.`;
  if (account.delegate !== null) {
    return `${to} has a delegate, ${account.delegate.toBase58()}, who could move the refund: name an account without one.`;
  }
  return null;
}

/**
 * The address, as text, of the first of `held` that can take the refund of
 * record `seq`, or null when none can: a token account its depositor already
 * holds is used again, so the admin pays the rent of a new one only when there
 * is nothing to use.
 */
export function reusableRefundAccount(
  seq: bigint,
  record: Pick<InboxRecord, "seq" | "depositor" | "state"> | undefined,
  mint: PublicKey,
  held: { address: PublicKey; account: NonNullable<RefundAccount> }[],
): string | null {
  const usable = held.find(
    ({ address, account }) =>
      refundToRefusal(seq, record, mint, address.toBase58(), account) === null,
  );
  return usable ? usable.address.toBase58() : null;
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

/** The vault limits the settings ask for, every one given, refused unless within the program's bounds. */
function vaultLimitsOf(settings: Settings): VaultLimits {
  const given = (name: string, most = U64_MAX) =>
    wholeNumber(name, settings[name], most);
  const limits: VaultLimits = {
    capTotal: given("CAP_TOTAL"),
    capHolder: given("CAP_HOLDER"),
    minDeposit: given("MIN_DEPOSIT"),
    floor: given("FLOOR"),
    epochSeconds: given("EPOCH_SECONDS", I64_MAX),
    impairGrace: given("IMPAIR_GRACE", I64_MAX),
    markAge: given("MARK_AGE", I64_MAX),
  };
  const within =
    limits.minDeposit >= 1n &&
    limits.floor >= 1n &&
    limits.capTotal <= VAULT_CAP_MAX &&
    limits.capHolder <= VAULT_CAP_MAX &&
    limits.epochSeconds >= VAULT_EPOCH_MIN &&
    limits.epochSeconds <= VAULT_WINDOW_MAX &&
    limits.markAge >= 1n &&
    limits.markAge <= VAULT_MARK_AGE_MAX &&
    limits.impairGrace >= 2n * limits.markAge &&
    limits.impairGrace <= VAULT_WINDOW_MAX;
  if (!within) {
    throw new Error(
      `The vault limits are outside the program's bounds: MIN_DEPOSIT and FLOOR at least 1, CAP_TOTAL and CAP_HOLDER at most ${VAULT_CAP_MAX}, EPOCH_SECONDS ${VAULT_EPOCH_MIN} to ${VAULT_WINDOW_MAX}, MARK_AGE 1 to ${VAULT_MARK_AGE_MAX}, IMPAIR_GRACE twice MARK_AGE to ${VAULT_WINDOW_MAX}. Nothing was sent.`,
    );
  }
  return limits;
}

/** The holder `OWNER` names, refused when all zero, which names no key. */
function vaultHolderOf(settings: Settings): string {
  const owner = publicKeyNamed("OWNER", settings.OWNER, "the holder");
  if (/^1{32}$/.test(owner)) {
    throw new Error("OWNER is all zero, which names no key. Nothing was sent.");
  }
  return owner;
}

/** The bootstrap the settings ask for, its figures refused unless the program would take them. */
function vaultBootstrapOf(settings: Settings, apply: boolean) {
  const funder = publicKeyNamed(
    "FUNDER",
    settings.FUNDER,
    "the owner of the seat that pays",
  );
  const funderSeat = Number(
    wholeNumber("FUNDER_SEAT", settings.FUNDER_SEAT, U32_MAX),
  );
  if (funderSeat === FEE_SEAT || funderSeat === INSURANCE_SEAT) {
    throw new Error(
      `FUNDER_SEAT is ${funderSeat}: the fee seat and the insurance seat pay for no bootstrap. Nothing was sent.`,
    );
  }
  const bootEquity = aboveZero("BOOT_EQUITY", settings.BOOT_EQUITY, U64_MAX);
  const bootLocked = aboveZero("BOOT_LOCKED", settings.BOOT_LOCKED, U64_MAX);
  if (bootEquity > VAULT_BOOT_EQUITY_MAX) {
    throw new Error(
      `BOOT_EQUITY is ${bootEquity}: a bootstrap moves at most ${VAULT_BOOT_EQUITY_MAX} atoms, and its shares are locked for ever. Nothing was sent.`,
    );
  }
  if (bootLocked < bootEquity) {
    throw new Error(
      `BOOT_LOCKED is ${bootLocked}, below BOOT_EQUITY ${bootEquity}: a share is never priced above an atom. Nothing was sent.`,
    );
  }
  const funderKeyFile = settings.FUNDER_KEY || null;
  if (apply && funderKeyFile === null) {
    throw new Error(
      "Set FUNDER_KEY to the key file of FUNDER, which signs beside the admin. Nothing was sent.",
    );
  }
  return { funder, funderSeat, bootEquity, bootLocked, funderKeyFile };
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
 * Why `update-market` would not send `next` over `kept` to a market of `status`, or
 * null: a figure that makes no sense, a margin change the program refuses (any on an
 * active market, and a rise of maintenance past 100 bp, while the exchange or the market
 * is paused, when no seat can add margin or reduce, or on a market with no extension,
 * where the program records the rise it announces), and a cap more than doubled unless
 * `override`, since the cap is sized from insurance and a slip of a digit is likelier
 * than a doubling.
 */
export function limitsRefusal(
  kept: CheckedLimits,
  next: CheckedLimits,
  {
    status,
    exchangePaused,
    withExt,
  }: { status: number; exchangePaused: boolean; withExt: boolean },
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
  if (marginsChange && status === MARKET_STATUS.active) {
    return "The program changes a market's margins only while it is restricted: first ACTION=market-status MARKET=<id> STATUS=reduce-only.";
  }
  if (next.mmBps > kept.mmBps + MAX_MM_RISE_BPS) {
    return `Maintenance rises by ${MAX_MM_RISE_BPS} bp a restriction at most, not ${next.mmBps - kept.mmBps} bp.`;
  }
  const rises = next.mmBps > kept.mmBps;
  if (rises && exchangePaused) {
    return "Maintenance does not rise while the exchange is paused: no seat can add margin or reduce then. Unpause first.";
  }
  if (rises && status === MARKET_STATUS.paused) {
    return "Maintenance does not rise while the market is paused: no seat can add margin or reduce on it then. First ACTION=market-status MARKET=<id> STATUS=reduce-only.";
  }
  if (rises && !withExt) {
    return "Maintenance does not rise on a market with no extension: the program records the rise it announces there. First ACTION=market-ext MARKET=<id>.";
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

/** The program's `MARGIN_RISE_NOTICE`: a rise of maintenance lands a day after its announcement at the earliest, in seconds. */
const MARGIN_RISE_NOTICE = 86_400n;

/** The rise of maintenance a market's extension records: the figure announced, 0 for none, and the rollup time of the announcement. */
export type AnnouncedRise = { bps: number; at: bigint };

/** A rollup time in seconds, as an ISO date. */
export const rollupTime = (at: bigint) =>
  new Date(Number(at) * 1_000).toISOString();

/**
 * What an `update-market` send naming maintenance `mmBps` does with a rise
 * over `keptMmBps`, with `announced` in the market's extension: a send that
 * raises nothing lands at once and takes back a standing announcement, or
 * null when none stands; a figure not announced is announced and nothing else
 * of the call lands; the figure announced is applied with the whole call, once a full day in which neither the exchange nor the market was
 * paused has passed since the announcement
 * (docs/next-layout/05-markets-risk-funding-and-sessions.md, 5.3).
 */
export function riseLine(
  keptMmBps: number,
  mmBps: number,
  announced: AnnouncedRise,
): string | null {
  if (mmBps <= keptMmBps) {
    return announced.bps
      ? `takes back the ${announced.bps} bp announced at ${rollupTime(announced.at)}: this send raises no maintenance, so a later send of ${announced.bps} bp announces it again, with a new day`
      : null;
  }
  if (announced.bps === mmBps) {
    return `applies maintenance ${mmBps} bp, announced at ${rollupTime(announced.at)}, with every other limit of this call; the program refuses it (MarginRiseNotDue) until a full day has passed since the announcement and since the last pause change of the exchange and of the market`;
  }
  const replaced = announced.bps
    ? ` in place of the ${announced.bps} bp announced at ${rollupTime(announced.at)}`
    : "";
  return `announces maintenance ${mmBps} bp${replaced}: nothing else of this call lands now. Send the same line again a full day later, a day in which neither the exchange nor the market is paused, and it applies the whole call; before then the program refuses it (MarginRiseNotDue)`;
}

/**
 * How an `update-market` send of `sent` reads back on a market that now holds
 * `read`, with `announced` in its extension, at rollup time `now`: "written"
 * once the market holds every limit sent and both announcement fields are zero,
 * as such a send leaves them, "announced" once maintenance is below the figure sent and that
 * figure stands announced within the last day, as this send announced it, or
 * null. An application finds its own figure announced a day ago or more, so
 * it never reads back as an announcement before it lands.
 */
export function updateReadsBack(
  sent: CheckedLimits,
  read: CheckedLimits,
  announced: AnnouncedRise,
  now: bigint,
): "written" | "announced" | null {
  const written = (Object.keys(sent) as (keyof CheckedLimits)[]).every(
    (limit) => read[limit] === sent[limit],
  );
  if (written) {
    return announced.bps === 0 && announced.at === 0n ? "written" : null;
  }
  const announcedNow =
    read.mmBps < sent.mmBps &&
    announced.bps === sent.mmBps &&
    now - announced.at < MARGIN_RISE_NOTICE;
  return announcedNow ? "announced" : null;
}

/**
 * What a resume is checked on, as the mark check reads it on the current
 * layout: the market's mark, its age and max age in seconds, its price health,
 * the USDC guard, the greatest shortfall any perp market records, the lots
 * insurance covers at this mark against the open interest cap, whether the
 * admin holds the upgrade authority on mainnet, and why the keeper cannot be
 * relied on (null when it is funded and seen running).
 */
export type ResumeFacts = {
  mark: bigint;
  ageSeconds: bigint;
  maxPriceAge: bigint;
  oracleHealth: number;
  guardPasses: boolean;
  shortfall: bigint;
  covered: bigint;
  openInterestCap: bigint;
  adminUpgrades: boolean;
  keeperWhy: string | null;
};

/**
 * Why a market should not be resumed at its mark, or null: the mark check's
 * verdict (`resumeVerdict`) on `facts` against `reference`, the outside price
 * in the market's quote atoms per lot.
 */
export function resumeCheckRefusal(
  facts: ResumeFacts,
  reference: bigint,
): string | null {
  const verdict = resumeVerdict({
    mark: facts.mark,
    reference,
    confirmed: true,
    covered: facts.covered,
    openInterestCap: facts.openInterestCap,
    markAge: facts.ageSeconds,
    maxPriceAge: facts.maxPriceAge,
    guardPasses: facts.guardPasses,
    marketHealthy: facts.oracleHealth === ORACLE_HEALTH.healthy,
    shortfall: facts.shortfall,
    adminUpgrades: facts.adminUpgrades,
    keeperWhy: facts.keeperWhy,
  });
  return verdict.resume ? null : verdict.why;
}

/** Where a resume's outside price comes from: the market's public sources, or the operator's override. */
export type ResumeReference =
  { from: "sources" } | { from: "override"; price: DecimalPrice };

/**
 * Where a resume takes its outside price: the operator's override when one is
 * given, else the market's public sources, fetched at the resume.
 */
export function resumeReference(
  override: DecimalPrice | null,
): ResumeReference {
  return override === null
    ? { from: "sources" }
    : { from: "override", price: override };
}

/**
 * Why the operator's typed outside price is not taken for market `marketId`
 * (`symbol`), or null: it is taken only where the market's public sources
 * cannot give one. `answered` is what the sources gave, a reference in quote
 * atoms a lot or the reason none stands.
 */
export function overrideRefusal(
  marketId: number,
  symbol: string,
  answered: { atoms: bigint } | { why: string },
): string | null {
  if (!("atoms" in answered)) return null;
  return `Market ${marketId} (${symbol}): its public sources give an outside price, ${answered.atoms} quote atoms a lot, so a typed REFERENCE with REFERENCE_OVERRIDE=yes is not taken: leave both out. Nothing was sent.`;
}

/** `REFERENCE`, taken only with `REFERENCE_OVERRIDE=yes`: the outside price typed in place of the one the resume fetches, or null. */
function referenceOverrideOf(settings: Settings): DecimalPrice | null {
  const typed = settings.REFERENCE ?? "";
  const overriding = settings.REFERENCE_OVERRIDE === "yes";
  if (typed === "" && !overriding) return null;
  if (typed === "") {
    throw new Error(
      "REFERENCE_OVERRIDE=yes needs REFERENCE=<the price in USD of one whole base token, from a public exchange, now>. Nothing was sent.",
    );
  }
  if (!overriding) {
    throw new Error(
      `REFERENCE=${typed} overrides the outside price the resume fetches from the market's public sources: give it only with REFERENCE_OVERRIDE=yes, when fewer than two of them answer with a fresh price. Nothing was sent.`,
    );
  }
  try {
    return decimalPrice(typed);
  } catch {
    throw new Error(
      `REFERENCE is ${typed}: give a decimal price in USD, such as 180.25. Nothing was sent.`,
    );
  }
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
  assetClass: number;
  /** The wall clock the trading calendar is read at, in milliseconds. */
  nowMs: number;
};

/**
 * Why market `marketId` is not wound down at `price`, or null: it must be a
 * perp market with an extension, not wound down already, inside its hours by
 * the trading calendar, with a mark, and `price` within the market's own move
 * band of that mark, as the program checks it. The program alone checks that
 * the feed has been silent long enough, and it has no calendar.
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
  const schedule = scheduleOf(found.assetClass);
  if (
    schedule !== null &&
    sessionAt(CALENDAR[schedule], found.nowMs) !== "open"
  ) {
    return `Market ${marketId} is outside its hours by its calendar: a feed is silent outside its hours by nature, so this proves no dead feed.`;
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
      `The loss settings are outside the program's bounds: PROFIT_WAIT 0 to ${MAX_PROFIT_WAIT} seconds, DEAD_AFTER ${MIN_DEAD_AFTER} to ${MAX_DEAD_AFTER} seconds. Nothing was sent.`,
    );
  }
  return loss;
}

/** How long before a session's end a dead feed found at its open may still be wound down. */
const WIND_DOWN_LEAD = 3_600;

/**
 * Why `deadAfter` is too long for markets on `schedules`, or null: every close
 * is recorded and a closed session is never silent, so a dead feed on such a
 * market is wound down only inside one session, `deadAfter` after its open.
 */
export function deadAfterRefusal(
  deadAfter: number,
  schedules: ScheduleName[],
): string | null {
  const sessions = schedules.map((schedule) => ({
    schedule,
    session: shortestFullSession(CALENDAR[schedule]),
  }));
  const [shortest] = sessions.sort((a, b) => a.session - b.session);
  if (!shortest || deadAfter <= shortest.session - WIND_DOWN_LEAD) return null;
  const { schedule, session } = shortest;
  return `DEAD_AFTER ${deadAfter} s is above ${session - WIND_DOWN_LEAD} s: a closed session is never silent and every close is recorded, so a dead feed on a ${schedule} market can be wound down only between DEAD_AFTER after an open and the close, and a full session is ${session} s, with an hour left to act. Nothing was sent.`;
}

/**
 * Why the features `change` cannot be sent while the stored dead-feed age is
 * `deadAfter`, or null: the program does not open the wind-down before an age
 * is stored.
 */
export function windDownOpenRefusal(
  change: { open: number; close: number },
  deadAfter: number,
): string | null {
  if ((change.open & WIND_DOWN) === 0 || deadAfter >= MIN_DEAD_AFTER) {
    return null;
  }
  return `The stored dead-feed age is ${deadAfter} seconds, so the program would refuse to open wind_down (LossSettingsInvalid): first store one of ${MIN_DEAD_AFTER} to ${MAX_DEAD_AFTER} seconds with ACTION=loss-settings. Nothing was sent.`;
}

/** The gates the group wait needs open before it, by their names. */
const UNDER_GROUP_WAIT = {
  sizing: SIZING,
  group_caps: GROUP_CAPS,
  profit_wait: PROFIT_WAIT,
};

/** Whether the row's mark may act at `now`, as the program's `may_act` reads it. */
function mayAct(row: RiskRow, now: bigint): boolean {
  const age = now - row.publishTime;
  return (
    row.session !== SESSION.closed &&
    row.status !== MARKET_STATUS.paused &&
    row.oracleHealth === ORACLE_HEALTH.healthy &&
    row.woundDown === 0 &&
    row.mark > 0n &&
    age >= 0n &&
    age <= BigInt(row.maxPriceAge)
  );
}

/** Whether profit waits across the exchange because of this market at `now`, a `wait` after it settled included. */
function holdsProfit(row: RiskRow, wait: number, now: bigint): boolean {
  return (
    row.incidentOpen !== 0 ||
    row.uncoveredShortfall !== 0n ||
    row.debtWaits !== 0 ||
    (row.owing !== 0 && !mayAct(row, now)) ||
    now < row.settledAt + BigInt(Math.max(wait, MIN_PROFIT_WAIT))
  );
}

const GROUP_WAIT_OPEN = Object.values(UNDER_GROUP_WAIT).reduce(
  (bits, bit) => bits | bit,
  GROUP_WAIT,
);

/**
 * Whether the features `change` to `gates` opens the group wait: its bit and every gate
 * under it set where they were not all set before.
 */
export function opensGroupWait(
  change: { open: number; close: number },
  gates: number,
): boolean {
  const open = (word: number) => (word & GROUP_WAIT_OPEN) === GROUP_WAIT_OPEN;
  return !open(gates) && open(gatesAfter(gates, change));
}

/**
 * Why the features `change` cannot open the group wait, or null: its bit is set only over
 * the profit wait and the gates under that, and the program refuses
 * (`GroupWaitUnsettled`) a change that opens it while profit waits across the exchange,
 * since no page was stamped while it was closed. `markets` are the perp markets' risk
 * rows, read now.
 */
export function groupWaitOpenRefusal(
  change: { open: number; close: number },
  gates: number,
  markets: { marketId: number; row: RiskRow }[],
  profitWait: number,
  now: bigint,
): string | null {
  const closed = Object.entries(UNDER_GROUP_WAIT)
    .filter(([, bit]) => (gates & bit) === 0)
    .map(([name]) => name);
  if ((change.open & GROUP_WAIT) !== 0 && closed.length > 0) {
    return `group_wait opens over ${Object.keys(UNDER_GROUP_WAIT).join(", ")}: open ${closed.join(", ")} first, one a run. Nothing was sent.`;
  }
  if (!opensGroupWait(change, gates)) return null;
  const holding = markets
    .filter(({ row }) => holdsProfit(row, profitWait, now))
    .map(({ marketId }) => `market ${marketId}`);
  if (holding.length === 0) return null;
  return `Profit waits across the exchange for ${holding.join(", ")}, so the program would refuse to open group_wait (GroupWaitUnsettled): an incident, a recorded loss or the profit wait after one is still running. Send it again once it has passed. Nothing was sent.`;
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
  group_wait: GROUP_WAIT,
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
      return { ...request, referenceOverride: referenceOverrideOf(settings) };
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
    case "vault-init":
      return { action, apply, limits: vaultLimitsOf(settings) };
    case "vault-mode":
      return {
        action,
        apply,
        mode: eitherOf("MODE", settings.MODE, "closed", "allowlist")
          ? VAULT_MODE.closed
          : VAULT_MODE.allowlist,
      };
    case "vault-bot":
      return {
        action,
        apply,
        key:
          settings.BOT === "none"
            ? null
            : publicKeyNamed("BOT", settings.BOT, "the bot, or none"),
      };
    case "vault-allow":
      return {
        action,
        apply,
        owner: vaultHolderOf(settings),
        allowed: eitherOf("ALLOWED", settings.ALLOWED, "yes", "no"),
      };
    case "vault-limits":
      return { action, apply, limits: vaultLimitsOf(settings) };
    case "vault-bootstrap":
      return { action, apply, ...vaultBootstrapOf(settings, apply) };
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
    case "inbox-refund":
      return {
        action,
        apply,
        seq: aboveZero("SEQ", settings.SEQ, U64_MAX),
        to:
          settings.TO === undefined
            ? null
            : publicKeyNamed(
                "TO",
                settings.TO,
                "a token account of the depositor's",
              ),
      };
    case "claim-book":
      return {
        action,
        apply,
        close: eitherOf("CLOSE", settings.CLOSE ?? "no", "yes", "no"),
      };
    case "legacy-claims":
      return { action, apply };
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
