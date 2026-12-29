import { expect } from "chai";
import { PublicKey } from "@solana/web3.js";
import {
  CLAIM_BOOK_ERROR,
  FINAL_SECONDS,
  INBOX_MODE,
  InboxInstructionsV4,
  MAX_CREDITS_PER_CALL,
  RECORD_STATE,
  type InboxRecord,
  type InboxState,
} from "../sdk/dist/index.js";
import { Health } from "../ops/bot-health";
import {
  REFUND_RETRY_MS,
  freshMemory,
  freshQueue,
  inboxHealthReport,
  inboxPlan,
  inboxRound,
  instructionFor,
  type InboxIo,
  type InboxMemory,
  type InboxRead,
  type InboxSend,
} from "../ops/inbox-credit-plan";
import { errorCode } from "./idl";

const NOW = 100_000n;
const AMOUNT = 1_000_000n;
const MINT = PublicKey.unique();

/** The inbox, the cursor and the seats as a small model of the program decides them. */
type World = {
  now: bigint;
  records: InboxRecord[];
  creditAck: bigint;
  cursor: bigint;
  mode: number;
  creditOpen: boolean;
  paused: boolean;
  poolOn: boolean;
  booked: bigint;
  cap: bigint;
  /** Every record at or below this is resolved on Solana, so its slot may be reused. */
  released: bigint;
  /** Depositors with a usable view and seat: a credit of theirs lands. */
  seated: Set<string>;
  /** Depositors whose record fails a whole credit call that names it. */
  breaking: Set<string>;
  /** Depositors whose refund fails. */
  unpayable: Set<string>;
  claimBook: { count: number; capacity: number } | null;
  /** The intake takes deposits. */
  intakeOpen: boolean;
  /** How each sequence number was decided, written once. */
  decided: Map<bigint, "credited" | "passed" | "claimed">;
};

const deposit = (
  seq: number,
  depositor = PublicKey.unique(),
  fields: Partial<InboxRecord> = {},
): InboxRecord => ({
  seq: BigInt(seq),
  depositor,
  amount: AMOUNT,
  time: NOW - BigInt(FINAL_SECONDS) - 10n,
  state: RECORD_STATE.credited,
  ...fields,
});

const deposits = (count: number) =>
  Array.from({ length: count }, (_, at) => deposit(at + 1));

const worldOf = (records: InboxRecord[], fields: Partial<World> = {}) => {
  const world: World = {
    now: NOW,
    records,
    creditAck: BigInt(records.length),
    cursor: 1n,
    mode: INBOX_MODE.readsInbox,
    creditOpen: true,
    paused: false,
    poolOn: false,
    booked: 0n,
    cap: 1_000n * AMOUNT,
    released: 0n,
    seated: new Set(records.map((record) => record.depositor.toBase58())),
    breaking: new Set(),
    unpayable: new Set(),
    claimBook: { count: 0, capacity: 8_192 },
    intakeOpen: true,
    decided: new Map(),
    ...fields,
  };
  return world;
};

function inboxOf(world: World): InboxState {
  const nextSeq = BigInt(world.records.length) + 1n;
  const first = nextSeq > 128n ? nextSeq - 128n : 1n;
  return {
    ready: true,
    nextSeq,
    sweptSeq: 0n,
    creditAck: world.creditAck,
    released: world.released,
    depositedTotal: 0n,
    creditedTotal: 0n,
    refundedTotal: 0n,
    sweptTotal: 0n,
    minDeposit: 1n,
    capacity: 128,
    open: world.intakeOpen,
    admin: PublicKey.default,
    sweepOwner: PublicKey.default,
    mint: MINT,
    records: world.records
      .filter((record) => record.seq >= first)
      .map((record) => ({ ...record })),
  };
}

const readOf = (world: World): InboxRead => ({
  now: world.now,
  inbox: inboxOf(world),
  cursor: {
    ready: true,
    nextSeq: world.cursor,
    creditedTotal: 0n,
    sweptAckedTotal: 0n,
    ackSeen: world.creditAck,
    mode: world.mode,
    disp: new Uint8Array(32),
  },
  creditOpen: world.creditOpen,
  paused: world.paused,
  poolOn: world.poolOn,
  booked: world.booked,
  cap: world.cap,
  claimBook: world.claimBook && { ...world.claimBook },
});

