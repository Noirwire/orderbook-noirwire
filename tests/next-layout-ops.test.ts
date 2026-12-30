import { rejects } from "node:assert/strict";
import { expect } from "chai";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Keypair, PublicKey, SystemProgram } from "@solana/web3.js";
import {
  PERMISSION_PROGRAM_ID,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  ACCOUNT_LEN,
  ACCOUNT_TAG,
  ASSET_CLASS,
  ATTACHED_EXITS,
  LAUNCH_MARKETS,
  RISK_PAGE_LEN,
  RISK_PAGE_TAG,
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
  MARKET_EXT_LEN,
  MARKET_EXT_TAG,
  MARKET_STATUS,
  MAX_SEATS,
  MOVED_KIND,
  MIGRATION_STEP,
  MIGRATION_STEPS_ALL,
  ORDER_KEYS,
  MigrationInstructionsV4,
  NEW_CLAIMS,
  ORACLE_HEALTH,
  POOL_PAGE_NUMBERS,
  PROFIT_WAIT,
  PROGRAM_ID,
  RECORD_STATE,
  ROOT4_LEN,
  ROOT4_TAG,
  SESSIONS,
  SIZING,
  SESSION,
  GROUP_WAIT,
  VAULT,
  VAULT_LEN,
  VAULT_MODE,
  VaultInstructionsV4,
  decodeExchange,
  decodeMarketExt,
  decodeRoot4,
  ledgerLen,
  packedMarks,
  wireTransaction,
  type InboxState,
  type MigrationState,
  type RiskRow,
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
  squatted,
  toCreate,
  unpauseRefusal,
  type AccountReads,
  type Created,
  type FreezeFacts,
  type Holding,
  type LedgerFacts,
  type Move,
} from "../ops/next-layouting";
import {
  INBOX_SKIP_WARNING,
  NEXT_ADMIN_ACTIONS,
  NEXT_ADMIN_HELP,
  bookedAhead,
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
  overrideRefusal,
  readinessRefusal,
  refundToRefusal,
  resumeCheckRefusal,
  reusableRefundAccount,
  resumeReference,
  riseLine,
  sweepSeenRefusal,
  sweepUpTo,
  sweptAmount,
  updateReadsBack,
  viewReadOf,
  windDownNotice,
  windDownOpenRefusal,
  windDownRefusal,
  deadAfterRefusal,
  groupWaitOpenRefusal,
  opensGroupWait,
  type CreditRead,
  type PendingRecord,
  type ResumeFacts,
} from "../ops/next-admin-request";
import { CALENDAR, shortestFullSession } from "../ops/session-calendar";
import {
  NEXT_ADMIN_STEPS,
  finishingInstructions,
  nextAdminHelp,
  stepOf,
  type AdminContext,
} from "../ops/next-admin-steps";
import { growRequest, growthSteps } from "../ops/pool-supply";
import {
  keeperDepositInstruction,
  keeperTopUpRequest,
  keeperViewRefusal,
  toppedUpKeeper,
} from "../ops/launch";
import { currentLayoutOnly, resumeNamed } from "../ops/administering";
import { atomsPerLot } from "../sdk/dist/operator/index.js";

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

/** The record after `move` has landed, every growth call of its step included. */
function landedWhole(state: MigrationState, move: Move): MigrationState {
  const bit = (id: number) => 1 << id;
  switch (move.step) {
    case "clear_triggers_v4":
      return { ...state, cleared: state.cleared | bit(move.marketId) };
    case "migrate_root_v4":
      return {
        ...state,
        steps: state.steps | MIGRATION_STEP.root4 | MIGRATION_STEP.stats4,
        riskPages: state.riskPages | 1,
      };
    case "migrate_risk_page_v4":
      return { ...state, riskPages: state.riskPages | bit(move.page) };
    case "migrate_pool_page_v4":
      return { ...state, poolPages: state.poolPages | bit(move.page) };
    case "migrate_sidecar_v4":
      return { ...state, steps: state.steps | MIGRATION_STEP.sidecar };
    case "migrate_heap_v4":
      return { ...state, heaps: state.heaps | bit(move.marketId) };
    case "migrate_market_ext_v4":
      return { ...state, exts: state.exts | bit(move.marketId) };
    case "count_seats_v4":
      return { ...state, counted: state.seats, finished: true };
    case "migrate_meter_v4":
      return {
        ...state,
        steps: state.steps | MIGRATION_STEP.meter | MIGRATION_STEP.cursor,
      };
    case "activate_layout_v4":
      return state;
  }
}

/** Every step `nextMove` names from `state` up to the switch, each landed whole. */
function stepsFrom(state: MigrationState): Move["step"][] {
  const steps: Move["step"][] = [];
  for (
    let move = nextMove(state);
    move.step !== "activate_layout_v4";
    move = nextMove(state)
  ) {
    steps.push(move.step);
    state = landedWhole(state, move);
    if (steps.length > 100) throw new Error("the move does not end");
  }
  return steps;
}

const CREATE_STEPS: Move["step"][] = [
  "migrate_root_v4",
  "migrate_risk_page_v4",
  "migrate_pool_page_v4",
  "migrate_sidecar_v4",
  "migrate_heap_v4",
  "migrate_market_ext_v4",
];

