/**
 * A dead-feed wind-down (`start_wind_down_v4`, `settle_wound_down_v4`,
 * `settle_wound_down_range_v4`; docs/next-layout/05-markets-risk-funding-and-sessions.md,
 * 7.9). Two markets with no taker fee: W, a stock market with an extension, and O, a
 * plain perp. On W at 100,000 a cross seat buys 10 lots from the maker, an isolated seat
 * with 200,000 in its bucket sells 4 to it, and the maker, short 6, keeps an offer of 3
 * and a bid of 2 resting and a stop loss on its short. The dead-feed age is set to its
 * least, 3,600 seconds. A start is refused while the feed publishes; once the mark is
 * 3,660 seconds old, a price outside 250 bp of it is refused, and 102,000 is taken:
 * W is paused, settling, and records the price and its 10 short lots, writes the price
 * into its risk row as the mark with the wound-down flag, and refuses every order and
 * every price change. Anyone settles the cross seat (10 * 2,000 = 20,000
 * gained) while the exchange is paused and bit 14 is clear, since the market's record,
 * not the bit, admits a settlement, then every seat of the ledger in ranges as the
 * keeper walks it: the isolated
 * seat loses 4 * 2,000 = 8,000 from its bucket, which returns the rest, 192,000, to
 * collateral, and the maker loses 6 * 2,000 = 12,000 and its orders. Every figure is
 * exact, no reserve moves, and the money held is the same before and after, with the
 * lots not yet settled valued at 102,000 in between. Anyone reaps the maker's exit, O
 * trades as before, and a second walk over the ledger changes nothing. Runs after the
 * bots, through `make test-wind-down`.
 */
import { expect } from "chai";
import {
  ASSET_CLASS,
  ATTACHED_EXITS,
  EXIT_KIND,
  EXIT_WHOLE,
  GROUP_CAPS,
  HOUSE_FIRST,
  ISOLATED_MARGIN,
  MARKET_STATUS,
  MarginInstructionsV4,
  MIN_DEAD_AFTER,
  NEW_FUNDING,
  ORACLE_HEALTH,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  RESULT_MARGIN_MODE,
  RESULT_MOVE_ISOLATED,
  RESULT_STATUS,
  SIDE,
  WIND_DOWN,
  decodeMarketExt,
  decodePassedOver,
  decodePriceFeed,
  homePageOf,
  lossSettingsOf,
  marketExtAddress,
  marketsWithExt,
  positionOn,
  settleWoundDown,
  settleWoundDownRange,
  sidecarBuckets,
  startWindDown,
  type LossSettings,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { shardSeats } from "../../ops/keeper-accounts";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  afterSettleCall,
  returnedBy,
  settleRangeOf,
  settleWalks,
} from "../../ops/keeper-wind-down";
import { isComputeFailure } from "../../ops/upkeep";
import {
  PROGRAM_ID,
  addresses,
  admin,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  attempted,
  limits,
  order,
  refuses,
  stranger,
  type Trader,
} from "../orderbook/world";
import { bid, offer, reserves } from "./markets";
import {
  createdMarkets,
  exitsOpened,
  featuring,
  holdings,
  onMarket,
  pricedAt,
} from "./pool-on";
import { heap, ledgerSeats, perpsOnChain } from "./protection-support";
import { seatedWith } from "./seats";
import {
  exchangePausing,
  gatesOnChain,
  keyedCall,
  marketOf,
  next,
  nextAddresses,
  resultOf,
  riskRowOnChain,
  seatOf,
  type KeyedBuild,
} from "./tracer";

