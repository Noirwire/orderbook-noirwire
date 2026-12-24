import { expect } from "chai";
import { Keypair } from "@solana/web3.js";
import {
  COUNT_SEATS_PER_CALL,
  MIGRATION_STEP,
  MIGRATION_STEPS_ALL,
  MigrationInstructionsV4,
  type MigrationState,
} from "../sdk/dist/index.js";
import {
  censusCallSize,
  instructionLines,
  nextLayoutRequest,
  nextMove,
  recordShows,
  refusalText,
  type Move,
} from "../ops/next-layouting";
import { gateNames, nextAdminRequest } from "../ops/next-admin-request";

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
    expect(() => nextLayoutRequest({ APPLY: "yes", CAP: "1.5" })).to.throw(
      /CAP is 1.5/,
    );
    expect(nextLayoutRequest({ APPLY: "yes", CAP: "9" })).to.deep.equal({
      apply: true,
      activate: false,
      abort: false,
      cap: 9n,
      countPerCall: COUNT_SEATS_PER_CALL,
    });
  });
});

describe("the admin command of the next layout", () => {
  it("reads each step with its figures, and sends only on APPLY=yes", () => {
    expect(nextAdminRequest({ ACTION: "features", GATES: "3" })).to.deep.equal({
      action: "features",
      apply: false,
      gates: 3,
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

  it("refuses an unknown step, a bit no feature uses, a missing figure and an APPLY that is not yes", () => {
    expect(() => nextAdminRequest({})).to.throw(/Set ACTION to one of/);
    expect(() => nextAdminRequest({ ACTION: "freeze" })).to.throw(/not freeze/);
    expect(() =>
      nextAdminRequest({ ACTION: "features", GATES: String(1 << 5) }),
    ).to.throw(/sets a bit no feature uses/);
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
});