describe("the next-layout command", () => {
  it("creates every account before it drops any take profit or stop loss, and counts only once every perp market is cleared", () => {
    const steps = stepsFrom(frozen());
    expect(steps[0]).to.equal("migrate_root_v4");
    for (const step of CREATE_STEPS) {
      expect(steps.lastIndexOf(step), step).to.be.below(
        steps.indexOf("clear_triggers_v4"),
      );
    }
    expect(steps.filter((step) => step === "clear_triggers_v4")).to.have.length(
      2,
    );
    expect(steps.lastIndexOf("clear_triggers_v4")).to.be.below(
      steps.indexOf("count_seats_v4"),
    );
    expect(steps.slice(-2)).to.deep.equal([
      "count_seats_v4",
      "migrate_meter_v4",
    ]);
  });

  it("drops each perp market's take profits and stop losses once every account is built, then counts", () => {
    const building = frozen(built);
    expect(
      nextMove({ ...building, exts: 0b01 }),
      "an extension still to create",
    ).to.deep.equal({ step: "migrate_market_ext_v4", marketId: 1 });
    expect(nextMove(building)).to.deep.equal({
      step: "clear_triggers_v4",
      marketId: 0,
    });
    expect(nextMove({ ...building, cleared: 0b01 })).to.deep.equal({
      step: "clear_triggers_v4",
      marketId: 1,
    });
    expect(nextMove({ ...building, cleared: 0b11 })).to.deep.equal({
      step: "count_seats_v4",
    });
    expect(
      nextMove(frozen({ cleared: 0b11 })),
      "a record cleared before its accounts were built",
    ).to.deep.equal({ step: "migrate_root_v4" });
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

/** A chain that holds `held` at their addresses and nothing anywhere else, read as `getAccountInfo` reads it. */
const chainHolding = (...held: [PublicKey, Holding][]): AccountReads => {
  const byAddress = new Map(
    held.map(([address, account]) => [address.toBase58(), account]),
  );
  return {
    getAccountInfo: async (address) =>
      byAddress.get(address.toBase58()) ?? null,
  };
};
/** What one transfer from any wallet leaves at an address that holds nothing. */
const sentLamports = (lamports: number): Holding => ({
  owner: SystemProgram.programId,
  lamports,
  data: Buffer.alloc(0),
});

describe("the addresses the move creates, read before the pause and before the meter step", () => {
  const moves = new MigrationInstructionsV4(PROGRAM_ID);
  const nothing = chainHolding();
  const beforeTheFreeze = toCreate(moves, [0, 3], null);
  const addressesOf = (created: Created[]) =>
    created.map(({ address }) => address.toBase58());

  it("names before the freeze every account the move creates, and the permission of each sealed one", () => {
    const accounts = movedAccounts([0, 3]).map(([kind, id]) =>
      moves.movedAccount(kind, id),
    );
    const sealed = [
      moves.census,
      moves.next.sidecar,
      ...POOL_PAGE_NUMBERS.map((page) => moves.next.poolPage(page)),
      moves.next.heap(0),
      moves.next.heap(3),
    ];
    expect(addressesOf(beforeTheFreeze)).to.have.members(
      [...accounts, ...sealed.map(permissionPdaFromAccount)].map(String),
    );
    expect(
      beforeTheFreeze.find(({ address }) =>
        address.equals(permissionPdaFromAccount(moves.next.heap(3))),
      ),
    ).to.deep.equal({
      name: "heap 3's permission",
      address: permissionPdaFromAccount(moves.next.heap(3)),
      owner: PERMISSION_PROGRAM_ID,
    });
  });

  it("takes a kind as sealed exactly where the program's close names its permission writable", () => {
    const admin = Keypair.generate().publicKey;
    const named = addressesOf(toCreate(moves, [0], null));
    for (const [kind, id] of movedAccounts([0])) {
      const permission = permissionPdaFromAccount(moves.movedAccount(kind, id));
      const writable = moves
        .closeMovedAccount(admin, kind, id)
        .keys.find(({ pubkey }) => pubkey.equals(permission))?.isWritable;
      expect(named.includes(permission.toBase58()), `kind ${kind}`).to.equal(
        writable,
      );
    }
  });

  it("names after the freeze only what the record shows still to create, and before the meter step the meter and the deposit cursor alone", () => {
    const fresh = addressesOf(toCreate(moves, [0, 1], frozen()));
    expect(fresh).to.include(moves.next.root4.toBase58());
    expect(fresh).to.include(moves.cursor.toBase58());
    expect(fresh, "the freeze made the record").to.not.include(
      moves.migration.toBase58(),
    );
    expect(fresh, "the freeze made the census").to.not.include(
      permissionPdaFromAccount(moves.census).toBase58(),
    );
    const counted = frozen({
      ...built,
      cleared: 0b11,
      counted: 2_048,
      finished: true,
    });
    expect(toCreate(moves, [0, 1], counted)).to.deep.equal([
      { name: "meter 0", address: moves.meter, owner: PROGRAM_ID },
      { name: "cursor 0", address: moves.cursor, owner: PROGRAM_ID },
    ]);
    expect(
      toCreate(moves, [0, 1], { ...counted, steps: MIGRATION_STEPS_ALL }),
    ).to.deep.equal([]);
  });

  it("stops on an address that holds lamports or data on Solana or in the rollup, a sealed account's permission included, naming each", async () => {
    expect(
      await squatted(
        beforeTheFreeze,
        chainHolding([moves.meter, sentLamports(890_880)]),
        nothing,
      ),
    ).to.deep.equal([
      `meter 0 at ${moves.meter.toBase58()} holds 890880 lamports and 0 bytes on Solana, owned by ${SystemProgram.programId.toBase58()}`,
    ]);
    const heapPermission = permissionPdaFromAccount(moves.next.heap(3));
    const inRollup = await squatted(
      beforeTheFreeze,
      nothing,
      chainHolding(
        [heapPermission, sentLamports(1_000_000)],
        [
          moves.next.root4,
          {
            owner: Keypair.generate().publicKey,
            lamports: 0,
            data: Buffer.alloc(8),
          },
        ],
      ),
    );
    expect(inRollup).to.have.length(2);
    expect(inRollup.join("\n")).to.include(
      `heap 3's permission at ${heapPermission.toBase58()} holds 1000000 lamports and 0 bytes in the rollup`,
    );
    expect(inRollup.join("\n")).to.include(
      `root4 0 at ${moves.next.root4.toBase58()} holds 0 lamports and 8 bytes in the rollup`,
    );
  });

  it("passes addresses that hold nothing, and an account a step already created, which it does not create again", async () => {
    expect(await squatted(beforeTheFreeze, nothing, nothing)).to.deep.equal([]);
    const heap = moves.next.heap(0);
    const created = chainHolding(
      [heap, { owner: PROGRAM_ID, lamports: 0, data: Buffer.alloc(3_736) }],
      [
        permissionPdaFromAccount(heap),
        { owner: PERMISSION_PROGRAM_ID, lamports: 0, data: Buffer.alloc(101) },
      ],
    );
    expect(await squatted(beforeTheFreeze, nothing, created)).to.deep.equal([]);
    expect(
      await squatted(
        beforeTheFreeze,
        chainHolding([heap, sentLamports(890_880)]),
        created,
      ),
      "lamports on Solana at an account the rollup holds already",
    ).to.deep.equal([]);
  });

  it("is read by the move's run before it asks for the pause or sends the freeze", () => {
    const move = readFileSync("ops/next-layout.ts", "utf8");
    const current = move.slice(move.indexOf("async function onCurrentLayout("));
    const read = current.indexOf("await nothingHeld(on, moves, exchange)");
    expect(read).to.be.above(0);
    expect(read).to.be.below(current.indexOf("await freezeWouldPass("));
    const steps = readFileSync("ops/next-layout-steps.ts", "utf8");
    expect(steps).to.include("toCreate(moves, idsOf(state.perps), state)");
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
        DEAD_AFTER: "3600",
        ...over,
      });
    expect(loss({})).to.deep.equal({
      action: "loss-settings",
      apply: false,
      settings: { profitWait: 3_600, deadAfter: 3_600 },
    });
    expect(loss({ DEAD_AFTER: "604800" })).to.deep.include({
      settings: { profitWait: 3_600, deadAfter: 604_800 },
    });
    expect(() => loss({ PROFIT_WAIT: "604801" })).to.throw(
      /outside the program's bounds/,
    );
    for (const DEAD_AFTER of ["0", "3599", "604801"]) {
      expect(() => loss({ DEAD_AFTER }), DEAD_AFTER).to.throw(
        /outside the program's bounds.*DEAD_AFTER 3600 to 604800 seconds/,
      );
    }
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

  it("resumes a market against the outside price its public sources give, taking a typed one only as an explicit override", () => {
    const active = { ACTION: "market-status", MARKET: "4", STATUS: "active" };
    expect(nextAdminRequest(active)).to.deep.equal({
      action: "market-status",
      apply: false,
      marketId: 4,
      status: "active",
      referenceOverride: null,
    });
    expect(
      nextAdminRequest({
        ...active,
        REFERENCE: "180.25",
        REFERENCE_OVERRIDE: "yes",
      }),
    ).to.deep.equal({
      action: "market-status",
      apply: false,
      marketId: 4,
      status: "active",
      referenceOverride: { price: 18_025n, expo: -2 },
    });
    const refused: [Record<string, string>, RegExp][] = [
      [
        { ...active, REFERENCE: "180.25" },
        /REFERENCE=180\.25 overrides the outside price.*REFERENCE_OVERRIDE=yes/,
      ],
      [
        { ...active, REFERENCE: "180.25", REFERENCE_OVERRIDE: "true" },
        /REFERENCE_OVERRIDE=yes/,
      ],
      [{ ...active, REFERENCE_OVERRIDE: "yes" }, /needs REFERENCE=/],
      [
        { ...active, REFERENCE: "1,80", REFERENCE_OVERRIDE: "yes" },
        /REFERENCE is 1,80/,
      ],
    ];
    for (const [settings, refusal] of refused) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }

    const typed = { price: 18_025n, expo: -2 };
    expect(resumeReference(null)).to.deep.equal({ from: "sources" });
    expect(resumeReference(typed)).to.deep.equal({
      from: "override",
      price: typed,
    });

    const lot = { baseLot: 10_000_000n, baseDecimals: 9, quoteDecimals: 6 };
    const reference = atomsPerLot(typed, lot);
    expect(reference).to.equal(1_802_500n);
    const facts: ResumeFacts = {
      mark: 1_802_500n,
      ageSeconds: 5n,
      maxPriceAge: 60n,
      oracleHealth: ORACLE_HEALTH.healthy,
      guardPasses: true,
      shortfall: 0n,
      covered: 100n,
      openInterestCap: 100n,
      adminUpgrades: false,
      keeperWhy: null,
    };
    expect(resumeCheckRefusal(facts, reference)).to.equal(null);
    const refusals: [Partial<ResumeFacts>, RegExp][] = [
      [{ mark: 1_830_000n }, /the mark is 153 bps from the reference price/],
      [{ mark: 18_025_000n }, / 90000 bps /],
      [{ ageSeconds: 61n }, /61 s old.*max price age of 60 s/],
      [
        { oracleHealth: ORACLE_HEALTH.dislocated },
        /price health is not healthy/,
      ],
      [{ guardPasses: false }, /USDC guard is not passing/],
      [{ shortfall: 7n }, /shortfall of 7 quote atoms/],
      [{ covered: 99n }, /insurance covers 99 lots.*cap of 100/],
      [{ adminUpgrades: true }, /upgrade authority/],
      [{ keeperWhy: "its seat is empty" }, /keeper.*its seat is empty/],
    ];
    for (const [change, why] of refusals) {
      expect(
        resumeCheckRefusal({ ...facts, ...change }, reference),
        String(why),
      ).to.match(why);
    }

    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const resume = steps.slice(
      steps.indexOf("async function perpRows("),
      steps.indexOf("const marketStatus: AdminStep"),
    );
    for (const part of [
      "resumeReference(",
      "gatherQuotes(referenceSources(",
      "referenceOf(",
      "keeperChecked(",
      "insuranceNow(",
      "quotePasses(",
      "largestCap(",
      "resumeCheckRefusal(",
    ]) {
      expect(resume, part).to.include(part);
    }
    expect(resume).to.match(/shown\( ?"OVERRIDE",/);
  });

  it("takes a typed outside price only where the market's public sources cannot give one, and refuses it where they can", () => {
    expect(overrideRefusal(4, "NVDA", { atoms: 1_500_000n })).to.match(
      /Market 4 \(NVDA\): its public sources give an outside price, 1500000 quote atoms a lot.*REFERENCE_OVERRIDE.*Nothing was sent\.$/,
    );
    expect(
      overrideRefusal(4, "NVDA", { why: "1 reference source answered" }),
    ).to.equal(null);
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const outside = steps.slice(
      steps.indexOf("async function outsidePrice("),
      steps.indexOf("async function resumeChecked("),
    );
    expect(
      outside.indexOf("gatherQuotes("),
      "the sources are asked before an override is taken",
    ).to.be.within(0, outside.indexOf("overrideRefusal("));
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
    const restricted = {
      status: MARKET_STATUS.reduceOnly as number,
      exchangePaused: false,
      withExt: true,
    };
    const marketPaused = { ...restricted, status: MARKET_STATUS.paused };
    const exchangePaused = { ...restricted, exchangePaused: true };
    const noExt = { ...restricted, withExt: false };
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
      refusal(
        { mmBps: 1_100 },
        { ...restricted, status: MARKET_STATUS.active },
      ),
    ).to.match(/ACTION=market-status MARKET=<id> STATUS=reduce-only/);
    expect(refusal({ mmBps: 1_100 }, exchangePaused)).to.match(
      /while the exchange is paused.*no seat can add margin or reduce/,
    );
    expect(refusal({ mmBps: 1_100 }, marketPaused)).to.match(
      /while the market is paused.*no seat can add margin or reduce.*ACTION=market-status MARKET=<id> STATUS=reduce-only/,
    );
    expect(refusal({ mmBps: 1_100 }, noExt)).to.match(
      /no extension.*records the rise.*ACTION=market-ext MARKET=<id>/,
    );
    for (const at of [exchangePaused, marketPaused, noExt]) {
      expect(refusal({ mmBps: 900 }, at), JSON.stringify(at)).to.equal(null);
      expect(refusal({ imBps: 1_900 }, at), JSON.stringify(at)).to.equal(null);
    }
    expect(refusal({ openInterestCap: 20_001n })).to.match(
      /more than doubles.*OVERRIDE=yes/,
    );
    expect(refusal({ openInterestCap: 20_001n }, restricted, true)).to.equal(
      null,
    );
    expect(refusal({ openInterestCap: 20_000n })).to.equal(null);
  });

  it("says whether an update raising maintenance announces the rise or applies the one announced, and reads either back", () => {
    const none = { bps: 0, at: 0n };
    const at = 1_800_000_000n;
    const stamped = new Date(Number(at) * 1_000).toISOString();
    expect(riseLine(1_000, 1_000, none)).to.equal(null);
    expect(riseLine(1_000, 900, none)).to.equal(null);
    for (const sent of [900, 1_000]) {
      expect(riseLine(1_000, sent, { bps: 1_100, at }), `${sent}`).to.equal(
        `takes back the 1100 bp announced at ${stamped}: this send raises no maintenance, so a later send of 1100 bp announces it again, with a new day`,
      );
    }
    expect(riseLine(1_000, 1_100, none)).to.match(
      /^announces maintenance 1100 bp: nothing else of this call lands now\. Send the same line again a full day later.*neither the exchange nor the market is paused.*MarginRiseNotDue/,
    );
    expect(riseLine(1_000, 1_100, { bps: 1_050, at })).to.match(
      new RegExp(
        `^announces maintenance 1100 bp in place of the 1050 bp announced at ${stamped}: nothing else`,
      ),
    );
    expect(riseLine(1_000, 1_100, { bps: 1_100, at })).to.match(
      new RegExp(
        `^applies maintenance 1100 bp, announced at ${stamped}, with every other limit of this call.*MarginRiseNotDue`,
      ),
    );

    const kept = {
      openInterestCap: 10_000n,
      positionCap: 2_000n,
      maxPriceAge: 60n,
      imBps: 2_000,
      mmBps: 1_000,
    };
    const sent = { ...kept, positionCap: 1_500n, mmBps: 1_100 };
    const now = at + 5n;
    const announced = { bps: 1_100, at };
    expect(updateReadsBack(sent, kept, announced, now)).to.equal("announced");
    expect(updateReadsBack(sent, sent, none, now)).to.equal("written");
    expect(
      updateReadsBack(sent, kept, { bps: 1_100, at: now - 86_400n }, now),
      "the announcement an application finds, before it lands",
    ).to.equal(null);
    expect(updateReadsBack(sent, kept, none, now)).to.equal(null);
    expect(updateReadsBack(sent, kept, { bps: 1_050, at }, now)).to.equal(null);
    expect(
      updateReadsBack(sent, { ...sent, positionCap: 2_000n }, none, now),
    ).to.equal(null);
    expect(updateReadsBack(sent, sent, announced, now)).to.equal(null);
    const fall = { ...kept, mmBps: 900 };
    expect(updateReadsBack(fall, fall, announced, now)).to.equal(null);
    expect(updateReadsBack(fall, fall, none, now)).to.equal("written");

    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const update = steps.slice(
      steps.indexOf("const updateMarket: AdminStep"),
      steps.indexOf("async function perpRows("),
    );
    for (const part of [
      "withExt: ctx.withExt(request.marketId)",
      "riseLine(",
      "updateReadsBack(",
      "clockOf(ctx.on.rollup)",
    ]) {
      expect(update, part).to.include(part);
    }
  });

  it("reads an update that changes no limit but takes an announced rise back as written only once the announcement has cleared", () => {
    const at = 1_800_000_000n;
    const limits = {
      openInterestCap: 10_000n,
      positionCap: 2_000n,
      maxPriceAge: 60n,
      imBps: 2_000,
      mmBps: 1_000,
    };
    const readsBack = (bps: number, announcedAt: bigint) =>
      updateReadsBack(limits, limits, { bps, at: announcedAt }, at + 5n);
    expect(readsBack(1_100, at), "before the clearing").to.equal(null);
    expect(readsBack(0, at), "a time still stored").to.equal(null);
    expect(readsBack(0, 0n), "after the clearing").to.equal("written");
  });

  it("reads a market's announced rise of maintenance at bytes 136 and 152 of its extension and its last pause change at byte 144", () => {
    const data = new Uint8Array(MARKET_EXT_LEN);
    data.set(new TextEncoder().encode(MARKET_EXT_TAG), 0);
    const read = () => {
      const { marginRiseAt, pauseChangedAt, marginRiseBps } =
        decodeMarketExt(data);
      return { marginRiseAt, pauseChangedAt, marginRiseBps };
    };
    expect(read()).to.deep.equal({
      marginRiseAt: 0n,
      pauseChangedAt: 0n,
      marginRiseBps: 0,
    });
    const view = new DataView(data.buffer);
    view.setBigInt64(136, 1_800_000_000n, true);
    view.setBigInt64(144, 1_799_990_000n, true);
    view.setUint16(152, 1_100, true);
    data.fill(0xff, 120, 136);
    data.fill(0xff, 154);
    expect(read()).to.deep.equal({
      marginRiseAt: 1_800_000_000n,
      pauseChangedAt: 1_799_990_000n,
      marginRiseBps: 1_100,
    });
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

  it("tops up a further keeper's seat from the key file KEEPER_KEYFILE names, never the first keeper's, and the runbook's step checks which", () => {
    const dir = mkdtempSync(join(tmpdir(), "keeper-top-up-"));
    const keptAt = join(dir, "mainnet-keeper.json");
    const furtherAt = join(dir, "mainnet-keeper-1.json");
    const [first, further] = [Keypair.generate(), Keypair.generate()];
    for (const [path, key] of [
      [keptAt, first],
      [furtherAt, further],
    ] as const) {
      writeFileSync(path, JSON.stringify(Array.from(key.secretKey)), {
        mode: 0o600,
      });
    }
    const asked = (settings: Record<string, string>) =>
      keeperTopUpRequest({ KEYFILE: "w.json", AMOUNT: "500", ...settings });
    const funded = (settings: Record<string, string>) => {
      const { owner, keyFile } = toppedUpKeeper(asked(settings), keptAt);
      return { owner: owner.toBase58(), keyFile };
    };
    expect(asked({ KEEPER_KEYFILE: "" }).keeperKeyFile).to.equal(null);
    expect(funded({ KEEPER_KEYFILE: furtherAt })).to.deep.equal({
      owner: further.publicKey.toBase58(),
      keyFile: furtherAt,
    });
    expect(
      funded({
        KEEPER_KEYFILE: furtherAt,
        KEEPER: further.publicKey.toBase58(),
      }),
    ).to.deep.equal({
      owner: further.publicKey.toBase58(),
      keyFile: furtherAt,
    });
    expect(funded({}), "without it, the first keeper's").to.deep.equal({
      owner: first.publicKey.toBase58(),
      keyFile: keptAt,
    });
    expect(() =>
      funded({ KEEPER_KEYFILE: furtherAt, KEEPER: first.publicKey.toBase58() }),
    ).to.throw(/one of them is not the keeper's.*Nothing was sent\./);
    expect(() =>
      funded({ KEEPER_KEYFILE: join(dir, "mainnet-keeper-2.json") }),
    ).to.throw(
      /KEEPER_KEYFILE names .*mainnet-keeper-2\.json, which is not there.*Nothing was sent\./,
    );
    const tool = readFileSync("ops/keeper-deposit.ts", "utf8");
    expect(tool, "the co-signer is the funded keeper's key").to.not.include(
      'existingKey(on, "keeper")',
    );

    const makefile = readFileSync("Makefile", "utf8");
    for (const rule of ["REHEARSAL :=", "ON_MAINNET :="]) {
      const block = makefile.slice(makefile.indexOf(rule)).split("\n\n")[0];
      const settings = block.slice(0, block.search(/\n[A-Z_]+ :=/));
      expect(settings, `${rule} sets the keys folder itself`).to.include(
        "KEYS_DIR=.keys",
      );
      expect(settings, `${rule} leaves KEEPER_KEYFILE as given`).to.not.include(
        "KEEPER_KEYFILE",
      );
    }
    const launch = readFileSync("docs/LAUNCH.md", "utf8");
    const step = launch.slice(
      launch.indexOf("15. **A keeper for each 1,200 seats in use.**"),
      launch.indexOf("16. **Grow the pool pages.**"),
    );
    const [run, check] = [
      step.slice(step.indexOf("Run:"), step.indexOf("Check:")),
      step.slice(step.indexOf("Check:"), step.indexOf("Undo:")),
    ];
    expect(run).to.include("KEEPER_KEYFILE=.keys/mainnet-keeper-<index>.json`");
    expect(run).to.not.match(/make mainnet-keeper-deposit[^`]*KEYS_DIR=/);
    expect(check).to.include(
      "solana-keygen pubkey .keys/mainnet-keeper-<index>.json",
    );
    expect(check).to.include("never the first keeper's");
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
    assetClass: ASSET_CLASS.crypto,
    nowMs: 0,
  };

  const newYorkWinter = (date: string, time: string) =>
    Date.parse(`${date}T${time}:00-05:00`);

  it("the wind-down dry run refuses a stock market its calendar has closed", () => {
    const saturday = newYorkWinter("2027-02-13", "12:00");
    const holiday = newYorkWinter("2027-01-18", "12:00");
    const atTheClose = newYorkWinter("2027-02-10", "16:00");
    const atTheOpen = newYorkWinter("2027-02-10", "09:30");
    const beforeTheClose = newYorkWinter("2027-02-10", "15:59");
    const stockAt = (nowMs: number) =>
      windDownRefusal(5, 99_999n, {
        ...found,
        assetClass: ASSET_CLASS.stock,
        nowMs,
      });
    for (const nowMs of [saturday, holiday, atTheClose]) {
      expect(stockAt(nowMs), `${new Date(nowMs).toISOString()}`).to.equal(
        "Market 5 is outside its hours by its calendar: a feed is silent outside its hours by nature, so this proves no dead feed.",
      );
    }
    for (const nowMs of [atTheOpen, beforeTheClose]) {
      expect(stockAt(nowMs)).to.equal(null);
    }
    for (const nowMs of [
      saturday,
      holiday,
      atTheClose,
      atTheOpen,
      beforeTheClose,
    ]) {
      expect(windDownRefusal(5, 99_999n, { ...found, nowMs })).to.equal(null);
    }
  });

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

  it("refuses to open the wind-down while no dead-feed age is stored, naming the call that stores one", () => {
    const windDown = { open: 1 << 14, close: 0 };
    expect(windDownOpenRefusal(windDown, 0)).to.match(
      /dead-feed age is 0.*ACTION=loss-settings/,
    );
    expect(windDownOpenRefusal(windDown, 3_600)).to.equal(null);
    expect(windDownOpenRefusal({ open: 1 << 13, close: 0 }, 0)).to.equal(null);
    expect(windDownOpenRefusal({ open: 0, close: 1 << 14 }, 0)).to.equal(null);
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

describe("the admin command's group wait", () => {
  const NOW = 1_800_000_000n;
  const WAIT = 7_200;
  const open = { open: 1 << 15, close: 0 };
  const under = SIZING | GROUP_CAPS | PROFIT_WAIT;
  const quiet: RiskRow = {
    mark: 100_000n,
    publishTime: NOW,
    uncoveredShortfall: 0n,
    fundingIndex: 0n,
    reopenUntil: 0n,
    sessionChangedAt: 0n,
    maxPriceAge: 60,
    imBps: 1_000,
    mmBps: 500,
    closeGuardBps: 0,
    kind: 2,
    status: MARKET_STATUS.active,
    oracleHealth: ORACLE_HEALTH.healthy,
    session: SESSION.open,
    incidentOpen: 0,
    assetClass: ASSET_CLASS.crypto,
    openInterestCap: 0n,
    liqPenaltyBps: 0,
    lossCapped: 0,
    debtWaits: 0,
    woundDown: 0,
    owing: 0,
    insuranceSpent: 0n,
    settledAt: 0n,
  };
  const refusal = (row: Partial<RiskRow>, now = NOW) =>
    groupWaitOpenRefusal(
      open,
      under,
      [
        { marketId: 2, row: quiet },
        { marketId: 9, row: { ...quiet, ...row } },
      ],
      WAIT,
      now,
    );

  it("names the gate group_wait, bit 15", () => {
    expect(GROUP_WAIT).to.equal(32_768);
    expect(gateNames(1 << 15)).to.deep.equal(["group_wait"]);
    expect(
      nextAdminRequest({ ACTION: "features", OPEN: "group_wait" }),
    ).to.deep.include(open);
  });

  it("checks the markets' rows, at the rollup's clock, before it sends the opening", () => {
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8");
    const check = steps.slice(
      steps.indexOf("async function refuseGroupWait"),
      steps.indexOf("const features: AdminStep"),
    );
    expect(check).to.include("groupWaitOpenRefusal(");
    expect(check).to.include("clockOf(ctx.on.rollup)");
    const step = steps.slice(
      steps.indexOf("const features: AdminStep"),
      steps.indexOf("const checkedLimits"),
    );
    expect(step.indexOf("refuseGroupWait(")).to.be.above(-1);
    expect(step.indexOf("refuseGroupWait(")).to.be.below(
      step.indexOf("setFeatures("),
    );
  });

  it("checks the rows as well when a gate under a stored group_wait opens again, which opens the group wait", () => {
    const reopen = { open: PROFIT_WAIT, close: 0 };
    const stored = SIZING | GROUP_CAPS | GROUP_WAIT;
    const markets = [{ marketId: 9, row: { ...quiet, debtWaits: 1 } }];
    expect(opensGroupWait(reopen, stored)).to.equal(true);
    expect(opensGroupWait(reopen, SIZING | GROUP_CAPS)).to.equal(false);
    expect(opensGroupWait({ open: 1 << 13, close: 0 }, under)).to.equal(false);
    expect(groupWaitOpenRefusal(reopen, stored, markets, WAIT, NOW)).to.match(
      /market 9\b/,
    );
  });

  it("names every perp market's risk page to the program when the change opens the group wait", () => {
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8");
    const step = steps.slice(
      steps.indexOf("const features: AdminStep"),
      steps.indexOf("const checkedLimits"),
    );
    expect(step).to.match(
      /opensGroupWait\(request, ctx\.root\.gates\)\s*\?\s*riskPagesOf\(ctx\.perps\)/,
    );
  });

  it("refuses to open the group wait before the gates under it, naming those still closed", () => {
    expect(groupWaitOpenRefusal(open, SIZING, [], WAIT, NOW)).to.match(
      /group_caps, profit_wait/,
    );
    expect(groupWaitOpenRefusal(open, under, [], WAIT, NOW)).to.equal(null);
  });

  it("refuses to open the group wait while any market records a loss or has an incident, naming the market", () => {
    for (const row of [
      { incidentOpen: 1 },
      { uncoveredShortfall: 1n },
      { debtWaits: 1 },
      { owing: 1, session: SESSION.closed },
      { owing: 1, status: MARKET_STATUS.paused },
      { owing: 1, oracleHealth: ORACLE_HEALTH.settling },
      { owing: 1, woundDown: 1 },
      { owing: 1, publishTime: NOW - 61n },
      { owing: 1, mark: 0n },
    ]) {
      expect(refusal(row)).to.match(/market 9\b/);
    }
  });

  it("lets an owing market that may still act through, and the two other gates of the call", () => {
    expect(refusal({ owing: 1 })).to.equal(null);
    expect(
      groupWaitOpenRefusal({ open: 1 << 13, close: 0 }, 0, [], WAIT, NOW),
    ).to.equal(null);
    expect(
      groupWaitOpenRefusal({ open: 0, close: 1 << 15 }, 0, [], WAIT, NOW),
    ).to.equal(null);
  });

  it("refuses to open the group wait inside the profit wait after a market settled, which is never below an hour", () => {
    expect(refusal({ settledAt: NOW - BigInt(WAIT) + 1n })).to.match(
      /market 9\b/,
    );
    expect(refusal({ settledAt: NOW - BigInt(WAIT) })).to.equal(null);
    const short = (settledAt: bigint) =>
      groupWaitOpenRefusal(
        open,
        under,
        [{ marketId: 9, row: { ...quiet, settledAt } }],
        0,
        NOW,
      );
    expect(short(NOW - 3_599n)).to.match(/market 9\b/);
    expect(short(NOW - 3_600n)).to.equal(null);
  });
});

describe("the admin command's dead-feed age", () => {
  const stockMarket = LAUNCH_MARKETS.find(
    ({ assetClass }) => assetClass === ASSET_CLASS.stock,
  )!;
  const metalMarket = LAUNCH_MARKETS.find(
    ({ assetClass }) => assetClass === ASSET_CLASS.metal,
  )!;

  const rootStoring = (deadAfter: number) => {
    const data = new Uint8Array(ROOT4_LEN);
    new DataView(data.buffer).setUint32(92, deadAfter, true);
    return data;
  };

  const pageListing = (marketId: number, assetClass: number) => {
    const data = Buffer.alloc(RISK_PAGE_LEN);
    data.set(new TextEncoder().encode(RISK_PAGE_TAG));
    data[8] = 1;
    data[16] = Math.floor(marketId / 8);
    data[17] = 1 << (marketId % 8);
    data[32 + 96 * (marketId % 8) + 63] = assetClass;
    return data;
  };

  const context = (deadAfter: number, perps: number[], page?: Buffer) =>
    ({
      perps,
      rootData: rootStoring(deadAfter),
      signer: Keypair.generate().publicKey,
      next: new InstructionsV4(PROGRAM_ID),
      addresses: new InstructionsV4(PROGRAM_ID).next,
      on: {
        instructions: new InstructionsV4(PROGRAM_ID),
        rollup: {
          getAccountInfo: async () =>
            page === undefined ? null : { data: page },
        },
      },
    }) as unknown as Parameters<
      (typeof NEXT_ADMIN_STEPS)["create-market"]["build"]
    >[0];

  it("finds the shortest full session of each schedule", () => {
    expect(shortestFullSession(CALENDAR.usEquity)).to.equal(23_400);
    expect(shortestFullSession(CALENDAR.metals)).to.equal(82_800);
  });

  it("caps it an hour inside the shortest full session of the schedules listed", () => {
    expect(deadAfterRefusal(19_800, ["usEquity"])).to.equal(null);
    expect(deadAfterRefusal(19_801, ["usEquity"])).to.match(
      /DEAD_AFTER 19801 s is above 19800 s: .* on a usEquity market .* a full session is 23400 s/,
    );
    expect(deadAfterRefusal(79_200, ["metals"])).to.equal(null);
    expect(deadAfterRefusal(79_201, ["metals"])).to.match(/above 79200 s/);
    expect(deadAfterRefusal(79_200, ["metals", "usEquity"])).to.match(
      /above 19800 s: .* usEquity/,
    );
    expect(deadAfterRefusal(604_800, [])).to.equal(null);
  });

  it("refuses to create a stock or metal market while the stored figure is above its cap, before anything is sent", async () => {
    for (const [market, deadAfter] of [
      [stockMarket, 43_200],
      [metalMarket, 79_201],
    ] as const) {
      await rejects(
        NEXT_ADMIN_STEPS["create-market"].build(context(deadAfter, []), {
          action: "create-market",
          apply: true,
          marketId: market.id,
          openInterestCap: 1n,
        }),
        new RegExp(`DEAD_AFTER ${deadAfter} s is above`),
      );
    }
  });

  it("refuses to store a figure above the cap of a listed stock market", async () => {
    const settings = (deadAfter: number) => ({
      action: "loss-settings" as const,
      apply: true,
      settings: { profitWait: 3_600, deadAfter },
    });
    const listed = () =>
      context(
        3_600,
        [stockMarket.id],
        pageListing(stockMarket.id, stockMarket.assetClass),
      );
    await rejects(
      NEXT_ADMIN_STEPS["loss-settings"].build(listed(), settings(19_801)),
      /DEAD_AFTER 19801 s is above 19800 s/,
    );
    expect(
      await NEXT_ADMIN_STEPS["loss-settings"].build(listed(), settings(19_800)),
    ).to.have.length(1);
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
        ? { usable: true, found: "a ready view of the depositor", seat: null }
        : { usable: false, found: "no view", seat: null },
    }));
  const anyCredit: CreditRead = {
    booked: 0n,
    cap: 10n ** 15n,
    minSeatDeposit: 0n,
    seats: null,
    free: null,
  };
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
    expect(marksOf(records, anyCredit)).to.deep.equal([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
    ]);
    expect([...packedMarks(marksOf(records, anyCredit))]).to.deep.equal([
      0b01_01_10_01, 0b10,
    ]);
    const lines = markLines(records, anyCredit);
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

  it("marks refundable a record whose credit would wait on the custody cap, the seat minimum or a free seat, as the credit checks, each after the records before it", () => {
    const [seated, small, taker, late, sealed] = depositors;
    const usable = (seat: number | null) => ({
      usable: true,
      found: "a ready view of the depositor",
      seat,
    });
    const record = (
      seq: number,
      depositor: PublicKey,
      amount: bigint,
      seat: number | null,
    ): PendingRecord => ({
      seq: BigInt(seq),
      depositor,
      amount,
      time: depositedAt,
      view: usable(seat),
    });
    const NO_SEAT = 0xffff_ffff;
    const closed = { owner: PublicKey.default, status: 0 };
    const credit: CreditRead = {
      booked: 5_000_000n,
      cap: 12_000_000n,
      minSeatDeposit: 2_000_000n,
      seats: [
        closed,
        { owner: small, status: 1 },
        { owner: seated, status: 1 },
        closed,
      ],
      free: 1,
    };
    const records = [
      record(1, seated, 1_000_000n, 2),
      record(2, small, 1_500_000n, NO_SEAT),
      record(3, taker, 2_000_000n, NO_SEAT),
      record(4, late, 3_000_000n, NO_SEAT),
      record(5, taker, 1_000_000n, NO_SEAT),
      record(6, seated, 4_000_000n, 2),
      record(7, small, 1_000_000n, 1),
    ];
    expect(marksOf(records, credit)).to.deep.equal([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.refundable,
    ]);
    const lines = markLines(records, credit).map(([, line]) => line);
    expect(lines[0]).to.match(/: 1, bound for credit: /);
    expect(lines[1]).to.include(
      "2, refundable: at finalized commitment the rollup shows a ready view of the depositor, but a credit would wait on the seat minimum: the depositor holds no seat, and 1500000 atoms is below the 2000000 that takes one",
    );
    expect(lines[3]).to.include(
      "but a credit would wait on a free seat: the depositor holds no seat, and the seat table has none left for it",
    );
    expect(lines[5]).to.include(
      "but a credit would wait on the custody cap: 9000000 atoms booked or bound for credit before it and 4000000 more pass the cap of 12000000",
    );
    expect(lines[6], "seat 1 is reserved, never a trader's").to.include(
      "the seat minimum",
    );

    const sealedLedger = { ...credit, seats: null, free: null };
    expect(
      marksOf(
        [
          record(1, seated, 2_000_000n, null),
          record(2, sealed, 1_999_999n, null),
          record(3, seated, 1n, null),
        ],
        sealedLedger,
      ),
      "a record after one that credits its depositor finds the seat held",
    ).to.deep.equal([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
    ]);
    expect(
      markLines([record(2, sealed, 1_999_999n, null)], sealedLedger)[0][1],
    ).to.include(
      "but a credit would wait on the seat minimum: the depositor's seat is sealed from this reader, and 1999999 atoms is below the 2000000 that takes one",
    );
    expect(
      marksOf([record(1, seated, 1n, 2)], { ...credit, cap: 1n << 63n }),
    ).to.deep.equal([RECORD_STATE.credited]);
    expect(
      marksOf([record(1, seated, (1n << 62n) - 4_999_999n, 2)], {
        ...credit,
        cap: 1n << 63n,
      }),
      "BALANCE_CAP bounds the meter as the cap does",
    ).to.deep.equal([RECORD_STATE.refundable]);

    const ring = [
      { seq: 3n, state: RECORD_STATE.credited, amount: 100n },
      { seq: 4n, state: RECORD_STATE.refundable, amount: 200n },
      { seq: 5n, state: RECORD_STATE.credited, amount: 400n },
      { seq: 6n, state: RECORD_STATE.pending, amount: 800n },
    ];
    expect(bookedAhead(1_000n, ring, 4n)).to.equal(1_400n);
    expect(bookedAhead(1_000n, ring, 6n)).to.equal(1_000n);
    const mark = stepSource("inboxMark", "inboxSweep");
    for (const read of [
      "cursorFinalized(ctx)",
      "bookedAhead(",
      "minSeatDeposit",
      "freeSeats(",
    ]) {
      expect(mark, read).to.include(read);
    }
    expect(mark).to.include("marksOf(records, credit)");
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
    const seated = viewOf(depositor);
    const seatAt = 16 + 32 + ORDER_KEYS * 32;
    new DataView(seated.data.buffer).setUint32(seatAt, 7, true);
    expect(read(seated)).to.deep.equal({
      usable: true,
      found: "a ready view of the depositor",
      seat: 7,
    });
    expect(read(null, true)).to.deep.equal({
      usable: true,
      found: "a view sealed from this reader, its permission open",
      seat: null,
    });
    expect(read(null)).to.deep.equal({
      usable: false,
      found: "no view",
      seat: null,
    });
    expect(read(viewOf(depositor, false))).to.deep.equal({
      usable: false,
      found: "a view that is not ready",
      seat: null,
    });
    expect(read(viewOf(other))).to.deep.equal({
      usable: false,
      found: "a view of another owner",
      seat: null,
    });
    expect(read({ owner: other, data: viewOf(depositor).data })).to.deep.equal({
      usable: false,
      found: "an account the program does not own",
      seat: null,
    });
    expect(read({ owner: PROGRAM_ID, data: new Uint8Array(12) })).to.deep.equal(
      { usable: false, found: "an account that is not a view", seat: null },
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

  it("refunds a refundable record to another token account of the inbox's mint its depositor owns with no delegate, refusing every other first, and sends it on Solana as anyone may", () => {
    const [depositor, other] = depositors;
    const to = Keypair.generate().publicKey.toBase58();
    const mint = Keypair.generate().publicKey;
    expect(
      nextAdminRequest({ ACTION: "inbox-refund", SEQ: "7", TO: to }),
    ).to.deep.equal({ action: "inbox-refund", apply: false, seq: 7n, to });
    const refusals: [Record<string, string>, RegExp][] = [
      [{ ACTION: "inbox-refund", TO: to }, /SEQ/],
      [{ ACTION: "inbox-refund", SEQ: "0", TO: to }, /SEQ is 0/],
      [{ ACTION: "inbox-refund", SEQ: "7", TO: "nobody" }, /TO/],
    ];
    for (const [settings, refusal] of refusals) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }
    const record = { seq: 7n, depositor, state: RECORD_STATE.refundable };
    const account = {
      mint,
      owner: depositor,
      delegate: null,
      isInitialized: true,
      isFrozen: false,
    };
    const refusal = (
      found: Parameters<typeof refundToRefusal>[1],
      held: Parameters<typeof refundToRefusal>[4],
    ) => refundToRefusal(7n, found, mint, to, held);
    expect(refusal(record, account)).to.equal(null);
    const refused: [
      Parameters<typeof refundToRefusal>[1],
      Parameters<typeof refundToRefusal>[4],
      RegExp,
    ][] = [
      [undefined, account, /The inbox ring does not hold record 7/],
      [
        { ...record, state: RECORD_STATE.refunded },
        account,
        /Record 7 is refunded already/,
      ],
      [
        { ...record, state: RECORD_STATE.credited },
        account,
        /Record 7 is not marked refundable/,
      ],
      [
        { ...record, state: RECORD_STATE.pending },
        account,
        /Record 7 is not marked refundable/,
      ],
      [record, null, /is not a token account on Solana/],
      [
        record,
        { ...account, mint: other },
        /holds another mint than the inbox's/,
      ],
      [
        record,
        { ...account, owner: other },
        /is owned by .*, not the record's depositor/,
      ],
      [record, { ...account, isFrozen: true }, /is frozen/],
      [record, { ...account, isInitialized: false }, /is not initialised/],
      [record, { ...account, delegate: other }, /has a delegate/],
    ];
    for (const [found, held, why] of refused) {
      expect(refusal(found, held), String(why)).to.match(why);
    }
    const step = NEXT_ADMIN_STEPS["inbox-refund"];
    expect(step.signedOnSolanaBy).to.equal(undefined);
    expect(step.send).to.be.a("function");
    const source = stepSource("inboxRefund", "windDown");
    expect(source.indexOf("refundToRefusal(")).to.be.within(
      0,
      source.indexOf(".refundDeposit("),
    );
    expect(source).to.include("ctx.on.solana");
    expect(source).to.include('"finalized"');
    const bot = readFileSync("ops/inbox-credit.ts", "utf8");
    expect(bot).to.not.match(/createAssociatedTokenAccount|createAccount/);
  });

  it("pays a refund to a token account its depositor already holds, and creates none unless it holds none", () => {
    const [depositor, other] = depositors;
    const mint = Keypair.generate().publicKey;
    const record = {
      seq: 7n,
      depositor,
      state: RECORD_STATE.refundable,
    };
    const held = {
      mint,
      owner: depositor,
      delegate: null,
      isInitialized: true,
      isFrozen: false,
    };
    const at = () => Keypair.generate().publicKey;
    const frozen = { address: at(), account: { ...held, isFrozen: true } };
    const delegated = { address: at(), account: { ...held, delegate: other } };
    const good = { address: at(), account: held };
    const second = { address: at(), account: held };
    expect(
      reusableRefundAccount(7n, record, mint, [
        frozen,
        delegated,
        good,
        second,
      ]),
    ).to.equal(good.address.toBase58());
    expect(
      reusableRefundAccount(7n, record, mint, [frozen, delegated]),
    ).to.equal(null);
    expect(reusableRefundAccount(7n, record, mint, [])).to.equal(null);
    expect(
      nextAdminRequest({ ACTION: "inbox-refund", SEQ: "7" }),
      "TO may be left out: the tool then looks for an account the depositor already holds",
    ).to.deep.equal({
      action: "inbox-refund",
      apply: false,
      seq: 7n,
      to: null,
    });
    expect(NEXT_ADMIN_HELP["inbox-refund"]).to.match(/already holds/);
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

describe("the admin command's vault steps", () => {
  const limits = {
    CAP_TOTAL: "1000000000",
    CAP_HOLDER: "100000000",
    MIN_DEPOSIT: "1000000",
    FLOOR: "1000000",
    EPOCH_SECONDS: "3600",
    IMPAIR_GRACE: "7200",
    MARK_AGE: "60",
  };
  const parsed = {
    capTotal: 1_000_000_000n,
    capHolder: 100_000_000n,
    minDeposit: 1_000_000n,
    floor: 1_000_000n,
    epochSeconds: 3_600n,
    impairGrace: 7_200n,
    markAge: 60n,
  };
  const admin = Keypair.generate().publicKey;
  const bot = Keypair.generate().publicKey;
  const vaults = new VaultInstructionsV4(PROGRAM_ID);

  /** A ready vault account with `mode`, `botKey` and `limits`, as `decodeVault` reads it. */
  function vaultBytes(
    mode: number,
    botKey: PublicKey,
    stored = parsed,
    {
      seat = 10,
      escrowSeat = 11,
      shares = 0n,
      holders = [] as [PublicKey, boolean][],
    } = {},
  ): Buffer {
    const data = Buffer.alloc(VAULT_LEN);
    data.writeUInt32LE(seat, 16);
    data.writeUInt32LE(escrowSeat, 20);
    data.writeBigUInt64LE(shares, 96);
    data.writeBigUInt64LE(shares, 104);
    data.writeBigUInt64LE(1n << 62n, 208);
    holders.forEach(([owner, allowed], at) => {
      owner.toBuffer().copy(data, 256 + at * 80);
      data.writeUInt32LE(allowed ? 1 : 0, 256 + at * 80 + 64);
    });
    data.write("nwvault_", 0);
    data[8] = 1;
    data[24] = mode;
    botKey.toBuffer().copy(data, 32);
    data.writeBigUInt64LE(stored.capTotal, 176);
    data.writeBigUInt64LE(stored.capHolder, 184);
    data.writeBigUInt64LE(stored.minDeposit, 192);
    data.writeBigUInt64LE(stored.floor, 200);
    data.writeBigInt64LE(stored.epochSeconds, 216);
    data.writeBigInt64LE(stored.impairGrace, 232);
    data.writeBigInt64LE(stored.markAge, 240);
    return data;
  }

  const context = (
    vault: Buffer | null,
    {
      gates = VAULT | CORE4,
      paused = false,
      ledger = null as Buffer | null,
    } = {},
  ) => {
    const addresses = new Instructions(PROGRAM_ID).addresses;
    return {
      signer: admin,
      root: { gates },
      exchange: { paused, layout: EXCHANGE_LAYOUT_NEXT },
      on: {
        instructions: { programId: PROGRAM_ID, addresses },
        rollup: {
          getAccountInfo: async (address: PublicKey) => {
            const data = address.equals(addresses.ledger) ? ledger : vault;
            return data === null ? null : { data };
          },
        },
      },
    } as unknown as AdminContext;
  };

  /** A ledger of 8 seats whose free list is `seats`, in that order. */
  function ledgerFreeing(...seats: number[]): Buffer {
    const data = Buffer.from(ledgerBytes(8, 0));
    let link = 20;
    for (const seat of seats) {
      if (link === 20) data.writeUInt32LE(seat + 1, link);
      else data.writeUInt16LE(seat + 1, link);
      link = ledgerLen(seat) + 300;
    }
    return data;
  }

  const init = { ACTION: "vault-init", ...limits };
  const mode = (value: string) => ({ ACTION: "vault-mode", MODE: value });
  const naming = (value: string) => ({ ACTION: "vault-bot", BOT: value });

  const stepFor = (settings: Record<string, string>) => {
    const request = nextAdminRequest(settings);
    const step = stepOf(request);
    return {
      build: (ctx: AdminContext) => step.build(ctx, request),
      readBack: (ctx: AdminContext) => step.readBack(ctx, request),
    };
  };

  it("reads every limit, the door and the bot key, and refuses figures outside the program's bounds", () => {
    expect(nextAdminRequest(init)).to.deep.equal({
      action: "vault-init",
      apply: false,
      limits: parsed,
    });
    expect(
      nextAdminRequest({ ...mode("allowlist"), APPLY: "yes" }),
    ).to.deep.equal({
      action: "vault-mode",
      apply: true,
      mode: VAULT_MODE.allowlist,
    });
    expect(nextAdminRequest(mode("closed"))).to.include({
      mode: VAULT_MODE.closed,
    });
    expect(nextAdminRequest(naming(bot.toBase58()))).to.include({
      key: bot.toBase58(),
    });
    expect(nextAdminRequest(naming("none"))).to.include({ key: null });

    const refusals: [Record<string, string>, RegExp][] = [
      ...Object.keys(limits).map((name): [Record<string, string>, RegExp] => [
        { ...init, [name]: "" },
        new RegExp(`Set ${name}`),
      ]),
      [{ ...init, MIN_DEPOSIT: "0" }, /bounds/],
      [{ ...init, FLOOR: "0" }, /bounds/],
      [{ ...init, CAP_TOTAL: String(2n ** 40n + 1n) }, /bounds/],
      [{ ...init, CAP_HOLDER: String(2n ** 40n + 1n) }, /bounds/],
      [{ ...init, EPOCH_SECONDS: "3599" }, /bounds/],
      [{ ...init, EPOCH_SECONDS: "604801" }, /bounds/],
      [{ ...init, MARK_AGE: "0" }, /bounds/],
      [{ ...init, MARK_AGE: "121" }, /bounds/],
      [{ ...init, IMPAIR_GRACE: "119" }, /bounds/],
      [{ ...init, IMPAIR_GRACE: "604801" }, /bounds/],
      [mode("open"), /MODE to closed or allowlist/],
      [{ ACTION: "vault-mode" }, /MODE/],
      [{ ACTION: "vault-bot" }, /BOT/],
      [naming("nobody"), /BOT/],
    ];
    for (const [settings, refusal] of refusals) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }
    for (const bound of [
      { CAP_TOTAL: String(2n ** 40n), EPOCH_SECONDS: "604800" },
      { MARK_AGE: "120", IMPAIR_GRACE: "240" },
    ]) {
      expect(() => nextAdminRequest({ ...init, ...bound })).to.not.throw();
    }
  });

  it("creates a vault only with the vault gate open, the exchange unpaused and no vault yet, and reads back its limits", async () => {
    const { build, readBack } = stepFor(init);
    expect(await build(context(null))).to.deep.equal([
      vaults.init(admin, parsed),
    ]);
    await rejects(build(context(null, { gates: CORE4 })), /OPEN=vault/);
    await rejects(build(context(null, { paused: true })), /paused/);
    await rejects(
      build(context(vaultBytes(VAULT_MODE.closed, PublicKey.default))),
      /exists already/,
    );
    expect(await readBack(context(null))).to.equal(null);
    expect(
      await readBack(
        context(
          vaultBytes(VAULT_MODE.closed, PublicKey.default, {
            ...parsed,
            floor: 2n,
          }),
        ),
      ),
    ).to.equal(null);
    expect(
      await readBack(context(vaultBytes(VAULT_MODE.closed, PublicKey.default))),
    ).to.match(/closed/);
  });

  it("creates a vault only where a readable ledger has the two free seats it takes", async () => {
    const { build } = stepFor(init);
    for (const free of [[], [2]]) {
      await rejects(
        build(context(null, { ledger: ledgerFreeing(...free) })),
        /two free seats.*Nothing was sent\.$/,
      );
    }
    expect(
      await build(context(null, { ledger: ledgerFreeing(2, 3) })),
    ).to.deep.equal([vaults.init(admin, parsed)]);
  });

  it("sets the door of an existing vault, and reads it back", async () => {
    const { build, readBack } = stepFor(mode("allowlist"));
    const closed = vaultBytes(VAULT_MODE.closed, PublicKey.default);
    const listed = vaultBytes(VAULT_MODE.allowlist, PublicKey.default);
    expect(await build(context(closed))).to.deep.equal([
      vaults.setMode(admin, VAULT_MODE.allowlist),
    ]);
    await rejects(build(context(null)), /ACTION=vault-init/);
    await rejects(build(context(listed)), /already/);
    expect(await readBack(context(closed))).to.equal(null);
    expect(await readBack(context(listed))).to.match(/allowlist/);
  });

  it("names the bot key of an existing vault or revokes it, and reads it back", async () => {
    const none = vaultBytes(VAULT_MODE.closed, PublicKey.default);
    const named = vaultBytes(VAULT_MODE.closed, bot);
    const set = stepFor(naming(bot.toBase58()));
    expect(await set.build(context(none))).to.deep.equal([
      vaults.setBot(admin, bot),
    ]);
    await rejects(set.build(context(null)), /ACTION=vault-init/);
    await rejects(set.build(context(named)), /already/);
    expect(await set.readBack(context(none))).to.equal(null);
    expect(await set.readBack(context(named))).to.include(bot.toBase58());

    const revoke = stepFor(naming("none"));
    expect(await revoke.build(context(named))).to.deep.equal([
      vaults.setBot(admin, PublicKey.default),
    ]);
    await rejects(revoke.build(context(none)), /already/);
    expect(await revoke.readBack(context(none))).to.match(/no bot key/);
  });

  const holder = Keypair.generate().publicKey;
  const allowing = (allowed: string, owner = holder) => ({
    ACTION: "vault-allow",
    OWNER: owner.toBase58(),
    ALLOWED: allowed,
  });
  const relimiting = { ACTION: "vault-limits", ...limits };

  const funder = Keypair.generate();
  const FUNDER_SEAT = 3;
  const bootstrapping = {
    ACTION: "vault-bootstrap",
    FUNDER: funder.publicKey.toBase58(),
    FUNDER_SEAT: String(FUNDER_SEAT),
    BOOT_EQUITY: "1000000",
    BOOT_LOCKED: "1000000",
  };
  const made = (extra?: Parameters<typeof vaultBytes>[3]) =>
    vaultBytes(VAULT_MODE.closed, PublicKey.default, parsed, extra);

  /** A ledger whose seat `FUNDER_SEAT` is `owner`'s, holding `collateral`. */
  function ledgerOf(owner: PublicKey, collateral: bigint): Buffer {
    const data = Buffer.from(ledgerBytes(8, 1));
    const at = ledgerLen(FUNDER_SEAT);
    owner.toBuffer().copy(data, at);
    data.writeBigInt64LE(collateral, at + 40);
    return data;
  }

  const bootContext = ({
    vault = made() as Buffer | null,
    ledger = null as Buffer | null,
    gates = VAULT | CORE4,
    paused = false,
    homePages = 0,
  } = {}) => {
    const addresses = new Instructions(PROGRAM_ID).addresses;
    return {
      signer: admin,
      root: { gates, homePages },
      perps: [0, 1],
      exchange: { paused, layout: EXCHANGE_LAYOUT_NEXT },
      on: {
        instructions: { programId: PROGRAM_ID, addresses },
        rollup: {
          getAccountInfo: async (address: PublicKey) => {
            const data = address.equals(addresses.ledger) ? ledger : vault;
            return data === null ? null : { data };
          },
        },
      },
    } as unknown as AdminContext;
  };

  it("reads the holder, the new limits and the bootstrap, and refuses what the program would", () => {
    expect(nextAdminRequest(allowing("yes"))).to.deep.equal({
      action: "vault-allow",
      apply: false,
      owner: holder.toBase58(),
      allowed: true,
    });
    expect(nextAdminRequest(allowing("no"))).to.include({ allowed: false });
    expect(nextAdminRequest(relimiting)).to.deep.equal({
      action: "vault-limits",
      apply: false,
      limits: parsed,
    });
    expect(nextAdminRequest(bootstrapping)).to.deep.equal({
      action: "vault-bootstrap",
      apply: false,
      funder: funder.publicKey.toBase58(),
      funderSeat: FUNDER_SEAT,
      bootEquity: 1_000_000n,
      bootLocked: 1_000_000n,
      funderKeyFile: null,
    });
    expect(
      nextAdminRequest({
        ...bootstrapping,
        APPLY: "yes",
        FUNDER_KEY: "funder.json",
      }),
    ).to.include({ apply: true, funderKeyFile: "funder.json" });
    expect(() =>
      nextAdminRequest({
        ...bootstrapping,
        BOOT_EQUITY: "10000000",
        BOOT_LOCKED: "10000000",
      }),
    ).to.not.throw();

    const refusals: [Record<string, string>, RegExp][] = [
      [{ ...allowing("yes"), OWNER: "" }, /OWNER/],
      [allowing("yes", PublicKey.default), /all zero/],
      [allowing("maybe"), /ALLOWED to yes or no/],
      [{ ...relimiting, FLOOR: "0" }, /bounds/],
      [{ ...relimiting, MARK_AGE: "" }, /Set MARK_AGE/],
      [{ ...bootstrapping, FUNDER: "" }, /FUNDER/],
      [{ ...bootstrapping, FUNDER_SEAT: "" }, /FUNDER_SEAT/],
      [{ ...bootstrapping, BOOT_EQUITY: "0" }, /BOOT_EQUITY/],
      [
        { ...bootstrapping, BOOT_EQUITY: "10000001", BOOT_LOCKED: "10000001" },
        /10000000/,
      ],
      [{ ...bootstrapping, BOOT_LOCKED: "999999" }, /BOOT_LOCKED/],
      [{ ...bootstrapping, APPLY: "yes" }, /FUNDER_KEY/],
    ];
    for (const [settings, refusal] of refusals) {
      const said = JSON.stringify(settings);
      expect(() => nextAdminRequest(settings), said).to.throw(refusal);
      expect(() => nextAdminRequest(settings), said).to.throw(
        /Nothing was sent\.$/,
      );
    }
  });

  it("refuses the fee seat and the insurance seat as the seat that pays for a bootstrap", () => {
    for (const seat of ["0", "1"]) {
      expect(() =>
        nextAdminRequest({ ...bootstrapping, FUNDER_SEAT: seat }),
      ).to.throw(/FUNDER_SEAT is [01].*Nothing was sent\.$/);
    }
    expect(() =>
      nextAdminRequest({ ...bootstrapping, FUNDER_SEAT: "2" }),
    ).to.not.throw();
  });

  it("allows a holder or takes that away, refusing a change that changes nothing and a full table", async () => {
    const none = made();
    const listed = made({ holders: [[holder, true]] });
    const revoked = made({ holders: [[holder, false]] });
    const full = made({
      holders: Array.from({ length: 64 }, (): [PublicKey, boolean] => [
        Keypair.generate().publicKey,
        true,
      ]),
    });
    const allow = stepFor(allowing("yes"));
    expect(await allow.build(context(none))).to.deep.equal([
      vaults.allow(admin, holder, true),
    ]);
    await rejects(allow.build(context(null)), /ACTION=vault-init/);
    await rejects(allow.build(context(listed)), /already/);
    await rejects(allow.build(context(full)), /full/);
    expect(await allow.readBack(context(none))).to.equal(null);
    expect(await allow.readBack(context(listed))).to.include(holder.toBase58());

    const revoke = stepFor(allowing("no"));
    expect(await revoke.build(context(listed))).to.deep.equal([
      vaults.allow(admin, holder, false),
    ]);
    await rejects(revoke.build(context(none)), /already/);
    await rejects(revoke.build(context(revoked)), /already/);
    expect(await revoke.readBack(context(listed))).to.equal(null);
    expect(await revoke.readBack(context(revoked))).to.match(/not allowed/);
    expect(await revoke.readBack(context(none))).to.match(/not allowed/);
  });

  it("sets the limits of an existing vault, and reads them back", async () => {
    const { build, readBack } = stepFor(relimiting);
    const same = made();
    const other = vaultBytes(VAULT_MODE.closed, PublicKey.default, {
      ...parsed,
      floor: 2n,
    });
    expect(await build(context(other))).to.deep.equal([
      vaults.setLimits(admin, parsed),
    ]);
    await rejects(build(context(null)), /ACTION=vault-init/);
    await rejects(build(context(same)), /already/);
    expect(await readBack(context(other))).to.equal(null);
    expect(await readBack(context(same))).to.match(/limits/);
  });

  it("bootstraps the vault once from a seat the funder signs for, naming the pool once it is on", async () => {
    const { build, readBack } = stepFor(bootstrapping);
    const call = (poolPages?: number[]) =>
      vaults.bootstrap(
        admin,
        funder.publicKey,
        FUNDER_SEAT,
        1_000_000n,
        1_000_000n,
        { riskPages: [0], poolPages },
      );
    expect(await build(bootContext())).to.deep.equal([call()]);
    expect(await build(bootContext({ homePages: 1 }))).to.deep.equal([
      call(POOL_PAGE_NUMBERS),
    ]);
    expect(
      await build(
        bootContext({ ledger: ledgerOf(funder.publicKey, 1_000_000n) }),
      ),
    ).to.deep.equal([call()]);

    const refusals: [Parameters<typeof bootContext>[0], RegExp][] = [
      [{ gates: VAULT }, /core switch/],
      [{ paused: true }, /paused/],
      [{ vault: null }, /ACTION=vault-init/],
      [{ vault: made({ shares: 1n }) }, /bootstrapped already/],
      [{ vault: made({ seat: FUNDER_SEAT }) }, /vault's own/],
      [{ vault: made({ escrowSeat: FUNDER_SEAT }) }, /vault's own/],
      [
        {
          vault: vaultBytes(VAULT_MODE.closed, PublicKey.default, {
            ...parsed,
            floor: 1_000_001n,
          }),
        },
        /floor/,
      ],
      [{ ledger: ledgerOf(holder, 5_000_000n) }, /not the funder's/],
      [{ ledger: ledgerOf(funder.publicKey, 999_999n) }, /holds 999999/],
    ];
    for (const [state, refusal] of refusals) {
      await rejects(build(bootContext(state)), refusal);
    }
    expect(await readBack(bootContext())).to.equal(null);
    expect(
      await readBack(bootContext({ vault: made({ shares: 1_000_000n }) })),
    ).to.match(/1000000 locked shares/);
  });

  it("refuses to send a bootstrap with a key file that is not the funder's", async () => {
    const file = join(mkdtempSync(join(tmpdir(), "funder-")), "key.json");
    const other = Keypair.generate();
    writeFileSync(file, JSON.stringify(Array.from(other.secretKey)), {
      mode: 0o600,
    });
    const request = nextAdminRequest({
      ...bootstrapping,
      APPLY: "yes",
      FUNDER_KEY: file,
    });
    const step = stepOf(request);
    await rejects(
      step.send!(bootContext(), request, Keypair.generate(), []),
      /not FUNDER/,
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
      "inbox-refund",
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
