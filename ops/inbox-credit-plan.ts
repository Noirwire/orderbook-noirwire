/**
 * What the deposit inbox's crediting bot decides, apart from the network so it
 * can be checked without one (docs/next-layout/03-deposits.md, 5.2, 5.8, 5.9
 * and 12.4). A round reads the inbox as the rollup reads it, the cursor, the
 * custody meter and the rollup clock, and sends at most one call to move the
 * queue on: `inbox_credit_v4` over the next final records the base chain has
 * marked, in cursor order, up to `MAX_CREDITS_PER_CALL`; or, when the last
 * credit stopped at a record bound for credit that still heads the queue a
 * round later, `inbox_claim_v4`, which moves that record to its depositor's
 * claim so nobody waits behind it. It names no record below the cursor, so it
 * never asks for a record to be decided twice. Then it pays at most one refund
 * on Solana, `refund_deposit`, for a record the inbox admin marked
 * refundable. It never marks, sweeps or skips: those are the inbox admin's and
 * the exchange admin's. A claim it sends is only a probe: the program decides
 * again whether the record is stuck and refuses one that is not.
 */
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  CLAIM_BOOK_ERROR,
  FINAL_SECONDS,
  INBOX_MODE,
  MAX_CREDITS_PER_CALL,
  RECORD_STATE,
  type CursorState,
  type InboxInstructionsV4,
  type InboxRecord,
  type InboxState,
} from "../sdk/dist/index.js";
import type { Health, HealthReport } from "./bot-health";
import { claimSlots, type ClaimBookRoom } from "./claim-book";
import { errorLine } from "./deployment";
import { errorCode, standing, type Standing } from "./upkeep";

/** `InboxNotStuck`: the record a claim named can be credited, or waits on something no claim passes. */
const INBOX_NOT_STUCK = 6303;

/** How full the claim book is, in percent, when the bot alerts, so it is grown or emptied before it is full. */
export const CLAIM_BOOK_ALERT_PERCENT = 75;

/** Seconds a record the bot has read marked may wait to be decided, and a refund may keep failing, before an alert: finality's 60 s, the rollup's read of Solana and a few rounds. */
export const WAIT_ALERT_SECONDS = 300;

/** Seconds the oldest record may wait for its mark before an alert: the mark is the multisig's, whose signers may take hours to gather. */
export const MARK_ALERT_SECONDS = 21_600;

/** The ring's occupancy at which the sweep policy sweeps, and the bot alerts (docs/next-layout/03-deposits.md, 12.4). */
export const SWEEP_AT_OCCUPANCY = 64;

/** How long a refund that failed waits before it is tried again, so one that keeps failing holds up no other. */
export const REFUND_RETRY_MS = 60_000;

/** What the oldest record the cursor has not decided waits on. */
export type WaitOn =
  | "mark"
  | "final"
  | "credit"
  | "depositor"
  | "cap"
  | "book"
  | "failing"
  | "closed"
  | "paused"
  | "gap"
  | "stale";

/** What one round reads in the rollup. */
export type InboxRead = {
  /** The rollup clock, in Unix seconds. */
  now: bigint;
  /** The inbox as the rollup reads it; null before it is set up. */
  inbox: InboxState | null;
  cursor: CursorState;
  /** Gate bit 8, `inbox_credit`, is open. */
  creditOpen: boolean;
  paused: boolean;
  /** The pool is on: a credit names the sidecar and raises each credited seat's principal. */
  poolOn: boolean;
  booked: bigint;
  cap: bigint;
  /** The claim book's count and capacity; null before it is created. */
  claimBook: ClaimBookRoom | null;
};

/** The one call a round sends in the rollup. */
export type InboxSend =
  | { kind: "credit"; records: InboxRecord[]; principal: boolean }
  | { kind: "claim"; record: InboxRecord };