function decide(
  world: World,
  seq: bigint,
  how: "credited" | "passed" | "claimed",
) {
  expect(world.decided.has(seq), `record ${seq} decided twice`).to.equal(false);
  world.decided.set(seq, how);
  world.cursor += 1n;
}

const keyOf = (record: InboxRecord) => record.depositor.toBase58();

/** What the program does with a call that lands, refusing what it refuses. */
function applied(world: World, send: InboxSend): void {
  if (send.kind === "claim") {
    const { record } = send;
    if (
      record.seq !== world.cursor ||
      world.seated.has(keyOf(record)) ||
      world.booked + record.amount > world.cap
    ) {
      throw new Error('{"InstructionError":[0,{"Custom":6303}]}');
    }
    const book = world.claimBook;
    if (book === null || book.count >= book.capacity) {
      throw new Error('{"InstructionError":[0,{"Custom":6380}]}');
    }
    book.count += 1;
    world.booked += record.amount;
    decide(world, record.seq, "claimed");
    return;
  }
  if (send.records.some((record) => world.breaking.has(keyOf(record)))) {
    throw new Error("the rollup refused the transaction");
  }
  expect(send.records[0].seq, "a credit starts at the cursor").to.equal(
    world.cursor,
  );
  for (const record of send.records) {
    if (record.state !== RECORD_STATE.credited) {
      decide(world, record.seq, "passed");
      continue;
    }
    if (!world.seated.has(keyOf(record))) return;
    if (world.booked + record.amount > world.cap) return;
    world.booked += record.amount;
    decide(world, record.seq, "credited");
  }
}

type Calls = { sent: InboxSend[]; baseReads: number; refunds: bigint[] };

function ioOf(world: World, failNext: { sends: number } = { sends: 0 }) {
  const calls: Calls = { sent: [], baseReads: 0, refunds: [] };
  const io: InboxIo = {
    read: async () => readOf(world),
    readBase: async () => {
      calls.baseReads += 1;
      return inboxOf(world);
    },
    send: async (send) => {
      calls.sent.push(send);
      if (failNext.sends > 0) {
        failNext.sends -= 1;
        throw new Error("connection reset by the rollup");
      }
      applied(world, send);
    },
    refund: async (record, mint) => {
      expect(mint.equals(MINT)).to.equal(true);
      calls.refunds.push(record.seq);
      const held = world.records.find((each) => each.seq === record.seq);
      if (held?.state !== RECORD_STATE.refundable) {
        throw new Error('{"Custom":275} RefundNotDue');
      }
      if (world.unpayable.has(keyOf(record))) {
        throw new Error('{"Custom":271} InboxWrongAccount');
      }
      held.state = RECORD_STATE.refunded;
    },
  };
  return { io, calls };
}

async function round(
  io: InboxIo,
  memory: InboxMemory,
  health = new Health("inbox-credit", "test"),
  nowMs = 0,
  alertAfterSeconds = 300,
  markAlertAfterSeconds = 21_600,
) {
  const said: string[] = [];
  const outcome = await inboxRound(io, memory, health, {
    nowMs,
    alertAfterSeconds,
    markAlertAfterSeconds,
    say: (line) => said.push(line),
  });
  return { outcome, said };
}

/** Rounds until one sends nothing, at most `most`. */
async function untilQuiet(io: InboxIo, memory: InboxMemory, most = 40) {
  for (let count = 0; count < most; count += 1) {
    const { outcome } = await round(io, memory);
    if (!outcome.moved && !outcome.backOff) return count;
  }
  throw new Error(`still sending after ${most} rounds`);
}

const kinds = (sent: InboxSend[]) => sent.map((send) => send.kind);
const seqsOf = (send: InboxSend) =>
  send.kind === "credit"
    ? send.records.map((record) => Number(record.seq))
    : [Number(send.record.seq)];

