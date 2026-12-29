import { createHash } from "crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";
import { expect } from "chai";
import {
  Keypair,
  PublicKey,
  SystemProgram,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT,
  Instructions,
  MIGRATION_STEP,
  MigrationInstructionsV4,
  PROGRAM_ID,
  decodeExchange,
  type MigrationState,
  type Seat,
} from "../sdk/dist/index.js";
import { launchMarket } from "../sdk/dist/operator/index.js";
import {
  moveInstruction,
  nextMove,
  type Holding,
  type Move,
} from "../ops/next-layouting";
import {
  stepsToSwitch,
  type StepsIo,
  type StepsRun,
} from "../ops/next-layout-steps";
import {
  COUNTERPARTY_TICKS,
  DEFAULT_SEATS,
  LOCAL_ROLLUP,
  ROLES,
  SAMPLE_FACTS,
  abortAfter,
  bookedSum,
  cloneOf,
  costReport,
  crashBps,
  heldDifferences,
  leastLotsAt,
  localRefusal,
  moneyDifferences,
  moneyOf,
  parseFacts,
  population,
  rehearsalSettings,
  sidePlans,
  type Held,
  type SeatMoney,
} from "../ops/rehearse-clone";
import {
  factsOf,
  isKeyFile,
  keyFileRefusal,
  namedAccounts,
  type Reads,
} from "../ops/rehearse-facts";

const fixture = (name: string) =>
  JSON.parse(readFileSync(`tests/fixtures/${name}`, "utf8"));

/** The recorded exchange and ledger header, beside the SOL perp's market, feed and statistics, as an endpoint serving all of them would. */
function recordedReads(ledgerServed = true): Reads {
  const recorded = fixture("exchange-before-the-move.json");
  const accounts = fixture("rehearsal-reads.json");
  const exchange = Buffer.from(recorded.exchange, "base64");
  const ledger = Buffer.alloc(recorded.ledgerLen);
  Buffer.from(recorded.ledgerHeader, "base64").copy(ledger);
  const bytes = new Map<string, Buffer>([
    ["exchange", exchange],
    ["stats", Buffer.from(accounts.stats, "base64")],
    ["market 0", Buffer.from(accounts.market0, "base64")],
    ["price feed 0", Buffer.from(accounts.priceFeed0, "base64")],
    ...(ledgerServed ? [["ledger", ledger] as [string, Buffer]] : []),
  ]);
  return {
    programId: PROGRAM_ID,
    accounts: namedAccounts(
      new Instructions(PROGRAM_ID),
      decodeExchange(exchange),
    ).map(([name, address]) => {
      const data = bytes.get(name);
      return [
        name,
        address,
        data === undefined
          ? null
          : { data, lamports: 1_000 + data.length, owner: PROGRAM_ID },
      ];
    }),
    custody: new Map([[0, 4_210_000_000n]]),
    programData: Buffer.from(accounts.programData, "base64"),
  };
}

const FIXTURE_PROGRAM =
  "\x7fELF program bytes of the fixture, then a zero tail";