const W = 20;
const O = 21;
const ENTRY = 100_000n;
const PRICE = 102_000n;
/** Just outside 250 bp of 100,000 on each side. */
const ABOVE_BAND = 102_600n;
const BELOW_BAND = 97_400n;
const DEAD_AFTER = MIN_DEAD_AFTER;
/** How old the mark is made once the feed goes silent: past the dead-feed age. */
const SILENT_FOR = BigInt(DEAD_AFTER) + 60n;
const LONG_LOTS = 10n;
const SHORT_LOTS = 4n;
const MAKER_LOTS = LONG_LOTS - SHORT_LOTS;
const RESTING_ASK = { price: 101_000n, lots: 3n };
const RESTING_BID = { price: 99_000n, lots: 2n };
const STOP_ABOVE = 104_000n;
const LONG_COLLATERAL = 300_000n;
const ISOLATED_COLLATERAL = 400_000n;
const BUCKET = 200_000n;
const MAKER_COLLATERAL = 1_000_000n;
const O_LOTS = 2n;
const LIMITS = limits({ takerFeeBps: 0 });

/** Each seat after its close at 102,000: what the close moved, `base * (PRICE - ENTRY)`, landed in its money. */
const LONG_AFTER = LONG_COLLATERAL + LONG_LOTS * (PRICE - ENTRY);
const ISOLATED_AFTER = ISOLATED_COLLATERAL - SHORT_LOTS * (PRICE - ENTRY);
const MAKER_AFTER = MAKER_COLLATERAL - MAKER_LOTS * (PRICE - ENTRY);

const margin = new MarginInstructionsV4(PROGRAM_ID);

const story = {} as {
  gates: number;
  loss: LossSettings;
  pages: number[];
  extended: number[];
  long: Trader;
  isolated: Trader;
  maker: Trader;
  insurance: bigint;
  fees: bigint;
  heapRecords: number;
  other: { mark: bigint; status: number };
};

const ordering =
  (trader: Trader, id: number, sample: OrderInput): KeyedBuild =>
  (...call) =>
    next.placeOrder(
      onMarket(trader, id, story.pages, story.extended, call),
      sample,
    );
const ordered = (trader: Trader, id: number, sample: OrderInput) =>
  resultOf(trader, ordering(trader, id, sample));

/** A margin call of `trader` on W, naming the sidecar, as the isolated margin story sends it. */
const marginCall = (
  trader: Trader,
  [use, clientOrderId, expiresAt]: Parameters<KeyedBuild>,
) => ({
  ...keyedCall(trader, use, W, clientOrderId, expiresAt),
  poolPages: [],
});

const settling = () => ({
  riskPages: story.pages,
  poolPages: POOL_PAGE_NUMBERS,
  programId: PROGRAM_ID,
});

/** The oracle account W's feed is bound to: none on the test network, so a start reads no account there and counts silence from the mark and the last incident. */
const boundAccount = async () =>
  decodePriceFeed(await throughThePort(addresses.priceFeed(W))).binding.account;

const started = async (price: bigint) =>
  send(
    rollup,
    startWindDown(W, price, {
      starter: admin.publicKey,
      oraclePrice: await boundAccount(),
      programId: PROGRAM_ID,
    }),
    admin,
  );

/** W's wind-down record, as its extension holds it. */
const record = async () =>
  decodeMarketExt(await throughThePort(marketExtAddress(PROGRAM_ID, W)))
    .windDown;

/** The cash of W's bucket on `trader`'s sidecar row; 0 for a seat with no slot there. */
async function bucketCash(trader: Trader): Promise<bigint> {
  const { slot } = positionOn(await seatOf(trader), W);
  if (slot === null) return 0n;
  return sidecarBuckets(
    await throughThePort(nextAddresses.sidecar),
    trader.seat,
  )[slot].cash;
}

/** What each seat holds on W and O, its bucket's cash, and the reserves. */
async function everything() {
  const seats = [];
  for (const trader of [story.long, story.isolated, story.maker]) {
    const position = positionOn(await seatOf(trader), W);
    seats.push({
      ...(await holdings(trader.seat, [W, O])),
      cash: await bucketCash(trader),
      orders: [position.openOrders, position.openBidLots, position.openAskLots],
      generation: position.generation,
    });
  }
  return { seats, reserves: await reserves(), record: await record() };
}

