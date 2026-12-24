/**
 * Isolated margin on the next layout
 * (docs/next-layout/02-money-margin-and-liquidation.md, section 4). Every market is cross
 * until the admin opens `isolated_margin`: before, a seat can neither put a market in
 * isolated margin nor move money into a bucket. Once it is open, a seat puts a perp
 * market in isolated margin while it holds nothing there, which takes a slot and so
 * waits for `new_claims` too, funds the market's bucket from collateral, and buys: the
 * fee comes from the bucket and collateral does not move. The mode is locked while the
 * position stands. Money comes out of the bucket down to its initial margin at the mark
 * and not one atom more. Closing the position returns what is left in the bucket to
 * collateral, and the market stays isolated. With the switch closed again no money goes
 * in, no order may grow the bucket, and the seat returns the market to cross.
 * Raising the market's maximum leverage while it is reduce-only is accepted only with
 * maintenance unchanged. Runs after the pool story, which turns the pool on.
 *
 * The story's market, M, is a perp created here at five times leverage (2,000 bps of
 * initial margin, 500 of maintenance), priced by the oracle at 150,000, with the order
 * book's other default limits: a tick of 100 and a 5 bps taker fee.
 */
import { expect } from "chai";
import {
  HOME_PAGES_ON,
  ISOLATED_MARGIN,
  MARKET_STATUS,
  MarginInstructionsV4,
  NEW_CLAIMS,
  POOL_PAGE_NUMBERS,
  RESULT_MARGIN_MODE,
  RESULT_MOVE_ISOLATED,
  RESULT_STATUS,
  decodeRoot4,
  isolatedMaskAt,
  maxRemovable,
  positionOn,
  sidecarBuckets,
  viewBucketCash,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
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
  perpMarket,
  refuses,
  type Trader,
} from "../orderbook/world";
import { bid, measured, offer, reportedUnits, updating } from "./markets";
import {
  perpsOnChain,
  reduceOnlySell,
  restingBid,
  seatBytes,
} from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  restricting,
  resultOf,
  riskRowOnChain,
  seatOf,
  type KeyedBuild,
} from "./tracer";

const M = 47;
const FIVE_DECIMALS = 5;
const PRICE = 150_000n;
const LOTS = 10n;
const FIVE_TIMES = 2_000;
const TEN_TIMES = 1_000;
const MAINTENANCE = 500;
/** Initial margin of `LOTS` at `PRICE` and five times leverage, 300,000, with room for the fee. */
const FUND = 400_000n;

const margin = new MarginInstructionsV4(PROGRAM_ID);

const story = {} as {
  pages: number[];
  trader: Trader;
  maker: Trader;
};

/** `set_margin_mode_v4` of M by `trader`, naming the sidecar. */
const modeBuild =
  (trader: Trader, isolated: boolean): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    margin.setMarginMode(
      {
        ...keyedCall(trader, use, M, clientOrderId, expiresAt),
        poolPages: [],
      },
      isolated,
    );
const settingMode = (trader: Trader, isolated: boolean) =>
  attempted(trader, modeBuild(trader, isolated));
const mode = (trader: Trader, isolated: boolean) =>
  resultOf(trader, modeBuild(trader, isolated));

/** `move_isolated_v4` of `amount` into M's bucket, or out of it when negative. */
const movingBuild =
  (trader: Trader, amount: bigint): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    margin.moveIsolated(
      {
        ...keyedCall(trader, use, M, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: [],
      },
      amount,
    );
const moving = (trader: Trader, amount: bigint) =>
  attempted(trader, movingBuild(trader, amount));
const moved = (trader: Trader, amount: bigint) =>
  resultOf(trader, movingBuild(trader, amount));

/** An order on M, valued against every perp market's page, naming the pool. */
const orderBuild =
  (trader: Trader, sample: OrderInput): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, M, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      sample,
    );
const orderedOnM = (trader: Trader, sample: OrderInput) =>
  resultOf(trader, orderBuild(trader, sample));
const orderingOnM = (trader: Trader, sample: OrderInput) =>
  attempted(trader, orderBuild(trader, sample));

/** Sets the gates to `gates`, one change a call as the admin may. */
const featuring = (gates: number) =>
  send(rollup, next.setFeatures(admin.publicKey, gates), admin);