describe("the rehearsal's facts reader", () => {
  it("reads the recorded exchange and a SOL perpetual's market, mark and statistics as the facts the clone is built from", () => {
    const facts = factsOf(recordedReads());
    expect([
      facts.layout,
      facts.seatCapacity,
      facts.seatsInUse,
      facts.sweepAt,
      facts.exchange.perpMarkets,
    ]).to.deep.equal(["current", 2_048, 0, 0, [0, 1]]);
    expect([facts.insurance, facts.fees]).to.deep.equal(["0", "0"]);
    expect(facts.markets.map(({ id }) => id)).to.deep.equal([0]);
    const [market] = facts.markets;
    expect([
      market.params.tick,
      market.params.imBps,
      market.params.openInterestCap,
      market.price?.mark,
      market.price?.feed,
      market.price?.expo,
      market.openInterest,
      market.volume,
    ]).to.deep.equal([
      "10",
      2_000,
      "111111",
      "150120",
      6,
      -8,
      "4321",
      "123456789",
    ]);
    expect(facts.stats).to.deep.equal({ orders: "41337", fills: "9871" });
    expect(facts.tokens[0]).to.include({
      index: 0,
      custodyBalance: "4210000000",
    });
    const bytes = Buffer.from(FIXTURE_PROGRAM, "latin1");
    expect(facts.program).to.deep.equal({
      sha256: createHash("sha256").update(bytes).digest("hex"),
      bytes: bytes.length,
      upgradeAuthority: "11111111111111111111111111111112",
    });
    const served = (name: string) =>
      facts.accounts.find((account) => account.name === name)?.served;
    expect([
      served("exchange"),
      served("market 0"),
      served("market 1"),
    ]).to.deep.equal([true, true, false]);
    expect(
      fixture("rehearsal-facts.json").markets[0].params,
      "the sample facts carry the market as the reader reads it",
    ).to.deep.equal(market.params);
  });

  it("says nothing of the seats where the ledger is sealed", () => {
    const facts = factsOf(recordedReads(false));
    expect([
      facts.seatsInUse,
      facts.sweepAt,
      facts.insurance,
      facts.fees,
    ]).to.deep.equal([null, null, null, null]);
    expect(facts.seatCapacity).to.equal(2_048);
  });

  it("refuses an argument, and any setting that names a key file", () => {
    const none = () => false;
    expect(keyFileRefusal([], { RPC: LOCAL_ROLLUP }, none)).to.equal(null);
    expect(keyFileRefusal(["key.json"], {}, none)).to.include(
      "takes no arguments",
    );
    expect(
      keyFileRefusal(
        [],
        { RPC: LOCAL_ROLLUP, WALLET: "/held/key.json" },
        (path) => path === "/held/key.json",
      ),
    ).to.include("WALLET name a key file");
    const dir = mkdtempSync(join(tmpdir(), "rehearse-facts-"));
    const key = join(dir, "key.json");
    writeFileSync(
      key,
      JSON.stringify(Array.from(Keypair.generate().secretKey)),
    );
    const short = join(dir, "short.json");
    writeFileSync(short, JSON.stringify(Array.from({ length: 63 }, () => 1)));
    expect([isKeyFile(key), isKeyFile(short), isKeyFile(dir)]).to.deep.equal([
      true,
      false,
      false,
    ]);
    expect(isKeyFile(join(dir, "absent.json"))).to.equal(false);
  });

  it("loads no key and sends nothing", () => {
    const source = readFileSync("ops/rehearse-facts.ts", "utf8");
    for (const sending of [
      "send(",
      "sendTransaction",
      "sendRawTransaction",
      "Keypair",
      "adminSigner",
      "heldKey",
    ]) {
      expect(source, sending).to.not.include(sending);
    }
  });
});

const sample = () => cloneOf(parseFacts(readFileSync(SAMPLE_FACTS, "utf8")));