/** What the bot keeps of the queue between rounds. */
export type QueueMemory = {
  /** The records the last round's credit named, which the program had to decide. */
  tried: { first: bigint; last: bigint } | null;
  /** The most records the next credit names: halved after one that failed, the most again after one that landed. */
  size: number;
  /** The highest cursor read so far: a read below it is older and sends nothing. */
  cursorSeen: bigint;
};

/** The oldest record the cursor has not decided, its age on the rollup clock and what it waits on. */
export type Waiting = { seq: bigint; ageSeconds: number; on: WaitOn };

export type InboxPlan = {
  send: InboxSend | null;
  /** Records the cursor has not decided: deposits in no seat and no claim yet. */
  waiting: number;
  /** The oldest of them the ring still holds; null when none waits. */
  oldest: Waiting | null;
};

const marked = (inbox: InboxState, record: InboxRecord) =>
  record.seq <= inbox.creditAck && record.state !== RECORD_STATE.pending;

const final = (record: InboxRecord, now: bigint) =>
  now >= record.time + BigInt(FINAL_SECONDS);

/** The records from `from` on that a credit may name: marked and final, in order, at most `size`. */
function creditable(
  inbox: InboxState,
  from: bigint,
  now: bigint,
  size: number,
): InboxRecord[] {
  const batch: InboxRecord[] = [];
  for (const record of inbox.records) {
    if (record.seq < from) continue;
    if (batch.length === size || !marked(inbox, record)) break;
    if (!final(record, now)) break;
    batch.push(record);
  }
  return batch;
}

/** What a round sends, from what it read and what it kept. */
export function inboxPlan(read: InboxRead, queue: QueueMemory): InboxPlan {
  const { inbox, cursor, now } = read;
  if (inbox === null) return { send: null, waiting: 0, oldest: null };
  const at = cursor.nextSeq;
  const waiting = inbox.nextSeq > at ? Number(inbox.nextSeq - at) : 0;
  const head = inbox.records.find((record) => record.seq >= at);
  if (head === undefined) return { send: null, waiting, oldest: null };
  const waits = (on: WaitOn, send: InboxSend | null = null): InboxPlan => ({
    send,
    waiting,
    oldest: { seq: head.seq, ageSeconds: Number(now - head.time), on },
  });
  if (at < queue.cursorSeen) return waits("stale");
  if (head.seq !== at) return waits("gap");
  if (!marked(inbox, head)) return waits("mark");
  if (cursor.mode !== INBOX_MODE.readsInbox || !read.creditOpen) {
    return waits("closed");
  }
  if (read.paused) return waits("paused");
  if (!final(head, now)) return waits("final");
  if (head.state === RECORD_STATE.credited) {
    if (read.booked + head.amount > read.cap) return waits("cap");
    const { tried } = queue;
    if (tried !== null && tried.first <= at && at <= tried.last) {
      return waits("depositor", { kind: "claim", record: head });
    }
  }
  return waits("credit", {
    kind: "credit",
    records: creditable(inbox, at, now, queue.size),
    principal: read.poolOn,
  });
}

/** What the bot watches of the ring beside the queue: the oldest record with no mark, and the records not yet released. */
export type RingWatch = {
  /** The oldest record the inbox admin has not marked, its age on the rollup clock; null when every record is marked. */
  markWait: Waiting | null;
  /** `next_seq - 1 - released`: the records whose slots the ring may not reuse yet. */
  occupancy: number;
  capacity: number;
};

export function ringWatch(read: Pick<InboxRead, "inbox" | "now">): RingWatch {
  const { inbox, now } = read;
  if (inbox === null) return { markWait: null, occupancy: 0, capacity: 0 };
  const pending = inbox.records.find((record) => !marked(inbox, record));
  return {
    markWait:
      pending === undefined
        ? null
        : {
            seq: pending.seq,
            ageSeconds: Number(now - pending.time),
            on: "mark",
          },
    occupancy: Number(inbox.nextSeq - 1n - inbox.released),
    capacity: inbox.capacity,
  };
}