describe("the deposit inbox's crediting bot", () => {
  it("sends nothing and reads nothing on Solana with an empty inbox or none set up", async () => {
    const world = worldOf([]);
    expect(inboxPlan(readOf(world), freshQueue())).to.deep.equal({
      send: null,
      waiting: 0,
      oldest: null,
    });
    expect(
      inboxPlan({ ...readOf(world), inbox: null }, freshQueue()).send,
    ).to.equal(null);
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    const { outcome } = await round(io, memory);
    expect(outcome).to.deep.equal({
      backOff: false,
      healthy: true,
      moved: false,
    });
    expect(calls).to.deep.equal({ sent: [], baseReads: 0, refunds: [] });
  });

  it("credits a queue longer than one call in calls of eight, in cursor order, each record once, then goes quiet", async () => {
    const world = worldOf(deposits(20));
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    await untilQuiet(io, memory);
    expect(MAX_CREDITS_PER_CALL).to.equal(8);
    expect(calls.sent.map(seqsOf)).to.deep.equal([
      [1, 2, 3, 4, 5, 6, 7, 8],
      [9, 10, 11, 12, 13, 14, 15, 16],
      [17, 18, 19, 20],
    ]);
    expect(world.cursor).to.equal(21n);
    expect([...world.decided.values()]).to.deep.equal(
      Array(20).fill("credited"),
    );
    expect(memory.counts).to.deep.equal({
      creditsSent: 3,
      claimsMade: 0,
      refundsSent: 0,
      failures: 0,
    });
    const { outcome } = await round(io, memory);
    expect(outcome.moved).to.equal(false);
    expect(calls.sent).to.have.length(3);
  });

  it("claims a record whose depositor holds no seat a round after the credit stopped at it, and credits the records behind it", async () => {
    const records = deposits(5);
    const world = worldOf(records);
    world.seated.delete(keyOf(records[2]));
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    const first = await round(io, memory);
    expect(first.outcome.moved).to.equal(true);
    expect(world.cursor, "the credit stops at record 3").to.equal(3n);
    const second = await round(io, memory);
    expect(calls.sent[1]).to.deep.equal({ kind: "claim", record: records[2] });
    expect(second.said[0]).to.match(
      /record 3 waits on its depositor or a seat: inbox_claim_v4 moved it/,
    );
    await untilQuiet(io, memory);
    expect(kinds(calls.sent)).to.deep.equal(["credit", "claim", "credit"]);
    expect(calls.sent[2]).to.deep.include({ kind: "credit" });
    expect(seqsOf(calls.sent[2])).to.deep.equal([4, 5]);
    expect([...world.decided]).to.deep.equal([
      [1n, "credited"],
      [2n, "credited"],
      [3n, "claimed"],
      [4n, "credited"],
      [5n, "credited"],
    ]);
    expect(memory.counts.claimsMade).to.equal(1);
    expect(world.booked, "the claim is booked as a credit is").to.equal(
      5n * AMOUNT,
    );
  });

  it("names the claim book in the claim it sends", () => {
    const inboxes = new InboxInstructionsV4(PublicKey.unique());
    const { keys } = instructionFor(inboxes, {
      kind: "claim",
      record: deposit(1),
    });
    expect(keys.some((key) => key.pubkey.equals(inboxes.claimBook))).to.equal(
      true,
    );
  });

  it("numbers the claim book's refusals and InboxNotStuck as the program does", () => {
    expect(CLAIM_BOOK_ERROR).to.deep.equal({
      full: errorCode("ClaimBookFull"),
      corrupt: errorCode("ClaimBookCorrupt"),
      inUse: errorCode("ClaimBookInUse"),
    });
    expect(errorCode("InboxNotStuck")).to.equal(6303);
  });

  it("reports a claim refused for a full claim book apart from other waits, counting no claim and no failure", async () => {
    const records = deposits(2);
    const world = worldOf(records, { claimBook: { count: 1, capacity: 1 } });
    world.seated.delete(keyOf(records[0]));
    const { io } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    await round(io, memory, health, 0);
    const refused = await round(io, memory, health, 2_000);
    expect(refused.said).to.include(
      "record 1: inbox_claim_v4 found the claim book full (ClaimBookFull): the record waits for room, and the records behind it wait with it",
    );
    expect(memory.counts).to.deep.include({ claimsMade: 0, failures: 0 });
    expect(inboxHealthReport(health, memory, 2_000).inbox.waitingOn).to.equal(
      "book",
    );
    const late = await round(io, memory, health, 302_000);
    expect(late.said.join("\n")).to.match(
      /ALERT inbox: record 1 has waited .* on room in the claim book/,
    );
    if (world.claimBook) world.claimBook.count = 0;
    await untilQuiet(io, memory);
    expect([...world.decided.values()]).to.deep.equal(["claimed", "credited"]);
  });

  it("reports a claim the program finds nothing stuck for as an eligibility change, tries the credit again, and alerts if that keeps failing", async () => {
    const records = deposits(1);
    const world = worldOf(records);
    world.breaking.add(keyOf(records[0]));
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    await round(io, memory, health, 0);
    const refused = await round(io, memory, health, 2_000);
    expect(refused.said).to.include(
      "record 1: the program finds nothing stuck (InboxNotStuck), so it can be credited now: the credit is tried again",
    );
    expect(refused.outcome.backOff).to.equal(true);
    expect(memory.counts).to.deep.include({ claimsMade: 0, failures: 1 });
    expect(inboxHealthReport(health, memory, 2_000).duties.claim).to.equal(
      undefined,
    );
    await round(io, memory, health, 4_000);
    expect(kinds(calls.sent)).to.deep.equal(["credit", "claim", "credit"]);
    const late = await round(io, memory, health, 304_000);
    expect(late.said.join("\n")).to.match(
      /ALERT inbox: record 1 has waited .* on a credit that keeps failing/,
    );
    world.breaking.clear();
    await untilQuiet(io, memory);
    expect(world.decided.get(1n)).to.equal("credited");
  });

  it("shows the claim book's count, capacity and free slots, and alerts from three quarters full", async () => {
    const world = worldOf([], { claimBook: { count: 158, capacity: 212 } });
    const { io } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    const under = await round(io, memory, health, 0);
    expect(under.said).to.deep.equal([]);
    expect(inboxHealthReport(health, memory, 0).inbox.claimBook).to.deep.equal({
      count: 158,
      capacity: 212,
      slots: 54,
    });
    if (world.claimBook) world.claimBook.count = 159;
    const full = await round(io, memory, health, 1_000);
    expect(full.said).to.have.length(1);
    expect(full.said[0]).to.match(
      /^ALERT inbox: the claim book holds 159 of 212 entries, at or past 75 percent/,
    );
    expect(full.outcome.healthy).to.equal(false);
  });

  it("says nothing of a missing claim book while the intake and the route are closed, and alerts otherwise", async () => {
    for (const [intakeOpen, mode, alerts] of [
      [false, INBOX_MODE.closed, false],
      [true, INBOX_MODE.closed, true],
      [false, INBOX_MODE.readsInbox, true],
    ] as const) {
      const world = worldOf([], { claimBook: null, intakeOpen, mode });
      const { io } = ioOf(world);
      const memory = freshMemory();
      const health = new Health("inbox-credit", "test");
      const { said, outcome } = await round(io, memory, health, 0);
      expect(said.some((line) => /no claim book/.test(line))).to.equal(alerts);
      expect(outcome.healthy).to.equal(!alerts);
      expect(inboxHealthReport(health, memory, 0).inbox.claimBook).to.equal(
        null,
      );
    }
  });

  it("stops at a record that is not final or not marked, and names nothing past it", () => {
    const young = NOW - BigInt(FINAL_SECONDS) + 1n;
    const records = deposits(4);
    records[2].time = young;
    const plan = inboxPlan(readOf(worldOf(records)), freshQueue());
    expect(plan.send && seqsOf(plan.send)).to.deep.equal([1, 2]);

    records[0].time = young;
    const waiting = inboxPlan(readOf(worldOf(records)), freshQueue());
    expect(waiting.send).to.equal(null);
    expect(waiting.oldest).to.deep.equal({
      seq: 1n,
      ageSeconds: FINAL_SECONDS - 1,
      on: "final",
    });
    records[0].time = NOW - BigInt(FINAL_SECONDS);
    expect(
      inboxPlan(readOf(worldOf(records)), freshQueue()).send,
      "final at exactly the bound",
    ).to.not.equal(null);

    const unmarked = worldOf(deposits(4), { creditAck: 2n });
    const marked = inboxPlan(readOf(unmarked), freshQueue());
    expect(marked.send && seqsOf(marked.send)).to.deep.equal([1, 2]);
    unmarked.cursor = 3n;
    expect(inboxPlan(readOf(unmarked), freshQueue())).to.deep.include({
      send: null,
      waiting: 2,
    });
    expect(inboxPlan(readOf(unmarked), freshQueue()).oldest?.on).to.equal(
      "mark",
    );
    const pending = deposits(2);
    pending[0].state = RECORD_STATE.pending;
    expect(
      inboxPlan(readOf(worldOf(pending)), freshQueue()).oldest?.on,
    ).to.equal("mark");
  });

  it("never names a record the cursor has passed, and sends nothing on a read older than one it has seen", () => {
    const world = worldOf(deposits(12), { cursor: 5n });
    const plan = inboxPlan(readOf(world), freshQueue());
    expect(plan.send && seqsOf(plan.send)).to.deep.equal([
      5, 6, 7, 8, 9, 10, 11, 12,
    ]);
    expect(plan.waiting).to.equal(8);

    world.cursor = 9n;
    const named = { ...freshQueue(), tried: { first: 5n, last: 8n } };
    const after = inboxPlan(readOf(world), named);
    expect(
      after.send?.kind,
      "a record the last credit did not name is credited, not claimed",
    ).to.equal("credit");
    expect(after.send && seqsOf(after.send)).to.deep.equal([9, 10, 11, 12]);
    const stopped = { ...freshQueue(), tried: { first: 5n, last: 12n } };
    expect(inboxPlan(readOf(world), stopped).send).to.deep.include({
      kind: "claim",
    });

    const seen = { ...freshQueue(), cursorSeen: 9n };
    world.cursor = 5n;
    const stale = inboxPlan(readOf(world), seen);
    expect(stale.send).to.equal(null);
    expect(stale.oldest?.on).to.equal("stale");
  });

  it("backs off after a failed credit, halves the next call down to one, claims a record whose call alone fails, and recovers", async () => {
    const world = worldOf(deposits(8));
    const failNext = { sends: 1 };
    const { io, calls } = ioOf(world, failNext);
    const memory = freshMemory();
    const failed = await round(io, memory);
    expect(failed.outcome).to.deep.equal({
      backOff: true,
      healthy: false,
      moved: false,
    });
    expect(failed.said[0]).to.match(
      /inbox_credit_v4 naming records 1 to 8 failed: connection reset/,
    );
    expect(memory.counts.failures).to.equal(1);
    expect(memory.queue.size).to.equal(4);
    const recovered = await round(io, memory);
    expect(recovered.outcome).to.deep.equal({
      backOff: false,
      healthy: true,
      moved: true,
    });
    expect(seqsOf(calls.sent[1])).to.deep.equal([1, 2, 3, 4]);
    expect(memory.queue.size).to.equal(MAX_CREDITS_PER_CALL);
    await untilQuiet(io, memory);
    expect(world.cursor).to.equal(9n);

    const records = deposits(3);
    const breaking = worldOf(records);
    breaking.seated.delete(keyOf(records[0]));
    breaking.breaking.add(keyOf(records[0]));
    const blocked = ioOf(breaking);
    const again = freshMemory();
    await untilQuiet(blocked.io, again);
    expect(blocked.calls.sent.map(seqsOf)).to.deep.equal([
      [1, 2, 3],
      [1],
      [1],
      [2, 3],
    ]);
    expect(kinds(blocked.calls.sent)).to.deep.equal([
      "credit",
      "credit",
      "claim",
      "credit",
    ]);
    expect([...breaking.decided.values()]).to.deep.equal([
      "claimed",
      "credited",
      "credited",
    ]);
    expect(again.counts).to.deep.include({ failures: 2, claimsMade: 1 });
  });

  it("keeps the principal once the pool is on, naming the sidecar only then, and names a refundable record's view read-only", () => {
    const records = deposits(3);
    records[1].state = RECORD_STATE.refundable;
    records[2].state = RECORD_STATE.refunded;
    const off = inboxPlan(readOf(worldOf(records)), freshQueue()).send;
    const on = inboxPlan(
      readOf(worldOf(records, { poolOn: true })),
      freshQueue(),
    ).send;
    expect(off).to.deep.include({ kind: "credit", principal: false });
    expect(on).to.deep.include({ kind: "credit", principal: true });
    const inboxes = new InboxInstructionsV4(PublicKey.unique());
    const views = (send: InboxSend | null) => {
      if (send === null) throw new Error("nothing to send");
      const { keys } = instructionFor(inboxes, send);
      return keys.slice(-3).map((key) => key.isWritable);
    };
    expect(views(off)).to.deep.equal([true, false, false]);
    expect(views(on)).to.deep.equal([true, false, false]);
    const sidecar = inboxes.next.sidecar;
    if (off === null || on === null) throw new Error("nothing to send");
    const named = (send: InboxSend) =>
      instructionFor(inboxes, send).keys.filter((key) =>
        key.pubkey.equals(sidecar),
      );
    expect(named(off)).to.deep.equal([]);
    expect(named(on)).to.deep.equal([
      { pubkey: sidecar, isSigner: false, isWritable: true },
    ]);
    expect(instructionFor(inboxes, off).keys).to.have.length(6 + 3);
    expect(instructionFor(inboxes, on).keys).to.have.length(7 + 3);
  });

  it("waits on the custody cap without a claim, and credits once the cap rises", async () => {
    const records = deposits(2);
    const world = worldOf(records, { cap: AMOUNT + AMOUNT / 2n });
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    await round(io, memory);
    expect(world.cursor, "the cap stops the second credit").to.equal(2n);
    const capped = await round(io, memory);
    expect(capped.outcome.moved).to.equal(false);
    expect(memory.last.oldest?.on).to.equal("cap");
    expect(kinds(calls.sent)).to.deep.equal(["credit"]);
    world.cap = 10n * AMOUNT;
    await untilQuiet(io, memory);
    expect(kinds(calls.sent)).to.deep.equal(["credit", "credit"]);
    expect(world.decided.get(2n)).to.equal("credited");
  });

  it("sends nothing to the rollup while the route is closed, the exchange is paused or the cursor is behind the ring", () => {
    const on = (fields: Partial<World>, records = deposits(3)) =>
      inboxPlan(readOf(worldOf(records, fields)), freshQueue());
    for (const [fields, why] of [
      [{ mode: INBOX_MODE.closed }, "closed"],
      [{ creditOpen: false }, "closed"],
      [{ paused: true }, "paused"],
    ] as const) {
      expect(on(fields).send).to.equal(null);
      expect(on(fields).oldest?.on).to.equal(why);
    }
    const lapped = on({}, deposits(130));
    expect(lapped.send).to.equal(null);
    expect(lapped.oldest).to.deep.include({ seq: 3n, on: "gap" });
    expect(lapped.waiting).to.equal(130);
  });

  it("pays the oldest refundable record on Solana, reads Solana only when the rollup shows one, and a refund that keeps failing holds up no other", async () => {
    const records = deposits(4);
    records[0].state = RECORD_STATE.refundable;
    records[2].state = RECORD_STATE.refundable;
    const world = worldOf(records);
    world.unpayable.add(keyOf(records[0]));
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    const first = await round(io, memory, undefined, 0);
    expect(first.said[1]).to.match(
      /record 1: refund_deposit to .* failed, tried again in 60 s: .*InboxWrongAccount/,
    );
    expect(first.outcome).to.deep.include({ backOff: false, healthy: false });
    const second = await round(io, memory, undefined, 1_000);
    expect(second.said).to.deep.equal([
      `record 3: refund_deposit paid ${AMOUNT} atoms back to ${records[2].depositor.toBase58()}`,
    ]);
    const third = await round(io, memory, undefined, 2_000);
    expect(third.said, "nothing due before the retry").to.deep.equal([]);
    expect(calls.refunds).to.deep.equal([1n, 3n]);
    world.unpayable.clear();
    await round(io, memory, undefined, REFUND_RETRY_MS);
    expect(calls.refunds).to.deep.equal([1n, 3n, 1n]);
    expect(memory.counts).to.deep.include({ refundsSent: 2, failures: 1 });
    expect(memory.refundFailedAt.size).to.equal(0);
    const reads = calls.baseReads;
    await round(io, memory, undefined, 2 * REFUND_RETRY_MS);
    expect(calls.baseReads, "no refundable record is shown").to.equal(reads);
    expect([...world.decided.values()]).to.deep.equal([
      "passed",
      "credited",
      "passed",
      "credited",
    ]);
  });

  it("writes the records waiting, the oldest one's age, what it waits on, the calls sent and the failures in the health file", async () => {
    const records = deposits(4);
    const world = worldOf(records, { creditAck: 2n });
    world.seated.delete(keyOf(records[1]));
    const failNext = { sends: 1 };
    const { io } = ioOf(world, failNext);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    await round(io, memory, health, 10);
    await round(io, memory, health, 20);
    await round(io, memory, health, 30);
    await round(io, memory, health, 40);
    expect(inboxHealthReport(health, memory, 45).inbox).to.deep.include({
      waiting: 3,
      waitingOn: "depositor",
    });
    await round(io, memory, health, 50);
    const report = inboxHealthReport(health, memory, 60);
    expect(report).to.deep.include({
      v: 1,
      bot: "inbox-credit",
      network: "test",
      writtenAtMs: 60,
    });
    expect(report.duties).to.deep.equal({
      read: { lastSuccessMs: 50, lastFailureMs: null },
      credit: { lastSuccessMs: 30, lastFailureMs: 10 },
      claim: { lastSuccessMs: 40, lastFailureMs: null },
    });
    expect(report.inbox).to.deep.equal({
      waiting: 2,
      oldestWaitingSeconds: FINAL_SECONDS + 10,
      waitingOn: "mark",
      markWaitSeconds: FINAL_SECONDS + 10,
      occupancy: 4,
      claimBook: { count: 1, capacity: 8_192, slots: 8_189 },
      refundFailing: null,
      creditsSent: 2,
      claimsMade: 1,
      refundsSent: 0,
      failures: 1,
      alerting: false,
    });
    expect(JSON.parse(JSON.stringify(report)).inbox.waiting).to.equal(2);
  });

  it("alerts once a record it read marked is not decided within the bound, timed from that read and not from the deposit, again every three minutes, and says when it ends", async () => {
    const records = deposits(1);
    const world = worldOf(records, { paused: true });
    records[0].time = NOW - 14_400n;
    const { io } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    const quiet = await round(io, memory, health, 0);
    expect(
      quiet.said,
      "a deposit four hours old just read marked",
    ).to.deep.equal([]);
    expect(quiet.outcome.healthy).to.equal(true);
    expect((await round(io, memory, health, 299_000)).outcome.healthy).to.equal(
      true,
    );
    const began = await round(io, memory, health, 300_000);
    expect(began.said).to.deep.equal([
      "ALERT inbox: record 1 has waited 300 s since this bot read it marked, while the exchange is paused: a credit or a claim is refused until the unpause",
    ]);
    expect(began.outcome.healthy).to.equal(false);
    expect(inboxHealthReport(health, memory, 300_000).inbox.alerting).to.equal(
      true,
    );
    expect((await round(io, memory, health, 400_000)).said).to.deep.equal([]);
    const repeat = await round(io, memory, health, 480_000);
    expect(repeat.said[0]).to.match(
      /^ALERT inbox: record 1 has waited 480 s since this bot read it marked, still, while the exchange is paused/,
    );
    world.paused = false;
    const credited = await round(io, memory, health, 490_000);
    expect(credited.said).to.deep.equal([
      "inbox_credit_v4 landed, naming record 1",
    ]);
    const ended = await round(io, memory, health, 491_000);
    expect(ended.said).to.deep.equal([
      "RECOVERED inbox: no marked record has waited 300 s or more to be decided, after about 191 s",
    ]);
    expect(ended.outcome.healthy).to.equal(true);
    expect(inboxHealthReport(health, memory, 491_000).inbox).to.deep.include({
      waiting: 0,
      oldestWaitingSeconds: null,
      alerting: false,
    });
  });

  it("keeps the ping and says no ALERT while a record waits only for its mark, shows how long in the health file, alerts past INBOX_MARK_ALERT_AFTER, and credits it once marked with no ALERT", async () => {
    const records = deposits(2);
    const world = worldOf(records, { creditAck: 0n });
    records[0].time = NOW - 600n;
    const { io } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    const waiting = await round(io, memory, health, 0);
    expect(waiting.said).to.deep.equal([]);
    expect(waiting.outcome.healthy).to.equal(true);
    expect(inboxHealthReport(health, memory, 0).inbox).to.deep.include({
      waitingOn: "mark",
      markWaitSeconds: 600,
      alerting: false,
    });
    world.now += 21_000n;
    const late = await round(io, memory, health, 21_000_000);
    expect(late.said).to.deep.equal([
      "ALERT inbox: record 1 has waited 21600 s for its mark on Solana: the inbox admin marks records with ack_inbox, and this bot holds no key that may",
    ]);
    expect(late.outcome.healthy).to.equal(false);
    world.creditAck = 2n;
    const marked = await round(io, memory, health, 21_001_000);
    expect(marked.said).to.deep.equal([
      "inbox_credit_v4 landed, naming records 1 to 2",
      "RECOVERED inbox: no record has waited 21600 s or more for its mark, after about 1 s",
    ]);
    expect(marked.outcome.healthy).to.equal(true);
    expect(
      inboxHealthReport(health, memory, 21_001_000).inbox.markWaitSeconds,
    ).to.equal(null);
  });

  it("raises an ALERT once the refund of the same record has failed for five minutes, naming the record, the depositor and the error, holds the ping while it stands, and says when it is paid", async () => {
    const records = deposits(2);
    records[0].state = RECORD_STATE.refundable;
    const world = worldOf(records);
    const depositor = records[0].depositor.toBase58();
    world.unpayable.add(depositor);
    const { io, calls } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    for (const nowMs of [0, 60_000, 120_000, 180_000, 240_000]) {
      const { said } = await round(io, memory, health, nowMs);
      expect(
        said.filter((line) => line.startsWith("ALERT")),
        `${nowMs}`,
      ).to.be.empty;
    }
    const failing = await round(io, memory, health, 300_000);
    expect(failing.said).to.include(
      `ALERT inbox: the refund of record 1 to ${depositor}'s associated token account has failed for 300 s: {"Custom":271} InboxWrongAccount. ` +
        "This bot pays only that account and creates none: pay it to another token account of the depositor's with ACTION=inbox-refund SEQ=1 TO=<that account> (docs/LAUNCH.md, step 25)",
    );
    const between = await round(io, memory, health, 301_000);
    expect(between.said, "no refund is due between retries").to.deep.equal([]);
    expect(between.outcome.healthy, "the ping is held").to.equal(false);
    expect(inboxHealthReport(health, memory, 301_000).inbox).to.deep.include({
      refundFailing: {
        seq: 1,
        depositor,
        seconds: 301,
        error: '{"Custom":271} InboxWrongAccount',
      },
      alerting: true,
    });
    world.unpayable.clear();
    const paid = await round(io, memory, health, 360_000);
    expect(paid.said).to.deep.equal([
      `record 1: refund_deposit paid ${AMOUNT} atoms back to ${depositor}`,
      "RECOVERED inbox: no refund has failed for 300 s or more, after about 60 s",
    ]);
    expect(paid.outcome.healthy).to.equal(true);
    expect(calls.refunds).to.have.length(7);
    expect(
      inboxHealthReport(health, memory, 360_000).inbox.refundFailing,
    ).to.equal(null);
  });

  it("shows the ring's occupancy in the health file, alerts once it reaches 64, where the sweep policy sweeps, and says when a release brings it under", async () => {
    const world = worldOf(deposits(63));
    const { io } = ioOf(world);
    const memory = freshMemory();
    const health = new Health("inbox-credit", "test");
    await untilQuiet(io, memory);
    const under = await round(io, memory, health);
    expect(under.said).to.deep.equal([]);
    expect(under.outcome.healthy).to.equal(true);
    expect(inboxHealthReport(health, memory, 0).inbox).to.deep.include({
      occupancy: 63,
      alerting: false,
    });
    const sixtyFourth = deposit(64);
    world.seated.add(keyOf(sixtyFourth));
    world.records.push(sixtyFourth);
    world.creditAck = 64n;
    const full = await round(io, memory, health, 1_000);
    expect(full.said).to.deep.equal([
      "inbox_credit_v4 landed, naming record 64",
      "ALERT inbox: 64 of the ring's 128 slots hold records not yet released, at or past the 64 at which the inbox admin sweeps (ACTION=inbox-sweep) and the refunds are paid; at 128 every deposit is refused",
    ]);
    expect(full.outcome.healthy).to.equal(false);
    expect(inboxHealthReport(health, memory, 1_000).inbox).to.deep.include({
      occupancy: 64,
      alerting: true,
    });
    expect((await round(io, memory, health, 2_000)).outcome.healthy).to.equal(
      false,
    );
    world.released = 40n;
    const swept = await round(io, memory, health, 3_000);
    expect(swept.said).to.deep.equal([
      "RECOVERED inbox: the ring holds fewer than 64 records not yet released, after about 2 s",
    ]);
    expect(swept.outcome.healthy).to.equal(true);
  });
});
