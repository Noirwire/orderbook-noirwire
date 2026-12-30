/**
 * The exchange the story keeps live across every deploy, as mainnet runs it on
 * the current layout: one perp market whose maker list is on, the house
 * maker's seat listed as its only maker and quoting both sides, a long and a
 * short taken from it with a stop loss on the long, a seat holding a deposit
 * alone, and the seat each round of trading opens. Then what the story reads
 * of it: every account's bytes, every balance, and a round of the calls live
 * clients send, whose outcomes and money a build must leave as the build
 * mainnet runs gave them.
 */
import { expect } from "chai";
import {
  FEE_SEAT,
  INSURANCE_SEAT,
  ORDER_TYPE,
  RESULT_STATUS,
  SIDE,
  TRIGGER_KIND,
  decodePriceFeed,
  positionOn,
  randomSecret,
  type OrderResult,
} from "../../sdk/dist/index.js";
import { moneyOf, type SeatMoney } from "../../ops/rehearse-clone";
import {
  addresses,
  admin,
  balanceOf,
  inPublic,
  instructions,
  ledgerThroughThePort,
  refusal,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import { decodeTriggerBook } from "../trigger-book";
import {
  COLLATERAL,
  MARK,
  PERP,
  TICK,
  USD,
  attempted,
  call,
  custodyOf,
  deposited,
  freshMark,
  fundedWith,
  landed,
  leastLots,
  mints,
  openedTrader,
  oracle,
  order,
  placing,
  tokenAccount,
  withdrawCollateral,
  type Trader,
} from "../orderbook/world";
import { snapshotOf } from "../upgrade/snapshot";

/** The size of every order the story places: the least the market takes at the mark. */
export const LOTS = leastLots(MARK);
/** Ticks from the mark the house maker quotes at. */
const AWAY = 10n;
/** Lots the house maker quotes on each side: more than every stop the story fires takes. */
const DEPTH = 4n * LOTS;
const QUOTED_BID = MARK - AWAY * TICK;
const QUOTED_ASK = MARK + AWAY * TICK;
/** A stop loss on a long, below the mark, and the worst price its order may sell at. */
export const STOP = MARK - 5n * TICK;
const STOP_WORST = MARK - 30n * TICK;
/** A mark below `STOP`, where the stop is due. */
export const STOPPED = STOP - TICK;
const HOUSE_WALLET = 20_000n * USD;
const HOUSE_DEPOSIT = 10_000n * USD;
const TRADER_WALLET = 1_000n * USD;
const TRADER_DEPOSIT = 500n * USD;
const TOP_UP = 5n * USD;
const WITHDRAWN = 3n * USD;

export const cast = {} as {
  house: Trader;
  long: Trader;
  short: Trader;
  flat: Trader;
  /** The seat each round opened, in order. */
  takers: Trader[];
  /** The house maker's resting bid that every deploy carries across. */
  quotedBid: bigint;
};

export const traders = (): Trader[] => [
  cast.house,
  cast.long,
  cast.short,
  cast.flat,
  ...cast.takers,
];

/** A trader whose view is open, whose wallet holds `wallet` of collateral, and whose first deposit, `deposit` of it, took its seat. */
export async function seated(wallet: bigint, deposit: bigint): Promise<Trader> {
  const trader = await openedTrader();
  await fundedWith(trader, mints.nUSD, wallet);
  await deposited(trader, mints.nUSD, COLLATERAL, deposit);
  return trader;
}

export const seatedHouse = () => seated(HOUSE_WALLET, HOUSE_DEPOSIT);
export const seatedTrader = () => seated(TRADER_WALLET, TRADER_DEPOSIT);

/** `trader`'s order of `LOTS`, landed. */
export async function placed(
  trader: Trader,
  side: number,
  type: number,
  price: bigint,
  size = LOTS,
): Promise<OrderResult> {
  return landed(
    await trader.client.placeOrder(PERP, order(side, type, price, size)),
  );
}

/** The house maker's two resting quotes, `AWAY` ticks either side of the mark; its bid is kept in `cast`. */
export async function quoted(): Promise<void> {
  const bid = await placed(
    cast.house,
    SIDE.bid,
    ORDER_TYPE.postOnly,
    QUOTED_BID,
    DEPTH,
  );
  const ask = await placed(
    cast.house,
    SIDE.ask,
    ORDER_TYPE.postOnly,
    QUOTED_ASK,
    DEPTH,
  );
  expect([bid.status, ask.status]).to.deep.equal([
    RESULT_STATUS.rested,
    RESULT_STATUS.rested,
  ]);
  cast.quotedBid = bid.orderSeq;
}

/** The house maker cancels its resting bid and quotes it again; the cancel's count, 1 when the bid was found. */
export async function requoted(): Promise<bigint> {
  const cancel = await cast.house.client.cancelOrder(PERP, cast.quotedBid);
  const bid = await placed(
    cast.house,
    SIDE.bid,
    ORDER_TYPE.postOnly,
    QUOTED_BID,
    DEPTH,
  );
  expect(bid.status).to.equal(RESULT_STATUS.rested);
  cast.quotedBid = bid.orderSeq;
  return cancel.cancelled;
}

/** The long sets its stop loss, for its whole position; `cancelled` is 1 when it replaced one. */
export async function stopSet(): Promise<Outcome> {
  const stop = await cast.long.client.setTrigger(PERP, {
    kind: TRIGGER_KIND.stopLoss,
    triggerPrice: STOP,
    worstPrice: STOP_WORST,
    size: 0n,
  });
  expect(stop.status, `refused with error ${stop.code}`).to.not.equal(
    RESULT_STATUS.refused,
  );
  return outcomeOf(stop);
}

/** The long cancels its stop loss; `cancelled` is 1 when there was one. */
export async function stopCancelled(): Promise<Outcome> {
  return outcomeOf(
    await cast.long.client.cancelTrigger(PERP, TRIGGER_KIND.stopLoss),
  );
}

/** Whether the trigger book holds the long's stop loss, read through the port. */
export const stopHeld = async (): Promise<boolean> =>
  decodeTriggerBook(await throughThePort(addresses.triggers(PERP))).slots[
    cast.long.seat
  ].stopLoss.active;

/** The mark set to `price` by the oracle key, stamped once the rollup's clock has passed the last one. */
export async function marked(price: bigint): Promise<void> {
  const { acceptedAt } = decodePriceFeed(
    await inPublic(addresses.priceFeed(PERP)),
  );
  await until(
    async () => (await rollupNow()) > Number(acceptedAt),
    "the rollup clock to pass the last accepted price",
    30_000,
    50,
  );
  await send(
    rollup,
    instructions.publishPrice(
      oracle.publicKey,
      PERP,
      price,
      BigInt(await rollupNow()),
    ),
    oracle,
  );
}

/** The base the trader holds on the market now. */
export const baseOf = async (trader: Trader): Promise<bigint> =>
  positionOn((await ledgerThroughThePort()).seats[trader.seat], PERP).base;

const custodyHolds = () => balanceOf(addresses.custody(custodyOf(mints.nUSD)));

/** Every account the story reads, by a name that says which: the exchange, ledger, stats, market, book, tape, price feed, trigger book and every trader's view. */
export async function accountBytes(): Promise<Map<string, Buffer>> {
  const { bytes } = await snapshotOf(
    traders().map((trader) => trader.owner.publicKey),
    [PERP],
  );
  bytes.set("trigger book", await throughThePort(addresses.triggers(PERP)));
  return bytes;
}

/** The names of the accounts whose bytes differ between `before` and `after`. */
export const changedAccounts = (
  before: Map<string, Buffer>,
  after: Map<string, Buffer>,
): string[] =>
  [...new Set([...before.keys(), ...after.keys()])].filter((name) => {
    const [then, now] = [before.get(name), after.get(name)];
    return then === undefined || now === undefined || !then.equals(now);
  });

export type Balances = {
  /** Every open seat's money, by index. */
  seats: SeatMoney[];
  custody: bigint;
  /** Each trader's collateral wallet, in `traders()` order. */
  wallets: bigint[];
};

/** Every seat's money, the collateral custody and every trader's wallet. */
export async function balances(): Promise<Balances> {
  const wallets: bigint[] = [];
  for (const trader of traders()) {
    wallets.push(await balanceOf(tokenAccount(trader, mints.nUSD)));
  }
  return {
    seats: moneyOf((await ledgerThroughThePort()).seats),
    custody: await custodyHolds(),
    wallets,
  };
}

/** What a result says, without the ids that differ between any two calls. */
type Outcome = Omit<OrderResult, "clientOrderId" | "orderSeq">;
const outcomeOf = (result: OrderResult): Outcome => ({
  filled: result.filled,
  filledNotional: result.filledNotional,
  rested: result.rested,
  cancelled: result.cancelled,
  fee: result.fee,
  kind: result.kind,
  status: result.status,
  code: result.code,
});

type Holding = {
  collateral: bigint;
  base: bigint;
  quote: bigint;
  wallet: bigint;
};

/** What one round of trading did. */
export type Round = {
  outcomes: { away: Outcome; cancel: Outcome; ask: Outcome; fill: Outcome };
  /** What the round changed for the house maker. */
  house: Holding;
  /** What the round left the seat it opened. */
  taker: Holding;
  /** What the round changed on the fee seat, the insurance seat and custody. */
  feeSeat: bigint;
  insuranceSeat: bigint;
  custody: bigint;
};

async function moneyNow(of: Trader[]) {
  const { seats } = await ledgerThroughThePort();
  const holdings: Holding[] = [];
  for (const trader of of) {
    const seat = seats[trader.seat];
    const { base, quote } = positionOn(seat, PERP);
    holdings.push({
      collateral: seat.collateral,
      base,
      quote,
      wallet: await balanceOf(tokenAccount(trader, mints.nUSD)),
    });
  }
  return {
    holdings,
    feeSeat: seats[FEE_SEAT].collateral,
    insuranceSeat: seats[INSURANCE_SEAT].collateral,
    custody: await custodyHolds(),
  };
}

const less = (after: Holding, before: Holding): Holding => ({
  collateral: after.collateral - before.collateral,
  base: after.base - before.base,
  quote: after.quote - before.quote,
  wallet: after.wallet - before.wallet,
});

/**
 * One round of the calls live clients send, at the mark: a trader opens a view
 * and takes a seat with a deposit, the house maker tops its seat up, rests a
 * bid away from the mark and cancels it, rests an ask at the mark, the new seat
 * buys it with an immediate order, and both withdraw.
 */
export async function round(): Promise<Round> {
  expect(await freshMark(PERP), "the mark the round trades at").to.equal(MARK);
  const before = await moneyNow([cast.house]);
  const taker = await seatedTrader();
  cast.takers.push(taker);
  await deposited(cast.house, mints.nUSD, COLLATERAL, TOP_UP);
  const away = await placed(
    cast.house,
    SIDE.bid,
    ORDER_TYPE.postOnly,
    QUOTED_BID - AWAY * TICK,
  );
  const cancel = await cast.house.client.cancelOrder(PERP, away.orderSeq);
  const ask = await placed(cast.house, SIDE.ask, ORDER_TYPE.postOnly, MARK);
  const fill = await placed(
    taker,
    SIDE.bid,
    ORDER_TYPE.immediateOrCancel,
    MARK,
  );
  await withdrawCollateral(cast.house, WITHDRAWN);
  await withdrawCollateral(taker, WITHDRAWN);
  const after = await moneyNow([cast.house, taker]);
  return {
    outcomes: {
      away: outcomeOf(away),
      cancel: outcomeOf(cancel),
      ask: outcomeOf(ask),
      fill: outcomeOf(fill),
    },
    house: less(after.holdings[0], before.holdings[0]),
    taker: after.holdings[1],
    feeSeat: after.feeSeat - before.feeSeat,
    insuranceSeat: after.insuranceSeat - before.insuranceSeat,
    custody: after.custody - before.custody,
  };
}

/** Why a resting order from the seat that holds a deposit alone is refused: the maker list is on and it is not on it. */
export const unlistedMakersRefusal = (): Promise<string> =>
  refusal(
    attempted(
      cast.flat,
      placing(
        cast.flat,
        PERP,
        order(SIDE.bid, ORDER_TYPE.postOnly, QUOTED_BID - TICK, LOTS),
      ),
    ),
  );

/**
 * What the program answers each call of the current layout that a live client
 * or the admin sends, each sent so that it would land on an exchange that runs:
 * a deposit, a withdrawal, a resting order, the house maker's cancel of its
 * quote, a stop loss, and the admin's pause.
 */
export async function currentCallsRefusals(): Promise<Record<string, string>> {
  const { flat, house, long } = cast;
  return {
    deposit: await refusal(
      send(
        rollup,
        instructions.deposit(
          flat.owner.publicKey,
          tokenAccount(flat, mints.nUSD),
          custodyOf(mints.nUSD),
          flat.owner.publicKey,
          COLLATERAL,
          1n,
        ),
        flat.owner,
      ),
    ),
    withdraw: await refusal(withdrawCollateral(flat, 1n)),
    place_order: await refusal(
      attempted(
        house,
        placing(
          house,
          PERP,
          order(SIDE.bid, ORDER_TYPE.postOnly, QUOTED_BID - TICK, LOTS),
        ),
      ),
    ),
    cancel_order: await refusal(
      attempted(house, (use, clientOrderId, expiresAt) =>
        instructions.cancelOrder(
          call(house, use, PERP, clientOrderId, expiresAt),
          cast.quotedBid,
        ),
      ),
    ),
    set_trigger: await refusal(
      attempted(long, (use, clientOrderId, expiresAt) =>
        instructions.setTrigger(
          call(long, use, PERP, clientOrderId, expiresAt),
          {
            kind: TRIGGER_KIND.stopLoss,
            triggerPrice: STOP,
            worstPrice: STOP_WORST,
            size: 0n,
            secret: randomSecret(),
          },
        ),
      ),
    ),
    set_paused: await refusal(
      send(rollup, instructions.setPaused(admin.publicKey, true), admin),
    ),
  };
}