/** What the bot watches of the claim book. */
export type ClaimWatch = {
  claimBook: (ClaimBookRoom & { slots: number }) | null;
  /** There is no book while the intake or the route is open. */
  claimBookMissing: boolean;
};

export function claimWatch(
  read: Pick<InboxRead, "claimBook" | "inbox" | "cursor">,
): ClaimWatch {
  const { claimBook, inbox, cursor } = read;
  if (claimBook === null) {
    return {
      claimBook: null,
      claimBookMissing:
        inbox?.open === true || cursor.mode !== INBOX_MODE.closed,
    };
  }
  return {
    claimBook: {
      ...claimBook,
      slots: claimSlots(claimBook, inbox?.records ?? [], cursor.nextSeq),
    },
    claimBookMissing: false,
  };
}

export const freshQueue = (): QueueMemory => ({
  tried: null,
  size: MAX_CREDITS_PER_CALL,
  cursorSeen: 0n,
});

/**
 * The queue memory after a round that read the cursor at `cursorSeq` and sent
 * what `plan` says, which `landed` or not. A record a credit named and that
 * still heads the queue next round waited one round, so it is claimed then;
 * one credit alone that failed counts as named too, so a record whose call
 * cannot go through is claimed rather than holding up the rest. Every other
 * round forgets what was named.
 */
export function queueAfter(
  queue: QueueMemory,
  plan: InboxPlan,
  cursorSeq: bigint,
  landed: boolean,
): QueueMemory {
  const cursorSeen =
    cursorSeq > queue.cursorSeen ? cursorSeq : queue.cursorSeen;
  const { send } = plan;
  if (send === null) return { ...queue, cursorSeen, tried: null };
  if (send.kind === "claim") {
    const size = landed ? MAX_CREDITS_PER_CALL : queue.size;
    return { cursorSeen, tried: null, size };
  }
  const first = send.records[0].seq;
  const last = send.records[send.records.length - 1].seq;
  if (landed) {
    return { cursorSeen, tried: { first, last }, size: MAX_CREDITS_PER_CALL };
  }
  if (send.records.length > 1) {
    return {
      cursorSeen,
      tried: null,
      size: Math.floor(send.records.length / 2),
    };
  }
  return { cursorSeen, tried: { first, last: first }, size: 1 };
}

/** The instruction for `send`. A refundable or refunded record's view is named read-only: the program does not read it. */
export function instructionFor(
  inboxes: InboxInstructionsV4,
  send: InboxSend,
): TransactionInstruction {
  if (send.kind === "claim") return inboxes.inboxClaim(send.record.depositor);
  return inboxes.inboxCredit(
    send.records.map((record) => record.depositor),
    send.records.map((record) => record.state !== RECORD_STATE.credited),
    send.principal,
  );
}

const refundableSeqs = (inbox: InboxState) =>
  inbox.records
    .filter((record) => record.state === RECORD_STATE.refundable)
    .map((record) => record.seq);

/** The oldest record of `inbox` marked refundable whose refund is due: never tried, or last failed `REFUND_RETRY_MS` ago or more. */
export function refundDue(
  inbox: InboxState,
  failedAt: ReadonlyMap<bigint, number>,
  nowMs: number,
): InboxRecord | null {
  return (
    inbox.records.find(
      (record) =>
        record.state === RECORD_STATE.refundable &&
        nowMs - (failedAt.get(record.seq) ?? -Infinity) >= REFUND_RETRY_MS,
    ) ?? null
  );
}

/** What the bot needs from the networks: the reads, and the sends, each of which throws when it does not land. */
export type InboxIo = {
  /** The round's reads in the rollup; null when the exchange is not on the next layout. */
  read(): Promise<InboxRead | null>;
  /** The inbox as Solana holds it, for refunds. */
  readBase(): Promise<InboxState | null>;
  send(send: InboxSend): Promise<void>;
  refund(record: InboxRecord, mint: PublicKey): Promise<void>;
};