describe("the rehearsal's clone", () => {
  it("sends to the local network alone", () => {
    expect(localRefusal(LOCAL_ROLLUP)).to.equal(null);
    expect(localRefusal("http://localhost:7799")).to.equal(null);
    expect(localRefusal("https://api.devnet.solana.com")).to.include(
      "not the local network",
    );
    expect(localRefusal("nowhere")).to.include("not an address");
    expect(() =>
      rehearsalSettings({ RPC: "https://rpc.example.com/key" }),
    ).to.throw("not the local network");
    expect(rehearsalSettings({})).to.deep.include({
      facts: SAMPLE_FACTS,
      seed: 1,
      seats: DEFAULT_SEATS,
    });
    expect(() => rehearsalSettings({ SEATS: "0" })).to.throw("SEATS");
  });

  it("clones the sample facts: 8,192 seats and the SOL perpetual at its launch settings, bound to no source", () => {
    const clone = sample();
    const launch = launchMarket(3_000_000_000n).settings;
    expect([
      clone.seatCapacity,
      clone.marketId,
      clone.mark,
      clone.custodyVisibility,
      clone.insurance,
      clone.market.tick,
      clone.market.baseLot,
      clone.market.priceSource,
    ]).to.deep.equal([
      8_192,
      0,
      150_120n,
      "public",
      3_000_000_000n,
      launch.tick,
      launch.baseLot,
      undefined,
    ]);
    const { limits } = clone.market;
    for (const name of [
      "imBps",
      "mmBps",
      "openInterestCap",
      "positionCap",
      "feeInsuranceShareBps",
      "settleWindow",
      "maxPriceAge",
      "fundingInterval",
    ] as const) {
      expect(limits[name], name).to.equal(launch.limits[name]);
    }
  });

  it("clones every perp market of the facts, three in the sample, and plans a long and a short on each beside the first's population", () => {
    const clone = sample();
    expect(clone.marketId).to.equal(0);
    expect(
      clone.sides.map(({ marketId, mark }) => [marketId, mark]),
    ).to.deep.equal([
      [1, 449_900n],
      [2, 739_100n],
    ]);
    const plans = sidePlans(7, clone.sides);
    expect(sidePlans(7, clone.sides)).to.deep.equal(plans);
    expect(sidePlans(8, clone.sides)).to.not.deep.equal(plans);
    expect(plans.map(({ marketId, side }) => [marketId, side])).to.deep.equal([
      [1, "long"],
      [1, "short"],
      [2, "long"],
      [2, "short"],
    ]);
    for (const plan of plans) {
      const found = clone.sides.find(
        ({ marketId }) => marketId === plan.marketId,
      );
      if (found === undefined) throw new Error(`market ${plan.marketId}`);
      const { market, mark } = found;
      expect(plan.lots >= leastLotsAt(market, mark)).to.equal(true);
      const initial =
        (plan.lots * mark * BigInt(market.limits.imBps)) / 10_000n;
      expect(
        plan.collateral > 2n * initial,
        `market ${plan.marketId}, ${plan.side}: past twice its initial margin`,
      ).to.equal(true);
    }
    expect(
      population(7, 300, clone.market, clone.mark).some(
        ({ role, spot }) => role === "spot" && spot > 0n,
      ),
      "a seat holds a spot balance",
    ).to.equal(true);
  });

  it("refuses facts whose every perp market is not named with its mark", () => {
    const facts = JSON.parse(readFileSync(SAMPLE_FACTS, "utf8"));
    const without = (id: number) => ({
      ...facts,
      markets: facts.markets.filter(
        (market: { id: number }) => market.id !== id,
      ),
    });
    expect(() => parseFacts(JSON.stringify(without(2)))).to.throw(
      "no settings for perp market 2",
    );
    const unpriced = {
      ...facts,
      markets: facts.markets.map((market: { id: number }) =>
        market.id === 1 ? { ...market, price: null } : market,
      ),
    };
    expect(() => parseFacts(JSON.stringify(unpriced))).to.throw(
      "no mark for perp market 1",
    );
  });

  it("refuses facts of another layout, or with no mark", () => {
    const facts = JSON.parse(readFileSync(SAMPLE_FACTS, "utf8"));
    expect(() =>
      parseFacts(JSON.stringify({ ...facts, layoutWord: EXCHANGE_LAYOUT + 1 })),
    ).to.throw("current layout only");
    const unpriced = {
      ...facts,
      markets: [{ ...facts.markets[0], price: null }],
    };
    expect(() => parseFacts(JSON.stringify(unpriced))).to.throw("no mark");
  });

  it("draws the same population from the same seed, every state from nine seats on, each sized against the crash", () => {
    const { market, mark } = sample();
    const seats = population(7, 300, market, mark);
    expect(population(7, 300, market, mark)).to.deep.equal(seats);
    expect(population(8, 300, market, mark)).to.not.deep.equal(seats);
    expect(seats.slice(0, ROLES.length).map(({ role }) => role)).to.deep.equal([
      ...ROLES,
    ]);
    expect(seats[0].collateral, "the first flat seat holds one atom").to.equal(
      1n,
    );
    const crash = crashBps(market);
    const bps = 10_000n;
    const mm = BigInt(market.limits.mmBps);
    for (const seat of seats) {
      const notional = seat.lots * mark;
      const left = seat.collateral - (notional * crash) / bps;
      const maintenance = (((notional * (bps - crash)) / bps) * mm) / bps;
      if (seat.role === "liquidatable") {
        expect(left > 0n && left < maintenance, "between zero and maintenance")
          .to.be.true;
      } else if (seat.role === "underwater") {
        expect(left < 0n, "below zero").to.be.true;
      } else if (["long", "guarded", "keyReset"].includes(seat.role)) {
        expect(left > maintenance, `a ${seat.role} seat survives`).to.be.true;
      }
      for (const { ticks } of seat.resting) {
        expect(ticks).to.be.above(COUNTERPARTY_TICKS);
      }
    }
    expect(() =>
      population(
        7,
        300,
        {
          ...market,
          limits: { ...market.limits, openInterestCap: 1n },
        },
        mark,
      ),
    ).to.throw("open interest cap");
  });

  it("aborts the drill after a number of calls the seed draws, at least one", () => {
    const drawn = Array.from({ length: 50 }, (_, seed) => abortAfter(seed, 40));
    expect(drawn.every((calls) => calls >= 1 && calls <= 40)).to.be.true;
    expect(abortAfter(3, 40)).to.equal(abortAfter(3, 40));
    expect(new Set(drawn).size).to.be.above(5);
  });
});

