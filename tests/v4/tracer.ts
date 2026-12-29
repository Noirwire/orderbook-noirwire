/**
 * A second perp market whose price feed stores five decimals trades beside the
 * first on the next layout, and one seat's orders on either market are valued
 * across both through risk rows. Runs after the order book's own set-up, which
 * leaves the first perp market (`PERP`) seeded and traded on the current layout,
 * and a third (`UNFINISHED`) created and never finalised.
 */
import { expect } from "chai";
import { Keypair, SystemProgram, type Connection } from "@solana/web3.js";
import {
  AddressesV4,
  CORE4,
  InboxInstructionsV4,
  InstructionsV4,
  MARKET_STATUS,
  MeterInstructionsV4,
  NEW_CLAIMS,
  ORDER_KEYS,
  ORDER_TYPE,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  decodeExchange,
  decodePriceFeed,
  decodeMarket,
  decodeRiskPage,
  decodeRoot4,
  marketsWithExt,
  positionOn,
  riskRowOf,
  setupMarket,
  EXCHANGE_LAYOUT_NEXT,
  type OrderInput,
} from "../../sdk/dist/index.js";
import {
  PROGRAM_ID,
  addresses,
  admin,
  fundingThroughThePort,
  grownBookAndTape,
  instructions,
  ledgerThroughThePort,
  publicTape,
  rollup,
  rollupNow,
  send,
  solana,
  throughThePort,
  until,
} from "../support";
import {
  BOUND,
  COLLATERAL,
  MARK,
  PERP,
  SPOT,
  TINY,
  UNFINISHED,
  USD,
  VIA_FILTER,
  attempted,
  call,
  custodyOf,
  fundedTrader,
  gate,
  landed,
  mints,
  oracle,
  order,
  perpMarket,
  refuses,
  resultFor,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { NEXT_FEEDS } from "../upgrade/price-fixtures";
import { nextFixturesOnSolana, sentWith } from "../upgrade/served-prices";
import { UNFINISHED_LIMITS, openLiquidationSeats } from "./liquidation-seats";

export const NEXT_MARKET = 7;
const FIVE_DECIMALS = 5;
/**
 * Every market the exchange has when it moves to the next layout, each finalised:
 * activation is refused unless every one of them is named.
 */
const EXISTING = [SPOT, PERP, TINY, UNFINISHED, BOUND, VIA_FILTER];
/** What the probe sends to an address before the account there is created. */
const PROBE_LAMPORTS = 1_000_000;
/** Within the market's per-publish move limit of the mark it is seeded at. */
const LOWER_MARK = 146_300n;
/** A seat that holds 300 lots of the first market, bought at its mark with 5 USD, and the order it then places on the new one: 20 lots bid at 140,000, which crosses nothing. */
const PROBE_COLLATERAL = 5_000_000n;
const PROBE_LOTS = 300n;
const PROBE_ORDER_LOTS = 20n;
const PROBE_BID = 140_000n;
/** The taker fee, 5 bps of the notional: 300 lots at 150,000, and 20 lots at 140,000. */
const PROBE_ENTRY_FEE = 22_500n;
const PROBE_ORDER_FEE = 1_400n;

export type KeyedBuild = Parameters<typeof attempted>[1];

export const next = new InstructionsV4(PROGRAM_ID);
export const nextAddresses = new AddressesV4(PROGRAM_ID);

/**
 * The gates the stories trade under: the core switch, and new claims, without which an
 * order that takes a market slot is refused.
 */
export const TRADING = CORE4 | NEW_CLAIMS;

/** The markets the stories have given a trigger heap, which every order on them names. */
export const heapedMarkets = new Set<number>();

/**
 * An order key's call as the next layout takes it, which names no risk market, and names
 * the market's heap while it has one.
 */
export const keyedCall = (...args: Parameters<typeof call>) => {
  const { riskMarkets: _, ...keyed } = call(...args);
  return { ...keyed, withHeap: heapedMarkets.has(keyed.marketId) };
};

/** `liquidate_v4` of `target` on `marketId` by `liquidator`, naming the pages in `named`. */
export const takingOver =
  (
    liquidator: Trader,
    marketId: number,
    named: { riskPages: number[]; poolPages?: number[] },
    target: Trader,
    size: bigint,
    worstPrice: bigint,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(liquidator, use, marketId, clientOrderId, expiresAt),
        ...named,
      },
      target.seat,
      size,
      worstPrice,
    );