export type InboxCounts = {
  creditsSent: number;
  claimsMade: number;
  refundsSent: number;
  failures: number;
};

/** A refund that keeps failing: since its first failure, to whom, and the program's last error. */
export type RefundFailing = {
  since: number;
  depositor: PublicKey;
  error: string;
};

/** A marked record the cursor has not decided, and how long since the bot first read it marked. */
export type Held = Waiting & { seconds: number };

/** The refund of record `seq` that has failed for `seconds`. */
export type RefundStuck = { seq: bigint; seconds: number } & Omit<
  RefundFailing,
  "since"
>;

/** Each alert the bot may hold, while it stands. */
export type InboxAlerts = {
  held?: Standing<Held>;
  mark?: Standing<Waiting>;
  refund?: Standing<RefundStuck>;
  ring?: Standing<RingWatch>;
  claimBook?: Standing<ClaimWatch>;
};

/** Why the program last refused the claim of the record heading the queue. */
export type ClaimRefused = { seq: bigint; on: "book" | "failing" };

/** What the bot keeps between rounds. */
export type InboxMemory = {
  queue: QueueMemory;
  /** When each record's refund last failed, by sequence number. */
  refundFailedAt: Map<bigint, number>;
  /** Each record whose refund send has failed and not yet succeeded, by sequence number. */
  refundFailing: Map<bigint, RefundFailing>;
  counts: InboxCounts;
  /** The record heading the queue once it was read marked, and when the bot first read it so. */
  heldSince: { seq: bigint; atMs: number } | null;
  claimRefused: ClaimRefused | null;
  alerts: InboxAlerts;
  /** What the last round read of the queue, the ring and the claim book. */
  last: Pick<InboxPlan, "waiting" | "oldest"> & RingWatch & ClaimWatch;
};

const nothingRead = (): InboxMemory["last"] => ({
  waiting: 0,
  oldest: null,
  markWait: null,
  occupancy: 0,
  capacity: 0,
  claimBook: null,
  claimBookMissing: false,
});

export const freshMemory = (): InboxMemory => ({
  queue: freshQueue(),
  refundFailedAt: new Map(),
  refundFailing: new Map(),
  counts: { creditsSent: 0, claimsMade: 0, refundsSent: 0, failures: 0 },
  heldSince: null,
  claimRefused: null,
  alerts: {},
  last: nothingRead(),
});

/** How a round went: whether the next one backs off, whether it may ping as healthy, and whether a send landed. */
export type RoundOutcome = {
  backOff: boolean;
  healthy: boolean;
  moved: boolean;
};

const WAITS_ON: Record<WaitOn, string> = {
  mark: "for its mark on Solana: the inbox admin marks records with ack_inbox, and this bot holds no key that may",
  final: `to be final on the rollup clock, ${FINAL_SECONDS} s after its time on Solana`,
  credit: "for a credit that has not landed: see the lines before",
  depositor:
    "on its depositor or a free seat, and its claim has not landed: see the lines before",
  cap: "on the custody cap: a credit waits until the exchange admin raises it (ACTION=custody-cap)",
  book: "on room in the claim book, which is full: an owner that credits or takes back its claim makes room, and the exchange admin grows a book below its most (ACTION=claim-book)",
  failing:
    "on a credit that keeps failing while the program finds nothing stuck (InboxNotStuck), so no claim takes it: see the lines before",
  closed:
    "with the route closed (the cursor's mode is 0 or gate bit 8 is clear): nothing credits it until the route opens",
  paused:
    "while the exchange is paused: a credit or a claim is refused until the unpause",
  gap: "with the cursor behind the ring's window, which reused slots the cursor never decided: only the exchange admin's ACTION=inbox-skip, with the cursor's mode at 0, moves the cursor on",
  stale:
    "while the rollup serves a cursor older than one read before: nothing is sent until it catches up, and after a restore of the rollup the bot is restarted",
};