const seatMoney = (seat: number, collateral: bigint): SeatMoney => ({
  seat,
  owner: new PublicKey(seat + 1).toBase58(),
  collateral,
  spot: [
    { available: 5n, locked: 2n },
    { available: 0n, locked: 0n },
  ],
  positions: [
    {
      marketId: 0,
      base: 3n,
      quote: -450n,
      fundingCheckpoint: 10n,
      openBidLots: 1n,
      openAskLots: 0n,
      openOrders: 1,
    },
  ],
});

describe("the rehearsal's accounting", () => {
  const before = [seatMoney(0, 40n), seatMoney(2, 100n), seatMoney(3, 250n)];

  it("finds nothing when every seat is as it was, and books collateral, collateral spot and each position at its funding index", () => {
    expect(moneyDifferences(before, structuredClone(before))).to.deep.equal([]);
    expect(bookedSum([before[1]], new Map([[0, 12n]]), 0)).to.equal(
      100n + 7n - 450n - 3n * 2n,
    );
  });

  it("catches a one-atom loss", () => {
    const after = structuredClone(before);
    after[1].collateral -= 1n;
    expect(moneyDifferences(before, after)).to.deep.equal([
      'seat 2 collateral: "100" became "99"',
    ]);
  });

  it("catches two seats that exchanged value, which leaves the total as it was", () => {
    const after = structuredClone(before);
    [after[1].collateral, after[2].collateral] = [250n, 100n];
    const index = new Map([[0, 12n]]);
    expect(bookedSum(after, index, 0)).to.equal(bookedSum(before, index, 0));
    expect(moneyDifferences(before, after)).to.have.length(2);
  });

  it("catches a position gone, and a seat gone or new", () => {
    const after = structuredClone(before);
    after[2].positions = [];
    expect(moneyDifferences(before, after)[0]).to.match(/^seat 3 positions:/);
    expect(moneyDifferences(before, before.slice(0, 2))).to.deep.equal([
      "seat 3: open before, not after",
    ]);
    expect(moneyDifferences(before.slice(0, 2), before)).to.deep.equal([
      "seat 3: open after, not before",
    ]);
  });

  it("reads the money of open seats only, by their index", () => {
    const open = {
      status: 1,
      owner: PublicKey.default,
      collateral: 9n,
      spot: [{ available: 1n, locked: 0n }],
      positions: [],
    } as unknown as Seat;
    const closed = { ...open, status: 0 } as Seat;
    expect(moneyOf([closed, open]).map(({ seat }) => seat)).to.deep.equal([1]);
  });

  it("finds every byte and lamport change but those allowed for an account", () => {
    const held = (bytes: number[], lamports: number): Held => ({
      data: Buffer.from(bytes),
      lamports,
    });
    const before = new Map([
      ["exchange", held([1, 2, 3, 4], 100)],
      ["ledger", held([5, 6], 50)],
    ]);
    const same = new Map<string, Held | null>(before);
    expect(heldDifferences(before, same, new Map())).to.deep.equal([]);
    const after = new Map<string, Held | null>([
      ["exchange", held([1, 2, 3, 9], 90)],
      ["ledger", null],
    ]);
    expect(heldDifferences(before, after, new Map())).to.deep.equal([
      "exchange: bytes changed from byte 3",
      "exchange: lamports 100 became 90",
      "ledger: gone",
    ]);
    expect(
      heldDifferences(
        before,
        after,
        new Map([
          ["exchange", ["bytes", "lamports"] as ("bytes" | "lamports")[]],
        ]),
      ),
    ).to.deep.equal(["ledger: gone"]);
  });

  it("builds each step of the move as the move's builders do, with the census's call size and the cap", () => {
    const moves = new MigrationInstructionsV4(PROGRAM_ID);
    const admin = Keypair.generate().publicKey;
    const token = { mint: Keypair.generate().publicKey, custodyNonce: 3n };
    const context = { created: [0], perps: [0], token, census: 512, cap: 9n };
    expect(
      moveInstruction({ step: "count_seats_v4" }, moves, admin, context).data,
    ).to.deep.equal(moves.countSeats(admin, 512, [0]).data);
    expect(
      moveInstruction({ step: "migrate_meter_v4" }, moves, admin, context).data,
    ).to.deep.equal(moves.migrateMeter(admin, 9n, token).data);
  });

  it("drives the move with the move tool's own step loop, not a sequence of its own", () => {
    const rehearsal = readFileSync("tests/v4/rehearsal.ts", "utf8");
    expect(rehearsal).to.include('from "../../ops/next-layout-steps"');
    expect(rehearsal).to.include("await stepsToSwitch(");
    expect(rehearsal).to.not.include("function driven(");
    expect(rehearsal).to.not.include("moveInstruction(");
    const tool = readFileSync("ops/next-layout.ts", "utf8");
    expect(tool).to.include('from "./next-layout-steps"');
    expect(tool).to.not.include("async function stepsToSwitch(");
  });

  it("sums the cost of each step and in total, with the longest outage", () => {
    const report = costReport(
      [
        { step: "freeze_v4", seconds: 1, rent: 10, fees: 5 },
        { step: "migrate_heap_v4", seconds: 2, rent: 20, fees: 5 },
        { step: "migrate_heap_v4", seconds: 3, rent: 30, fees: 5 },
      ],
      [12, 40],
    );
    expect(report.steps.map(({ step, calls }) => [step, calls])).to.deep.equal([
      ["freeze_v4", 1],
      ["migrate_heap_v4", 2],
    ]);
    expect(report.total).to.deep.equal({
      calls: 3,
      seconds: 6,
      rent: 60,
      fees: 15,
    });
    expect(report.longestOutageSeconds).to.equal(40);
    expect(costReport([], []).longestOutageSeconds).to.equal(0);
  });
});

