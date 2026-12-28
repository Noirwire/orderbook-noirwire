import { expect } from "chai";
import { readFileSync } from "node:fs";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  ACCOUNT_LEN,
  ACCOUNT_TAG,
  ATTACHED_EXITS,
  CORE4,
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  GROUP_CAPS,
  HEAP_MAX_ENTRIES,
  HOUSE_FIRST,
  INBOX_MODE,
  Instructions,
  InstructionsV4,
  LAYOUT_FROZEN,
  MARKET_STATUS,
  MAX_SEATS,
  MOVED_KIND,
  MIGRATION_STEP,
  MIGRATION_STEPS_ALL,
  MigrationInstructionsV4,
  NEW_CLAIMS,
  ORACLE_HEALTH,
  PROFIT_WAIT,
  PROGRAM_ID,
  RECORD_STATE,
  ROOT4_LEN,
  ROOT4_TAG,
  SESSIONS,
  decodeExchange,
  decodeRoot4,
  ledgerLen,
  packedMarks,
  wireTransaction,
  type InboxState,
  type MigrationState,
} from "../sdk/dist/index.js";
import {
  activateRefusal,
  censusCallSize,
  cursorStart,
  cursorStartText,
  freezeFacts,
  freezeRefusals,
  idsOf,
  instructionLines,
  ledgerFacts,
  movedAccounts,
  nextLayoutRequest,
  nextMove,
  recordShows,
  refusalText,
  rollupTransaction,
  unpauseRefusal,
  type FreezeFacts,
  type LedgerFacts,
  type Move,
} from "../ops/next-layouting";
import {
  INBOX_SKIP_WARNING,
  NEXT_ADMIN_ACTIONS,
  NEXT_ADMIN_HELP,
  gateNames,
  gatesAfter,
  houseRefusal,
  inboxModeRefusal,
  inboxSkipRefusal,
  limitsRefusal,
  markLines,
  markedUpTo,
  marksOf,
  nextAdminRequest,
  readinessRefusal,
  resumeCheckRefusal,
  sweepSeenRefusal,
  sweepUpTo,
  sweptAmount,
  viewReadOf,
  windDownNotice,
  windDownRefusal,
  type PendingRecord,
} from "../ops/next-admin-request";
import {
  NEXT_ADMIN_STEPS,
  finishingInstructions,
  nextAdminHelp,
} from "../ops/next-admin-steps";
import { growRequest, growthSteps } from "../ops/pool-supply";
import { keeperDepositInstruction, keeperViewRefusal } from "../ops/launch";
import { currentLayoutOnly, resumeNamed } from "../ops/administering";

const RISK_PAGES = 0b111_1111;
const POOL_PAGES = 0x01fe;

/** A fresh freeze of 2,048 seats with SOL and BTC as its perp markets. */
const frozen = (overrides: Partial<MigrationState> = {}): MigrationState => ({
  header: { tag: "nwmigrat", ready: true, marketId: 0, bump: 255 },
  freezes: 1,
  seats: 2_048,
  perps: 0b11,
  steps: 0,
  riskPages: 0,
  heaps: 0,
  exts: 0,
  markets: 0,
  poolPages: 0,
  sidecarRows: 0,
  counted: 0,
  booked: 0n,
  heapCapacity: Array(8).fill(0),
  pageCapacity: Array(8).fill(0),
  pageReserve: Array(8).fill(0),
  clearedTo: Array(8).fill(0),
  cleared: 0,
  finished: false,
  ...overrides,
});

const built = {
  steps: MIGRATION_STEPS_ALL & ~MIGRATION_STEP.meter,
  riskPages: RISK_PAGES,
  poolPages: POOL_PAGES,
  heaps: 0b11,
  exts: 0b11,
};

/** A root record's bytes with market `id`'s heap published at `steps` growth steps. */
function rootPublishing(published: Record<number, number>): Uint8Array {
  const data = new Uint8Array(ROOT4_LEN);
  data.set(new TextEncoder().encode(ROOT4_TAG));
  data[8] = 1;
  const view = new DataView(data.buffer);
  let ninth = 0n;
  for (const [id, steps] of Object.entries(published)) {
    data[192 + Number(id)] = steps & 0xff;
    if (steps > 0xff) ninth |= 1n << BigInt(id);
  }
  view.setBigUint64(248, ninth, true);
  return data;
}

describe("the root record's heap capacities", () => {
  it("are read past 255 growth steps, the ninth bit of each market at byte 248", () => {
    expect(HEAP_MAX_ENTRIES, "two entries a seat of 34,492 seats").to.equal(
      68_991,
    );
    const { heapCapacities } = decodeRoot4(
      rootPublishing({ 0: 84, 3: 256, 40: 352, 55: 255 }),
    );
    expect(heapCapacities[0]).to.equal(16_463);
    expect(heapCapacities[3]).to.equal(195 + 196 * 255);
    expect(heapCapacities[40]).to.equal(HEAP_MAX_ENTRIES);
    expect(heapCapacities[55]).to.equal(195 + 196 * 254);
    expect(heapCapacities[1]).to.equal(0);
  });
});

describe("the next-layout command", () => {
  it("drops every perp market's take profits and stop losses before any other step", () => {
    expect(nextMove(frozen())).to.deep.equal({
      step: "clear_triggers_v4",
      marketId: 0,
    });
    expect(nextMove(frozen({ cleared: 0b01 }))).to.deep.equal({
      step: "clear_triggers_v4",
      marketId: 1,
    });
    expect(nextMove(frozen({ cleared: 0b11 }))).to.deep.equal({
      step: "migrate_root_v4",
    });
  });

  it("counts once every account is built, then the meter, then the switch", () => {
    const counting = frozen({ cleared: 0b11, ...built });
    expect(nextMove(counting)).to.deep.equal({ step: "count_seats_v4" });
    const counted = { ...counting, counted: 2_048, finished: true };
    expect(nextMove(counted)).to.deep.equal({ step: "migrate_meter_v4" });
    expect(nextMove({ ...counted, steps: MIGRATION_STEPS_ALL })).to.deep.equal({
      step: "activate_layout_v4",
    });
  });

  it("reads the record again rather than sending a step again on a stale read", () => {
    const clear: Move = { step: "clear_triggers_v4", marketId: 0 };
    const before = frozen();
    expect(recordShows(clear, before, frozen())).to.equal(false);
    const moved = frozen({ clearedTo: [32, 0, 0, 0, 0, 0, 0, 0] });
    expect(recordShows(clear, before, moved)).to.equal(true);
    const count: Move = { step: "count_seats_v4" };
    expect(recordShows(count, before, frozen({ counted: 1_024 }))).to.equal(
      true,
    );
    expect(recordShows(count, before, before)).to.equal(false);
    const growth: Move[] = [
      { step: "migrate_pool_page_v4", page: 1 },
      { step: "migrate_sidecar_v4" },
      { step: "migrate_heap_v4", marketId: 0 },
    ];
    for (const move of growth) {
      expect(recordShows(move, before, before), move.step).to.equal(true);
    }
  });

  it("narrows a refused census call to one seat until the end of the refused call", () => {
    expect(censusCallSize(0, COUNT_SEATS_PER_CALL, 0)).to.equal(
      COUNT_SEATS_PER_CALL,
    );
    expect(censusCallSize(1_024, COUNT_SEATS_PER_CALL, 2_048)).to.equal(1);
    expect(censusCallSize(2_047, COUNT_SEATS_PER_CALL, 2_048)).to.equal(1);
    expect(censusCallSize(2_048, COUNT_SEATS_PER_CALL, 2_048)).to.equal(
      COUNT_SEATS_PER_CALL,
    );
  });

  it("names each of the move's refusals by the program's number", () => {
    expect(refusalText(6_280)).to.equal("MigrationNotPaused (6280)");
    expect(refusalText(6_283)).to.equal("MigrationSeatUnconvertible (6283)");
    expect(refusalText(6_293)).to.equal("MigrationInboxMoved (6293)");
    expect(refusalText(6_332), "a number no longer used").to.equal(
      "error 6332",
    );
    expect(refusalText(6_101)).to.equal("error 6101");
    expect(refusalText(null)).to.equal("an error with no program number");
  });

  it("prints in a dry run only the instruction's public parts", () => {
    const admin = Keypair.generate();
    const instruction = new MigrationInstructionsV4().clearTriggers(
      admin.publicKey,
      0,
    );
    const lines = instructionLines(instruction);
    expect(lines).to.have.length(instruction.keys.length + 2);
    expect(lines[1]).to.equal(`account 0 ${admin.publicKey.toBase58()} signer`);
    const secret = Buffer.from(admin.secretKey).toString("hex");
    for (const line of lines) {
      expect(line).to.not.contain(secret.slice(0, 16));
    }
  });

  it("refuses POOL_SLOTS, an action without APPLY and a CAP that is not a whole number", () => {
    expect(() => nextLayoutRequest({ POOL_SLOTS: "4400" })).to.throw(
      /POOL_SLOTS is not read/,
    );
    expect(() => nextLayoutRequest({ ACTIVATE: "yes" })).to.throw(
      /APPLY=yes too/,
    );
    expect(nextLayoutRequest({ ABORT: "yes" })).to.include({
      apply: false,
      abort: true,
    });
    expect(() => nextLayoutRequest({ APPLY: "yes", CAP: "1.5" })).to.throw(
      /CAP is 1.5/,
    );
    expect(nextLayoutRequest({ APPLY: "yes", CAP: "9" })).to.deep.equal({
      apply: true,
      activate: false,
      abort: false,
      close: false,
      cap: 9n,
      countPerCall: COUNT_SEATS_PER_CALL,
    });
  });

  it("closes after an abort every account the move can have created, and nothing with a switch or an abort", () => {
    expect(nextLayoutRequest({ CLOSE: "yes" })).to.include({
      apply: false,
      close: true,
    });
    for (const other of [{ ABORT: "yes" }, { ACTIVATE: "yes" }]) {
      expect(() =>
        nextLayoutRequest({ APPLY: "yes", CLOSE: "yes", ...other }),
      ).to.throw(/CLOSE=yes .* together/);
    }
    const accounts = movedAccounts([0, 3]);
    expect(accounts).to.have.length(26);
    expect(accounts.slice(-4)).to.deep.equal([
      [MOVED_KIND.heap, 0],
      [MOVED_KIND.marketExt, 0],
      [MOVED_KIND.heap, 3],
      [MOVED_KIND.marketExt, 3],
    ]);
    expect(
      new Set(accounts.map(([kind]) => kind)),
      "every kind",
    ).to.have.length(Object.keys(MOVED_KIND).length);
  });

  it("switches only from a run that starts frozen with every step done, so the decide step always comes first", () => {
    const done = frozen({
      cleared: 0b11,
      ...built,
      steps: MIGRATION_STEPS_ALL,
      counted: 2_048,
      finished: true,
    });
    expect(activateRefusal(true, nextMove(done))).to.equal(null);
    expect(activateRefusal(false, null)).to.match(/run with APPLY=yes alone/);
    expect(activateRefusal(true, nextMove(frozen()))).to.match(
      /every step is done/,
    );
    const metered = {
      ...done,
      steps: MIGRATION_STEPS_ALL & ~MIGRATION_STEP.meter,
    };
    expect(activateRefusal(true, nextMove(metered))).to.not.equal(null);
  });
});