/** M's bucket on `trader`'s sidecar row, and whether its slot is isolated on the seat. */
async function bucketOnM(trader: Trader) {
  const { slot } = positionOn(await seatOf(trader), M);
  if (slot === null) throw new Error(`seat ${trader.seat} has no slot on M`);
  const buckets = sidecarBuckets(
    await throughThePort(nextAddresses.sidecar),
    trader.seat,
  );
  const mask = isolatedMaskAt(await seatBytes(trader), 0);
  return {
    ...buckets[slot],
    onSeat: (mask & (1 << slot)) !== 0,
  };
}

describe("isolated margin on the next layout", () => {
  before(async () => {
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.homePages, "the pool is on").to.equal(HOME_PAGES_ON);
    expect((root.createdMask >> BigInt(M)) & 1n, `market ${M}`).to.equal(0n);
    await creating(
      M,
      {
        ...perpMarket(),
        limits: limits({ imBps: FIVE_TIMES, mmBps: MAINTENANCE }),
      },
      FIVE_DECIMALS,
    );
    await grownAndFinalised(M);
    story.pages = riskPagesOf(await perpsOnChain());
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, M, PRICE, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, M, story.pages),
      ],
      admin,
    );
    const row = await riskRowOnChain(M);
    expect([row.mark, row.status, row.imBps]).to.deep.equal([
      PRICE,
      MARKET_STATUS.active,
      FIVE_TIMES,
    ]);
    story.trader = await seatedWith(2_000_000n);
    story.maker = await seatedWith(20_000_000n);
  });

  it("keeps every market cross until the admin opens isolated margin", async () => {
    const { trader } = story;
    expect((await gatesOnChain()) & ISOLATED_MARGIN, "off by default").to.equal(
      0,
    );
    await refuses(settingMode(trader, true), "FeatureGateClosed");
    await refuses(moving(trader, 1n), "NotIsolated");
    await featuring((await gatesOnChain()) | ISOLATED_MARGIN);
    expect((await gatesOnChain()) & ISOLATED_MARGIN).to.equal(ISOLATED_MARGIN);
  });

  it("waits for new claims to take a slot for isolated margin", async () => {
    const { trader } = story;
    const gates = await gatesOnChain();
    expect(gates & NEW_CLAIMS, "new claims are open").to.equal(NEW_CLAIMS);
    expect(positionOn(await seatOf(trader), M).slot, "no slot on M").to.equal(
      null,
    );
    await featuring(gates & ~NEW_CLAIMS);
    await refuses(settingMode(trader, true), "FeatureGateClosed");
    expect(positionOn(await seatOf(trader), M).slot).to.equal(null);
    await featuring(gates);
  });

  it("puts a market the seat holds nothing on in isolated margin", async () => {
    const { trader } = story;
    const collateral = (await seatOf(trader)).collateral;
    const result = await mode(trader, true);
    expect([result.kind, result.filled]).to.deep.equal([
      RESULT_MARGIN_MODE,
      1n,
    ]);
    expect(await bucketOnM(trader)).to.deep.equal({
      isolated: true,
      cash: 0n,
      onSeat: true,
    });
    expect((await seatOf(trader)).collateral, "no money moves").to.equal(
      collateral,
    );
  });

  it("funds the bucket from collateral and charges the fee to it", async () => {
    const { trader, maker } = story;
    const collateral = (await seatOf(trader)).collateral;
    const funded = await moved(trader, FUND);
    expect([funded.kind, funded.filled]).to.deep.equal([
      RESULT_MOVE_ISOLATED,
      FUND,
    ]);
    expect((await seatOf(trader)).collateral).to.equal(collateral - FUND);
    expect((await bucketOnM(trader)).cash).to.equal(FUND);

    expect((await orderedOnM(maker, offer(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const { result: bought, signature } = await measured(
      trader,
      orderBuild(trader, bid(PRICE, LOTS)),
    );
    await reportedUnits(
      "place_order_v4, an isolated taker that fills one maker",
      signature,
    );
    expect([bought.status, bought.filled]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
    ]);
    expect(bought.fee > 0n, "a taker fee").to.equal(true);
    expect((await bucketOnM(trader)).cash, "the fee is the bucket's").to.equal(
      FUND - bought.fee,
    );
    expect(
      viewBucketCash(
        await throughThePort(addresses.view(trader.owner.publicKey)),
      ),
      "the trader's own view shows the bucket the sealed sidecar keeps",
    ).to.deep.equal({ marketId: M, cash: FUND - bought.fee });
    expect(
      (await seatOf(trader)).collateral,
      "collateral never moves",
    ).to.equal(collateral - FUND);
    expect(positionOn(await seatOf(trader), M).base).to.equal(LOTS);
  });

  it("locks the mode while the position stands", async () => {
    await refuses(settingMode(story.trader, false), "MarginModeLocked");
    expect((await bucketOnM(story.trader)).onSeat).to.equal(true);
  });

  it("takes money out of the bucket down to its initial margin and no further", async () => {
    const { trader } = story;
    const position = positionOn(await seatOf(trader), M);
    const row = await riskRowOnChain(M);
    const { cash } = await bucketOnM(trader);
    const inputs = {
      cash,
      base: position.base,
      quote: position.quote,
      unpaidFunding:
        position.base * (row.fundingIndex - position.fundingCheckpoint),
    };
    const removable: bigint = maxRemovable(
      inputs,
      row.mark,
      BigInt(row.imBps),
      position,
    );
    expect(removable > 0n, "room above initial margin").to.equal(true);
    await refuses(moving(trader, -(removable + 1n)), "IsolatedBucketShort");
    expect((await bucketOnM(trader)).cash, "a refusal moves nothing").to.equal(
      cash,
    );
    const collateral = (await seatOf(trader)).collateral;
    const out = await moved(trader, -removable);
    expect(out.filled).to.equal(cash - removable);
    expect((await bucketOnM(trader)).cash).to.equal(cash - removable);
    expect((await seatOf(trader)).collateral).to.equal(collateral + removable);
  });

  it("returns what is left in the bucket to collateral at the close, and stays isolated", async () => {
    const { trader, maker } = story;
    const collateral = (await seatOf(trader)).collateral;
    const { cash } = await bucketOnM(trader);
    expect((await orderedOnM(maker, restingBid(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const close = await orderedOnM(trader, reduceOnlySell(PRICE, LOTS));
    expect(close.filled).to.equal(LOTS);
    expect(positionOn(await seatOf(trader), M).base).to.equal(0n);
    expect(await bucketOnM(trader)).to.deep.equal({
      isolated: true,
      cash: 0n,
      onSeat: true,
    });
    expect((await seatOf(trader)).collateral).to.equal(
      collateral + cash - close.fee,
    );
  });

  it("lets no money in and no order grow the bucket with the switch closed, and returns the market to cross", async () => {
    const { trader } = story;
    await featuring((await gatesOnChain()) & ~ISOLATED_MARGIN);
    await refuses(moving(trader, 1n), "IsolatedInflowClosed");
    await refuses(orderingOnM(trader, bid(PRICE, LOTS)), "FeatureGateClosed");
    const result = await mode(trader, false);
    expect([result.kind, result.filled]).to.deep.equal([
      RESULT_MARGIN_MODE,
      0n,
    ]);
    expect(await bucketOnM(trader)).to.deep.equal({
      isolated: false,
      cash: 0n,
      onSeat: false,
    });
    await refuses(settingMode(trader, true), "FeatureGateClosed");
  });

  it("raises the maximum leverage only with maintenance unchanged", async () => {
    await restricting(M, MARKET_STATUS.reduceOnly);
    await refuses(
      updating(M, { imBps: TEN_TIMES, mmBps: MAINTENANCE + 100 }),
      "LeverageChangeUnsafe",
    );
    await updating(M, { imBps: TEN_TIMES, mmBps: MAINTENANCE });
    await send(
      rollup,
      next.resumeMarket(admin.publicKey, M, story.pages),
      admin,
    );
    const row = await riskRowOnChain(M);
    expect([row.imBps, row.mmBps, row.status]).to.deep.equal([
      TEN_TIMES,
      MAINTENANCE,
      MARKET_STATUS.active,
    ]);
  });
});