const named = (records: InboxRecord[]) => {
  const first = records[0].seq;
  const last = records[records.length - 1].seq;
  return first === last ? `record ${first}` : `records ${first} to ${last}`;
};

const sentLine = (send: InboxSend) =>
  send.kind === "credit"
    ? `inbox_credit_v4 landed, naming ${named(send.records)}${send.principal ? " and keeping the principal" : ""}`
    : `record ${send.record.seq} waits on its depositor or a seat: inbox_claim_v4 moved it to ${send.record.depositor.toBase58()}'s claim`;

/**
 * A claim the program refused for what it found, which is no failure of the
 * bot's: the book is full, or the record is not stuck. Null for any other error.
 */
function claimRefusal(
  send: InboxSend,
  error: unknown,
): (ClaimRefused & { line: string }) | null {
  if (send.kind !== "claim") return null;
  const { seq } = send.record;
  const code = errorCode(errorLine(error));
  if (code === CLAIM_BOOK_ERROR.full) {
    return {
      seq,
      on: "book",
      line: `record ${seq}: inbox_claim_v4 found the claim book full (ClaimBookFull): the record waits for room, and the records behind it wait with it`,
    };
  }
  if (code === INBOX_NOT_STUCK) {
    return {
      seq,
      on: "failing",
      line: `record ${seq}: the program finds nothing stuck (InboxNotStuck), so it can be credited now: the credit is tried again`,
    };
  }
  return null;
}

const failedLine = (send: InboxSend, error: unknown) =>
  send.kind === "credit"
    ? `inbox_credit_v4 naming ${named(send.records)} failed: ${errorLine(error)}`
    : `record ${send.record.seq}: inbox_claim_v4 failed: ${errorLine(error)}`;

/**
 * The refund of the oldest refundable record that is due on Solana, read
 * there only when the rollup's copy shows one due. A failed read or refund
 * holds what it was for back `REFUND_RETRY_MS`, so it holds up no other.
 */
async function refundRound(
  io: InboxIo,
  memory: InboxMemory,
  shown: InboxState,
  health: Health,
  nowMs: number,
  say: (line: string) => void,
  signal?: AbortSignal,
): Promise<{ failed: boolean; moved: boolean }> {
  const { refundFailedAt: failedAt, refundFailing } = memory;
  const failing = (seqs: bigint[], what: string, error: unknown) => {
    for (const seq of seqs) failedAt.set(seq, nowMs);
    memory.counts.failures += 1;
    health.duty("refund", false, nowMs);
    say(
      `${what} failed, tried again in ${REFUND_RETRY_MS / 1_000} s: ${errorLine(error)}`,
    );
    return { failed: true, moved: false };
  };
  if (refundDue(shown, failedAt, nowMs) === null) {
    return { failed: false, moved: false };
  }
  let base: InboxState | null;
  try {
    base = await io.readBase();
  } catch (error) {
    return failing(refundableSeqs(shown), "the inbox's read on Solana", error);
  }
  if (base === null) return { failed: false, moved: false };
  const refundable = new Set(refundableSeqs(base));
  for (const seq of failedAt.keys()) {
    if (!refundable.has(seq)) failedAt.delete(seq);
  }
  for (const seq of refundFailing.keys()) {
    if (!refundable.has(seq)) refundFailing.delete(seq);
  }
  const due = refundDue(base, failedAt, nowMs);
  if (due === null) return { failed: false, moved: false };
  signal?.throwIfAborted();
  try {
    await io.refund(due, base.mint);
  } catch (error) {
    refundFailing.set(due.seq, {
      since: refundFailing.get(due.seq)?.since ?? nowMs,
      depositor: due.depositor,
      error: errorLine(error),
    });
    return failing(
      [due.seq],
      `record ${due.seq}: refund_deposit to ${due.depositor.toBase58()}`,
      error,
    );
  }
  failedAt.delete(due.seq);
  refundFailing.delete(due.seq);
  memory.counts.refundsSent += 1;
  health.duty("refund", true, nowMs);
  say(
    `record ${due.seq}: refund_deposit paid ${due.amount} atoms back to ${due.depositor.toBase58()}`,
  );
  return { failed: false, moved: true };
}