/** A move's record that every step changes as the program would, and the exchange's layout after the switch. */
class FakeMove {
  readonly moves = new MigrationInstructionsV4(PROGRAM_ID);
  readonly admin = Keypair.generate().publicKey;
  readonly sent: string[] = [];
  readonly lines: string[] = [];
  switched = false;
  /** Refuses the census call that would read this seat, with a program error. */
  refusedSeat: number | null = null;
  /** Refuses the next switch once, as when the cursor moved after the meter step. */
  cursorMoved = false;
  /** Stops the run before the call after this many calls, as a run that is stopped. */
  stopAfter = Number.MAX_SAFE_INTEGER;
  /** What Solana holds, by address; it holds nothing anywhere else, and the rollup nothing at all. */
  readonly onSolana = new Map<string, Holding>();
  state: MigrationState;

  constructor(
    readonly perps: number[],
    seats: number,
  ) {
    this.state = {
      header: { tag: "nwmigrat", ready: true, marketId: 0, bump: 255 },
      freezes: 1,
      seats,
      perps: perps.reduce((mask, id) => mask | (1 << id), 0),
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
    };
  }

  io(): StepsIo {
    return {
      send: async (move, instruction) => this.sendOf(move, instruction),
      record: async () => ({ ...this.state }),
      switched: async () => this.switched,
      showInbox: async () => {
        this.lines.push("inbox");
      },
      custodyNow: async () => "4210000000 atoms, read now",
      chains: {
        solana: {
          getAccountInfo: async (address) =>
            this.onSolana.get(address.toBase58()) ?? null,
        },
        rollup: { getAccountInfo: async () => null },
      },
    };
  }

