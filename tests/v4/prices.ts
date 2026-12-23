/**
 * Prices on the next layout. Two markets are bound to price accounts that quote the
 * same price, one to a price stored with three decimals and one with five, and
 * `sync_price_v4` reads each as the engine's price rules say; the market's risk row
 * follows every change the sync makes, in the same transaction, so an order that values
 * the market through its row sees what the market holds. Runs after the first file of this story, whose
 * market is the five-decimal one and whose seats hold positions on it.
 */
import { expect } from "chai";
import { PublicKey } from "@solana/web3.js";
import {
  ACCOUNT_LEN,
  GROW_KIND,
  INCIDENT_REASON,
  MARKET_STATUS,
  ORACLE_HEALTH,
  ORDER_TYPE,
  RECONCILE_SEATS_PER_CALL,
  RESULT_STATUS,
  SIDE,
  decodePriceFeed,
  decodeRoot4,
  growToFullSize,
  positionOn,
} from "../../sdk/dist/index.js";
import { observationIn } from "../../sdk/dist/operator/index.js";
import { priceSync } from "../../ops/keeper-layout";
import { finishedPerps } from "../../ops/keeper-reads";
import {
  afterOutcome,
  marketIncident,
  refusalOutcome,
  roundWasGood,
  syncDecision,
  withIncident,
  type SyncOutcome,
} from "../../ops/upkeep";
import {
  addresses,
  admin,
  balanceOf,
  instructions,
  ledgerThroughThePort,
  publicTape,
  rollup,
  rollupNow,
  send,
  solana,
  throughThePort,
} from "../support";
import {
  MARK,
  PERP,
  mints,
  order,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import {
  NEXT_FEEDS,
  PUBLISH_TIME_AT,
  type PriceFixture,
} from "../upgrade/price-fixtures";
import { nextFixturesOnSolana, sentWith } from "../upgrade/served-prices";
import {
  EXACT_MARGIN,
  NEXT_MARKET,
  afterLastAccepted,
  cancelled,
  cast,
  marketOf,
  next,
  nextAddresses,
  placed,
  restricting,
  resuming,
  riskRowOnChain,
  withdrawing,
} from "./tracer";

const NEW_MARKET = 5;
const THREE_DECIMALS = 3;
const FIVE_DECIMALS = 5;
const SOL_DECIMALS = 9;
const USD_DECIMALS = 6;
const PRICE_AT = 73;
const EXPONENT_AT = 89;
const FILL_LOTS = 10n;
/** A resting bid below every ask, so it crosses nothing. */
const RESTING_BID = 140_000n;
const BPS = 10_000n;
/** The byte of an account's header that says it is ready. */
const READY_AT = 8;

const { baseLot: LOT, limits } = perpMarket();

/** A price account as the validator holds it: the raw price, the decimals its exponent names and its publish time. */
async function stored(fixture: PriceFixture) {
  const account = await solana.getAccountInfo(fixture.address);
  if (!account) throw new Error(`${fixture.address.toBase58()} is not served`);
  return {
    price: account.data.readBigInt64LE(PRICE_AT),
    decimals: account.data.readInt32LE(EXPONENT_AT),
    publishTime: account.data.readBigInt64LE(PUBLISH_TIME_AT),
  };
}

/**
 * What a market of `baseLot` marks an observed price at, in quote atoms per lot: the
 * price in USD is `price / 10^decimals`, a lot is `baseLot / 10^baseDecimals` of the
 * base, and an atom is `10^-quoteDecimals` of a dollar, so
 * `price * baseLot / 10^(decimals + baseDecimals - quoteDecimals)`, rounded down.
 */
const markOf = (price: bigint, decimals: number, baseLot: bigint) =>
  (price * baseLot) / 10n ** BigInt(decimals + SOL_DECIMALS - USD_DECIMALS);

const feedOf = async (marketId: number) =>
  decodePriceFeed(await throughThePort(addresses.priceFeed(marketId)));

const sync = (name: string, marketId: number, fixture: PriceFixture) =>
  sentWith(
    name,
    fixture,
    send(rollup, next.syncPrice(marketId, fixture.address), stranger),
  );

const restingBid = (marketId: number, trader: Trader) =>
  placed(
    trader,
    marketId,
    order(SIDE.bid, ORDER_TYPE.postOnly, RESTING_BID, FILL_LOTS),
  );

/**
 * One round of the crank over what the rollup holds now, decided by the crank's own
 * reader and rules (`ops/crank.ts`): every bound source of a finished perp market, a
 * sync sent for each whose price account holds a newer observation than the program
 * recorded, each source's outcome with its market's incident, and whether the round
 * was good enough to ping. Resolves to that, the markets the reader gave and each
 * market whose source failed, with the program's refusal.
 */
async function crankRound(): Promise<{
  good: boolean;
  read: number[];
  failed: string[];
}> {
  const held = {
    get: async (address: PublicKey) => ({
      data: await throughThePort(address),
    }),
    fresh: async () => {},
    markBusy: () => {},
  };
  const { layout, finished } = await finishedPerps(addresses, held);
  const syncPrice = priceSync(instructions, layout);
  const clock = await rollupNow();
  let streaks = new Map<string, number>();
  const failed: string[] = [];
  for (const { id, params, feed } of finished) {
    const { binding, source } = feed;
    if (binding.account.equals(PublicKey.default)) continue;
    const price = await solana.getAccountInfo(binding.account);
    const observation = price ? observationIn(price.data, binding.expo) : null;
    const decision = syncDecision(
      observation?.publishTime ?? null,
      Number(source.publishTime),
      clock,
      Number(params.maxPriceAge),
    );
    let outcome: SyncOutcome = decision === "send" ? "synced" : decision;
    let refusal = "";
    if (decision === "send") {
      await send(rollup, syncPrice(id, binding.account), stranger).catch(
        (error: Error) => {
          outcome = refusalOutcome(error.message);
          refusal = /Error Code: (\w+)/.exec(error.message)?.[1] ?? "";
        },
      );
    }
    const name = `market ${id}`;
    const incident = marketIncident((await marketOf(id)).oracleHealth);
    streaks = afterOutcome(streaks, name, withIncident(outcome, incident));
    if (streaks.get(name)) failed.push(`${name}: ${outcome} ${refusal}`);
  }
  return {
    good: roundWasGood(streaks, false),
    read: finished.map(({ id }) => id),
    failed,
  };
}

/**
 * Checks that perp market `marketId`, created and not yet finalised, holds up neither
 * a round of the crank, nor the accounts of a full shortfall sweep, which names it with
 * the other perps (with no record to lower, the sweep is then refused for that alone),
 * nor a withdrawal and an order on another market by a seat that holds a
 * position on `NEXT_MARKET`.
 */
async function stopsNothingUnfinished(marketId: number): Promise<void> {
  const { perpMask } = decodeRoot4(await throughThePort(nextAddresses.root4));
  expect((perpMask >> BigInt(marketId)) & 1n).to.equal(1n);
  expect(
    (await throughThePort(addresses.market(marketId)))[READY_AT],
    "the market account is not ready yet",
  ).to.equal(0);
  expect(
    (await feedOf(marketId)).binding.account.equals(PublicKey.default),
    "the market is bound to a price account",
  ).to.equal(false);

  const round = await crankRound();
  expect(
    [round.good, round.failed],
    "a good round with no source failing",
  ).to.deep.equal([true, []]);
  expect(
    round.read,
    "the crank passes over the unfinished market",
  ).to.not.include(marketId);
  expect(round.read).to.include(NEXT_MARKET);

  const perpIds = Array.from({ length: 64 }, (_, id) => id).filter(
    (id) => (perpMask >> BigInt(id)) & 1n,
  );
  await refuses(
    send(
      rollup,
      next.reconcileShortfall(perpIds, [0], RECONCILE_SEATS_PER_CALL),
      stranger,
    ),
    "NoShortfallRecorded",
    "the sweep's accounts pass, the unfinished market among them, and only the absence of a record refuses it",
  );

  const { taker } = cast;
  expect(
    positionOn((await ledgerThroughThePort()).seats[taker.seat], NEXT_MARKET)
      .base,
  ).to.not.equal(0n);
  const destination = tokenAccount(taker, mints.nUSD);
  const paid = await balanceOf(destination);
  await withdrawing(taker, 1n);
  expect((await balanceOf(destination)) - paid).to.equal(1n);
  const rested = await restingBid(PERP, taker);
  expect(rested.status).to.equal(RESULT_STATUS.rested);
  await cancelled(taker, rested.orderSeq);
}

describe("prices on the next layout", () => {
  const served = {} as Awaited<ReturnType<typeof nextFixturesOnSolana>>;

  before(async () => {
    Object.assign(served, await nextFixturesOnSolana());
  });

  it("holds the accounts in the oracle's 144-byte layout with three and five decimals", async () => {
    for (const [fixture, decimals] of [
      [served.threeDecimals, THREE_DECIMALS],
      [served.fiveDecimals, FIVE_DECIMALS],
      [served.farFiveDecimals, FIVE_DECIMALS],
    ] as const) {
      const account = await solana.getAccountInfo(fixture.address);
      expect(account?.data.length).to.equal(144);
      expect((await stored(fixture)).decimals).to.equal(decimals);
    }
  });

  it("creates a perp market bound to the three-decimal account, grows it and finalises it", async () => {
    await send(
      rollup,
      next.createMarket(
        admin.publicKey,
        NEW_MARKET,
        {
          ...perpMarket(),
          priceSource: {
            feed: NEXT_FEEDS.threeDecimals,
            baseDecimals: SOL_DECIMALS,
            quoteDecimals: USD_DECIMALS,
          },
        },
        THREE_DECIMALS,
      ),
      admin,
    );
    await stopsNothingUnfinished(NEW_MARKET);
    await growToFullSize(
      rollup,
      admin,
      GROW_KIND.book,
      NEW_MARKET,
      addresses.book(NEW_MARKET),
      ACCOUNT_LEN.book,
    );
    await growToFullSize(
      rollup,
      admin,
      GROW_KIND.tape,
      NEW_MARKET,
      addresses.tape(NEW_MARKET),
      ACCOUNT_LEN.tape,
    );
    await send(rollup, next.finalizeMarket(admin.publicKey, NEW_MARKET), admin);
    const feed = await feedOf(NEW_MARKET);
    expect(feed.binding.account.equals(served.threeDecimals.address)).to.equal(
      true,
    );
    expect(feed.binding.expo).to.equal(-THREE_DECIMALS);
    expect(feed.price, "no mark until the first sync").to.equal(0n);
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect((root.perpMask >> BigInt(NEW_MARKET)) & 1n).to.equal(1n);
    const row = await riskRowOnChain(NEW_MARKET);
    expect(row.mark).to.equal(0n);
    expect(row.status).to.equal(MARKET_STATUS.active);
  });

  it("gives the three-decimal market its first mark from the account, and the row follows in the same transaction", async () => {
    const { price, decimals, publishTime } = await stored(served.threeDecimals);
    expect(
      markOf(price, decimals, LOT),
      "150,000 * 1,000,000 / 10^(3 + 9 - 6) = 150,000,000,000 / 1,000,000",
    ).to.equal(MARK);
    expect((await riskRowOnChain(NEW_MARKET)).status).to.equal(
      MARKET_STATUS.active,
    );
    await sync("threeDecimals", NEW_MARKET, served.threeDecimals);
    const feed = await feedOf(NEW_MARKET);
    expect(feed.price).to.equal(markOf(price, decimals, LOT));
    expect(feed.source.rawPrice).to.equal(price);
    expect(feed.publishTime).to.equal(publishTime);
    const row = await riskRowOnChain(NEW_MARKET);
    expect(row.mark, "the row's mark is the price account's").to.equal(
      feed.price,
    );
    expect(row.publishTime, "the row's time is the price account's").to.equal(
      feed.publishTime,
    );
    expect(
      row.status,
      "a first mark leaves the market reduce-only, in the row as well",
    ).to.equal(MARKET_STATUS.reduceOnly);
    expect((await marketOf(NEW_MARKET)).status).to.equal(
      MARKET_STATUS.reduceOnly,
    );
    expect(row.oracleHealth).to.equal(ORACLE_HEALTH.healthy);
  });

  it("refuses the same account again, another market's account and writes nothing", async () => {
    const before = await riskRowOnChain(NEW_MARKET);
    await refuses(
      sync("threeDecimals", NEW_MARKET, served.threeDecimals),
      "PriceTimeWentBackwards",
    );
    await refuses(
      sync("fiveDecimals", NEW_MARKET, served.fiveDecimals),
      "WrongPriceAccount",
    );
    expect(await riskRowOnChain(NEW_MARKET)).to.deep.equal(before);
  });

  it("flips a market's status in its row both ways with restrict and resume", async () => {
    const status = async () => ({
      row: (await riskRowOnChain(NEW_MARKET)).status,
      market: (await marketOf(NEW_MARKET)).status,
    });
    const resume = () => resuming(NEW_MARKET);
    const restrict = (to: number) => restricting(NEW_MARKET, to);
    await resume();
    expect(await status()).to.deep.equal({
      row: MARKET_STATUS.active,
      market: MARKET_STATUS.active,
    });
    await restrict(MARKET_STATUS.paused);
    expect(await status()).to.deep.equal({
      row: MARKET_STATUS.paused,
      market: MARKET_STATUS.paused,
    });
    await resume();
    expect((await status()).row).to.equal(MARKET_STATUS.active);
    await restrict(MARKET_STATUS.reduceOnly);
    expect((await status()).row).to.equal(MARKET_STATUS.reduceOnly);
    await refuses(restrict(MARKET_STATUS.active), "ResumeOnly");
    expect((await status()).row, "a refusal writes nothing").to.equal(
      MARKET_STATUS.reduceOnly,
    );
    await resume();
    expect(await status()).to.deep.equal({
      row: MARKET_STATUS.active,
      market: MARKET_STATUS.active,
    });
  });

  it("refuses the current layout's reset_price, resume_market and restrict_market", async () => {
    await refuses(
      send(
        rollup,
        instructions.resetPrice(
          admin.publicKey,
          NEXT_MARKET,
          MARK,
          BigInt(await rollupNow()),
        ),
        admin,
      ),
      "LayoutAlreadyActive",
    );
    await refuses(
      send(
        rollup,
        instructions.resumeMarket(admin.publicKey, NEXT_MARKET, [
          PERP,
          NEXT_MARKET,
          NEW_MARKET,
        ]),
        admin,
      ),
      "LayoutNotActive",
    );
    await refuses(
      send(
        rollup,
        instructions.restrictMarket(
          admin.publicKey,
          NEXT_MARKET,
          MARKET_STATUS.paused,
        ),
        admin,
      ),
      "LayoutNotActive",
    );
  });

  for (const [name, marketId, decimals] of [
    ["three", NEW_MARKET, THREE_DECIMALS],
    ["five", NEXT_MARKET, FIVE_DECIMALS],
  ] as const) {
    it(`reads the ${name}-decimal account as the same price: the mark, the quote of a fill and the margin it needs are the same`, async () => {
      const fixture =
        marketId === NEW_MARKET ? served.threeDecimals : served.fiveDecimals;
      const raw = await stored(fixture);
      expect(raw.decimals).to.equal(decimals);
      const mark = markOf(raw.price, raw.decimals, LOT);
      expect(
        mark,
        `${raw.price} * 1,000,000 / 10^(${decimals} + 9 - 6) is 150,000 at three and at five decimals`,
      ).to.equal(150_000n);
      expect((await feedOf(marketId)).price).to.equal(mark);
      expect((await riskRowOnChain(marketId)).mark).to.equal(mark);

      const { maker, taker } = cast;
      const slot = async () =>
        positionOn((await ledgerThroughThePort()).seats[taker.seat], marketId);
      const before = await slot();
      const rested = await placed(
        maker,
        marketId,
        order(SIDE.ask, ORDER_TYPE.postOnly, mark, FILL_LOTS),
      );
      expect(rested.status).to.equal(RESULT_STATUS.rested);
      const bought = await placed(
        taker,
        marketId,
        order(SIDE.bid, ORDER_TYPE.limit, mark, FILL_LOTS),
      );
      expect(bought.status).to.equal(RESULT_STATUS.filled);
      const after = await slot();
      expect(after.base - before.base).to.equal(FILL_LOTS);
      expect(
        after.quote - before.quote,
        "10 lots at 150,000 cost 1,500,000 atoms",
      ).to.equal(-FILL_LOTS * mark);
      const tape = await publicTape(marketId);
      expect(tape.lastPrice).to.equal(mark);

      const required =
        (FILL_LOTS * mark * BigInt(limits.imBps)) / BPS +
        (RESTING_BID * FILL_LOTS * BigInt(limits.takerFeeBps)) / BPS;
      expect(
        required,
        "initial margin 10% of 10 * 150,000 = 150,000, plus the fee on the order, 5 bps of 10 * 140,000 = 700",
      ).to.equal(EXACT_MARGIN);
      const index = marketId === NEW_MARKET ? 0 : 1;
      expect(
        (await restingBid(marketId, cast.exact.enough[index])).status,
        "a seat holding exactly the margin and the fee",
      ).to.equal(RESULT_STATUS.rested);
      await refuses(
        restingBid(marketId, cast.exact.short[index]),
        "InsufficientMargin",
        "a seat an atom short",
      );
    });
  }

  it("resets the first market's price on the next layout, and the row follows the mark and the status", async () => {
    const mark = 147_000n;
    const publishTime = BigInt(await rollupNow());
    await send(
      rollup,
      next.resetPrice(admin.publicKey, PERP, mark, publishTime),
      admin,
    );
    const row = await riskRowOnChain(PERP);
    expect(row.mark).to.equal(mark);
    expect(row.publishTime).to.equal(publishTime);
    expect(row.status, "a reset leaves the market reduce-only").to.equal(
      MARKET_STATUS.reduceOnly,
    );
    await resuming(PERP);
    expect((await riskRowOnChain(PERP)).status).to.equal(MARKET_STATUS.active);
  });

  it("values a seat that holds a position on the five-decimal market while its account is healthy", async () => {
    const rested = await restingBid(PERP, cast.taker);
    expect(rested.status).to.equal(RESULT_STATUS.rested);
  });

  it("rebinds that market, which holds positions, to the far account: it keeps its mark and reads as settling, in its row too", async () => {
    const before = await riskRowOnChain(NEXT_MARKET);
    await restricting(NEXT_MARKET, MARKET_STATUS.paused);
    expect((await riskRowOnChain(NEXT_MARKET)).status).to.equal(
      MARKET_STATUS.paused,
    );
    await send(
      rollup,
      next.setPriceSource(
        admin.publicKey,
        NEXT_MARKET,
        NEXT_FEEDS.farFiveDecimals,
      ),
      admin,
    );
    const feed = await feedOf(NEXT_MARKET);
    expect(
      feed.binding.account.equals(served.farFiveDecimals.address),
    ).to.equal(true);
    expect(feed.binding.expo).to.equal(-FIVE_DECIMALS);
    expect(feed.price, "positions stay valued").to.equal(MARK);
    const market = await marketOf(NEXT_MARKET);
    expect(market.oracleHealth).to.equal(ORACLE_HEALTH.settling);
    const row = await riskRowOnChain(NEXT_MARKET);
    expect(before.oracleHealth).to.equal(ORACLE_HEALTH.healthy);
    expect(row.oracleHealth).to.equal(market.oracleHealth);
    expect(row.incidentOpen).to.equal(1);
    expect(row.mark).to.equal(MARK);
  });

  it("opens a dislocation when the account has moved beyond the limit, and the row and an order's valuation see it at once", async () => {
    const settling = await riskRowOnChain(NEXT_MARKET);
    const { price, decimals } = await stored(served.farFiveDecimals);
    expect(
      markOf(price, decimals, LOT),
      "18,000,000 * 1,000,000 / 10^(5 + 9 - 6) = 180,000, a fifth above the mark",
    ).to.equal(180_000n);
    await afterLastAccepted(NEXT_MARKET);
    await sync("farFiveDecimals", NEXT_MARKET, served.farFiveDecimals);
    const feed = await feedOf(NEXT_MARKET);
    expect(feed.price, "the mark does not jump").to.equal(MARK);
    expect(feed.incident.reason).to.equal(INCIDENT_REASON.moveBeyondLimit);
    const market = await marketOf(NEXT_MARKET);
    expect(market.oracleHealth).to.equal(ORACLE_HEALTH.dislocated);
    const row = await riskRowOnChain(NEXT_MARKET);
    expect(row.oracleHealth, "the row changed in the sync").to.equal(
      market.oracleHealth,
    );
    expect(row.oracleHealth).to.not.equal(settling.oracleHealth);
    expect(row.incidentOpen).to.equal(1);
    expect(row.mark).to.equal(MARK);
    await refuses(
      restingBid(PERP, cast.taker),
      "OracleDislocated",
      "the order is valued through the dislocated market's row",
    );
  });

  it("keeps every market's row equal to what its accounts hold", async () => {
    for (const marketId of [NEW_MARKET, NEXT_MARKET, PERP]) {
      const row = await riskRowOnChain(marketId);
      const market = await marketOf(marketId);
      const feed = await feedOf(marketId);
      expect(row.mark, `market ${marketId}`).to.equal(feed.price);
      expect(row.publishTime).to.equal(feed.publishTime);
      expect(row.status).to.equal(market.status);
      expect(row.oracleHealth).to.equal(market.oracleHealth);
      expect(row.incidentOpen).to.equal(
        market.oracleHealth === ORACLE_HEALTH.healthy ? 0 : 1,
      );
    }
  });
});
