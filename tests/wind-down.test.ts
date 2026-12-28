import { expect } from "chai";
import { createHash } from "node:crypto";
import { PublicKey, type TransactionInstruction } from "@solana/web3.js";
import {
  AddressesV4,
  Addresses,
  MARKET_EXT_LEN,
  MARKET_EXT_TAG,
  POOL_PAGE_NUMBERS,
  PROGRAM_ID,
  WIND_DOWN,
  decodeMarketExt,
  marketExtAddress,
  settleWoundDown,
  settleWoundDownRange,
  startWindDown,
  windDownBand,
} from "../sdk/dist/index.js";
import { shardSeats } from "../ops/keeper-accounts";
import {
  SETTLE_RANGE_SEATS,
  afterSettleCall,
  seatsLeft,
  settleRangeOf,
  settleWalks,
  type SettleWalk,
} from "../ops/keeper-wind-down";
import { backoffMs, type SeatRange } from "../ops/upkeep";

const key = (fill: number) => new PublicKey(new Uint8Array(32).fill(fill));
const addresses = new Addresses(PROGRAM_ID);
const next = new AddressesV4(PROGRAM_ID);

/** The first eight bytes of the hash of `global:<name>`, as the program dispatches on them. */
const discriminatorOf = (name: string) =>
  createHash("sha256").update(`global:${name}`).digest().subarray(0, 8);

/** Each account as `<address> <signer><writable>`. */
const accountsOf = (instruction: TransactionInstruction) =>
  instruction.keys.map(
    ({ pubkey, isSigner, isWritable }) =>
      `${pubkey.toBase58()} ${isSigner ? "s" : "-"}${isWritable ? "w" : "-"}`,
  );
const signed = (pubkey: PublicKey) => `${pubkey.toBase58()} s-`;
const written = (pubkey: PublicKey) => `${pubkey.toBase58()} -w`;
const read = (pubkey: PublicKey) => `${pubkey.toBase58()} --`;

/** The data after the discriminator, little endian. */
const argumentsOf = (instruction: TransactionInstruction, name: string) => {
  expect(
    instruction.data.subarray(0, 8).equals(discriminatorOf(name)),
  ).to.equal(true);
  return instruction.data.subarray(8);
};

