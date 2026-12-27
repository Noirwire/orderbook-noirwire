import { expect } from "chai";
import { readFileSync } from "node:fs";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  ACCOUNT_TAG,
  ATTACHED_EXITS,
  CORE4,
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  GROUP_CAPS,
  HEAP_MAX_ENTRIES,
  HOUSE_FIRST,
  Instructions,
  LAYOUT_FROZEN,
  MAX_SEATS,
  MOVED_KIND,
  MIGRATION_STEP,
  MIGRATION_STEPS_ALL,
  MigrationInstructionsV4,
  NEW_CLAIMS,
  PROFIT_WAIT,
  PROGRAM_ID,
  RECORD_STATE,
  ROOT4_LEN,
  ROOT4_TAG,
  SESSIONS,
  decodeExchange,
  decodeRoot4,
  ledgerLen,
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
  gateNames,
  gatesAfter,
  nextAdminRequest,
} from "../ops/next-admin-request";
import { resumeNamed } from "../ops/administering";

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