/**
 * Collateral, quote and bucket cash on W and O of every seat the story moves money
 * between, the reserves, and every lot still held on W valued at the settlement price:
 * the identity a wind-down keeps after every call.
 */
async function moneyHeld(): Promise<bigint> {
  let total = 0n;
  for (const trader of [story.long, story.isolated, story.maker]) {
    const held = await holdings(trader.seat, [W, O]);
    total +=
      held.collateral +
      held.legs[0].quote +
      held.legs[0].base * PRICE +
      held.legs[1].quote +
      (await bucketCash(trader));
  }
  const { insurance, fees } = await reserves();
  return total + insurance + fees;
}

const MONEY = LONG_COLLATERAL + ISOLATED_COLLATERAL + MAKER_COLLATERAL;

/**
 * Every seat of the ledger settled on W by the stranger in ranges, as the keeper walks
 * them (`ops/keeper-wind-down.ts`): a range that runs out of compute is sent again at
 * half its seats, and any other failure fails the story. Resolves to the signatures of
 * the calls that landed.
 */
async function walkedLedger(): Promise<string[]> {
  const run = shardSeats({ index: 0, of: 1 }, await ledgerSeats());
  let [walk] = settleWalks([], [W], run.from);
  let calls = 0;
  const landed: string[] = [];
  for (
    let range = settleRangeOf(walk, run.to, 0);
    range !== null;
    range = settleRangeOf(walk, run.to, 0)
  ) {
    expect(calls, "the walk ends").to.be.below(run.to);
    const failure = await send(
      rollup,
      settleWoundDownRange(W, range.start, range.count, settling()),
      stranger,
    ).then(
      (signature) => {
        landed.push(signature);
        return null;
      },
      (error: Error) => error.message,
    );
    expect(
      failure === null || isComputeFailure(failure),
      failure ?? "landed",
    ).to.equal(true);
    walk = afterSettleCall(walk, range, failure, 0, 0);
    calls += 1;
  }
  return landed;
}

/**
 * The seats a landed range settlement passed over, read from the log the rollup shows
 * for it as the keeper reads it. The log has to be there, whole, and show the program's
 * success; a call that passed over no seat sets no return data, so it has no
 * `Program return:` line.
 */
async function passedOverIn(signature: string): Promise<number[]> {
  const shown = await rollup.getTransaction(signature, {
    commitment: "confirmed",
    maxSupportedTransactionVersion: 0,
  });
  const logs = shown?.meta?.logMessages ?? [];
  const program = PROGRAM_ID.toBase58();
  expect(logs, signature).to.include(`Program ${program} success`);
  const data = returnedBy(logs, program);
  if (data === null) throw new Error(`the log of ${signature} is truncated`);
  return decodePassedOver(data);
}

const leg = (base: bigint, quote: bigint) => ({ base, quote });