/**
 * One round at `nowMs`: the reads, at most one call in the rollup and one
 * refund on Solana, and the alert once the oldest waiting record has waited
 * `alertAfterSeconds` or more. A failed send is counted and said, and the
 * round goes on to the rest.
 */
export async function inboxRound(
  io: InboxIo,
  memory: InboxMemory,
  health: Health,
  options: {
    nowMs: number;
    alertAfterSeconds: number;
    markAlertAfterSeconds: number;
    say: (line: string) => void;
    signal?: AbortSignal;
  },
): Promise<RoundOutcome> {
  const { nowMs, say, signal } = options;
  let read: InboxRead | null;
  try {
    read = await io.read();
  } catch (error) {
    memory.counts.failures += 1;
    health.duty("read", false, nowMs);
    say(`the round's reads failed: ${errorLine(error)}`);
    return { backOff: true, healthy: false, moved: false };
  }
  health.duty("read", true, nowMs);
  if (read === null) {
    memory.last = nothingRead();
    memory.heldSince = null;
    const standingNow = inboxAlerts(memory, null, options);
    return { backOff: false, healthy: !standingNow, moved: false };
  }
  const plan = inboxPlan(read, memory.queue);
  let landed = false;
  let failed = false;
  let refused = false;
  if (plan.send !== null) {
    const duty = plan.send.kind;
    signal?.throwIfAborted();
    try {
      await io.send(plan.send);
      landed = true;
      memory.counts[duty === "credit" ? "creditsSent" : "claimsMade"] += 1;
      health.duty(duty, true, nowMs);
      say(sentLine(plan.send));
      if (duty === "claim") memory.claimRefused = null;
    } catch (error) {
      const claim = claimRefusal(plan.send, error);
      if (claim) {
        refused = true;
        memory.claimRefused = { seq: claim.seq, on: claim.on };
        say(claim.line);
      } else {
        failed = true;
        memory.counts.failures += 1;
        health.duty(duty, false, nowMs);
        say(failedLine(plan.send, error));
      }
    }
  }
  memory.queue = queueAfter(memory.queue, plan, read.cursor.nextSeq, landed);
  const refunds =
    read.inbox === null
      ? { failed: false, moved: false }
      : await refundRound(io, memory, read.inbox, health, nowMs, say, signal);
  const oldest = withClaimRefusal(memory, plan.oldest);
  memory.last = {
    waiting: plan.waiting,
    oldest,
    ...ringWatch(read),
    ...claimWatch(read),
  };
  const alerting = inboxAlerts(memory, oldest, options);
  return {
    backOff: failed || refused,
    healthy: !failed && !refunds.failed && !alerting,
    moved: landed || refunds.moved,
  };
}

/** The oldest record, waiting on why the program refused its claim while it still heads the queue. */
function withClaimRefusal(
  memory: InboxMemory,
  oldest: Waiting | null,
): Waiting | null {
  const { claimRefused } = memory;
  if (claimRefused === null) return oldest;
  if (oldest?.seq !== claimRefused.seq) {
    memory.claimRefused = null;
    return oldest;
  }
  const passed = oldest.on === "credit" || oldest.on === "depositor";
  return passed ? { ...oldest, on: claimRefused.on } : oldest;
}

/**
 * The marked record heading the queue that the cursor has not decided, timed
 * on this bot's clock from the round that first read it so: waiting for the
 * mark is the multisig's and is timed apart.
 */