/** A ledger account's bytes as the rollup's port serves them: its header, then empty seats. */
function ledgerBytes(seats: number, openSeats: number, reconcileCursor = 0) {
  const data = new Uint8Array(ledgerLen(seats));
  data.set(new TextEncoder().encode(ACCOUNT_TAG.ledger));
  const view = new DataView(data.buffer);
  view.setUint32(16, openSeats, true);
  view.setUint32(28, reconcileCursor, true);
  return data;
}

describe("the freeze check the preflight and the move share", () => {
  const live = (ledger: LedgerFacts | null, paused = true): FreezeFacts => ({
    layout: EXCHANGE_LAYOUT,
    paused,
    seatCapacity: 8_192,
    ledger,
  });
  const idle = { seats: 8_192, openSeats: 900, reconcileCursor: 0 };

  it("reads the ledger's header from the port's bytes, and nothing from bytes that are not a ledger", () => {
    expect(ledgerFacts(ledgerBytes(8_192, 900, 17))).to.deep.equal({
      seats: 8_192,
      openSeats: 900,
      reconcileCursor: 17,
    });
    expect(ledgerFacts(null)).to.equal(null);
    expect(
      ledgerFacts(new Uint8Array(ledgerLen(8_192))),
      "zeros where the ledger is sealed",
    ).to.equal(null);
    expect(ledgerFacts(new Uint8Array(100))).to.equal(null);
  });

  it("passes a paused ledger of any size the program allows, 8,192 seats and the most", () => {
    expect(freezeRefusals(live(idle))).to.deep.equal([]);
    expect(
      freezeRefusals({
        ...live({ ...idle, seats: MAX_SEATS }),
        seatCapacity: MAX_SEATS,
      }),
    ).to.deep.equal([]);
    expect(
      freezeRefusals(live(null)),
      "a sealed ledger the endpoint does not serve",
    ).to.deep.equal([]);
  });

  it("asks for the pause alone when the pause is all the freeze waits for", () => {
    expect(freezeRefusals(live(idle, false))).to.deep.equal([
      "the exchange is not paused: pause it first (make mainnet-pause APPLY=yes)",
    ]);
  });

  it("names a sweep under way and an unfinished ledger before the pause", () => {
    const refusals = freezeRefusals(
      live({ seats: 6_000, openSeats: 900, reconcileCursor: 17 }, false),
    );
    expect(refusals).to.have.length(3);
    expect(refusals[0]).to.match(
      /sweep is under way at seat 17 \(MigrationLedgerBusy\)/,
    );
    expect(refusals[1]).to.match(
      /holds 6000 seats, not the exchange's capacity of 8192 \(MigrationMarketMismatch\)/,
    );
    expect(refusals[2]).to.match(/not paused/);
  });

  it("names an exchange that is frozen or already moved", () => {
    expect(
      freezeRefusals({ ...live(idle), layout: LAYOUT_FROZEN })[0],
    ).to.match(/frozen: the move is under way/);
    expect(
      freezeRefusals({ ...live(idle), layout: EXCHANGE_LAYOUT_NEXT })[0],
    ).to.match(/nothing to move/);
  });

  it("is the one check of the move's run and of the preflight, which loads no key and sends nothing", () => {
    const move = readFileSync("ops/next-layout.ts", "utf8");
    const preflight = readFileSync("ops/next-layout-preflight.ts", "utf8");
    for (const source of [move, preflight]) {
      expect(source).to.include("freezeRefusals(");
      expect(source).to.include("freezeFacts(exchange, ledger");
      expect(source).to.include("cursorStartText(");
    }
    expect(move).to.not.include("pause it first");
    for (const sending of [
      "send(",
      "sendTransaction",
      "sendRawTransaction",
      "Keypair",
      "adminSigner",
      "KEYFILE",
    ]) {
      expect(preflight, sending).to.not.include(sending);
    }
  });

  it("reads a local exchange's recorded bytes: 2,048 seats, two perps, waiting only for the pause", () => {
    const recorded = JSON.parse(
      readFileSync("tests/fixtures/exchange-before-the-move.json", "utf8"),
    );
    const bytes = Buffer.from(recorded.exchange, "base64");
    const ledger = new Uint8Array(recorded.ledgerLen);
    ledger.set(Buffer.from(recorded.ledgerHeader, "base64"));
    const exchange = decodeExchange(bytes);
    expect([
      exchange.layout,
      exchange.seatCapacity,
      idsOf(exchange.perpMarkets),
    ]).to.deep.equal([EXCHANGE_LAYOUT, 2_048, [0, 1]]);
    const facts = freezeFacts(exchange, ledger);
    expect(facts.ledger).to.deep.equal({
      seats: 2_048,
      openSeats: 2,
      reconcileCursor: 0,
    });
    expect(freezeRefusals(facts)).to.deep.equal([
      "the exchange is not paused: pause it first (make mainnet-pause APPLY=yes)",
    ]);
    const pausedAt = 8 + 1 + 32 + 1 + 32 + 32;
    const paused = decodeExchange(
      bytes.map((byte, at) => (at === pausedAt ? 1 : byte)),
    );
    expect(paused.paused).to.equal(true);
    expect(freezeRefusals(freezeFacts(paused, ledger))).to.deep.equal([]);
    expect(freezeRefusals(freezeFacts(paused, null))).to.deep.equal([]);
  });
});