  run(request: StepsRun["request"]): StepsRun {
    return {
      admin: this.admin,
      moves: this.moves,
      request,
      context: { created: this.perps, token: TOKEN },
      io: this.io(),
    };
  }

  private sendOf(move: Move, instruction: TransactionInstruction): string {
    if (this.sent.length >= this.stopAfter) throw new Error("the run stopped");
    const bit = (id: number) => 1 << id;
    const state = { ...this.state };
    switch (move.step) {
      case "clear_triggers_v4":
        state.cleared |= bit(move.marketId);
        break;
      case "migrate_root_v4":
        state.steps |= MIGRATION_STEP.root4;
        break;
      case "migrate_risk_page_v4":
        state.riskPages |= bit(move.page);
        break;
      case "migrate_pool_page_v4":
        state.poolPages |= bit(move.page);
        break;
      case "migrate_sidecar_v4":
        state.steps |= MIGRATION_STEP.sidecar;
        break;
      case "migrate_heap_v4":
        state.heaps |= bit(move.marketId);
        break;
      case "migrate_market_ext_v4":
        state.exts |= bit(move.marketId);
        break;
      case "count_seats_v4": {
        const one = this.moves.countSeats(this.admin, 1, this.perps).data;
        const reads = instruction.data.equals(one) ? 1 : CENSUS;
        const last = state.counted + reads;
        if (
          this.refusedSeat !== null &&
          state.counted <= this.refusedSeat &&
          this.refusedSeat < last
        ) {
          throw new Error('custom program error: {"Custom":6290}');
        }
        state.counted = Math.min(last, state.seats);
        state.finished = state.counted === state.seats;
        state.booked += 100n;
        break;
      }
      case "migrate_meter_v4":
        state.steps |= MIGRATION_STEP.meter;
        break;
      case "activate_layout_v4":
        if (this.cursorMoved) {
          this.cursorMoved = false;
          throw new Error('custom program error: {"Custom":6293}');
        }
        this.switched = true;
        break;
    }
    this.state = state;
    this.sent.push(move.step);
    return `signature ${this.sent.length}`;
  }
}

const CENSUS = 1_024;
const TOKEN = { mint: Keypair.generate().publicKey, custodyNonce: 3n };
const request = (activate: boolean) => ({
  activate,
  cap: 9n,
  countPerCall: CENSUS,
});