function heldRecord(
  memory: InboxMemory,
  oldest: Waiting | null,
  nowMs: number,
): Held | null {
  if (oldest === null || oldest.on === "mark") {
    memory.heldSince = null;
    return null;
  }
  if (memory.heldSince?.seq !== oldest.seq) {
    memory.heldSince = { seq: oldest.seq, atMs: nowMs };
  }
  return {
    ...oldest,
    seconds: Math.floor((nowMs - memory.heldSince.atMs) / 1_000),
  };
}

/** The refund that has failed longest, and for how long. */
function longestFailingRefund(
  memory: InboxMemory,
  nowMs: number,
): RefundStuck | null {
  let longest: RefundStuck | null = null;
  for (const [seq, { since, depositor, error }] of memory.refundFailing) {
    const seconds = Math.floor((nowMs - since) / 1_000);
    if (longest === null || seconds > longest.seconds) {
      longest = { seq, seconds, depositor, error };
    }
  }
  return longest;
}

const afterAbout = (since: number, nowMs: number) =>
  `after about ${Math.round((nowMs - since) / 1_000)} s`;

const heldPhrase = (on: WaitOn) =>
  on === "gap" || on === "stale"
    ? "since this bot first read it"
    : "since this bot read it marked";

/**
 * Says each alert that began, goes on or ended this round: a marked record
 * not decided, a record waiting long for its mark, a refund that keeps
 * failing, and the ring at the sweep threshold. True while any stands.
 */
function inboxAlerts(
  memory: InboxMemory,
  oldest: Waiting | null,
  options: {
    nowMs: number;
    alertAfterSeconds: number;
    markAlertAfterSeconds: number;
    say: (line: string) => void;
  },
): boolean {
  const { nowMs, alertAfterSeconds, markAlertAfterSeconds, say } = options;
  const { alerts, last } = memory;
  const held = heldRecord(memory, oldest, nowMs);
  const stuck = longestFailingRefund(memory, nowMs);
  alerts.held = alerted(
    alerts.held,
    held !== null && held.seconds >= alertAfterSeconds ? held : null,
    nowMs,
    say,
    (detail, again) =>
      `ALERT inbox: record ${detail.seq} has waited ${detail.seconds} s ${heldPhrase(detail.on)}${again ? ", still" : ""}, ${WAITS_ON[detail.on]}`,
    `no marked record has waited ${alertAfterSeconds} s or more to be decided`,
  );
  alerts.mark = alerted(
    alerts.mark,
    last.markWait !== null && last.markWait.ageSeconds >= markAlertAfterSeconds
      ? last.markWait
      : null,
    nowMs,
    say,
    (detail, again) =>
      `ALERT inbox: record ${detail.seq} has waited ${detail.ageSeconds} s${again ? ", still," : ""} ${WAITS_ON.mark}`,
    `no record has waited ${markAlertAfterSeconds} s or more for its mark`,
  );
  alerts.refund = alerted(
    alerts.refund,
    stuck !== null && stuck.seconds >= alertAfterSeconds ? stuck : null,
    nowMs,
    say,
    (detail, again) =>
      `ALERT inbox: the refund of record ${detail.seq} to ${detail.depositor.toBase58()}'s associated token account has failed for ${detail.seconds} s${again ? ", still" : ""}: ${detail.error}. ` +
      `This bot pays only that account and creates none: pay it to another token account of the depositor's with ACTION=inbox-refund SEQ=${detail.seq} TO=<that account> (docs/LAUNCH.md, step 25)`,
    `no refund has failed for ${alertAfterSeconds} s or more`,
  );
  alerts.ring = alerted(
    alerts.ring,
    last.occupancy >= SWEEP_AT_OCCUPANCY ? last : null,
    nowMs,
    say,
    (detail, again) =>
      `ALERT inbox: ${detail.occupancy} of the ring's ${detail.capacity} slots hold records not yet released${again ? ", still" : ""}, at or past the ${SWEEP_AT_OCCUPANCY} at which the inbox admin sweeps (ACTION=inbox-sweep) and the refunds are paid; at ${detail.capacity} every deposit is refused`,
    `the ring holds fewer than ${SWEEP_AT_OCCUPANCY} records not yet released`,
  );
  alerts.claimBook = alerted(
    alerts.claimBook,
    claimBookWants(last) ? last : null,
    nowMs,
    say,
    (detail, again) => {
      const book = detail.claimBook;
      return book === null
        ? `ALERT inbox: there is no claim book${again ? ", still," : ""} while the intake or the route is open: a record no credit can pass would hold the queue (ACTION=claim-book)`
        : `ALERT inbox: the claim book holds ${book.count} of ${book.capacity} entries, at or past ${CLAIM_BOOK_ALERT_PERCENT} percent${again ? ", still" : ""}: at ${book.capacity} a record that needs a new entry waits (ACTION=claim-book grows a book below its most)`;
    },
    `the claim book is there and under ${CLAIM_BOOK_ALERT_PERCENT} percent full, or nothing needs it`,
  );
  return Object.values(alerts).some((alert) => alert !== undefined);
}