describe("the wind-down builders and record", () => {
  it("open with bit 14 of the root record's gates", () => {
    expect(WIND_DOWN).to.equal(16_384);
  });

  it("start a wind-down signed by the admin, naming the bound price account and the market's page, with the market id and the price", () => {
    const admin = key(1);
    const oracle = key(2);
    const start = startWindDown(12, 0x0102_0304_0506n, {
      admin,
      oraclePrice: oracle,
    });
    expect(start.programId.equals(PROGRAM_ID)).to.equal(true);
    expect(accountsOf(start)).to.deep.equal([
      signed(admin),
      read(addresses.exchange),
      read(next.root4),
      written(addresses.market(12)),
      written(addresses.book(12)),
      read(addresses.priceFeed(12)),
      read(oracle),
      written(marketExtAddress(PROGRAM_ID, 12)),
      written(next.riskPage(1)),
    ]);
    expect(argumentsOf(start, "start_wind_down_v4").toString("hex")).to.equal(
      "0c" + "0605040302010000",
    );
  });

  it("settle one seat with the market's page writable, every other page read only, then the sidecar and the pool pages writable", () => {
    const settle = settleWoundDown(9, 0x0102_0304, {
      riskPages: [0, 1, 2],
      poolPages: POOL_PAGE_NUMBERS,
    });
    expect(accountsOf(settle)).to.deep.equal([
      read(addresses.exchange),
      read(next.root4),
      written(addresses.ledger),
      written(addresses.market(9)),
      written(addresses.book(9)),
      read(addresses.priceFeed(9)),
      written(marketExtAddress(PROGRAM_ID, 9)),
      read(next.riskPage(0)),
      written(next.riskPage(1)),
      read(next.riskPage(2)),
      written(next.sidecar),
      ...POOL_PAGE_NUMBERS.map((page) => written(next.poolPage(page))),
    ]);
    expect(
      argumentsOf(settle, "settle_wound_down_v4").toString("hex"),
    ).to.equal("09" + "04030201");
  });

  it("settle a range with the same accounts, the start as four bytes and the count as two, and no pool before it is on", () => {
    const settle = settleWoundDownRange(3, 70_000, 513, { riskPages: [0] });
    expect(accountsOf(settle)).to.deep.equal([
      read(addresses.exchange),
      read(next.root4),
      written(addresses.ledger),
      written(addresses.market(3)),
      written(addresses.book(3)),
      read(addresses.priceFeed(3)),
      written(marketExtAddress(PROGRAM_ID, 3)),
      written(next.riskPage(0)),
    ]);
    expect(
      argumentsOf(settle, "settle_wound_down_range_v4").toString("hex"),
    ).to.equal("03" + "70110100" + "0102");
  });

  it("address another deployment's accounts when given its program", () => {
    const programId = key(9);
    const settle = settleWoundDownRange(3, 2, 1, { riskPages: [], programId });
    expect(settle.programId.equals(programId)).to.equal(true);
    expect(
      settle.keys[0].pubkey.equals(new Addresses(programId).exchange),
    ).to.equal(true);
  });

  it("read the settlement price at byte 120 of the extension and the short lots left at byte 128, zero on a market not wound down", () => {
    const data = new Uint8Array(MARKET_EXT_LEN);
    data.set(new TextEncoder().encode(MARKET_EXT_TAG), 0);
    const view = new DataView(data.buffer);
    expect(decodeMarketExt(data).windDown).to.deep.equal({
      price: 0n,
      shortLots: 0n,
    });
    view.setBigUint64(120, 98_765n, true);
    view.setBigUint64(128, 4_321n, true);
    data.fill(0xff, 111, 120);
    data.fill(0xff, 136);
    expect(decodeMarketExt(data).windDown).to.deep.equal({
      price: 98_765n,
      shortLots: 4_321n,
    });
  });

  it("bound the settlement price within the market's move band of the mark, compared exactly", () => {
    expect(windDownBand(100_000n, { maxMoveBps: 500 })).to.deep.equal({
      low: 95_000n,
      high: 105_000n,
    });
    const band = windDownBand(99_999n, { maxMoveBps: 1 });
    expect(band).to.deep.equal({ low: 99_990n, high: 100_008n });
    const within = (price: bigint) =>
      (price > 99_999n ? price - 99_999n : 99_999n - price) * 10_000n <=
      99_999n;
    expect([99_989n, 99_990n, 100_008n, 100_009n].map(within)).to.deep.equal([
      false,
      true,
      true,
      false,
    ]);
  });

  it("keep the band above zero and at most the highest price, and give none to a market with no mark", () => {
    expect(windDownBand(1n, { maxMoveBps: 10_000 })).to.deep.equal({
      low: 1n,
      high: 2n,
    });
    expect(windDownBand(1n << 35n, { maxMoveBps: 100 })).to.deep.equal({
      low: (1n << 35n) - (1n << 35n) / 100n,
      high: 1n << 35n,
    });
    expect(windDownBand(0n, { maxMoveBps: 500 })).to.equal(null);
  });
});

