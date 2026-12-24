/**
 * Getting out of the next layout, and stopping it. The core switch, which every
 * instruction that opens risk needs, is closed and opened again while prices keep
 * syncing; a seat cancels its orders and withdraws up to its initial margin, valued
 * across every perp market through the risk pages; the exchange's pause stops orders
 * and leaves cancels and withdrawals running; and the USDC guard is bound and read.
 * Runs after the price story, which leaves the five-decimal market paused and
 * dislocated and the first perp market (`PERP`) marked at 147,000.
 */
import { expect } from "chai";
import { TransactionInstruction } from "@solana/web3.js";
import {
  CORE4,
  MARKET_STATUS,
  ORACLE_HEALTH,
  ORDER_TYPE,
  QUOTE_STATE,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  positionOn,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  addresses,
  admin,
  balanceOf,
  instructions,
  rollup,
  send,
} from "../support";
import {
  COLLATERAL,
  PERP,
  SPOT,
  attempted,
  call,
  custodyOf,
  mints,
  order,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  withdrawCollateral,
  type Trader,
} from "../orderbook/world";
import {
  NEXT_FEEDS,
  NEXT_PRICES,
  PUBLISH_TIME_AT,
} from "../upgrade/price-fixtures";
import { nextFixturesOnSolana, sentWith } from "../upgrade/served-prices";
import {
  LEAVING_COLLATERAL,
  NEXT_MARKET,
  cancelled,
  cancellingOrder,
  cast,
  exchangeOnChain,
  TRADING,
  gatesOnChain,
  keyedCall,
  movedTo,
  next,
  exchangePausing,
  onPerp,
  placed,
  resultOf,
  rested,
  resuming,
  riskRowOnChain,
  seatOf,
  withdrawing,
} from "./tracer";

const { limits } = perpMarket();
const BPS = 10_000n;
/** `PERP`'s mark as the price story leaves it. */
const PERP_MARK = 147_000n;
/** Within `PERP`'s per-publish move limit of 147,000, and against a long. */
const LOWER_PERP_MARK = 144_000n;
const RESTING_LOTS = 10n;
const BOUGHT_LOTS = 100n;
/** How long one USDC observation keeps the guard passing. */
const QUOTE_MAX_AGE = 3_600n;

/** A post-only bid of 10 lots, below every ask. */
const restingBid = (price: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.postOnly, price, RESTING_LOTS);

const initialMargin = (lots: bigint, mark: bigint) =>
  (lots * mark * BigInt(limits.imBps)) / BPS;

/**
 * `instruction` with its last account, the one risk page it names, swapped for
 * `SPOT`'s market account, which it names nowhere else. `SPOT` is market 0, so the
 * account states the id of a page that exists, and only its kind is wrong.
 */
function withMarketAsPage(
  instruction: TransactionInstruction,
): TransactionInstruction {
  const keys = [...instruction.keys];
  keys[keys.length - 1] = {
    ...keys[keys.length - 1],
    pubkey: addresses.market(SPOT),
  };
  return new TransactionInstruction({ ...instruction, keys });
}

/** `withdraw_by_key_v4` of `amount` collateral, signed by one of `trader`'s order keys. */
const withdrawingByKey = (trader: Trader, amount: bigint) =>
  attempted(trader, (use, _clientOrderId, expiresAt) =>
    next.withdrawByKey(
      use.keypair.publicKey,
      trader.owner.publicKey,
      use.replacement.publicKey,
      expiresAt,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      COLLATERAL,
      amount,
      [0],
    ),
  );