/** An inbox's decoded state, `nextSeq - 1` deposits of one unit each, as `overrides` says. */
const inboxWith = (
  overrides: Partial<InboxState> & { nextSeq: bigint },
): InboxState => ({
  ready: true,
  sweptSeq: 0n,
  creditAck: 0n,
  released: 0n,
  depositedTotal: 0n,
  creditedTotal: 0n,
  refundedTotal: 0n,
  sweptTotal: 0n,
  minDeposit: 1n,
  capacity: 128,
  open: true,
  admin: PublicKey.default,
  sweepOwner: PublicKey.default,
  mint: PublicKey.default,
  records: [],
  ...overrides,
});

const recordsFrom = (first: bigint, last: bigint, state: number) =>
  Array.from({ length: Number(last - first + 1n) }, (_, nth) => ({
    seq: first + BigInt(nth),
    depositor: PublicKey.default,
    amount: 1_000_000n,
    time: 0n,
    state,
  }));

describe("where the deposit cursor starts", () => {
  it("starts at record 1 with no inbox, and while the ring has not lapped, whatever was swept or refunded", () => {
    expect(cursorStart(null)).to.deep.equal({
      nextSeq: 1n,
      owedBeforeWindow: 0n,
    });
    const released = inboxWith({
      nextSeq: 4n,
      creditAck: 3n,
      sweptSeq: 1n,
      released: 2n,
      creditedTotal: 1_000_000n,
      sweptTotal: 1_000_000n,
      records: [
        ...recordsFrom(1n, 1n, RECORD_STATE.credited),
        ...recordsFrom(2n, 2n, RECORD_STATE.refunded),
        ...recordsFrom(3n, 3n, RECORD_STATE.refundable),
      ],
    });
    expect(cursorStart(released)).to.deep.equal({
      nextSeq: 1n,
      owedBeforeWindow: 0n,
    });
    expect(cursorStartText(released)).to.equal(
      "the cursor starts at record 1; 2 records released, none of them owed to a seat",
    );
  });

  it("starts at the window once the ring lapped past refunds alone, and behind it past a record bound for credit", () => {
    const refundsOnly = inboxWith({
      nextSeq: 200n,
      creditAck: 199n,
      sweptSeq: 71n,
      released: 71n,
      creditedTotal: 3_000_000n,
      records: [
        ...recordsFrom(72n, 74n, RECORD_STATE.credited),
        ...recordsFrom(75n, 199n, RECORD_STATE.refundable),
      ],
    });
    expect(cursorStart(refundsOnly)).to.deep.equal({
      nextSeq: 72n,
      owedBeforeWindow: 0n,
    });
    const owed = { ...refundsOnly, creditedTotal: 5_000_000n };
    expect(cursorStart(owed)).to.deep.equal({
      nextSeq: 1n,
      owedBeforeWindow: 2_000_000n,
    });
    expect(cursorStartText(owed)).to.match(
      /^ALERT: 2000000 atoms bound for credit left the ring.*ACTION=inbox-skip/,
    );
  });
});

describe("the pause command", () => {
  const instructions = new Instructions(PROGRAM_ID);
  const everyExtension = Array.from({ length: 56 }, (_, id) => id);
  const named = resumeNamed(PROGRAM_ID, EXCHANGE_LAYOUT_NEXT, everyExtension);
  const latest = {
    blockhash: PublicKey.default.toBase58(),
    lastValidBlockHeight: 0,
  };

  it("builds and signs the unpause that names the root record and 56 extensions, which one base-chain packet cannot hold", () => {
    expect(named).to.have.length(57);
    const admin = Keypair.generate();
    const setPaused = instructions.setPaused(admin.publicKey, false, named);
    expect(() =>
      wireTransaction([setPaused], admin, [], latest, "baseChain", "legacy"),
    ).to.throw(/too large/);
    const raw = rollupTransaction(setPaused, admin, latest);
    expect(raw.length).to.be.above(1_232);
    expect(unpauseRefusal(instructions, named)).to.equal(null);
  });

  it("refuses a pause whose unpause could not be built", () => {
    const tooMany = Array.from(
      { length: 300 },
      () => Keypair.generate().publicKey,
    );
    expect(unpauseRefusal(instructions, tooMany)).to.match(
      /could not be undone from here/,
    );
  });
});