describe("a market whose feed died, wound down at one price", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    expect(
      story.gates & (NEW_FUNDING | GROUP_CAPS | HOUSE_FIRST),
      "no funding clock runs, no group cap holds a payment back and the house takes nothing",
    ).to.equal(0);
    story.loss = lossSettingsOf(await throughThePort(nextAddresses.root4));
    await createdMarkets([W, O], LIMITS);
    story.pages = riskPagesOf(await perpsOnChain());
    story.extended = [];
    await pricedAt(W, ENTRY, story.pages);
    await pricedAt(O, ENTRY, story.pages);
    await send(
      rollup,
      next.attachMarketExt(admin.publicKey, W, {
        assetClass: ASSET_CLASS.stock,
        baseMicroBp: 1_250_000,
        skewMaxMicroBp: 3_000_000,
        scaleAtoms: 1_000_000_000_000n,
        multPpm: 500_000,
      }),
      admin,
    );
    story.extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    expect(story.extended).to.include(W).and.not.include(O);
    await pricedAt(W, ENTRY, story.pages, true);

    await exitsOpened(story.gates);
    await send(
      rollup,
      next.setLossSettings(admin.publicKey, story.loss.profitWait, DEAD_AFTER),
      admin,
    );
    let gates = story.gates | ATTACHED_EXITS;
    for (const bit of [ISOLATED_MARGIN, WIND_DOWN]) {
      if ((gates & bit) !== 0) continue;
      gates |= bit;
      await featuring(gates);
    }

    story.long = await seatedWith(LONG_COLLATERAL);
    story.isolated = await seatedWith(ISOLATED_COLLATERAL);
    story.maker = await seatedWith(MAKER_COLLATERAL);
    const { long, isolated, maker } = story;

    const mode = await resultOf(isolated, (...call) =>
      margin.setMarginMode(marginCall(isolated, call), true),
    );
    expect(mode.kind).to.equal(RESULT_MARGIN_MODE);
    const funded = await resultOf(isolated, (...call) =>
      margin.moveIsolated(
        { ...marginCall(isolated, call), riskPages: story.pages },
        BUCKET,
      ),
    );
    expect([funded.kind, funded.filled]).to.deep.equal([
      RESULT_MOVE_ISOLATED,
      BUCKET,
    ]);

    expect((await ordered(maker, W, offer(ENTRY, LONG_LOTS))).filled).to.equal(
      0n,
    );
    expect((await ordered(long, W, bid(ENTRY, LONG_LOTS))).filled).to.equal(
      LONG_LOTS,
    );
    const restingBid = order(SIDE.bid, ORDER_TYPE.postOnly, ENTRY, SHORT_LOTS);
    expect((await ordered(maker, W, restingBid)).status).to.equal(
      RESULT_STATUS.rested,
    );
    const sold = order(
      SIDE.ask,
      ORDER_TYPE.immediateOrCancel,
      ENTRY,
      SHORT_LOTS,
    );
    expect((await ordered(isolated, W, sold)).filled).to.equal(SHORT_LOTS);
    for (const { side, price, lots } of [
      { side: SIDE.ask, ...RESTING_ASK },
      { side: SIDE.bid, ...RESTING_BID },
    ]) {
      const resting = order(side, ORDER_TYPE.postOnly, price, lots);
      expect((await ordered(maker, W, resting)).status).to.equal(
        RESULT_STATUS.rested,
      );
    }

    story.heapRecords = (await heap(W)).records;
    const stop = await resultOf(maker, (...call) =>
      next.setTrigger(onMarket(maker, W, story.pages, story.extended, call), {
        kind: EXIT_KIND.stopLoss,
        flags: EXIT_WHOLE,
        trigger: STOP_ABOVE,
        secret: order(SIDE.bid, ORDER_TYPE.limit, 1n, 1n).secret,
      }),
    );
    expect(stop.status).to.equal(RESULT_STATUS.done);

    ({ insurance: story.insurance, fees: story.fees } = await reserves());
    const other = await riskRowOnChain(O);
    story.other = { mark: other.mark, status: other.status };
  });

  after(async () => {
    await featuring(story.gates);
    await send(
      rollup,
      next.setLossSettings(
        admin.publicKey,
        story.loss.profitWait,
        Math.max(story.loss.deadAfter, MIN_DEAD_AFTER),
      ),
      admin,
    );
  });

  it("opens with a cross long, an isolated short and a short maker with two resting orders and a stop loss, no fee taken", async () => {
    const { seats } = await everything();
    expect(
      seats.map(({ collateral, legs, cash, orders }) => ({
        collateral,
        leg: legs[0],
        cash,
        orders,
      })),
    ).to.deep.equal([
      {
        collateral: LONG_COLLATERAL,
        leg: leg(LONG_LOTS, -ENTRY * LONG_LOTS),
        cash: 0n,
        orders: [0, 0n, 0n],
      },
      {
        collateral: ISOLATED_COLLATERAL - BUCKET,
        leg: leg(-SHORT_LOTS, ENTRY * SHORT_LOTS),
        cash: BUCKET,
        orders: [0, 0n, 0n],
      },
      {
        collateral: MAKER_COLLATERAL,
        leg: leg(-MAKER_LOTS, ENTRY * MAKER_LOTS),
        cash: 0n,
        orders: [2, RESTING_BID.lots, RESTING_ASK.lots],
      },
    ]);
    expect((await heap(W)).records, "the maker's stop loss").to.equal(
      story.heapRecords + 1,
    );
    expect(await record()).to.deep.equal({ price: 0n, shortLots: 0n });
    expect(await moneyHeld()).to.equal(MONEY + story.insurance + story.fees);
  });

  it("refuses to start while the feed still publishes, and changes nothing", async () => {
    const before = await everything();
    await refuses(started(PRICE), "WindDownEarly");
    expect(await everything()).to.deep.equal(before);
    expect((await riskRowOnChain(W)).status).to.equal(MARKET_STATUS.active);
  });

  it("lets the feed go silent, then refuses a settlement price outside 250 bp of the last mark", async () => {
    const silentSince = BigInt(await rollupNow()) - SILENT_FOR;
    await send(
      rollup,
      next.resetPrice(admin.publicKey, W, ENTRY, silentSince, true),
      admin,
    );
    const row = await riskRowOnChain(W);
    expect([row.mark, row.publishTime]).to.deep.equal([ENTRY, silentSince]);
    const before = await everything();
    for (const price of [ABOVE_BAND, BELOW_BAND]) {
      await refuses(started(price), "WindDownPrice", `${price}`);
    }
    expect(await everything()).to.deep.equal(before);
  });

  it("starts at a price inside the band: paused, settling, the price and the open interest recorded, every seat as it was", async () => {
    const before = await everything();
    const { fundingIndex, publishTime } = await riskRowOnChain(W);
    await started(PRICE);
    expect(await record()).to.deep.equal({
      price: PRICE,
      shortLots: LONG_LOTS,
    });
    const row = await riskRowOnChain(W);
    expect([
      row.status,
      row.mark,
      row.woundDown,
      row.fundingIndex,
    ]).to.deep.equal([MARKET_STATUS.paused, PRICE, 1, fundingIndex]);
    expect(row.publishTime, "the dead feed's stamp stays").to.equal(
      publishTime,
    );
    expect((await marketOf(W)).oracleHealth).to.equal(ORACLE_HEALTH.settling);
    expect((await everything()).seats).to.deep.equal(before.seats);
    await refuses(started(PRICE), "WindDownState", "a second start");
  });

  it("refuses every new order and every price change on the wound-down market", async () => {
    const before = await everything();
    await refuses(
      attempted(story.maker, ordering(story.maker, W, offer(ENTRY, 1n))),
      "MarketPaused",
    );
    await refuses(
      send(
        rollup,
        next.resetPrice(
          admin.publicKey,
          W,
          PRICE,
          BigInt(await rollupNow()),
          true,
        ),
        admin,
      ),
      "WindDownState",
      "a reset",
    );
    await refuses(
      send(rollup, next.syncPrice(W, await boundAccount(), true), stranger),
      "WindDownState",
      "a sync",
    );
    await refuses(
      send(
        rollup,
        next.resumeMarket(admin.publicKey, W, story.pages, true),
        admin,
      ),
      "WindDownState",
      "a resume",
    );
    expect(await everything()).to.deep.equal(before);
  });

  it("settles the cross long at the price for anyone, with the exchange paused and bit 14 clear, the lots still held valued at the price", async () => {
    const generation = positionOn(await seatOf(story.long), W).generation;
    const gates = await gatesOnChain();
    await featuring(gates & ~WIND_DOWN);
    await send(rollup, await exchangePausing(true), admin);
    await send(
      rollup,
      settleWoundDown(W, story.long.seat, settling()),
      stranger,
    );
    await send(rollup, await exchangePausing(false), admin);
    await featuring(gates);
    expect(await gatesOnChain()).to.equal(gates);
    expect(await holdings(story.long.seat, [W, O])).to.deep.equal({
      collateral: LONG_AFTER,
      legs: [leg(0n, 0n), leg(0n, 0n)],
    });
    expect(positionOn(await seatOf(story.long), W).generation).to.equal(
      generation + 1,
    );
    expect(await record(), "the short lots wait").to.deep.equal({
      price: PRICE,
      shortLots: LONG_LOTS,
    });
    expect((await marketOf(W)).oracleHealth).to.equal(ORACLE_HEALTH.settling);
    expect(await moneyHeld()).to.equal(MONEY + story.insurance + story.fees);
  });

  it("settles every other seat over the ledger in ranges, each to the atom, its orders released, and no reserve moves", async () => {
    const generations = await Promise.all(
      [story.isolated, story.maker].map(
        async (trader) => positionOn(await seatOf(trader), W).generation,
      ),
    );
    const ranges = await walkedLedger();
    expect(ranges).to.not.deep.equal([]);
    for (const signature of ranges) {
      expect(await passedOverIn(signature), signature).to.deep.equal([]);
    }
    const { seats, reserves: after, record: done } = await everything();
    expect(
      seats.map(({ collateral, legs, cash, orders }) => ({
        collateral,
        legs,
        cash,
        orders,
      })),
    ).to.deep.equal([
      {
        collateral: LONG_AFTER,
        legs: [leg(0n, 0n), leg(0n, 0n)],
        cash: 0n,
        orders: [0, 0n, 0n],
      },
      {
        collateral: ISOLATED_AFTER,
        legs: [leg(0n, 0n), leg(0n, 0n)],
        cash: 0n,
        orders: [0, 0n, 0n],
      },
      {
        collateral: MAKER_AFTER,
        legs: [leg(0n, 0n), leg(0n, 0n)],
        cash: 0n,
        orders: [0, 0n, 0n],
      },
    ]);
    expect(seats.slice(1).map(({ generation }) => generation)).to.deep.equal(
      generations.map((generation) => generation + 1),
    );
    expect(after).to.deep.equal({
      insurance: story.insurance,
      fees: story.fees,
    });
    expect(done).to.deep.equal({ price: PRICE, shortLots: 0n });
    const market = await marketOf(W);
    expect([market.status, market.oracleHealth]).to.deep.equal([
      MARKET_STATUS.paused,
      ORACLE_HEALTH.healthy,
    ]);
    expect(LONG_AFTER + ISOLATED_AFTER + MAKER_AFTER).to.equal(MONEY);
    expect(await moneyHeld()).to.equal(MONEY + story.insurance + story.fees);
  });

  it("lets anyone reap the stop loss of the maker's settled short", async () => {
    await send(
      rollup,
      next.reapExits(story.maker.seat, W, REAP_MAX, [
        homePageOf(story.maker.seat),
      ]),
      stranger,
    );
    expect((await heap(W)).records).to.equal(story.heapRecords);
  });

  it("leaves the other market trading as before", async () => {
    const row = await riskRowOnChain(O);
    expect({ mark: row.mark, status: row.status }).to.deep.equal(story.other);
    expect(
      (await ordered(story.maker, O, offer(ENTRY, O_LOTS))).filled,
    ).to.equal(0n);
    expect((await ordered(story.long, O, bid(ENTRY, O_LOTS))).filled).to.equal(
      O_LOTS,
    );
    expect(await holdings(story.long.seat, [W, O])).to.deep.equal({
      collateral: LONG_AFTER,
      legs: [leg(0n, 0n), leg(O_LOTS, -ENTRY * O_LOTS)],
    });
  });

  it("changes nothing on a second walk over the ledger", async () => {
    const before = await everything();
    await walkedLedger();
    await send(
      rollup,
      settleWoundDown(W, story.maker.seat, settling()),
      stranger,
    );
    expect(await everything()).to.deep.equal(before);
  });
});