const claimBookWants = ({ claimBook, claimBookMissing }: ClaimWatch) =>
  claimBook === null
    ? claimBookMissing
    : claimBook.count * 100 >= claimBook.capacity * CLAIM_BOOK_ALERT_PERCENT;

/** One alert's standing after this round, said as it began, goes on or ended. */
function alerted<T>(
  before: Standing<T> | undefined,
  detail: T | null,
  nowMs: number,
  say: (line: string) => void,
  line: (detail: T, again: boolean) => string,
  over: string,
): Standing<T> | undefined {
  const { state, notice } = standing(before, detail, nowMs);
  if (notice === "ended" && before) {
    say(`RECOVERED inbox: ${over}, ${afterAbout(before.since, nowMs)}`);
  } else if (notice && state) say(line(state.detail, notice === "repeat"));
  return state;
}

/** What the health file says of the inbox. */
export type InboxHealth = InboxCounts & {
  /** Records the cursor has not decided: deposits in no seat and no claim yet. */
  waiting: number;
  /** How long the oldest of them has waited, on the rollup clock; null when none waits. */
  oldestWaitingSeconds: number | null;
  waitingOn: WaitOn | null;
  /** How long the oldest record with no mark has waited for it, on the rollup clock; null when every record is marked. */
  markWaitSeconds: number | null;
  /** The ring's records not yet released, `next_seq - 1 - released`. */
  occupancy: number;
  /** The claim book's entries, its room and the records that may still be marked bound for credit; null where there is none. */
  claimBook: ClaimWatch["claimBook"];
  /** The refund that has failed longest, while one does. */
  refundFailing: {
    seq: number;
    depositor: string;
    seconds: number;
    error: string;
  } | null;
  /** An alert stands. */
  alerting: boolean;
};

export type InboxHealthReport = HealthReport & { inbox: InboxHealth };

export function inboxHealthReport(
  health: Health,
  memory: InboxMemory,
  nowMs: number,
): InboxHealthReport {
  const { waiting, oldest, markWait, occupancy, claimBook } = memory.last;
  const stuck = longestFailingRefund(memory, nowMs);
  return {
    ...health.report(nowMs),
    inbox: {
      waiting,
      oldestWaitingSeconds: oldest?.ageSeconds ?? null,
      waitingOn: oldest?.on ?? null,
      markWaitSeconds: markWait?.ageSeconds ?? null,
      occupancy,
      claimBook,
      refundFailing:
        stuck === null
          ? null
          : {
              seq: Number(stuck.seq),
              depositor: stuck.depositor.toBase58(),
              seconds: stuck.seconds,
              error: stuck.error,
            },
      ...memory.counts,
      alerting: Object.values(memory.alerts).some(
        (alert) => alert !== undefined,
      ),
    },
  };
}