describe("exits on the next layout", () => {
  const served = {} as Awaited<ReturnType<typeof nextFixturesOnSolana>>;

  before(async () => {
    Object.assign(served, await nextFixturesOnSolana());
  });

  it("refuses an order while the core switch is closed, and still syncs a price and reopens a market", async () => {
    await send(rollup, next.setFeatures(admin.publicKey, 0), admin);
    expect(await gatesOnChain()).to.equal(0);
    await refuses(
      placed(cast.leaving.sweeper, PERP, restingBid(140_000n)),
      "FeatureGateClosed",
    );

    const before = await riskRowOnChain(NEXT_MARKET);
    expect(before.status).to.equal(MARKET_STATUS.paused);
    expect(before.oracleHealth).to.equal(ORACLE_HEALTH.dislocated);
    await send(
      rollup,
      next.setPriceSource(
        admin.publicKey,
        NEXT_MARKET,
        NEXT_FEEDS.healedFiveDecimals,
      ),
      admin,
    );
    await sentWith(
      "healedFiveDecimals",
      served.healedFiveDecimals,
      send(
        rollup,
        next.syncPrice(NEXT_MARKET, served.healedFiveDecimals.address),
        stranger,
      ),
    );
    const healed = await riskRowOnChain(NEXT_MARKET);
    expect(healed.oracleHealth).to.equal(ORACLE_HEALTH.healthy);
    expect(healed.incidentOpen).to.equal(0);
    expect(
      healed.mark,
      "15,000,000 * 1,000,000 / 10^(5 + 9 - 6) = 150,000",
    ).to.equal(150_000n);
    await resuming(NEXT_MARKET);
    expect((await riskRowOnChain(NEXT_MARKET)).status).to.equal(
      MARKET_STATUS.active,
    );
  });

  it("opens the core switch again, then new claims", async () => {
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    expect(await gatesOnChain()).to.equal(CORE4);
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
    expect(await gatesOnChain()).to.equal(TRADING);
  });

  it("cancels a resting order, and the margin it held is free again to the atom", async () => {
    const { rester } = cast.leaving;
    expect((await riskRowOnChain(PERP)).mark).to.equal(PERP_MARK);
    const before = await seatOf(rester);
    expect(before.collateral).to.equal(LEAVING_COLLATERAL.rester);
    const restingSeq = await rested(rester, PERP, restingBid(140_000n));
    const held = initialMargin(RESTING_LOTS, PERP_MARK);
    expect(held, "10% of 10 lots at the mark of 147,000").to.equal(147_000n);
    const free = LEAVING_COLLATERAL.rester - held;
    await refuses(
      withdrawing(rester, free + 1n),
      "InsufficientMargin",
      "1,000,000 less the 147,000 the bid holds is 853,000, and 853,001 is an atom more",
    );

    const result = await resultOf(rester, cancellingOrder(rester, restingSeq));
    expect(result.kind).to.equal(RESULT_KIND.cancel);
    expect(result.status).to.equal(RESULT_STATUS.done);
    expect(result.cancelled).to.equal(1n);
    const after = await seatOf(rester);
    expect(after.collateral, "a cancel moves no collateral").to.equal(
      before.collateral,
    );
    const slot = positionOn(after, PERP);
    expect([slot.base, slot.openBidLots, slot.openAskLots]).to.deep.equal([
      0n,
      0n,
      0n,
    ]);
    expect(slot.openOrders).to.equal(0);

    const destination = tokenAccount(rester, mints.nUSD);
    const paidBefore = await balanceOf(destination);
    await withdrawing(rester, free + 1n);
    expect((await balanceOf(destination)) - paidBefore).to.equal(free + 1n);
    expect(
      (await seatOf(rester)).collateral,
      "the same 853,001 is paid once the bid is gone, leaving 146,999",
    ).to.equal(held - 1n);
  });

  it("cancels every resting order of a seat on a market in one call", async () => {
    const { sweeper } = cast.leaving;
    for (const price of [140_000n, 140_100n, 140_200n]) {
      expect((await placed(sweeper, PERP, restingBid(price))).status).to.equal(
        RESULT_STATUS.rested,
      );
    }
    expect(positionOn(await seatOf(sweeper), PERP).openBidLots).to.equal(
      3n * RESTING_LOTS,
    );
    const result = await resultOf(
      sweeper,
      onPerp(sweeper, (keyed) => next.cancelAll(keyed, 32)),
    );
    expect(result.kind).to.equal(RESULT_KIND.cancelAll);
    expect(result.status).to.equal(RESULT_STATUS.done);
    expect(result.cancelled).to.equal(3n);
    const slot = positionOn(await seatOf(sweeper), PERP);
    expect(slot.openBidLots).to.equal(0n);
    expect(slot.openOrders).to.equal(0);
  });

  it("refuses a cancel of every order asked to cancel 0 or 33 orders, and takes 1", async () => {
    const { sweeper } = cast.leaving;
    for (const maxCancels of [0, 33]) {
      await refuses(
        attempted(
          sweeper,
          onPerp(sweeper, (keyed) => next.cancelAll(keyed, maxCancels)),
        ),
        "CancelLimitInvalid",
        `a limit of ${maxCancels}`,
      );
    }
    const one = await resultOf(
      sweeper,
      onPerp(sweeper, (keyed) => next.cancelAll(keyed, 1)),
    );
    expect([one.kind, one.status, one.cancelled]).to.deep.equal([
      RESULT_KIND.cancelAll,
      RESULT_STATUS.done,
      0n,
    ]);
  });

  it("withdraws exactly up to the initial margin of a position valued through the risk page, refuses an atom more, and refuses the same amount once the mark has moved against it", async () => {
    const { maker, bounded } = cast.leaving;
    expect(
      (
        await placed(
          maker,
          PERP,
          order(SIDE.ask, ORDER_TYPE.postOnly, PERP_MARK, 2n * BOUGHT_LOTS),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    for (const seat of bounded) {
      expect(
        (
          await placed(
            seat,
            PERP,
            order(
              SIDE.bid,
              ORDER_TYPE.immediateOrCancel,
              PERP_MARK,
              BOUGHT_LOTS,
            ),
          )
        ).status,
      ).to.equal(RESULT_STATUS.filled);
    }
    const fee = (BOUGHT_LOTS * PERP_MARK * BigInt(limits.takerFeeBps)) / BPS;
    expect(fee, "5 bps of 100 * 147,000").to.equal(7_350n);
    const collateral = LEAVING_COLLATERAL.bounded - fee;
    const margin = initialMargin(BOUGHT_LOTS, PERP_MARK);
    expect(margin, "10% of 100 * 147,000").to.equal(1_470_000n);
    const most = collateral - margin;
    expect(
      most,
      "2,000,000 - 7,350 = 1,992,650 of equity at the mark, less 1,470,000",
    ).to.equal(522_650n);
    for (const seat of bounded) {
      const held = await seatOf(seat);
      expect(held.collateral).to.equal(collateral);
      expect(positionOn(held, PERP).base).to.equal(BOUGHT_LOTS);
      expect(
        positionOn(held, NEXT_MARKET).base,
        "no position on the other perp market",
      ).to.equal(0n);
    }

    const [atTheEdge, afterTheMove] = bounded;
    await refuses(
      withdrawing(atTheEdge, most + 1n),
      "InsufficientMargin",
      "522,651 leaves 1,469,999, an atom under the initial margin",
    );
    const destination = tokenAccount(atTheEdge, mints.nUSD);
    const paidBefore = await balanceOf(destination);
    await withdrawing(atTheEdge, most);
    expect((await balanceOf(destination)) - paidBefore).to.equal(most);
    expect(
      (await seatOf(atTheEdge)).collateral,
      "exactly the initial margin is left",
    ).to.equal(margin);

    await movedTo(PERP, LOWER_PERP_MARK);
    expect((await riskRowOnChain(PERP)).mark).to.equal(LOWER_PERP_MARK);
    const equityAfter =
      collateral + BOUGHT_LOTS * (LOWER_PERP_MARK - PERP_MARK);
    const marginAfter = initialMargin(BOUGHT_LOTS, LOWER_PERP_MARK);
    expect(
      equityAfter - marginAfter,
      "1,992,650 - 100 * 3,000 = 1,692,650 of equity, less 10% of 100 * 144,000 = 1,440,000",
    ).to.equal(252_650n);
    await refuses(
      withdrawing(afterTheMove, most),
      "InsufficientMargin",
      "522,650 is more than the 252,650 the seat may take once the mark is 144,000",
    );
  });

  it("refuses a withdrawal that names no risk page", async () => {
    await refuses(
      withdrawing(cast.leaving.bounded[1], 1n, []),
      "RiskPageMismatch",
    );
  });

  it("refuses a withdrawal and an order that name the same risk page twice, or a market account where a page goes", async () => {
    const { sweeper, bounded } = cast.leaving;
    await refuses(
      withdrawing(bounded[1], 1n, [0, 0]),
      "DuplicateMarket",
      "a withdrawal naming page 0 twice",
    );
    await refuses(
      placed(sweeper, PERP, restingBid(140_000n), [0, 0]),
      "DuplicateMarket",
      "an order naming page 0 twice",
    );
    await refuses(
      send(
        rollup,
        withMarketAsPage(
          next.withdraw(
            bounded[1].owner.publicKey,
            tokenAccount(bounded[1], mints.nUSD),
            custodyOf(mints.nUSD),
            COLLATERAL,
            1n,
            [0],
          ),
        ),
        bounded[1].owner,
      ),
      "WrongKind",
      "a withdrawal naming a market account as its page",
    );
    await refuses(
      attempted(sweeper, (use, clientOrderId, expiresAt) =>
        withMarketAsPage(
          next.placeOrder(
            {
              ...keyedCall(sweeper, use, PERP, clientOrderId, expiresAt),
              riskPages: [0],
            },
            restingBid(140_000n),
          ),
        ),
      ),
      "WrongKind",
      "an order naming a market account as its page",
    );
  });

  it("stops orders while the exchange is paused, and still cancels and pays out, and takes orders again once it is not", async () => {
    const { sweeper } = cast.leaving;
    const restingSeq = await rested(sweeper, PERP, restingBid(140_000n));
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    expect((await exchangeOnChain()).paused).to.equal(true);
    await refuses(
      placed(sweeper, PERP, restingBid(140_100n)),
      "ExchangePaused",
    );

    await cancelled(sweeper, restingSeq);
    const destination = tokenAccount(sweeper, mints.nUSD);
    const paidBefore = await balanceOf(destination);
    const amount = 100_000n;
    await withdrawingByKey(sweeper, amount);
    expect((await balanceOf(destination)) - paidBefore).to.equal(amount);

    await send(rollup, await exchangePausing(false), admin);
    expect((await exchangeOnChain()).paused).to.equal(false);
    expect((await placed(sweeper, PERP, restingBid(140_100n))).status).to.equal(
      RESULT_STATUS.rested,
    );
  });

  it("binds the USDC guard, which then refuses increases until a sync reads its account", async () => {
    const { sweeper } = cast.leaving;
    await send(
      rollup,
      instructions.setQuoteSource(admin.publicKey, {
        feed: NEXT_FEEDS.usdc,
        depegBps: 100,
        maxAge: QUOTE_MAX_AGE,
      }),
      admin,
    );
    const bound = (await exchangeOnChain()).quote;
    expect(bound.account.equals(served.usdc.address)).to.equal(true);
    expect(bound.state).to.equal(QUOTE_STATE.unbound);
    await refuses(
      placed(sweeper, PERP, restingBid(140_200n)),
      "QuoteGuardTripped",
    );

    await sentWith(
      "usdc",
      served.usdc,
      send(rollup, instructions.syncQuote(served.usdc.address), stranger),
    );
    const publishTime = served.usdc.data.readBigInt64LE(PUBLISH_TIME_AT);
    const guard = (await exchangeOnChain()).quote;
    expect(guard.state).to.equal(QUOTE_STATE.healthy);
    expect(guard.price).to.equal(NEXT_PRICES.usdc);
    expect(guard.publishTime).to.equal(publishTime);
    expect(guard.okUntil).to.equal(publishTime + QUOTE_MAX_AGE);
    expect((await placed(sweeper, PERP, restingBid(140_200n))).status).to.equal(
      RESULT_STATUS.rested,
    );
  });

  it("refuses the current layout's place, cancel and withdraw with the layout error", async () => {
    const { sweeper } = cast.leaving;
    await refuses(
      attempted(sweeper, (use, clientOrderId, expiresAt) =>
        instructions.placeOrder(
          call(sweeper, use, PERP, clientOrderId, expiresAt),
          restingBid(140_300n),
        ),
      ),
      "LayoutAlreadyActive",
      "place_order",
    );
    await refuses(
      attempted(sweeper, (use, clientOrderId, expiresAt) =>
        instructions.cancelOrder(
          call(sweeper, use, PERP, clientOrderId, expiresAt),
          1n,
        ),
      ),
      "LayoutAlreadyActive",
      "cancel_order",
    );
    await refuses(
      withdrawCollateral(sweeper, 1n),
      "LayoutAlreadyActive",
      "withdraw",
    );
  });
});
