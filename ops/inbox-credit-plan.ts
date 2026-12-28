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
 * the exchange admin's.
 */
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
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
import { errorLine } from "./deployment";
import { standing, type Standing } from "./upkeep";

/** Seconds the oldest waiting record may wait before an alert: finality's 60 s, the rollup's read of Solana and a few rounds. */
export const WAIT_ALERT_SECONDS = 300;

/** How long a refund that failed waits before it is tried again, so one that keeps failing holds up no other. */
export const REFUND_RETRY_MS = 60_000;

/** What the oldest record the cursor has not decided waits on. */
export type WaitOn =
  | "mark"
  | "final"
  | "credit"
  | "depositor"
  | "cap"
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
  if (cursor.mode !== INBOX_MODE.readsInbox || !read.creditOpen) {
    return waits("closed");
  }
  if (read.paused) return waits("paused");
  if (!marked(inbox, head)) return waits("mark");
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

/** What the bot keeps between rounds. */
export type InboxMemory = {
  queue: QueueMemory;
  /** When each record's refund last failed, by sequence number. */
  refundFailedAt: Map<bigint, number>;
  counts: InboxCounts;
  /** The alert on the oldest waiting record, while it stands. */
  alert: Standing<Waiting> | undefined;
  /** What the last round read of the queue. */
  last: Pick<InboxPlan, "waiting" | "oldest">;
};

export const freshMemory = (): InboxMemory => ({
  queue: freshQueue(),
  refundFailedAt: new Map(),
  counts: { creditsSent: 0, claimsMade: 0, refundsSent: 0, failures: 0 },
  alert: undefined,
  last: { waiting: 0, oldest: null },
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
  closed:
    "with the route closed (the cursor's mode is 0 or gate bit 8 is clear): nothing credits it until the route opens",
  paused:
    "while the exchange is paused: a credit or a claim is refused until the unpause",
  gap: "with the cursor behind the ring's window, which reused slots the cursor never decided: only the exchange admin's ACTION=inbox-skip, with the cursor's mode at 0, moves the cursor on",
  stale:
    "while the rollup serves a cursor older than one read before: nothing is sent until it catches up, and after a restore of the rollup the bot is restarted",
};

const alertLine = ({ seq, ageSeconds, on }: Waiting, again: boolean) =>
  `ALERT inbox: record ${seq} has waited ${ageSeconds} s${again ? ", still," : ""} ${WAITS_ON[on]}`;

const named = (records: InboxRecord[]) => {
  const first = records[0].seq;
  const last = records[records.length - 1].seq;
  return first === last ? `record ${first}` : `records ${first} to ${last}`;
};

const sentLine = (send: InboxSend) =>
  send.kind === "credit"
    ? `inbox_credit_v4 landed, naming ${named(send.records)}${send.principal ? " and keeping the principal" : ""}`
    : `record ${send.record.seq} waits on its depositor or a seat: inbox_claim_v4 moved it to ${send.record.depositor.toBase58()}'s claim`;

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
  const failedAt = memory.refundFailedAt;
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
  const due = refundDue(base, failedAt, nowMs);
  if (due === null) return { failed: false, moved: false };
  signal?.throwIfAborted();
  try {
    await io.refund(due, base.mint);
  } catch (error) {
    return failing(
      [due.seq],
      `record ${due.seq}: refund_deposit to ${due.depositor.toBase58()}`,
      error,
    );
  }
  failedAt.delete(due.seq);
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
    say: (line: string) => void;
    signal?: AbortSignal;
  },
): Promise<RoundOutcome> {
  const { nowMs, alertAfterSeconds, say, signal } = options;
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
    memory.last = { waiting: 0, oldest: null };
    return { backOff: false, healthy: true, moved: false };
  }
  const plan = inboxPlan(read, memory.queue);
  let landed = false;
  let failed = false;
  if (plan.send !== null) {
    const duty = plan.send.kind;
    signal?.throwIfAborted();
    try {
      await io.send(plan.send);
      landed = true;
      memory.counts[duty === "credit" ? "creditsSent" : "claimsMade"] += 1;
      health.duty(duty, true, nowMs);
      say(sentLine(plan.send));
    } catch (error) {
      failed = true;
      memory.counts.failures += 1;
      health.duty(duty, false, nowMs);
      say(failedLine(plan.send, error));
    }
  }
  memory.queue = queueAfter(memory.queue, plan, read.cursor.nextSeq, landed);
  const refunds =
    read.inbox === null
      ? { failed: false, moved: false }
      : await refundRound(io, memory, read.inbox, health, nowMs, say, signal);
  const late =
    plan.oldest !== null && plan.oldest.ageSeconds >= alertAfterSeconds
      ? plan.oldest
      : null;
  const before = memory.alert;
  const { state, notice } = standing(before, late, nowMs);
  memory.alert = state;
  if (notice === "ended" && before) {
    say(
      `RECOVERED inbox: no record has waited ${alertAfterSeconds} s or more, after about ${Math.round((nowMs - before.since) / 1_000)} s`,
    );
  } else if (notice && state) say(alertLine(state.detail, notice === "repeat"));
  memory.last = { waiting: plan.waiting, oldest: plan.oldest };
  return {
    backOff: failed,
    healthy: !failed && !refunds.failed && state === undefined,
    moved: landed || refunds.moved,
  };
}

/** What the health file says of the inbox. */
export type InboxHealth = InboxCounts & {
  /** Records the cursor has not decided: deposits in no seat and no claim yet. */
  waiting: number;
  /** How long the oldest of them has waited, on the rollup clock; null when none waits. */
  oldestWaitingSeconds: number | null;
  waitingOn: WaitOn | null;
  /** The oldest waiting record has waited past the alert bound. */
  alerting: boolean;
};

export type InboxHealthReport = HealthReport & { inbox: InboxHealth };

export function inboxHealthReport(
  health: Health,
  memory: InboxMemory,
  nowMs: number,
): InboxHealthReport {
  const { waiting, oldest } = memory.last;
  return {
    ...health.report(nowMs),
    inbox: {
      waiting,
      oldestWaitingSeconds: oldest?.ageSeconds ?? null,
      waitingOn: oldest?.on ?? null,
      ...memory.counts,
      alerting: memory.alert !== undefined,
    },
  };
}