describe("the admin command of the next layout", () => {
  it("reads each step with its figures, and sends only on APPLY=yes", () => {
    expect(
      nextAdminRequest({ ACTION: "features", OPEN: "new_claims" }),
    ).to.deep.equal({
      action: "features",
      apply: false,
      open: NEW_CLAIMS,
      close: 0,
    });
    expect(
      nextAdminRequest({
        ACTION: "features",
        CLOSE: "attached_exits, sessions",
        APPLY: "yes",
      }),
    ).to.deep.equal({
      action: "features",
      apply: true,
      open: 0,
      close: ATTACHED_EXITS | SESSIONS,
    });
    expect(
      nextAdminRequest({
        ACTION: "features",
        CLOSE: "group_caps, profit_wait, house_first",
      }),
      "the loss bounds' bits by name",
    ).to.deep.equal({
      action: "features",
      apply: false,
      open: 0,
      close: GROUP_CAPS | PROFIT_WAIT | HOUSE_FIRST,
    });
    expect(
      nextAdminRequest({
        ACTION: "update-market",
        MARKET: "0",
        MM_BPS: "600",
        APPLY: "yes",
      }),
    ).to.deep.equal({
      action: "update-market",
      apply: true,
      marketId: 0,
      openInterestCap: null,
      positionCap: null,
      maxPriceAge: null,
      imBps: null,
      mmBps: 600,
    });
    expect(
      nextAdminRequest({
        ACTION: "market-status",
        MARKET: "3",
        STATUS: "reduce-only",
      }),
    ).to.deep.equal({
      action: "market-status",
      apply: false,
      marketId: 3,
      status: "reduce-only",
    });
    expect(
      nextAdminRequest({
        ACTION: "create-market",
        MARKET: "1",
        OPEN_INTEREST_CAP: "5000",
      }),
    ).to.deep.equal({
      action: "create-market",
      apply: false,
      marketId: 1,
      openInterestCap: 5000n,
    });
    expect(nextAdminRequest({ ACTION: "heap", MARKET: "40" })).to.deep.equal({
      action: "heap",
      apply: false,
      marketId: 40,
    });
    expect(
      nextAdminRequest({ ACTION: "market-ext", MARKET: "1", APPLY: "yes" }),
    ).to.deep.equal({ action: "market-ext", apply: true, marketId: 1 });
    expect(nextAdminRequest({ ACTION: "custody-cap", CAP: "0" })).to.deep.equal(
      { action: "custody-cap", apply: false, cap: 0n, stage: null },
    );
    const depositor = Keypair.generate().publicKey.toBase58();
    expect(
      nextAdminRequest({ ACTION: "inbox-skip", DEPOSITOR: depositor }),
    ).to.deep.equal({ action: "inbox-skip", apply: false, depositor });
    expect(
      nextAdminRequest({
        ACTION: "sizing",
        KEEPER_STEPS: "3",
        GAPS: "2000, 1200, 1000",
        SHARES: "4000,4000,2000",
      }),
    ).to.deep.equal({
      action: "sizing",
      apply: false,
      settings: {
        keeperSteps: 3,
        gapBps: [2_000, 1_200, 1_000],
        shareBps: [4_000, 4_000, 2_000],
      },
    });
  });

  it("refuses sizing settings the program would refuse, before anything is sent", () => {
    const sizing = (over: Record<string, string>) =>
      nextAdminRequest({
        ACTION: "sizing",
        KEEPER_STEPS: "3",
        GAPS: "2000,1200,1000",
        SHARES: "4000,4000,2000",
        ...over,
      });
    expect(() => sizing({ KEEPER_STEPS: "7" })).to.throw(
      /outside the program's bounds/,
    );
    expect(() => sizing({ GAPS: "499,1200,1000" })).to.throw(
      /outside the program's bounds/,
    );
    expect(() => sizing({ SHARES: "4000,4000,2001" })).to.throw(
      /outside the program's bounds/,
    );
    expect(() => sizing({ GAPS: "2000,1200" })).to.throw(/three numbers/);
    expect(() => sizing({ SHARES: "4000,x,2000" })).to.throw(/SHARES is x/);
  });

  it("reads the loss settings, the insurance spend to clear and the session key, and refuses what the program would", () => {
    const loss = (over: Record<string, string>) =>
      nextAdminRequest({
        ACTION: "loss-settings",
        PROFIT_WAIT: "3600",
        DEAD_AFTER: "0",
        ...over,
      });
    expect(loss({})).to.deep.equal({
      action: "loss-settings",
      apply: false,
      settings: { profitWait: 3_600, deadAfter: 0 },
    });
    expect(() => loss({ PROFIT_WAIT: "604801" })).to.throw(
      /outside the program's bounds/,
    );
    expect(() => loss({ DEAD_AFTER: "3599" })).to.throw(
      /outside the program's bounds/,
    );
    expect(
      nextAdminRequest({ ACTION: "insurance-spent", MARKET: "3" }),
    ).to.deep.equal({ action: "insurance-spent", apply: false, marketId: 3 });
    const authority = Keypair.generate().publicKey.toBase58();
    expect(
      nextAdminRequest({
        ACTION: "session-authority",
        AUTHORITY: authority,
        APPLY: "yes",
      }),
    ).to.deep.equal({ action: "session-authority", apply: true, authority });
    expect(() =>
      nextAdminRequest({ ACTION: "session-authority", AUTHORITY: "nobody" }),
    ).to.throw(
      /Set AUTHORITY to the public key of the session key, not nobody/,
    );
  });

  it("refuses an unknown step, a bit no feature uses, a missing figure and an APPLY that is not yes", () => {
    expect(() => nextAdminRequest({})).to.throw(/Set ACTION to one of/);
    expect(() => nextAdminRequest({ ACTION: "freeze" })).to.throw(/not freeze/);
    expect(() => nextAdminRequest({ ACTION: "features", GATES: "3" })).to.throw(
      /GATES is not read/,
    );
    expect(() => nextAdminRequest({ ACTION: "features" })).to.throw(
      /Set OPEN=<a feature> or CLOSE/,
    );
    expect(() =>
      nextAdminRequest({ ACTION: "features", OPEN: "core" }),
    ).to.throw(/names core, which is not a feature/);
    expect(() =>
      nextAdminRequest({ ACTION: "features", OPEN: "toString" }),
    ).to.throw(/not a feature/);
    expect(() =>
      nextAdminRequest({ ACTION: "features", OPEN: "core4,new_claims" }),
    ).to.throw(/OPEN names one feature a run/);
    expect(() =>
      nextAdminRequest({
        ACTION: "features",
        OPEN: "sessions",
        CLOSE: "sessions",
      }),
    ).to.throw(/name the same feature/);
    expect(() =>
      nextAdminRequest({ ACTION: "update-market", MARKET: "0" }),
    ).to.throw(/Set OPEN_INTEREST_CAP/);
    expect(() =>
      nextAdminRequest({ ACTION: "update-market", MARKET: "0", MM_BPS: "1.5" }),
    ).to.throw(/MM_BPS is 1.5/);
    expect(() =>
      nextAdminRequest({
        ACTION: "market-status",
        MARKET: "56",
        STATUS: "paused",
      }),
    ).to.throw(/MARKET is 56/);
    expect(() =>
      nextAdminRequest({
        ACTION: "create-market",
        MARKET: "40",
        OPEN_INTEREST_CAP: "1",
      }),
    ).to.throw(/not a launch market/);
    expect(() =>
      nextAdminRequest({ ACTION: "market-ext", MARKET: "40" }),
    ).to.throw(/not a launch market/);
    expect(() =>
      nextAdminRequest({
        ACTION: "create-market",
        MARKET: "1",
        OPEN_INTEREST_CAP: "0",
      }),
    ).to.throw(/a cap above zero/);
    expect(() => nextAdminRequest({ ACTION: "inbox-skip" })).to.throw(
      /Set DEPOSITOR/,
    );
    expect(() =>
      nextAdminRequest({ ACTION: "custody-cap", CAP: "1", APPLY: "true" }),
    ).to.throw(/APPLY is true/);
  });

  it("names the gates by the contract's feature names in bit order", () => {
    expect(gateNames(0)).to.deep.equal([]);
    expect(gateNames(0b11_1101_1111)).to.deep.equal([
      "core4",
      "new_claims",
      "attached_exits",
      "new_funding",
      "isolated_margin",
      "vault",
      "shared_budget",
      "inbox_credit",
      "sessions",
    ]);
    expect(gateNames(1 << 10)).to.deep.equal(["sizing"]);
  });

  it("changes only the bits a run names, so a typo never closes a feature it did not name", () => {
    const open = CORE4 | NEW_CLAIMS | SESSIONS;
    expect(gatesAfter(open, { open: ATTACHED_EXITS, close: 0 })).to.equal(
      open | ATTACHED_EXITS,
    );
    expect(gatesAfter(open, { open: 0, close: SESSIONS })).to.equal(
      CORE4 | NEW_CLAIMS,
    );
    expect(gatesAfter(open, { open: 0, close: ATTACHED_EXITS })).to.equal(open);
  });
});