describe("the move's step loop", () => {
  let printed: string[];
  let shownBefore: typeof console.log;
  beforeEach(() => {
    printed = [];
    shownBefore = console.log;
    console.log = (...parts: unknown[]) => printed.push(parts.join(" "));
  });
  afterEach(() => {
    console.log = shownBefore;
  });

  it("sends every step the record says is next, each read back, and stops at the decide step without the switch", async () => {
    const move = new FakeMove([0, 1, 2], 2_048);
    await stepsToSwitch(move.run(request(false)), move.state);
    const count = (step: string) =>
      move.sent.filter((sent) => sent === step).length;
    expect(move.sent[0]).to.equal("migrate_root_v4");
    expect(
      move.sent.slice(move.sent.indexOf("clear_triggers_v4")),
      "nothing created after the first clear but the meter step's two",
    ).to.deep.equal([
      "clear_triggers_v4",
      "clear_triggers_v4",
      "clear_triggers_v4",
      "count_seats_v4",
      "count_seats_v4",
      "migrate_meter_v4",
    ]);
    expect(move.sent.at(-1)).to.equal("migrate_meter_v4");
    expect(count("clear_triggers_v4")).to.equal(3);
    expect(count("migrate_heap_v4")).to.equal(3);
    expect(count("migrate_market_ext_v4")).to.equal(3);
    expect(count("count_seats_v4")).to.equal(2);
    expect(count("activate_layout_v4")).to.equal(0);
    expect(move.switched).to.equal(false);
    expect(nextMove(move.state).step).to.equal("activate_layout_v4");
    const output = printed.join("\n");
    expect(output).to.match(/decide.*the meter books 200 atoms/);
    expect(output).to.include("4210000000 atoms, read now");
    expect(output).to.match(/switch.*APPLY=yes ACTIVATE=yes/);
  });

  it("resumes from the record after a stopped run, sending no step the record shows done", async () => {
    const whole = new FakeMove([0, 1, 2], 2_048);
    await stepsToSwitch(whole.run(request(false)), whole.state);

    const move = new FakeMove([0, 1, 2], 2_048);
    move.stopAfter = 9;
    let stopped: unknown;
    await stepsToSwitch(move.run(request(false)), move.state).catch(
      (error) => (stopped = error),
    );
    expect(String(stopped)).to.include("the run stopped");
    expect(move.sent).to.have.length(9);
    move.stopAfter = Number.MAX_SAFE_INTEGER;
    await stepsToSwitch(move.run(request(false)), move.state);
    expect(move.sent).to.deep.equal(whole.sent);
  });

  it("sends the switch with ACTIVATE=yes and waits for the exchange to read back the next layout", async () => {
    const move = new FakeMove([0, 1, 2], 2_048);
    await stepsToSwitch(move.run(request(false)), move.state);
    const built = move.sent.length;
    await stepsToSwitch(move.run(request(true)), move.state);
    expect(move.sent.slice(built)).to.deep.equal(["activate_layout_v4"]);
    expect(move.switched).to.equal(true);
    expect(printed.join("\n")).to.include("the next layout is active");
  });

  it("sends the meter step again and then the switch when the switch finds the cursor moved", async () => {
    const move = new FakeMove([0], 1_024);
    await stepsToSwitch(move.run(request(false)), move.state);
    const built = move.sent.length;
    move.cursorMoved = true;
    await stepsToSwitch(move.run(request(true)), move.state);
    expect(move.sent.slice(built)).to.deep.equal([
      "migrate_meter_v4",
      "activate_layout_v4",
    ]);
  });

  it("reads the addresses the meter step creates before it sends it, and stops naming one that holds lamports on Solana", async () => {
    const move = new FakeMove([0], 1_024);
    move.onSolana.set(move.moves.cursor.toBase58(), {
      owner: SystemProgram.programId,
      lamports: 890_880,
      data: Buffer.alloc(0),
    });
    let refused: unknown;
    await stepsToSwitch(move.run(request(false)), move.state).catch(
      (error) => (refused = error),
    );
    expect(String(refused)).to.include(
      `cursor 0 at ${move.moves.cursor.toBase58()} holds 890880 lamports and 0 bytes on Solana`,
    );
    expect(String(refused)).to.match(
      /the meter step would be refused.*Nothing more was sent/,
    );
    expect(move.sent.at(-1)).to.equal("count_seats_v4");
    expect(move.sent).to.not.include("migrate_meter_v4");

    move.onSolana.clear();
    await stepsToSwitch(move.run(request(false)), move.state);
    expect(move.sent.at(-1)).to.equal("migrate_meter_v4");
  });

  it("narrows a refused census call to one seat a call and names the seat it stops on", async () => {
    const move = new FakeMove([0], 2_048);
    move.refusedSeat = 1_030;
    let refused: unknown;
    await stepsToSwitch(move.run(request(false)), move.state).catch(
      (error) => (refused = error),
    );
    expect(String(refused)).to.match(/The census stops on seat 1030: .*6290/);
    expect(move.state.counted).to.equal(1_030);
    expect(printed.join("\n")).to.match(
      /the 1024 seats from seat 1024 were refused/,
    );
  });
});