/** An order on `marketId` by `trader` on the next layout, naming the risk pages in `riskPages`. */
export const placing =
  (
    trader: Trader,
    marketId: number,
    sample: OrderInput,
    riskPages: number[] = [0],
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages,
      },
      sample,
    );

/** Sends one call by `trader` and returns the program's result for it. */
export async function resultOf(trader: Trader, build: KeyedBuild) {
  const { clientOrderId } = await attempted(trader, build);
  return resultFor(trader, clientOrderId);
}

/** Places one order on the next layout and returns the program's result for it. */
export const placed = (
  trader: Trader,
  marketId: number,
  sample: OrderInput,
  riskPages: number[] = [0],
) => resultOf(trader, placing(trader, marketId, sample, riskPages));

/** A call on `PERP` by `trader` on the next layout, built from the keyed call that names no risk market. */
export const onPerp =
  (
    trader: Trader,
    build: (keyed: ReturnType<typeof keyedCall>) => ReturnType<KeyedBuild>,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    build(keyedCall(trader, use, PERP, clientOrderId, expiresAt));

/** The cancel of `trader`'s resting order `orderSeq` on `PERP`. */
export const cancellingOrder = (trader: Trader, orderSeq: bigint) =>
  onPerp(trader, (keyed) => next.cancelOrder(keyed, orderSeq));

/** One order that must rest, and its sequence number. */
export async function rested(
  trader: Trader,
  marketId: number,
  sample: OrderInput,
): Promise<bigint> {
  const result = await placed(trader, marketId, sample);
  expect(result.status).to.equal(RESULT_STATUS.rested);
  return result.orderSeq;
}

/** Cancels one resting order that has not filled in full, by the call `build`. */
export async function cancelledBy(
  trader: Trader,
  build: KeyedBuild,
): Promise<void> {
  const result = await resultOf(trader, build);
  expect([result.kind, result.cancelled]).to.deep.equal([
    RESULT_KIND.cancel,
    1n,
  ]);
}

export const cancelled = (trader: Trader, orderSeq: bigint) =>
  cancelledBy(trader, cancellingOrder(trader, orderSeq));

export const restricting = (marketId: number, status: number) =>
  send(rollup, next.restrictMarket(admin.publicKey, marketId, status), admin);

export const resuming = (marketId: number) =>
  send(rollup, next.resumeMarket(admin.publicKey, marketId, [0]), admin);

export const seatOf = async (trader: Trader) =>
  (await ledgerThroughThePort()).seats[trader.seat];

export const marketOf = async (marketId: number) =>
  decodeMarket(await throughThePort(addresses.market(marketId))).params;

export const exchangeOnChain = async () =>
  decodeExchange(await throughThePort(addresses.exchange));

export const gatesOnChain = async () =>
  decodeRoot4(await throughThePort(nextAddresses.root4)).gates;

/** Whether the root record has turned the pool on, from when every collateral payment keeps the seat's principal. */
export const poolOn = async () =>
  decodeRoot4(await throughThePort(nextAddresses.root4)).homePages !== 0;

/** `set_paused` as the admin; a resume names every market extension the root record lists. */
export async function exchangePausing(paused: boolean) {
  return paused
    ? instructions.setPaused(admin.publicKey, true)
    : next.resume(
        admin.publicKey,
        marketsWithExt(await throughThePort(nextAddresses.root4)),
      );
}

/** `withdraw_v4` of `amount` collateral to `trader`'s own token account, naming `riskPages`, and lowering the seat's principal once the pool is on. */
export const withdrawing = async (
  trader: Trader,
  amount: bigint,
  riskPages: number[] = [0],
) =>
  send(
    rollup,
    next.withdraw(
      trader.owner.publicKey,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      COLLATERAL,
      amount,
      riskPages,
      undefined,
      await poolOn(),
    ),
    trader.owner,
  );

/** Waits for the rollup's clock to pass the time the market's last price was accepted, which the next price must follow. */
export async function afterLastAccepted(marketId: number): Promise<void> {
  const { acceptedAt } = decodePriceFeed(
    await throughThePort(addresses.priceFeed(marketId)),
  );
  await until(
    async () => (await rollupNow()) > Number(acceptedAt),
    "the rollup clock to pass the last accepted price",
    30_000,
    50,
  );
}

/** The oracle moves a market's mark, once the rollup's clock has passed the last accepted price. */
export async function movedTo(marketId: number, price: bigint): Promise<void> {
  await afterLastAccepted(marketId);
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

/** The oracle walks a market's mark to `target`, each publish moving it as far as the market allows. */
export async function walkedTo(
  marketId: number,
  target: bigint,
): Promise<void> {
  const { maxMoveBps } = perpMarket().limits;
  for (;;) {
    const { price } = decodePriceFeed(
      await throughThePort(addresses.priceFeed(marketId)),
    );
    if (price === target) return;
    const most = (price * BigInt(maxMoveBps)) / 10_000n;
    const step =
      price > target
        ? price - target > most
          ? price - most
          : target
        : target - price > most
          ? price + most
          : target;
    await movedTo(marketId, step);
  }
}

export const riskRowOnChain = async (marketId: number) =>
  riskRowOf(
    decodeRiskPage(await throughThePort(nextAddresses.riskPageOf(marketId))),
    marketId,
  );

const perpLong = (lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.limit, MARK, lots);

/**
 * The collateral of the seats that leave the next layout. Seats cannot be opened there,
 * so they are opened here: `rester` and `sweeper` rest orders and cancel them, `maker`
 * sells to the two `bounded` seats, which then withdraw up to their margin.
 */
export const LEAVING_COLLATERAL = {
  rester: USD,
  sweeper: USD,
  maker: 20n * USD,
  bounded: 2n * USD,
};

/** The seats the story trades with: `holder` and `taker` hold positions on the new market, `maker` rests on it. */
export const cast = {} as {
  seller: Trader;
  holder: Trader;
  maker: Trader;
  taker: Trader;
  probe: Trader;
  exact: { enough: Trader[]; short: Trader[] };
  leaving: {
    rester: Trader;
    sweeper: Trader;
    maker: Trader;
    bounded: [Trader, Trader];
  };
};

/** What a call that may be refused came to, for a line of test output. */
async function outcomeOf(sending: Promise<unknown>): Promise<string> {
  try {
    await sending;
    return "succeeded";
  } catch (error) {
    const message = error instanceof Error ? error.message : String(error);
    return `refused: ${message.split("\n").slice(0, 3).join(" ")}`;
  }
}

/**
 * The collateral that exactly covers a resting bid of 10 lots at 140,000 on a market
 * marked at 150,000: initial margin 10% of 10 * 150,000 = 150,000, plus the fee on the
 * order, 5 bps of 10 * 140,000 = 700. Seats cannot be opened on the next layout, so the
 * seats that prove it are opened here, two at that collateral and two an atom short.
 */
export const EXACT_MARGIN = 150_700n;

describe("the next layout's skeleton", () => {
  before(async () => {
    await openLiquidationSeats();
    cast.seller = await fundedTrader(20n * USD);
    cast.holder = await fundedTrader(10n * USD);
    cast.maker = await fundedTrader(20n * USD);
    cast.taker = await fundedTrader(20n * USD);
    cast.probe = await fundedTrader(PROBE_COLLATERAL);
    cast.exact = {
      enough: [
        await fundedTrader(EXACT_MARGIN),
        await fundedTrader(EXACT_MARGIN),
      ],
      short: [
        await fundedTrader(EXACT_MARGIN - 1n),
        await fundedTrader(EXACT_MARGIN - 1n),
      ],
    };
    cast.leaving = {
      rester: await fundedTrader(LEAVING_COLLATERAL.rester),
      sweeper: await fundedTrader(LEAVING_COLLATERAL.sweeper),
      maker: await fundedTrader(LEAVING_COLLATERAL.maker),
      bounded: [
        await fundedTrader(LEAVING_COLLATERAL.bounded),
        await fundedTrader(LEAVING_COLLATERAL.bounded),
      ],
    };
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

  it("records whether the rollup still creates an account whose address was sent lamports before it existed", async () => {
    const sentFrom: [string, Connection][] = [
      ["the rollup", rollup],
      ["Solana", solana],
    ];
    for (const [where, connection] of sentFrom) {
      const owner = Keypair.generate();
      const view = addresses.view(owner.publicKey);
      const funding = await outcomeOf(
        send(
          connection,
          SystemProgram.transfer({
            fromPubkey: admin.publicKey,
            toPubkey: view,
            lamports: PROBE_LAMPORTS,
          }),
          admin,
        ),
      );
      const keys = Array.from(
        { length: ORDER_KEYS },
        () => Keypair.generate().publicKey,
      );
      const opening = await outcomeOf(
        send(
          rollup,
          instructions.openTrader(gate.publicKey, owner.publicKey, keys),
          gate,
          [owner],
        ),
      );
      const created = await rollup.getAccountInfo(view);
      console.log(
        `      PROBE | ${PROBE_LAMPORTS} lamports sent on ${where} to the address of a view not yet opened: ${funding}`,
      );
      console.log(
        `      PROBE | open_trader for that view then: ${opening}; the rollup holds ${created?.data.length ?? "no"} bytes there, owned by ${created?.owner.toBase58() ?? "nobody"}`,
      );
    }
  });

  it("refuses activation while a market the exchange has is unfinished or left out, and once each is finished and named moves the exchange to the next layout with a row for each market", async () => {
    await refuses(
      send(rollup, next.devActivate(admin.publicKey, EXISTING), admin),
      "NotReady",
      "an unfinished market",
    );
    await setupMarket(rollup, admin, UNFINISHED, perpMarket());
    await send(
      rollup,
      instructions.updateMarket(admin.publicKey, UNFINISHED, UNFINISHED_LIMITS),
      admin,
    );
    await refuses(
      send(
        rollup,
        next.devActivate(
          admin.publicKey,
          EXISTING.filter((id) => id !== VIA_FILTER),
        ),
        admin,
      ),
      "MalformedRemainingAccounts",
      "the last market named by its address alone",
    );
    await send(rollup, next.devActivate(admin.publicKey, EXISTING), admin);
    await send(
      rollup,
      [
        new MeterInstructionsV4(PROGRAM_ID).devMeter(
          admin.publicKey,
          1n << 48n,
          custodyOf(mints.nUSD),
        ),
        new InboxInstructionsV4(PROGRAM_ID).devCursor(admin.publicKey),
      ],
      admin,
    );
    const exchange = decodeExchange(await throughThePort(addresses.exchange));
    expect(exchange.layout).to.equal(EXCHANGE_LAYOUT_NEXT);
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.ready).to.equal(true);
    expect(root.createdMask).to.equal(
      EXISTING.reduce((mask, id) => mask | (1n << BigInt(id)), 0n),
    );
    expect(root.perpMask).to.equal(
      (1n << BigInt(PERP)) | (1n << BigInt(UNFINISHED)),
    );
    expect(root.gates, "every feature gate starts closed").to.equal(0);
    const perpRow = await riskRowOnChain(PERP);
    expect(perpRow.mark).to.equal(MARK);
    expect(perpRow.kind).to.equal(2);
  });

  it("creates no market until the admin opens the core switch, then opens new claims for the orders that take a market slot", async () => {
    await refuses(
      send(
        rollup,
        next.createMarket(
          admin.publicKey,
          NEXT_MARKET,
          perpMarket(),
          FIVE_DECIMALS,
        ),
        admin,
      ),
      "FeatureGateClosed",
    );
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).gates,
    ).to.equal(CORE4);
    await send(rollup, next.setFeatures(admin.publicKey, TRADING), admin);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).gates,
    ).to.equal(TRADING);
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

  it("creates a perp market bound to a price account that stores five decimals, grows it, finalises it and opens it on a first price", async () => {
    const fiveDecimals = (await nextFixturesOnSolana()).fiveDecimals;
    await send(
      rollup,
      next.createMarket(
        admin.publicKey,
        NEXT_MARKET,
        {
          ...perpMarket(),
          priceSource: {
            feed: NEXT_FEEDS.fiveDecimals,
            baseDecimals: 9,
            quoteDecimals: 6,
          },
        },
        FIVE_DECIMALS,
      ),
      admin,
    );
    await grownBookAndTape(NEXT_MARKET);
    await refuses(
      send(
        rollup,
        instructions.finalizeMarket(admin.publicKey, NEXT_MARKET),
        admin,
      ),
      "MalformedRemainingAccounts",
      "a perp is finalized on the next layout only with its root record and risk page",
    );
    await send(
      rollup,
      next.finalizeMarket(admin.publicKey, NEXT_MARKET),
      admin,
    );
    await sentWith(
      "fiveDecimals",
      fiveDecimals,
      send(
        rollup,
        [
          next.syncPrice(NEXT_MARKET, fiveDecimals.address),
          next.resumeMarket(admin.publicKey, NEXT_MARKET, [0]),
        ],
        admin,
      ),
    );
    expect(
      (await riskRowOnChain(NEXT_MARKET)).status,
      "the row follows the sync and the resume",
    ).to.equal(MARKET_STATUS.active);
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
      (1n << BigInt(PERP)) |
        (1n << BigInt(UNFINISHED)) |
        (1n << BigInt(NEXT_MARKET)),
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
    const build = placing(
      holder,
      NEXT_MARKET,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, MARK, 100n),
    );
    const named: string[] = [];
    const { clientOrderId } = await attempted(
      holder,
      (use, clientOrder, expiresAt) => {
        const submitted = build(use, clientOrder, expiresAt);
        named.push(...submitted.keys.map((meta) => meta.pubkey.toBase58()));
        return submitted;
      },
    );
    for (const account of addresses.riskAccounts(PERP)) {
      expect(named, "an account of the first market").to.not.include(
        account.toBase58(),
      );
    }
    expect(named).to.include(nextAddresses.riskPage(0).toBase58());
    const bought = await resultFor(holder, clientOrderId);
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

  it("accepts an order at the first market's mark and refuses the same order from the same state once the mark has moved against the seat", async () => {
    const { probe } = cast;
    const resting = await placed(
      cast.seller,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, MARK, PROBE_LOTS),
    );
    expect(resting.status).to.equal(RESULT_STATUS.rested);
    const bought = await placed(
      probe,
      PERP,
      order(SIDE.bid, ORDER_TYPE.immediateOrCancel, MARK, PROBE_LOTS),
    );
    expect(bought.status).to.equal(RESULT_STATUS.filled);
    const seat = (await ledgerThroughThePort()).seats[probe.seat];
    expect(positionOn(seat, PERP).base).to.equal(PROBE_LOTS);
    expect((await riskRowOnChain(PERP)).mark).to.equal(MARK);
    const equity = PROBE_COLLATERAL - PROBE_ENTRY_FEE;
    expect(
      BigInt(seat.collateral),
      "5,000,000 less the fee on 45,000,000",
    ).to.equal(equity);
    const requiredBeforeMove =
      (PROBE_LOTS * MARK + PROBE_ORDER_LOTS * MARK) / 10n;
    expect(
      equity - PROBE_ORDER_FEE >= requiredBeforeMove,
      "4,977,500 - 1,400 = 4,976,100 covers 10% of (300 * 150,000 + 20 * 150,000) = 4,800,000",
    ).to.equal(true);
    const probing = () =>
      placed(
        probe,
        NEXT_MARKET,
        order(
          SIDE.bid,
          ORDER_TYPE.immediateOrCancel,
          PROBE_BID,
          PROBE_ORDER_LOTS,
        ),
      );
    const accepted = await probing();
    expect(accepted.status).to.not.equal(RESULT_STATUS.filled);
    const before = await ledgerThroughThePort();
    await movedTo(PERP, LOWER_MARK);
    expect((await riskRowOnChain(PERP)).mark).to.equal(LOWER_MARK);
    const equityAfter = equity + PROBE_LOTS * (LOWER_MARK - MARK);
    const requiredAfterMove =
      (PROBE_LOTS * LOWER_MARK + PROBE_ORDER_LOTS * MARK) / 10n;
    expect(
      equityAfter - PROBE_ORDER_FEE < requiredAfterMove,
      "4,977,500 - 300 * 3,700 - 1,400 = 3,866,100 is below 10% of (300 * 146,300 + 20 * 150,000) = 4,689,000",
    ).to.equal(true);
    await refuses(probing(), "InsufficientMargin");
    expect(
      (await ledgerThroughThePort()).seats[probe.seat],
      "a refusal changes nothing",
    ).to.deep.equal(before.seats[probe.seat]);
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