describe("the admin command's steps after the switch", () => {
  const owner = Keypair.generate().publicKey.toBase58();
  const sweepTo = Keypair.generate().publicKey.toBase58();

  it("reads the access lists, the insurance, the house seat's budget and the inbox, and refuses a figure that is not plainly given", () => {
    expect(
      nextAdminRequest({
        ACTION: "market-access",
        MARKET: "2",
        MAKERS: "listed",
        TAKERS: "open",
      }),
    ).to.deep.equal({
      action: "market-access",
      apply: false,
      marketId: 2,
      makersListed: true,
      takersListed: false,
    });
    expect(
      nextAdminRequest({
        ACTION: "seat-access",
        OWNER: owner,
        TAKER_MARKETS: "0, 3",
        BLOCKED: "no",
        APPLY: "yes",
      }),
    ).to.deep.equal({
      action: "seat-access",
      apply: true,
      owner,
      takerMarkets: 0b1001n,
      blocked: false,
    });
    expect(
      nextAdminRequest({
        ACTION: "seat-access",
        OWNER: owner,
        TAKER_MARKETS: "none",
        BLOCKED: "yes",
      }),
    ).to.include({ takerMarkets: 0n, blocked: true });
    expect(
      nextAdminRequest({ ACTION: "fund-insurance", AMOUNT: "25000" }),
    ).to.deep.equal({ action: "fund-insurance", apply: false, usdc: 25_000n });
    expect(
      nextAdminRequest({
        ACTION: "shared-budget",
        SEAT: "7",
        SHOW_CAP: "500000000",
      }),
    ).to.deep.equal({
      action: "shared-budget",
      apply: false,
      seat: 7,
      showCap: 500_000_000n,
    });
    expect(
      nextAdminRequest({
        ACTION: "inbox-setup",
        SWEEP_TO: sweepTo,
        MIN_DEPOSIT: "1000000",
      }),
    ).to.deep.equal({
      action: "inbox-setup",
      apply: false,
      sweepTo,
      minDeposit: 1_000_000n,
    });
    expect(
      nextAdminRequest({ ACTION: "inbox", OPEN: "yes", MIN_DEPOSIT: "1" }),
    ).to.deep.equal({
      action: "inbox",
      apply: false,
      open: true,
      minDeposit: 1n,
    });

    const refusals: [Record<string, string>, RegExp][] = [
      [{ ACTION: "market-access", MARKET: "2", MAKERS: "on" }, /MAKERS/],
      [
        {
          ACTION: "market-access",
          MARKET: "9",
          MAKERS: "listed",
          TAKERS: "open",
        },
        /ids 0 to 7/,
      ],
      [
        {
          ACTION: "seat-access",
          OWNER: owner,
          TAKER_MARKETS: "8",
          BLOCKED: "no",
        },
        /ids 0 to 7/,
      ],
      [{ ACTION: "seat-access", OWNER: owner, TAKER_MARKETS: "0" }, /BLOCKED/],
      [
        {
          ACTION: "seat-access",
          OWNER: "nobody",
          TAKER_MARKETS: "0",
          BLOCKED: "no",
        },
        /OWNER/,
      ],
      [{ ACTION: "fund-insurance", AMOUNT: "0" }, /above zero/],
      [{ ACTION: "fund-insurance", AMOUNT: "1.5" }, /whole number/],
      [{ ACTION: "shared-budget", SEAT: "7", SHOW_CAP: "0" }, /above zero/],
      [
        { ACTION: "inbox-setup", SWEEP_TO: sweepTo, MIN_DEPOSIT: "0" },
        /at least 1/,
      ],
      [{ ACTION: "inbox", OPEN: "maybe", MIN_DEPOSIT: "1" }, /OPEN/],
    ];
    for (const [settings, refusal] of refusals) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }
  });

  it("resumes a market only against an outside price it is given, read as the market's quote atoms per lot", () => {
    expect(
      nextAdminRequest({
        ACTION: "market-status",
        MARKET: "4",
        STATUS: "active",
        REFERENCE: "180.25",
      }),
    ).to.deep.equal({
      action: "market-status",
      apply: false,
      marketId: 4,
      status: "active",
      reference: { price: 18_025n, expo: -2 },
    });
    expect(() =>
      nextAdminRequest({
        ACTION: "market-status",
        MARKET: "4",
        STATUS: "active",
      }),
    ).to.throw(/REFERENCE=<the price in USD of one whole base token/);

    const lot = { baseLot: 10_000_000n, baseDecimals: 9, quoteDecimals: 6 };
    const facts = {
      mark: 1_802_500n,
      ageSeconds: 5n,
      maxPriceAge: 60n,
      oracleHealth: ORACLE_HEALTH.healthy,
    };
    const reference = { price: 18_025n, expo: -2 };
    expect(resumeCheckRefusal(facts, reference, lot)).to.equal(null);
    expect(
      resumeCheckRefusal({ ...facts, mark: 1_830_000n }, reference, lot),
    ).to.match(
      /^The mark 1830000 is 153 bp from the outside price, 1802500 quote atoms a lot: more than 100 bp/,
    );
    expect(
      resumeCheckRefusal({ ...facts, mark: 18_025_000n }, reference, lot),
      "a decimal slip",
    ).to.match(/ 90000 bp /);
    expect(
      resumeCheckRefusal({ ...facts, ageSeconds: 61n }, reference, lot),
    ).to.match(/61 s old, past its max price age of 60 s/);
    expect(
      resumeCheckRefusal(
        { ...facts, oracleHealth: ORACLE_HEALTH.dislocated },
        reference,
        lot,
      ),
    ).to.match(/price incident is open/);
  });

  it("resumes a market only once it has its heap and its extension", () => {
    expect(readinessRefusal(4, true, 16_463)).to.equal(null);
    expect(readinessRefusal(4, false, 16_463)).to.equal(
      "Market 4 has no extension, so it could not be closed for a session or given funding: give it one first with ACTION=market-ext MARKET=4.",
    );
    expect(readinessRefusal(4, true, 0)).to.equal(
      "Market 4 has no trigger heap, so no take profit or stop loss could be set on it: create it first with ACTION=heap MARKET=4.",
    );
    expect(
      readFileSync("ops/next-admin-steps.ts", "utf8").replace(/\s+/g, " "),
    ).to.include(
      "readinessRefusal( request.marketId, ctx.withExt(request.marketId), ctx.root.heapCapacities[request.marketId] ?? 0, )",
    );
  });

  it("refuses limits that make no sense, a margin change the program would refuse, and a cap more than doubled unless OVERRIDE=yes", () => {
    const kept = {
      openInterestCap: 10_000n,
      positionCap: 2_000n,
      maxPriceAge: 60n,
      imBps: 2_000,
      mmBps: 1_000,
    };
    const restricted = { active: false, exchangePaused: false };
    const refusal = (
      change: Partial<typeof kept>,
      at = restricted,
      override = false,
    ) => limitsRefusal(kept, { ...kept, ...change }, at, override);
    expect(refusal({ positionCap: 1_000n })).to.equal(null);
    expect(refusal({ mmBps: 1_100 })).to.equal(null);
    expect(refusal({ mmBps: 900, imBps: 1_800 })).to.equal(null);
    expect(refusal({ openInterestCap: 0n })).to.match(/open interest cap of 0/);
    expect(refusal({ positionCap: 10_001n })).to.match(
      /above the open interest cap/,
    );
    expect(refusal({ positionCap: 0n })).to.match(/position cap of 0/);
    expect(refusal({ maxPriceAge: 0n })).to.match(/1 to 86400/);
    expect(refusal({ maxPriceAge: 86_401n })).to.match(/1 to 86400/);
    expect(refusal({ imBps: 1_000 })).to.match(
      /initial margin .* above the maintenance/,
    );
    expect(refusal({ mmBps: 0 })).to.match(/maintenance margin of 0/);
    expect(refusal({ imBps: 10_001 })).to.match(/at most 10000/);
    expect(refusal({ mmBps: 1_101 })).to.match(/100 bp a restriction/);
    expect(
      refusal({ mmBps: 1_100 }, { active: true, exchangePaused: false }),
    ).to.match(/ACTION=market-status MARKET=<id> STATUS=reduce-only/);
    expect(
      refusal({ mmBps: 1_100 }, { active: false, exchangePaused: true }),
    ).to.match(
      /while the exchange is paused.*no seat can add margin or reduce/,
    );
    expect(
      refusal({ mmBps: 900 }, { active: false, exchangePaused: true }),
    ).to.equal(null);
    expect(refusal({ openInterestCap: 20_001n })).to.match(
      /more than doubles.*OVERRIDE=yes/,
    );
    expect(refusal({ openInterestCap: 20_001n }, restricted, true)).to.equal(
      null,
    );
    expect(refusal({ openInterestCap: 20_000n })).to.equal(null);
  });

  it("finishes a created market restricted to paused in the same transaction that finalises it", () => {
    const next = new InstructionsV4(PROGRAM_ID);
    const admin = Keypair.generate().publicKey;
    const steps = finishingInstructions(PROGRAM_ID, admin, 4, false);
    expect(steps.map((step) => step.data.toString("hex"))).to.deep.equal([
      next.finalizeMarket(admin, 4).data.toString("hex"),
      next
        .restrictMarket(admin, 4, MARKET_STATUS.paused, false)
        .data.toString("hex"),
    ]);
  });

  it("reads every step back after sending it", () => {
    expect(Object.keys(NEXT_ADMIN_STEPS).sort()).to.deep.equal(
      [...NEXT_ADMIN_ACTIONS].sort(),
    );
    for (const action of NEXT_ADMIN_ACTIONS) {
      expect(NEXT_ADMIN_STEPS[action].readBack, action).to.be.a("function");
    }
    const admin = readFileSync("ops/next-admin.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    expect(admin).to.include("await until(");
    expect(admin.indexOf("adminSigner(")).to.be.greaterThan(
      admin.indexOf("console.log(DRY_RUN_LINE)"),
    );
  });

  it("refuses the unpause on the next layout while the house seat has no shared budget, so a maker quotes once trading opens", () => {
    expect(houseRefusal(EXCHANGE_LAYOUT, null)).to.equal(null);
    expect(houseRefusal(EXCHANGE_LAYOUT_NEXT, { houseSeat: 3 })).to.equal(null);
    expect(houseRefusal(EXCHANGE_LAYOUT_NEXT, { houseSeat: null })).to.match(
      /no house seat with a shared budget.*make mainnet-next-admin ACTION=shared-budget SEAT=<the house maker's seat> SHOW_CAP=<atoms>/,
    );
    expect(houseRefusal(EXCHANGE_LAYOUT_NEXT, null)).to.match(/root record/);
    const pause = readFileSync("ops/pause.ts", "utf8");
    expect(pause).to.include("houseRefusal(");
  });

  it("grows a pool page up to TO_SLOTS in steps of at most 80, so a run stopped half way is sent again safely", () => {
    expect(growthSteps(100, 300)).to.deep.equal([80, 80, 40]);
    expect(growthSteps(300, 300)).to.deep.equal([]);
    expect(growthSteps(320, 300)).to.deep.equal([]);
    expect(
      growRequest({ PAGE: "2", TO_SLOTS: "400", APPLY: "yes" }),
    ).to.deep.equal({ page: 2, slots: 80, toSlots: 400, apply: true });
    expect(() =>
      growRequest({ PAGE: "2", TO_SLOTS: "400", SLOTS: "5" }),
    ).to.throw(/SLOTS or TO_SLOTS, not both/);
    expect(() => growRequest({ PAGE: "2", TO_SLOTS: "40000" })).to.throw(
      /TO_SLOTS is 40000/,
    );
    const pages = readFileSync("ops/pool-pages.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    expect(pages.indexOf("adminSigner(")).to.be.greaterThan(
      pages.indexOf("console.log(DRY_RUN_LINE)"),
    );
  });

  it("sends the current layout's admin tools to the admin command's step once the next layout is active", () => {
    expect(currentLayoutOnly(EXCHANGE_LAYOUT, "market-status")).to.equal(null);
    expect(currentLayoutOnly(EXCHANGE_LAYOUT_NEXT, "market-status")).to.equal(
      "The next layout is active, where this command's call is refused: use make mainnet-next-admin ACTION=market-status instead. Nothing was sent.",
    );
    for (const [file, action] of [
      ["ops/market-status.ts", "market-status"],
      ["ops/update-market.ts", "update-market"],
      ["ops/access.ts", "market-access"],
    ]) {
      expect(readFileSync(file, "utf8"), file).to.include(
        `currentLayoutOnly(exchange.layout, "${action}")`,
      );
    }
  });

  it("tops up a keeper's seat with the next layout's deposit there, and opens a further keeper's view through the gate first", () => {
    const next = new InstructionsV4(PROGRAM_ID);
    const wallet = Keypair.generate().publicKey;
    const keeper = Keypair.generate().publicKey;
    const from = Keypair.generate().publicKey;
    const token = {
      mint: Keypair.generate().publicKey,
      custodyNonce: 0n,
    };
    const on = { instructions: new Instructions(PROGRAM_ID) };
    const sent = keeperDepositInstruction(on, EXCHANGE_LAYOUT_NEXT, {
      wallet,
      from,
      token,
      keeper,
      atoms: 5n,
      principal: true,
    });
    expect(sent.data.toString("hex")).to.equal(
      next
        .deposit(wallet, from, token, keeper, { collateral: true }, 5n, true)
        .data.toString("hex"),
    );
    expect(
      keeperDepositInstruction(on, EXCHANGE_LAYOUT, {
        wallet,
        from,
        token,
        keeper,
        atoms: 5n,
        principal: false,
      }).data.toString("hex"),
    ).to.equal(
      on.instructions
        .deposit(wallet, from, token, keeper, { collateral: true }, 5n)
        .data.toString("hex"),
    );
    expect(keeperViewRefusal(EXCHANGE_LAYOUT_NEXT, true, undefined)).to.equal(
      null,
    );
    expect(keeperViewRefusal(EXCHANGE_LAYOUT_NEXT, false, undefined)).to.match(
      /has no view.*GATE_KEYFILE=<the gate's key file>/,
    );
    expect(
      keeperViewRefusal(EXCHANGE_LAYOUT_NEXT, false, "gate.json"),
    ).to.equal(null);
    expect(keeperViewRefusal(EXCHANGE_LAYOUT, false, "gate.json")).to.match(
      /current layout/,
    );
  });
});

describe("the launch runbook", () => {
  const launch = readFileSync("docs/LAUNCH.md", "utf8");
  const makefileTargets = new Set(
    readFileSync("Makefile", "utf8")
      .replace(/\\\n/g, " ")
      .split("\n")
      .flatMap((line) => {
        const rule = /^([A-Za-z0-9%._ \t-]+):(?!=)/.exec(line);
        return rule ? rule[1].trim().split(/\s+/) : [];
      }),
  );
  const codeOf = (doc: string) =>
    [
      ...doc.matchAll(/```[^\n]*\n([\s\S]*?)```/g),
      ...doc.replace(/```[\s\S]*?```/g, "").matchAll(/`([^`\n]+)`/g),
    ].map((match) => match[1]);

  it("names only make targets this repository's Makefile has, beside the infra repository's k3s ones", () => {
    const named = new Set(
      codeOf(launch).flatMap((code) =>
        [...code.matchAll(/\bmake ([a-z0-9][a-z0-9-]*)/g)].map(
          (match) => match[1],
        ),
      ),
    );
    expect(named.size).to.be.greaterThan(20);
    const missing = [...named].filter(
      (target) => !target.startsWith("k3s-") && !makefileTargets.has(target),
    );
    expect(missing, "make targets the Makefile does not have").to.deep.equal(
      [],
    );
  });

  it("marks the point of no return, and says for every step of the move how to check it, whether it can be undone, and what users are told", () => {
    const move = launch.slice(
      launch.indexOf("## Moving the exchange to the next layout"),
      launch.indexOf("## Running the crank or the keeper from the image"),
    );
    expect(move).to.match(/\*\*Point of no return\.\*\*/);
    const steps = move.split(/\n(?=\d+\. \*\*)/).slice(1);
    expect(steps.length).to.be.greaterThan(15);
    for (const step of steps) {
      const title = step.slice(0, 60);
      for (const part of ["Run:", "Check:", "Undo:", "Users:"]) {
        expect(step, `${title}: ${part}`).to.include(part);
      }
    }
    expect(launch.replace(/console\.log\(/g, "")).to.not.match(/console/i);
    expect(move).to.include("TO_SLOTS");
    expect(move).to.include("ACTION=shared-budget");
    expect(move).to.include("REFERENCE=");
    expect(move).to.include("ACTION=fund-insurance");
  });
});

describe("the admin command's wind-down", () => {
  const found = {
    perp: true,
    hasExt: true,
    woundDownAt: 0n,
    mark: 100_000n,
    maxMoveBps: 500,
  };

  it("reads the market and the settlement price, refusing a price that is not plainly above zero, and opens the gate by its name", () => {
    expect(
      nextAdminRequest({ ACTION: "wind-down", MARKET: "5", PRICE: "719210" }),
    ).to.deep.equal({
      action: "wind-down",
      apply: false,
      marketId: 5,
      price: 719_210n,
    });
    const refused = (settings: Record<string, string>) => () =>
      nextAdminRequest({ ACTION: "wind-down", ...settings });
    expect(refused({ MARKET: "5" })).to.throw(/Set PRICE/);
    expect(refused({ MARKET: "5", PRICE: "0" })).to.throw(/PRICE is 0/);
    expect(refused({ MARKET: "5", PRICE: "719.21" })).to.throw(
      /not a whole number/,
    );
    expect(refused({ MARKET: "56", PRICE: "1" })).to.throw(/MARKET is 56/);
    expect(gateNames(1 << 14)).to.deep.equal(["wind_down"]);
    expect(
      nextAdminRequest({ ACTION: "features", OPEN: "wind_down" }),
    ).to.deep.include({ open: 1 << 14, close: 0 });
  });

  it("refuses a market it cannot wind down, and a price outside the market's move band of its last mark, compared exactly", () => {
    expect(windDownRefusal(5, 95_000n, found)).to.equal(null);
    expect(windDownRefusal(5, 105_000n, found)).to.equal(null);
    for (const price of [94_999n, 105_001n]) {
      expect(windDownRefusal(5, price, found)).to.equal(
        `PRICE ${price} is outside the band of market 5: 95000 to 105000, within 500 bp of its last mark 100000.`,
      );
    }
    expect(windDownRefusal(5, 99_999n, { ...found, perp: false })).to.match(
      /not a perp market/,
    );
    expect(windDownRefusal(5, 99_999n, { ...found, hasExt: false })).to.match(
      /no extension/,
    );
    expect(
      windDownRefusal(5, 99_999n, { ...found, woundDownAt: 98_000n }),
    ).to.equal("Market 5 is wound down already, at 98000.");
    expect(windDownRefusal(5, 99_999n, { ...found, mark: 0n })).to.match(
      /no mark/,
    );
  });

  it("tells users which market, the price and how and when it was chosen, and everything the wind-down does to them", () => {
    const told = windDownNotice("SOL-PERP", 57_000n, found, {
      markAt: new Date("2026-12-20T10:00:00Z"),
      chosenAt: new Date("2026-12-21T09:30:00Z"),
    }).join("\n");
    for (const part of [
      "SOL-PERP is wound down at the settlement price 57000",
      "its last price, 100000, was published at 2026-12-20T10:00:00.000Z",
      "chosen at 2026-12-21T09:30:00.000Z from where the asset trades elsewhere",
      "within 500 bp of that last price",
      "Trading on SOL-PERP has ended",
      "closed at 57000, with funding as it stood when the feed went stale and no fee",
      "Anyone, a keeper included, may send the settlement for any seat",
      "Resting orders and exits on SOL-PERP are cancelled",
      "withdrawals are held for every seat until the last position on SOL-PERP is settled, so that",
      "paid by the insurance fund, then by the fee seat, as far as they reach",
      "recorded as a shortfall, which holds withdrawals until it is covered",
    ]) {
      expect(told).to.include(part);
    }
  });

  it("is refused on the current layout before any step is built, checks the market before it builds the start, and reads back the price and the seats left", () => {
    const admin = readFileSync("ops/next-admin.ts", "utf8");
    expect(admin).to.include("ACTION=wind-down MARKET=<id> PRICE=");
    expect(
      admin.indexOf("exchange.layout !== EXCHANGE_LAYOUT_NEXT"),
    ).to.be.below(admin.indexOf("stepOf(request)"));
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const step = steps.slice(steps.indexOf("const windDown: AdminStep"));
    expect(step.indexOf("windDownRefusal(marketId, price, found)")).to.be.below(
      step.indexOf("startWindDown(marketId, price,"),
    );
    expect(step).to.include('shown("users are told", line)');
    expect(step).to.include("short lots to settle");
    expect(step).to.include("seats still hold a position or an order on it");
    expect(NEXT_ADMIN_STEPS["wind-down"].readBack).to.be.a("function");
  });
});

describe("the admin command's deposit inbox steps", () => {
  const depositors = Array.from(
    { length: 5 },
    () => Keypair.generate().publicKey,
  );
  const depositedAt = 1_798_000_000n;
  const pending = (usable: boolean[]): PendingRecord[] =>
    usable.map((found, at) => ({
      seq: 11n + BigInt(at),
      depositor: depositors[at],
      amount: 1_000_000n * BigInt(at + 1),
      time: depositedAt,
      view: found
        ? { usable: true, found: "a ready view of the depositor" }
        : { usable: false, found: "no view" },
    }));
  const stepSource = (name: string, next: string) => {
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    return steps.slice(
      steps.indexOf(`const ${name}: AdminStep`),
      steps.indexOf(`const ${next}: AdminStep`),
    );
  };

  it("reads each inbox step's figures, refusing a mode the cursor cannot take and a figure that is not plainly given", () => {
    expect(nextAdminRequest({ ACTION: "inbox-mark" })).to.deep.equal({
      action: "inbox-mark",
      apply: false,
      toSeq: null,
    });
    expect(
      nextAdminRequest({ ACTION: "inbox-mark", TO_SEQ: "140" }),
    ).to.deep.equal({ action: "inbox-mark", apply: false, toSeq: 140n });
    expect(nextAdminRequest({ ACTION: "inbox-sweep" })).to.deep.equal({
      action: "inbox-sweep",
      apply: false,
    });
    expect(
      nextAdminRequest({ ACTION: "inbox-sweep-seen", APPLY: "yes" }),
    ).to.deep.equal({ action: "inbox-sweep-seen", apply: true });
    expect(nextAdminRequest({ ACTION: "inbox-mode", MODE: "1" })).to.deep.equal(
      { action: "inbox-mode", apply: false, mode: INBOX_MODE.readsInbox },
    );
    expect(
      nextAdminRequest({ ACTION: "inbox-mode", MODE: "0", APPLY: "yes" }),
    ).to.deep.equal({
      action: "inbox-mode",
      apply: true,
      mode: INBOX_MODE.closed,
    });
    const refusals: [Record<string, string>, RegExp][] = [
      [{ ACTION: "inbox-mode", MODE: "2" }, /Set MODE to 1 or 0, not 2/],
      [{ ACTION: "inbox-mode" }, /Set MODE to 1 or 0/],
      [{ ACTION: "inbox-mark", TO_SEQ: "1.5" }, /TO_SEQ is 1.5/],
    ];
    for (const [settings, refusal] of refusals) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }
  });

  it("marks a record bound for credit only for a depositor found with a usable view, every other refundable, packed as ack_inbox takes them", () => {
    const records = pending([true, false, true, true, false]);
    expect(marksOf(records)).to.deep.equal([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
    ]);
    expect([...packedMarks(marksOf(records))]).to.deep.equal([
      0b01_01_10_01, 0b10,
    ]);
    const lines = markLines(records);
    expect(lines).to.have.length(5);
    const at = new Date(Number(depositedAt) * 1_000).toISOString();
    expect(lines[0]).to.deep.equal([
      "record 11",
      `${depositors[0].toBase58()}, 1000000 atoms, deposited ${at}: 1, bound for credit: at finalized commitment the rollup shows a ready view of the depositor`,
    ]);
    expect(lines[1]).to.deep.equal([
      "record 12",
      `${depositors[1].toBase58()}, 2000000 atoms, deposited ${at}: 2, refundable: at finalized commitment the rollup shows no view`,
    ]);
  });

  it("marks from the record after the last mark to TO_SEQ, or to the newest, and refuses a range the program would", () => {
    const inbox = { creditAck: 10n, nextSeq: 16n };
    expect(markedUpTo(inbox, null)).to.equal(15n);
    expect(markedUpTo(inbox, 12n)).to.equal(12n);
    expect(markedUpTo(inbox, 11n)).to.equal(11n);
    expect(() => markedUpTo(inbox, 10n)).to.throw(
      "TO_SEQ is 10: the records to mark are 11 to 15. Nothing was sent.",
    );
    expect(() => markedUpTo(inbox, 16n)).to.throw(
      /the records to mark are 11 to 15/,
    );
    expect(() => markedUpTo({ creditAck: 15n, nextSeq: 16n }, null)).to.throw(
      "Every record is marked already, to 15. Nothing was sent.",
    );
  });

  it("finds a usable view only as the program's ready view of the depositor, or as a view sealed from the reader whose permission is open", () => {
    const [depositor, other] = depositors;
    const viewOf = (owner: PublicKey, ready = true) => {
      const data = new Uint8Array(ACCOUNT_LEN.view);
      data.set(new TextEncoder().encode(ACCOUNT_TAG.view));
      data[8] = ready ? 1 : 0;
      data.set(owner.toBytes(), 16);
      return { owner: PROGRAM_ID, data };
    };
    const read = (
      account: Parameters<typeof viewReadOf>[0],
      permitted = false,
    ) => viewReadOf(account, permitted, depositor, PROGRAM_ID);
    expect(read(viewOf(depositor))).to.deep.equal({
      usable: true,
      found: "a ready view of the depositor",
    });
    expect(read(null, true)).to.deep.equal({
      usable: true,
      found: "a view sealed from this reader, its permission open",
    });
    expect(read(null)).to.deep.equal({ usable: false, found: "no view" });
    expect(read(viewOf(depositor, false))).to.deep.equal({
      usable: false,
      found: "a view that is not ready",
    });
    expect(read(viewOf(other))).to.deep.equal({
      usable: false,
      found: "a view of another owner",
    });
    expect(read({ owner: other, data: viewOf(depositor).data })).to.deep.equal({
      usable: false,
      found: "an account the program does not own",
    });
    expect(read({ owner: PROGRAM_ID, data: new Uint8Array(12) })).to.deep.equal(
      { usable: false, found: "an account that is not a view" },
    );
  });

  it("sweeps after the last sweep to the last mark, no further than the cursor has decided, and pays the records bound for credit alone", () => {
    expect(sweepUpTo({ sweptSeq: 4n, creditAck: 12n }, 9n)).to.equal(8n);
    expect(sweepUpTo({ sweptSeq: 4n, creditAck: 12n }, 20n)).to.equal(12n);
    expect(sweepUpTo({ sweptSeq: 8n, creditAck: 12n }, 9n)).to.equal(null);
    expect(sweepUpTo({ sweptSeq: 0n, creditAck: 0n }, 1n)).to.equal(null);
    const states = [
      RECORD_STATE.credited,
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
      RECORD_STATE.refunded,
      RECORD_STATE.credited,
      RECORD_STATE.credited,
    ];
    const records = states.map((state, at) => ({
      seq: 3n + BigInt(at),
      depositor: depositors[0],
      amount: 10n ** BigInt(at),
      time: depositedAt,
      state,
    }));
    expect(sweptAmount({ sweptSeq: 4n, records }, 8n)).to.equal(
      1_000n + 100_000n,
    );
    expect(sweptAmount({ sweptSeq: 2n, records }, 9n)).to.equal(
      1n + 10n + 1_000n + 100_000n + 1_000_000n,
    );
  });

  it("acknowledges only sweeps the inbox shows past the last acknowledgment and within what the cursor credited", () => {
    const cursor = { sweptAckedTotal: 5_000_000n, creditedTotal: 9_000_000n };
    expect(sweepSeenRefusal(8_000_000n, cursor)).to.equal(null);
    expect(sweepSeenRefusal(9_000_000n, cursor)).to.equal(null);
    expect(sweepSeenRefusal(5_000_000n, cursor)).to.match(
      /nothing new to acknowledge/,
    );
    expect(sweepSeenRefusal(9_000_001n, cursor)).to.match(
      /more than the 9000000 the cursor has credited/,
    );
  });

  it("opens the route only over a ready cursor and a ready custody meter, and refuses the mode the cursor has", () => {
    const { readsInbox, closed } = INBOX_MODE;
    const shut = { ready: true, mode: closed };
    const reading = { ready: true, mode: readsInbox };
    const meter = { ready: true };
    expect(inboxModeRefusal(readsInbox, shut, meter)).to.equal(null);
    expect(inboxModeRefusal(closed, reading, null)).to.equal(null);
    expect(inboxModeRefusal(readsInbox, null, meter)).to.match(
      /no inbox cursor/,
    );
    expect(inboxModeRefusal(closed, null, meter)).to.match(/no inbox cursor/);
    expect(
      inboxModeRefusal(readsInbox, { ...shut, ready: false }, meter),
    ).to.match(/cursor is not ready/);
    expect(inboxModeRefusal(readsInbox, shut, null)).to.match(
      /custody meter is not ready/,
    );
    expect(inboxModeRefusal(readsInbox, shut, { ready: false })).to.match(
      /custody meter is not ready/,
    );
    expect(inboxModeRefusal(closed, shut, meter)).to.equal(
      "The cursor's mode is 0 already.",
    );
    expect(inboxModeRefusal(readsInbox, reading, meter)).to.equal(
      "The cursor's mode is 1 already.",
    );
  });

  it("warns what a skip does, and sends one only with SKIP_CONFIRMED=yes", () => {
    const depositor = depositors[0].toBase58();
    const warning = INBOX_SKIP_WARNING.join(" ");
    for (const part of [
      "ACTION=inbox-mode MODE=0",
      "moves no token",
      "behind the ring's window",
      "custody surplus, credited to no seat",
      "its depositor loses it",
      "depositor's claim",
      "nothing is forfeit",
      "InboxNotStuck",
    ]) {
      expect(warning).to.include(part);
    }
    expect(
      nextAdminRequest({ ACTION: "inbox-skip", DEPOSITOR: depositor }),
    ).to.deep.equal({ action: "inbox-skip", apply: false, depositor });
    expect(
      nextAdminRequest({
        ACTION: "inbox-skip",
        DEPOSITOR: depositor,
        APPLY: "yes",
        SKIP_CONFIRMED: "yes",
      }),
    ).to.deep.equal({ action: "inbox-skip", apply: true, depositor });
    for (const confirmed of [undefined, "true"]) {
      expect(() =>
        nextAdminRequest({
          ACTION: "inbox-skip",
          DEPOSITOR: depositor,
          APPLY: "yes",
          ...(confirmed ? { SKIP_CONFIRMED: confirmed } : {}),
        }),
      ).to.throw(/custody surplus.*SKIP_CONFIRMED=yes.*Nothing was sent\.$/);
    }
    const step = stepSource("inboxSkip", "sizing");
    for (const before of [
      "INBOX_SKIP_WARNING",
      "inboxSkipRefusal(ctx.cursor)",
    ]) {
      expect(step.indexOf(before), before).to.be.within(
        0,
        step.indexOf(".inboxSkip("),
      );
    }
  });

  it("refuses a skip, in the dry run too, while the route is open or there is no cursor", () => {
    expect(inboxSkipRefusal({ mode: INBOX_MODE.closed })).to.equal(null);
    expect(inboxSkipRefusal({ mode: INBOX_MODE.readsInbox })).to.equal(
      "The deposit route is open (mode 1), and a skip runs only with it closed: ACTION=inbox-mode MODE=0 first.",
    );
    expect(inboxSkipRefusal(null)).to.match(/no inbox cursor/);
  });

  it("prints what the inbox admin signs on Solana and sends none of it, reading the rollup at finalized commitment", () => {
    for (const action of ["inbox-mark", "inbox-sweep", "inbox"] as const) {
      expect(NEXT_ADMIN_STEPS[action].signedOnSolanaBy, action).to.equal(
        "the inbox admin",
      );
    }
    expect(NEXT_ADMIN_STEPS["inbox-setup"].signedOnSolanaBy).to.equal(
      "the program's upgrade authority",
    );
    for (const action of [
      "inbox-sweep-seen",
      "inbox-mode",
      "inbox-skip",
    ] as const) {
      expect(NEXT_ADMIN_STEPS[action].signedOnSolanaBy, action).to.equal(
        undefined,
      );
    }
    const mark = stepSource("inboxMark", "inboxSweep");
    expect(mark).to.include("viewRead(ctx,");
    expect(mark).to.include("markLines(");
    expect(mark).to.include("packedMarks(marksOf(");
    const sweep = stepSource("inboxSweep", "inboxSweepSeen");
    expect(sweep).to.include("sweepUpTo(");
    expect(sweep).to.include("cursorFinalized(ctx)");
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const reads = steps.slice(steps.indexOf("async function viewRead("));
    expect(reads.slice(0, 600)).to.include('"finalized"');
    const admin = readFileSync("ops/next-admin.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    expect(admin).to.include("if (step.signedOnSolanaBy) {");
    expect(admin.indexOf("if (step.signedOnSolanaBy) {")).to.be.below(
      admin.indexOf("adminSigner("),
    );
  });
});

describe("the admin command's reference", () => {
  it("has one line on each step and no line that is not a step's, saying which steps are printed for a signer on Solana", () => {
    const steps = Object.keys(NEXT_ADMIN_STEPS).sort();
    expect(Object.keys(NEXT_ADMIN_HELP).sort()).to.deep.equal(steps);
    expect([...NEXT_ADMIN_ACTIONS].sort()).to.deep.equal(steps);
    const lines = nextAdminHelp();
    expect(lines).to.have.length(NEXT_ADMIN_ACTIONS.length);
    NEXT_ADMIN_ACTIONS.forEach((action, at) => {
      const line = lines[at];
      expect(line, action).to.match(new RegExp(`^ACTION=${action}[ :]`));
      expect(line, action).to.not.include("\n");
      const by = NEXT_ADMIN_STEPS[action].signedOnSolanaBy;
      expect(line, action).to.include(
        by
          ? `printed for ${by} to sign on Solana, never sent`
          : "sent as the admin with APPLY=yes",
      );
    });
    for (const action of [
      "wind-down",
      "inbox-mark",
      "inbox-sweep",
      "inbox-sweep-seen",
      "inbox-mode",
      "inbox-skip",
    ]) {
      expect(NEXT_ADMIN_ACTIONS, action).to.include(action);
    }
  });

  it("prints the reference on ACTION=help before it reads anything, names it when ACTION is missing, and lists every step in the command's header", () => {
    const admin = readFileSync("ops/next-admin.ts", "utf8");
    const help = admin.indexOf('if (process.env.ACTION === "help") {');
    expect(help).to.be.above(admin.indexOf("*/"));
    expect(
      admin.slice(help, admin.indexOf("run(async (on) => {")),
      "the reference is printed and the process ends before the network is reached",
    ).to.match(/nextAdminHelp\(\)[\s\S]*process\.exit\(0\);\s*\}\s*$/);
    const header = admin.slice(0, admin.indexOf("*/"));
    for (const action of NEXT_ADMIN_ACTIONS) {
      expect(header, action).to.match(new RegExp(`ACTION=${action}(?![-a-z])`));
    }
    expect(header).to.include("ACTION=help");
    expect(() => nextAdminRequest({})).to.throw(/ACTION=help/);
  });
});
