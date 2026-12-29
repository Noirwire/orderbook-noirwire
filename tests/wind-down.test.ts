import { expect } from "chai";
import { createHash } from "node:crypto";
import { PublicKey, type TransactionInstruction } from "@solana/web3.js";
import {
  AddressesV4,
  Addresses,
  MARKET_EXT_LEN,
  MARKET_EXT_TAG,
  PASSED_OVER_REPORTED,
  POOL_PAGE_NUMBERS,
  PROGRAM_ID,
  WIND_DOWN,
  decodeMarketExt,
  decodePassedOver,
  marketExtAddress,
  settleWoundDown,
  settleWoundDownRange,
  startWindDown,
  windDownBand,
} from "../sdk/dist/index.js";
import { readFileSync } from "node:fs";
import { Health } from "../ops/bot-health";
import { shardSeats } from "../ops/keeper-accounts";
import {
  PASSED_OVER_SHOWN,
  SETTLE_RANGE_SEATS,
  afterSettleCall,
  afterSingleSettles,
  passedOverHealth,
  passedOverNotices,
  rangeSeats,
  refusalIn,
  returnedBy,
  seatsLeft,
  settleRangeOf,
  settleWalks,
  withPassedOver,
  type PassedOver,
  type SettleWalk,
} from "../ops/keeper-wind-down";
import { backoffMs, type SeatRange, type Standing } from "../ops/upkeep";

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

  it("start a wind-down signed by whoever starts it, the admin or anyone else, naming the bound price account and the market's page, with the market id and the price", () => {
    const starter = key(1);
    const oracle = key(2);
    const start = startWindDown(12, 0x0102_0304_0506n, {
      starter,
      oraclePrice: oracle,
    });
    expect(start.programId.equals(PROGRAM_ID)).to.equal(true);
    expect(accountsOf(start)).to.deep.equal([
      signed(starter),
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

  it("settle one seat with every risk page it names writable, since under the profit wait it may mark a closed market's row on any, then the sidecar and the pool pages writable", () => {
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
      written(next.stats4),
      written(next.riskPage(0)),
      written(next.riskPage(1)),
      written(next.riskPage(2)),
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
      written(next.stats4),
      written(next.riskPage(0)),
    ]);
    expect(
      argumentsOf(settle, "settle_wound_down_range_v4").toString("hex"),
    ).to.equal("03" + "70110100" + "0102");
  });

  it("read the seats a range passed over from its return data, four bytes each, and none from none", () => {
    expect(decodePassedOver(new Uint8Array(0))).to.deep.equal([]);
    const data = new Uint8Array(8);
    const view = new DataView(data.buffer);
    view.setUint32(0, 7, true);
    view.setUint32(4, 70_000, true);
    expect(decodePassedOver(data)).to.deep.equal([7, 70_000]);
    expect(PASSED_OVER_REPORTED).to.equal(256);
    expect(() =>
      decodePassedOver(new Uint8Array(4 * PASSED_OVER_REPORTED)),
    ).to.not.throw();
    expect(() => decodePassedOver(new Uint8Array(6))).to.throw(/6 bytes/);
    expect(() =>
      decodePassedOver(new Uint8Array(4 * PASSED_OVER_REPORTED + 4)),
    ).to.throw(/1028 bytes/);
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
      passedOver: [],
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

describe("the keeper's seats a wound-down market's range passed over", () => {
  const PROGRAM = PROGRAM_ID.toBase58();

  /** `seats` as a range's return data: each a u32 little endian. */
  function returnData(seats: number[]) {
    const data = new Uint8Array(4 * seats.length);
    const view = new DataView(data.buffer);
    seats.forEach((seat, at) => view.setUint32(4 * at, seat, true));
    return data;
  }
  const returnLine = (programId: string, data: Uint8Array) =>
    `Program return: ${programId} ${Buffer.from(data).toString("base64")}`;
  const anchorRefusal = (name: string, number: number) =>
    `{"InstructionError":[1,{"Custom":${number}}]}\n` +
    `Program log: AnchorError occurred. Error Code: ${name}. Error Number: ${number}. Error Message: ${name}.`;
  const walkOf = (marketId: number, seats: number[]) =>
    withPassedOver(settleWalks([], [marketId], 0)[0], seats);

  it("reads the return data the program left from a landed transaction's log, none when it left none, and nothing from a truncated log", () => {
    const logs = [
      `Program ${PROGRAM} invoke [1]`,
      "Program log: seat 12 not settled: MathOverflow",
      returnLine(key(3).toBase58(), returnData([99])),
      returnLine(PROGRAM, returnData([12, 70_000])),
      `Program ${PROGRAM} success`,
    ];
    expect([...returnedBy(logs, PROGRAM)!]).to.deep.equal([
      ...returnData([12, 70_000]),
    ]);
    expect(returnedBy([`Program ${PROGRAM} success`], PROGRAM)).to.have.length(
      0,
    );
    expect(
      returnedBy([...logs.slice(0, 2), "Log truncated"], PROGRAM),
    ).to.equal(null);
  });

  it("keeps the seats a range passed over by rising seat, once each, while the walk goes past the range and ends done but for them", () => {
    const [walk] = settleWalks([], [7], 0);
    const first = settleRangeOf(walk, 100, 0)!;
    const landed = withPassedOver(
      afterSettleCall(walk, first, null, 0, 1_000),
      [40, 12],
    );
    expect(landed.next).to.equal(64);
    expect(landed.passedOver).to.deep.equal([
      { seat: 12, refusal: null },
      { seat: 40, refusal: null },
    ]);
    const tried: SettleWalk = {
      ...landed,
      passedOver: [
        { seat: 12, refusal: "MathOverflow (6040)" },
        { seat: 40, refusal: null },
      ],
    };
    expect(withPassedOver(tried, [70, 40]).passedOver).to.deep.equal([
      { seat: 12, refusal: "MathOverflow (6040)" },
      { seat: 40, refusal: null },
      { seat: 70, refusal: null },
    ]);
    const done = withPassedOver(
      afterSettleCall(landed, settleRangeOf(landed, 100, 0)!, null, 0, 1_000),
      [],
    );
    expect(settleRangeOf(done, 100, 0)).to.equal(null);
    expect(seatsLeft(done, 100)).to.equal(0);
    expect(done.passedOver.map(({ seat }) => seat)).to.deep.equal([12, 40]);
    expect(rangeSeats({ start: 62, count: 3 })).to.deep.equal([62, 63, 64]);
  });

  it("names a refusal by the program's error name and number, by its number alone, or not at all when the program gave none", () => {
    expect(refusalIn(anchorRefusal("MathOverflow", 6040))).to.equal(
      "MathOverflow (6040)",
    );
    expect(refusalIn('{"InstructionError":[1,{"Custom":6123}]}')).to.equal(
      "error 6123",
    );
    expect(refusalIn("fetch failed")).to.equal(null);
  });

  it("drops a seat whose settlement alone landed, keeps one refused with what it was refused with, and says a refusal only when it is new for the seat", () => {
    const walk = walkOf(7, [12, 40, 41]);
    const first = afterSingleSettles(
      walk,
      new Map([
        [12, "MathOverflow (6040)"],
        [40, null],
        [41, "error 6123"],
      ]),
    );
    expect(first.walk.passedOver).to.deep.equal([
      { seat: 12, refusal: "MathOverflow (6040)" },
      { seat: 41, refusal: "error 6123" },
    ]);
    expect(first.lines).to.deep.equal([
      "market 7: seat 12 stays passed over: its settlement alone is refused with MathOverflow (6040)",
      "market 7: seat 41 stays passed over: its settlement alone is refused with error 6123",
      "market 7: seat 40, which the range passed over, is settled alone",
    ]);
    const second = afterSingleSettles(
      first.walk,
      new Map([
        [12, "MathOverflow (6040)"],
        [41, "WindDownState (6250)"],
      ]),
    );
    expect(second.lines).to.deep.equal([
      "market 7: seat 41 stays passed over: its settlement alone is refused with WindDownState (6250)",
    ]);
    const third = afterSingleSettles(second.walk, new Map([[12, null]]));
    expect(third.walk.passedOver).to.deep.equal([
      { seat: 41, refusal: "WindDownState (6250)" },
    ]);
    expect(third.lines).to.deep.equal([
      "market 7: seat 12, which the range passed over, is settled alone",
    ]);
    const seats = [12, 40, 41, 50, 51, 52, 53, 54, 55, 56, 57];
    const all = afterSingleSettles(
      walkOf(7, seats),
      new Map(seats.map((seat) => [seat, null])),
    );
    expect(all.walk.passedOver).to.deep.equal([]);
    expect(all.lines).to.deep.equal([
      "market 7: seats 12, 40, 41, 50, 51, 52, 53, 54 and 3 more, which the range passed over, are settled alone",
    ]);
    expect(
      afterSingleSettles(
        walkOf(7, [12, 40]),
        new Map([
          [12, null],
          [40, null],
        ]),
      ).lines,
    ).to.deep.equal([
      "market 7: seats 12 and 40, which the range passed over, are settled alone",
    ]);
  });

  it("alerts while seats stand passed over, naming the market, the seats and what each was refused with, and saying the single-seat settlement shows the refusal's name; again every three minutes, and RECOVERED once the last is settled", () => {
    const walk = afterSingleSettles(
      walkOf(7, [12, 40]),
      new Map([[12, "MathOverflow (6040)"]]),
    ).walk;
    const quiet = settleWalks([], [9], 0)[0];
    const began = passedOverNotices(new Map(), [walk, quiet], 1_000);
    expect(began.lines).to.have.length(1);
    const [alert] = began.lines;
    expect(alert).to.match(
      /^ALERT market 7 is wound down, but its range settlement passed over 2 seats of the keeper's run /,
    );
    expect(alert).to.include(
      "(seat 12 refused alone with MathOverflow (6040); seat 40 not yet tried alone)",
    );
    expect(alert).to.include(
      "The single-seat settlement (settle_wound_down_v4) shows the refusal's name",
    );
    expect([...began.after.keys()]).to.deep.equal([7]);
    expect(
      passedOverNotices(began.after, [walk, quiet], 61_000).lines,
    ).to.deep.equal([]);
    expect(
      passedOverNotices(began.after, [walk, quiet], 181_000).lines[0],
    ).to.match(/^ALERT market 7 /);
    const ended = passedOverNotices(
      began.after,
      [{ ...walk, passedOver: [] }, quiet],
      31_000,
    );
    expect(ended.lines).to.deep.equal([
      "RECOVERED market 7: every seat its range settlement passed over is settled, after about 30 s",
    ]);
    expect(ended.after.size).to.equal(0);
    const one = passedOverNotices(new Map(), [walkOf(4, [5])], 0).lines[0];
    expect(one).to.include("passed over 1 seat of the keeper's run (seat 5 ");
    const before: ReadonlyMap<number, Standing<PassedOver[]>> = new Map();
    expect(passedOverNotices(before, [quiet], 0)).to.deep.equal({
      after: new Map(),
      lines: [],
    });
  });

  it("names the first eight seats in the alert and the health file, and how many in all", () => {
    const seats = Array.from({ length: 11 }, (_, at) => 100 + at);
    const walk = walkOf(7, seats);
    expect(PASSED_OVER_SHOWN).to.equal(8);
    expect(passedOverHealth(walk)).to.deep.equal({
      count: 11,
      first: seats.slice(0, 8),
    });
    expect(passedOverHealth(settleWalks([], [7], 0)[0])).to.deep.equal({
      count: 0,
      first: [],
    });
    const [line] = passedOverNotices(new Map(), [walk], 0).lines;
    expect(line).to.include("passed over 11 seats");
    expect(line).to.include("seat 107 not yet tried alone; and 3 more)");
    expect(line).to.not.include("seat 108");
    const health = new Health("keeper", "devnet");
    health.market(7, {
      settleSeatsLeft: 0,
      settlePassedOver: passedOverHealth(walk),
    });
    expect(health.report(0).markets[7]).to.deep.equal({
      settleSeatsLeft: 0,
      settlePassedOver: { count: 11, first: seats.slice(0, 8) },
    });
  });

  it("has the keeper read each range's return data, count a range it cannot read as passed over whole, send each passed-over seat's settlement alone every pass, alert on them and give them to its health file", () => {
    const keeper = readFileSync("ops/keeper.ts", "utf8").replace(/\s+/g, " ");
    for (const piece of [
      "decodePassedOver(",
      "returnedBy(",
      "rangeSeats(range)",
      "settleWoundDown(walk.marketId, seat, accounts)",
      "afterSingleSettles(",
      "passedOverNotices(",
      "settlePassedOver: passedOverHealth(walk)",
    ]) {
      expect(keeper, piece).to.include(piece);
    }
  });

  it("has the keeper's settlements name the risk page of every perp market, each writable, and the pool's pages once the pool is on, so a debt mark on any closed market's row can land", () => {
    const keeper = readFileSync("ops/keeper.ts", "utf8").replace(/\s+/g, " ");
    for (const piece of [
      "const { ids, poolOn } = await heldPerpMarketIds(addresses, rollupWatch); const accounts = { riskPages: riskPagesOf(ids), poolPages: poolOn ? POOL_PAGE_NUMBERS : undefined, programId, };",
    ]) {
      expect(keeper, piece).to.include(piece);
    }
    const pages = [0, 1, 2, 3, 4, 5, 6];
    for (const settle of [
      settleWoundDown(40, 3, { riskPages: pages }),
      settleWoundDownRange(40, 0, 64, { riskPages: pages }),
    ]) {
      expect(
        pages.map(
          (page) =>
            settle.keys.find((meta) => meta.pubkey.equals(next.riskPage(page)))
              ?.isWritable,
        ),
      ).to.deep.equal(pages.map(() => true));
    }
  });
});