describe("the keeper's settlement of wound-down markets", () => {
  const EVERY_MS = 1_000;

  /** Runs `walk` over a run ending below `to`, every call landing, and returns the ranges sent. */
  function walked(walk: SettleWalk, to: number) {
    const ranges: SeatRange[] = [];
    let at = walk;
    let range = settleRangeOf(at, to, 0);
    while (range !== null) {
      ranges.push(range);
      expect(ranges.length, "the walk ends").to.be.below(10_000);
      at = afterSettleCall(at, range, null, 0, EVERY_MS);
      range = settleRangeOf(at, to, 0);
    }
    return { ranges, walk: at };
  }

  it("has nothing to do while no market is wound down, and nothing more on a market whose run is walked", () => {
    expect(settleWalks([], [], 0)).to.deep.equal([]);
    const [walk] = settleWalks([], [7], 0);
    const done = { ...walk, next: 2_048 };
    expect(settleRangeOf(done, 2_048, 0)).to.equal(null);
    expect(seatsLeft(done, 2_048)).to.equal(0);
  });

  it("starts a walk at the first seat of the run for a market newly wound down, and keeps the walks it has", () => {
    const [seven] = settleWalks([], [7], 512);
    expect(seven).to.deep.equal({
      marketId: 7,
      next: 512,
      window: { slots: SETTLE_RANGE_SEATS, clean: 0 },
      failures: 0,
      retryAtMs: 0,
    });
    const moved = { ...seven, next: 900 };
    expect(settleWalks([moved], [7, 9], 0)).to.deep.equal([
      moved,
      { ...seven, marketId: 9, next: 0 },
    ]);
  });

  it("walks a full table in calls of its range, each seat once, and counts the seats left down to none", () => {
    const [walk] = settleWalks([], [3], 0);
    expect(seatsLeft(walk, 2_048)).to.equal(2_048);
    const { ranges, walk: after } = walked(walk, 2_048);
    expect(ranges).to.have.length(2_048 / SETTLE_RANGE_SEATS);
    ranges.forEach((range, at) =>
      expect(range).to.deep.equal({
        start: at * SETTLE_RANGE_SEATS,
        count: SETTLE_RANGE_SEATS,
      }),
    );
    expect(seatsLeft(after, 2_048)).to.equal(0);
    const short = walked(settleWalks([], [3], 0)[0], 100).ranges;
    expect(short).to.deep.equal([
      { start: 0, count: 64 },
      { start: 64, count: 36 },
    ]);
  });

  it("sends a failed range again after a pause that doubles with each failure in a row, and goes on once it lands", () => {
    const [walk] = settleWalks([], [3], 0);
    const range = settleRangeOf(walk, 2_048, 0)!;
    const once = afterSettleCall(
      walk,
      range,
      "connection reset",
      10_000,
      EVERY_MS,
    );
    expect(once.next).to.equal(0);
    expect(once.failures).to.equal(1);
    expect(once.retryAtMs).to.equal(10_000 + backoffMs(EVERY_MS, 1));
    expect(settleRangeOf(once, 2_048, once.retryAtMs - 1)).to.equal(null);
    expect(settleRangeOf(once, 2_048, once.retryAtMs)).to.deep.equal(range);
    const twice = afterSettleCall(
      once,
      range,
      "Blockhash not found",
      once.retryAtMs,
      EVERY_MS,
    );
    expect(twice.retryAtMs - once.retryAtMs).to.equal(backoffMs(EVERY_MS, 2));
    expect(backoffMs(EVERY_MS, 2)).to.be.above(backoffMs(EVERY_MS, 1));
    const landed = afterSettleCall(
      twice,
      range,
      null,
      twice.retryAtMs,
      EVERY_MS,
    );
    expect([landed.next, landed.failures, landed.retryAtMs]).to.deep.equal([
      64, 0, 0,
    ]);
  });

  it("halves the range a call ran out of compute on and sends it at once, waiting only once a single seat does", () => {
    const [walk] = settleWalks([], [3], 0);
    const compute = "Program failed: exceeded CUs meter at BPF instruction";
    const half = afterSettleCall(
      walk,
      settleRangeOf(walk, 2_048, 0)!,
      compute,
      5_000,
      EVERY_MS,
    );
    expect(half.retryAtMs).to.equal(0);
    expect(settleRangeOf(half, 2_048, 5_000)).to.deep.equal({
      start: 0,
      count: SETTLE_RANGE_SEATS / 2,
    });
    let one = walk;
    while (one.window.slots > 1) {
      one = afterSettleCall(
        one,
        settleRangeOf(one, 2_048, 0)!,
        compute,
        0,
        EVERY_MS,
      );
    }
    const stuck = afterSettleCall(
      one,
      { start: 0, count: 1 },
      compute,
      7_000,
      EVERY_MS,
    );
    expect(stuck.retryAtMs).to.be.above(7_000);
  });

  it("splits the table between keepers so that their walks settle every seat exactly once", () => {
    const capacity = 2_050;
    const seen = new Array<number>(capacity).fill(0);
    for (const index of [0, 1, 2]) {
      const run = shardSeats({ index, of: 3 }, capacity);
      const [walk] = settleWalks([], [5], run.from);
      for (const { start, count } of walked(walk, run.to).ranges) {
        for (let seat = start; seat < start + count; seat += 1) seen[seat] += 1;
      }
    }
    expect(seen.every((times) => times === 1)).to.equal(true);
  });
});
