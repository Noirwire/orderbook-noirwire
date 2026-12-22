/**
 * A second perp market whose price feed stores five decimals trades beside the
 * first on the next layout, and one seat's orders on either market are valued
 * across both through risk rows. Runs after the order book's own set-up, which
 * leaves the first perp market (`PERP`) seeded and traded on the current layout.
 */
import { expect } from "chai";
import {
  ACCOUNT_LEN,
  AddressesV4,
  GROW_KIND,
  InstructionsV4,
  ORDER_TYPE,
  RESULT_STATUS,
  SIDE,
  decodeExchange,
  decodePriceFeed,
  decodeMarket,
  decodeRiskPage,
  decodeRoot4,
  growToFullSize,
  positionOn,
  riskRowOf,
  EXCHANGE_LAYOUT_NEXT,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  PROGRAM_ID,
  addresses,
  admin,
  fundingThroughThePort,
  instructions,
  ledgerThroughThePort,
  publicTape,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import {
  BOUND,
  MARK,
  PERP,
  SPOT,
  TINY,
  USD,
  VIA_FILTER,
  attempted,
  call,
  fundedTrader,
  landed,
  oracle,
  order,
  perpMarket,
  refuses,
  resultFor,
  type Trader,
} from "../orderbook/world";

const NEXT_MARKET = 7;
const FIVE_DECIMALS = 5;
/** The existing markets that are finalised when the exchange moves to the next layout. */
const EXISTING = [SPOT, PERP, TINY, BOUND, VIA_FILTER];
/** Within the market's per-publish move limit of the mark it is seeded at. */
const LOWER_MARK = 146_300n;

type KeyedBuild = Parameters<typeof attempted>[1];

const next = new InstructionsV4(PROGRAM_ID);
const nextAddresses = new AddressesV4(PROGRAM_ID);

/** An order on `marketId` by `trader` on the next layout, naming the risk pages in `riskPages`. */
const placing =
  (
    trader: Trader,
    marketId: number,
    sample: OrderInput,
    riskPages: number[] = [0],
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) => {
    const { riskMarkets: _, ...shared } = call(
      trader,
      use,
      marketId,
      clientOrderId,
      expiresAt,
    );
    return next.placeOrder({ ...shared, riskPages }, sample);
  };

/** Places one order on the next layout and returns the program's result for it. */
async function placed(
  trader: Trader,
  marketId: number,
  sample: OrderInput,
  riskPages: number[] = [0],
) {
  const { clientOrderId } = await attempted(
    trader,
    placing(trader, marketId, sample, riskPages),
  );
  return resultFor(trader, clientOrderId);
}

/** The oracle moves a market's mark, once the rollup's clock has passed the last accepted price. */
async function movedTo(marketId: number, price: bigint): Promise<void> {
  const { acceptedAt } = decodePriceFeed(
    await throughThePort(addresses.priceFeed(marketId)),
  );
  await until(
    async () => (await rollupNow()) > Number(acceptedAt),
    "the rollup clock to pass the last accepted price",
    30_000,
    50,
  );
  await send(
    rollup,
    next.publishPrice(
      oracle.publicKey,
      marketId,
      price,
      BigInt(await rollupNow()),
    ),
    oracle,
  );
}

const riskRowOnChain = async (marketId: number) =>
  riskRowOf(
    decodeRiskPage(await throughThePort(nextAddresses.riskPageOf(marketId))),
    marketId,
  );

const perpLong = (lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.limit, MARK, lots);

describe("the next layout's skeleton", () => {
  const cast = {} as {
    seller: Trader;
    holder: Trader;
    maker: Trader;
    taker: Trader;
  };

  before(async () => {
    cast.seller = await fundedTrader(20n * USD);
    cast.holder = await fundedTrader(10n * USD);
    cast.maker = await fundedTrader(20n * USD);
    cast.taker = await fundedTrader(20n * USD);
    landed(
      await cast.seller.client.placeOrder(
        PERP,
        order(SIDE.ask, ORDER_TYPE.postOnly, MARK, 500n),
      ),
    );
    const bought = landed(
      await cast.holder.client.placeOrder(PERP, perpLong(500n)),
    );
    expect(bought.status).to.equal(RESULT_STATUS.filled);
  });

  it("moves the exchange to the next layout and gives it a root record and a risk page with a row for each market", async () => {
    await send(rollup, next.devActivate(admin.publicKey, EXISTING), admin);
    const exchange = decodeExchange(await throughThePort(addresses.exchange));
    expect(exchange.layout).to.equal(EXCHANGE_LAYOUT_NEXT);
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.ready).to.equal(true);
    expect(root.createdMask).to.equal(
      EXISTING.reduce((mask, id) => mask | (1n << BigInt(id)), 0n),
    );
    expect(root.perpMask).to.equal(1n << BigInt(PERP));
    const perpRow = await riskRowOnChain(PERP);
    expect(perpRow.mark).to.equal(MARK);
    expect(perpRow.kind).to.equal(2);
  });

  it("refuses the current layout's instructions with the layout error", async () => {
    const { holder } = cast;
    await refuses(
      attempted(holder, (use, clientOrderId, expiresAt) =>
        instructions.placeOrder(
          call(holder, use, PERP, clientOrderId, expiresAt),
          perpLong(1n),
        ),
      ),
      "LayoutAlreadyActive",
    );
  });

  it("creates a perp market whose price feed stores five decimals, grows it, finalises it and opens it on a first price", async () => {
    await send(
      rollup,
      next.createMarket(
        admin.publicKey,
        NEXT_MARKET,
        perpMarket(),
        FIVE_DECIMALS,
      ),
      admin,
    );
    await growToFullSize(
      rollup,
      admin,
      GROW_KIND.book,
      NEXT_MARKET,
      addresses.book(NEXT_MARKET),
      ACCOUNT_LEN.book,
    );
    await growToFullSize(
      rollup,
      admin,
      GROW_KIND.tape,
      NEXT_MARKET,
      addresses.tape(NEXT_MARKET),
      ACCOUNT_LEN.tape,
    );
    await send(
      rollup,
      instructions.finalizeMarket(admin.publicKey, NEXT_MARKET),
      admin,
    );
    await send(
      rollup,
      [
        instructions.resetPrice(
          admin.publicKey,
          NEXT_MARKET,
          MARK,
          BigInt(await rollupNow()),
        ),
        instructions.resumeMarket(admin.publicKey, NEXT_MARKET, [
          PERP,
          NEXT_MARKET,
        ]),
      ],
      admin,
    );
    await movedTo(NEXT_MARKET, MARK);
    const feed = decodePriceFeed(
      await throughThePort(addresses.priceFeed(NEXT_MARKET)),
    );
    expect(feed.binding.expo).to.equal(-FIVE_DECIMALS);
    expect(
      decodePriceFeed(await throughThePort(addresses.priceFeed(PERP))).binding
        .expo,
      "the existing market keeps its eight",
    ).to.equal(-8);
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.createdMask >> BigInt(NEXT_MARKET)).to.equal(1n);
    expect(root.perpMask).to.equal(
      (1n << BigInt(PERP)) | (1n << BigInt(NEXT_MARKET)),
    );
    expect((await riskRowOnChain(NEXT_MARKET)).mark).to.equal(MARK);
  });

  it("trades on the new market, with positions and a tape", async () => {
    const { maker, taker } = cast;
    const rested = await placed(
      maker,
      NEXT_MARKET,
      order(SIDE.ask, ORDER_TYPE.postOnly, MARK, 10n),
    );
    expect(rested.status).to.equal(RESULT_STATUS.rested);
    const bought = await placed(
      taker,
      NEXT_MARKET,
      order(SIDE.bid, ORDER_TYPE.limit, MARK, 10n),
    );
    expect(bought.status).to.equal(RESULT_STATUS.filled);
    const ledger = await ledgerThroughThePort();
    expect(positionOn(ledger.seats[taker.seat], NEXT_MARKET).base).to.equal(
      10n,
    );
    expect(positionOn(ledger.seats[taker.seat], NEXT_MARKET).quote).to.equal(
      -10n * MARK,
    );
    expect(positionOn(ledger.seats[maker.seat], NEXT_MARKET).base).to.equal(
      -10n,
    );
    const tape = await publicTape(NEXT_MARKET);
    expect(tape.written).to.equal(1n);
    expect(tape.lastPrice).to.equal(MARK);
    expect(tape.fills[0].size).to.equal(10n);
    expect(tape.fills[0].price).to.equal(MARK);
    expect(
      (await fundingThroughThePort(NEXT_MARKET)).openInterest,
      "open interest of the new market",
    ).to.equal(10n);
  });

  it("values a seat's order on the new market against its position on the first, naming no account of the first market but the risk page", async () => {
    const { maker, holder } = cast;
    const resting = await placed(
      maker,
      NEXT_MARKET,
      order(SIDE.ask, ORDER_TYPE.postOnly, MARK, 200n),
    );
    expect(resting.status).to.equal(RESULT_STATUS.rested);
    const use = holder.keys.take();
    const { riskMarkets: _, ...shared } = call(
      holder,
      use,
      NEXT_MARKET,
      1n,
      1n,
    );
    const instruction = next.placeOrder(
      { ...shared, riskPages: [0] },
      perpLong(100n),
    );
    holder.keys.release(use);
    const named = instruction.keys.map((meta) => meta.pubkey.toBase58());
    for (const account of addresses.riskAccounts(PERP)) {
      expect(named, "an account of the first market").to.not.include(
        account.toBase58(),
      );
    }
    expect(named).to.include(nextAddresses.riskPage(0).toBase58());
    const bought = await placed(
      holder,
      NEXT_MARKET,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, MARK, 100n),
    );
    expect(bought.status).to.equal(RESULT_STATUS.filled);
    const ledger = await ledgerThroughThePort();
    expect(positionOn(ledger.seats[holder.seat], PERP).base).to.equal(500n);
    expect(positionOn(ledger.seats[holder.seat], NEXT_MARKET).base).to.equal(
      100n,
    );
  });

  it("refuses the order when the risk page is left out", async () => {
    await refuses(
      attempted(
        cast.holder,
        placing(
          cast.holder,
          NEXT_MARKET,
          order(SIDE.bid, ORDER_TYPE.immediateOrCancel, MARK, 100n),
          [],
        ),
      ),
      "RiskPageMismatch",
    );
  });

  it("refuses the same order once the first market has moved against the seat", async () => {
    await movedTo(PERP, LOWER_MARK);
    expect((await riskRowOnChain(PERP)).mark).to.equal(LOWER_MARK);
    await refuses(
      attempted(
        cast.holder,
        placing(
          cast.holder,
          NEXT_MARKET,
          order(SIDE.bid, ORDER_TYPE.immediateOrCancel, MARK, 100n),
        ),
      ),
      "InsufficientMargin",
    );
  });

  it("keeps the new market's risk row equal to what its accounts hold", async () => {
    const row = await riskRowOnChain(NEXT_MARKET);
    const market = decodeMarket(
      await throughThePort(addresses.market(NEXT_MARKET)),
    );
    const feed = decodePriceFeed(
      await throughThePort(addresses.priceFeed(NEXT_MARKET)),
    );
    const { index } = await fundingThroughThePort(NEXT_MARKET);
    expect(row.mark).to.equal(feed.price);
    expect(row.publishTime).to.equal(feed.publishTime);
    expect(row.uncoveredShortfall).to.equal(market.params.uncoveredShortfall);
    expect(row.fundingIndex).to.equal(index);
    expect(BigInt(row.maxPriceAge)).to.equal(market.params.maxPriceAge);
    expect(row.imBps).to.equal(market.params.imBps);
    expect(row.mmBps).to.equal(market.params.mmBps);
    expect(row.kind).to.equal(market.params.kind);
    expect(row.status).to.equal(market.params.status);
    expect(row.oracleHealth).to.equal(market.params.oracleHealth);
    expect(row.incidentOpen).to.equal(market.params.oracleHealth === 0 ? 0 : 1);
  });
});
