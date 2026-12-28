import { createHash } from "crypto";
import { mkdtempSync, readFileSync, writeFileSync } from "fs";
import { tmpdir } from "os";
import { join } from "path";
import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT,
  Instructions,
  MigrationInstructionsV4,
  PROGRAM_ID,
  decodeExchange,
  type Seat,
} from "../sdk/dist/index.js";
import { launchMarket } from "../sdk/dist/operator/index.js";
import { moveInstruction } from "../ops/next-layouting";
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
  localRefusal,
  moneyDifferences,
  moneyOf,
  parseFacts,
  population,
  rehearsalSettings,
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
