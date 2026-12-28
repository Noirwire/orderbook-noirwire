/**
 * New wallets arrive on the next layout and trade by the current rules: the gate opens
 * a view, a deposit takes a seat, the owner replaces the order keys, an order key rests
 * and takes orders, moves balances valued from the risk rows, and the owner closes the
 * view once the seat holds nothing. Opening, depositing and moving balances need the
 * core switch open and the exchange not paused; replacing keys, syncing, withdrawing
 * and closing need neither. Runs after the liquidations, which leave `PERP` marked at
 * 100,000 and active, the core switch open and the exchange not paused.
 *
 * `PERP` takes 1,000 bps of initial margin and a 5 bps taker fee, a fifth of which goes
 * to the insurance seat and the rest to the fee seat (`liquidation-seats.ts`); a maker
 * pays no fee. No funding is applied to `PERP`, so no position here pays any.
 */
import { expect } from "chai";
import { Keypair, type PublicKey } from "@solana/web3.js";
import nacl from "tweetnacl";
import {
  CORE4,
  FEE_SEAT,
  INSURANCE_SEAT,
  MARKET_STATUS,
  NO_SEAT,
  ORDER_TYPE,
  OrderKeyManager,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  TraderClient,
  ownerActionMessage,
  positionOn,
} from "../../sdk/dist/index.js";
import {
  PROGRAM_ID,
  addresses,
  admin,
  balanceOf,
  computeUnits,
  instructions,
  ledgerThroughThePort,
  readingAs,
  reportUnits,
  rollup,
  rollupNow,
  send,
  until,
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  NUSD,
  PERP,
  SEATS_PER_DAY,
  SEAT_CLOSED,
  SECONDS_PER_DAY,
  TRADER_RENT,
  UNFINISHED,
  USD,
  attempted,
  call,
  custodyMatchesLedger,
  custodyOf,
  exchangeBalance,
  fundedWith,
  gate,
  mints,
  order,
  orderKeySeed,
  refuses,
  settings,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { PERP_WITH_SHARES, UNFINISHED_LIMITS } from "./liquidation-seats";
import {
  cancelled,
  cancellingOrder,
  exchangeOnChain,
  TRADING,
  exchangePausing,
  gatesOnChain,
  movedTo,
  next,
  onPerp,
  placed,
  placing,
  poolOn,
  rested,
  resultOf,
  riskRowOnChain,
  seatOf,
  walkedTo,
  withdrawing,
} from "./tracer";

const BPS = 10_000n;
/** `PERP`'s mark as the liquidations leave it, after the gap: every trade here is at it. */
const PRICE = 100_000n;
/** One tick above it, where an ask rests without crossing anything. */
const ABOVE = PRICE + 100n;
/** The smallest order `PERP` takes at 100,000: 10 lots, a notional of 1,000,000, its minimum. */
const LOTS = 10n;
const NOTIONAL = LOTS * PRICE;
/** Each new wallet's first deposit, which takes its seat. */
const DEPOSIT = 2n * USD;
/** The taker fee on 1,000,000: 5 bps is 500, of which a fifth, 100, goes to insurance and 400 to the fee seat. */
const FEE = 500n;
const FEE_TO_INSURANCE = 100n;
/**
 * The maker's equity once it is short 10 lots at 100,000 is its 2,000,000 of collateral:
 * the position is worth -10 * 100,000 + 1,000,000 = 0. A short of 10 lots needs 10% of
 * 1,000,000 = 100,000 of initial margin, so 1,900,000 is the most it moves out of
 * collateral.
 */
const MOVABLE = 1_900_000n;
/** What the maker moves back, leaving 1,000,000 in collateral and 1,000,000 in its nUSD balance. */
const MOVED_BACK = 900_000n;
/** Where `UNFINISHED` is marked while a seat here holds it. */
const UNFINISHED_PRICE = 150_000n;
/** The taker fee on 10 lots of `UNFINISHED` at 150,000: 5 bps of 1,500,000. */
const UNFINISHED_FEE = 750n;
/** What a seat holding both markets keeps in its nUSD balance while one of them goes stale. */
const SPOT_PART = 100_000n;
/**
 * The least collateral an ask of 10 lots at 100,100 rests on, with no position and no
 * spot balance. The order reserves its taker fee, 5 bps of 1,001,000 rounded up, 501, and
 * initial margin counts it as filled at the mark, 10% of 10 * 100,000 = 100,000: equity
 * less 501 must be at least 100,000.
 */
const ORDER_BACKING = 100_501n;
/**
 * Where `PERP`'s mark must be for a long of 10 lots bought at 100,000 to back itself with
 * no collateral: 10 * M - 1,000,000 >= 10% of 10 * M, so M >= 111,111.1. At 111,112 the
 * equity is 111,120 against 111,112 of initial margin.
 */
const HIGH = 111_112n;
/** On the tick, 12 under `HIGH`, where that long is sold back. */
const SOLD_BACK_AT = 111_100n;
/** 5 bps of 10 * 111,100 = 1,111,000 is 555.5, rounded up. */
const SOLD_BACK_FEE = 556n;
/** Deposited before the sale back, so its fee is paid from collateral. */
const TOP_UP = 1_000n;

const story = {} as {
  /** Opens with the owner signing, rests on `PERP` and replaces its keys. */
  maker: Trader;
  /** Opens through the gate on the owner's signed message and takes the maker's ask. */
  taker: Trader;
  /** A view opened under the daily seat limit that never takes a seat. */
  idle: Trader;
  /** Rests the orders the seats that hold one thing at a time trade against. */
  counter: Trader;
};

/** The compute units the signed call used, reported against the seat table's size. */
async function reportedUnits(name: string, signature: string) {
  reportUnits(
    name,
    (await ledgerThroughThePort()).openSeats,
    await computeUnits(signature),
  );
}

/** The owner's signed message that lets the gate open a view for it, and the call that opens it. */
async function signedOpening(owner: Keypair, keys: PublicKey[]) {
  const expiresAt = BigInt((await rollupNow()) + 90);
  const message = ownerActionMessage(
    "open",
    PROGRAM_ID,
    owner.publicKey,
    keys,
    expiresAt,
  );
  return [
    instructions.openTraderProof(
      owner.publicKey,
      keys,
      expiresAt,
      nacl.sign.detached(message, owner.secretKey),
    ),
    next.openTraderSigned(gate.publicKey, owner.publicKey, keys, expiresAt),
  ];
}

/** `open_trader_v4` for a new owner, signed by the owner. */
const opening = (owner: Keypair, keys: PublicKey[]) =>
  send(rollup, next.openTrader(gate.publicKey, owner.publicKey, keys), gate, [
    owner,
  ]);

/**
 * A new wallet's view, opened on the next layout by the owner's signature on the
 * transaction or, with `signed`, on a message the gate relays. It holds the four order
 * keys of a fresh manager and no seat.
 */
export async function openedOnNext(
  signed = false,
): Promise<{ trader: Trader; signature: string }> {
  const owner = Keypair.generate();
  const keys = OrderKeyManager.fresh(orderKeySeed());
  const signature = signed
    ? await send(rollup, await signedOpening(owner, keys.publicKeys), gate)
    : await opening(owner, keys.publicKeys);
  const view = await viewThroughThePort(owner.publicKey);
  expect(view.seat, "a view opens without a seat").to.equal(NO_SEAT);
  expect(view.orderKeys.map(String)).to.deep.equal(keys.publicKeys.map(String));
  const reader = await readingAs(owner);
  const client = new TraderClient(
    rollup,
    reader,
    owner.publicKey,
    keys,
    PROGRAM_ID,
    { push: false },
  );
  return {
    trader: {
      owner,
      keys,
      client,
      reader,
      tokenAccounts: new Map(),
      seat: NO_SEAT,
    },
    signature,
  };
}

/** `deposit_v4` of `amount` collateral by the trader into its own view, raising the seat's principal once the pool is on. */
const depositing = async (trader: Trader, amount: bigint) =>
  send(
    rollup,
    next.deposit(
      trader.owner.publicKey,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      trader.owner.publicKey,
      COLLATERAL,
      amount,
      await poolOn(),
    ),
    trader.owner,
  );

/** Funds the trader with `amount` of nUSD and deposits it all, which takes its seat if it has none. */
export async function seated(trader: Trader, amount: bigint): Promise<string> {
  await fundedWith(trader, mints.nUSD, amount);
  const signature = await depositing(trader, amount);
  trader.seat = (await viewThroughThePort(trader.owner.publicKey)).seat;
  expect(trader.seat, "the first deposit takes a seat").to.not.equal(NO_SEAT);
  return signature;
}

/** A new wallet with a seat on the next layout, holding `collateral`. */
export async function seatedWith(collateral: bigint): Promise<Trader> {
  const { trader } = await openedOnNext();
  await seated(trader, collateral);
  expect((await seatOf(trader)).collateral).to.equal(collateral);
  return trader;
}

/** `transfer_between_balances_v4` of `amount` nUSD between collateral and the nUSD balance, valued against `riskPages`. */
const moving = (
  trader: Trader,
  toCollateral: boolean,
  amount: bigint,
  riskPages: number[] = [0],
) =>
  onPerp(trader, (keyed) =>
    next.transferBetweenBalances(
      { ...keyed, riskPages },
      toCollateral,
      NUSD,
      amount,
    ),
  );

const syncing = (trader: Trader) =>
  onPerp(trader, (keyed) => next.syncView(keyed));

const cancellingAll = (trader: Trader) =>
  onPerp(trader, (keyed) => next.cancelAll(keyed, 32));

/** The collateral of the insurance seat and of the fee seat. */
async function reserves() {
  const all = (await ledgerThroughThePort()).seats;
  return {
    insurance: all[INSURANCE_SEAT].collateral,
    fees: all[FEE_SEAT].collateral,
  };
}

/** The owner's signed key replacement, relayed by anyone; `signer` signs the message, and names itself as the owner unless it is the owner. */
async function signedReplacement(
  trader: Trader,
  keys: PublicKey[],
  signer: Keypair = trader.owner,
) {
  const owner = trader.owner.publicKey;
  const { ownerNonce } = await viewThroughThePort(owner);
  const expiresAt = BigInt((await rollupNow()) + 90);
  const message = ownerActionMessage(
    "replace",
    PROGRAM_ID,
    signer.publicKey,
    keys,
    expiresAt,
    ownerNonce,
  );
  return [
    instructions.setOrderKeysProof(
      signer.publicKey,
      keys,
      ownerNonce,
      expiresAt,
      nacl.sign.detached(message, signer.secretKey),
    ),
    next.setOrderKeysSigned(owner, keys, ownerNonce, expiresAt),
  ];
}

const viewBytes = async (trader: Trader) =>
  (await rollup.getAccountInfo(addresses.view(trader.owner.publicKey)))!.data;

const closing = async (trader: Trader) =>
  send(
    rollup,
    next.closeTrader(trader.owner.publicKey, await poolOn()),
    trader.owner,
  );

/** `close_trader_v4` is refused with `SeatNotEmpty` while the seat holds `holding`, and changes neither the seat nor the view. */
async function closeRefused(trader: Trader, holding: string): Promise<void> {
  const seat = await seatOf(trader);
  const view = await viewBytes(trader);
  await refuses(closing(trader), "SeatNotEmpty", holding);
  expect(await seatOf(trader)).to.deep.equal(seat);
  expect(await viewBytes(trader)).to.deep.equal(view);
}

/** The collateral, the nUSD balance and the `PERP` position of a seat, with its resting order count there. */
async function holdings(trader: Trader) {
  const seat = await seatOf(trader);
  const position = positionOn(seat, PERP);
  return {
    collateral: seat.collateral,
    spot: seat.spot[NUSD].available,
    base: position.base,
    quote: position.quote,
    orders: position.openOrders,
  };
}

describe("new traders on the next layout", () => {
  before(async () => {
    expect(await gatesOnChain()).to.equal(TRADING);
    expect((await exchangeOnChain()).paused).to.equal(false);
    const row = await riskRowOnChain(PERP);
    expect([row.mark, row.status]).to.deep.equal([PRICE, MARKET_STATUS.active]);
    expect(
      (NOTIONAL * BigInt(PERP_WITH_SHARES.takerFeeBps)) / BPS,
      "5 bps of 1,000,000",
    ).to.equal(FEE);
    expect(
      (FEE * BigInt(PERP_WITH_SHARES.feeInsuranceShareBps ?? 0)) / BPS,
      "2,000 bps of the fee",
    ).to.equal(FEE_TO_INSURANCE);
    await movedTo(PERP, PRICE);
  });

  it("opens a new wallet, takes its seat with a deposit, replaces its keys, rests an ask with the new key, and a second wallet opened on a signed message takes it", async () => {
    const opened = await openedOnNext();
    const maker = opened.trader;
    await reportedUnits("open_trader_v4", opened.signature);
    await reportedUnits("deposit_v4", await seated(maker, DEPOSIT));
    expect((await seatOf(maker)).collateral).to.equal(DEPOSIT);

    const replaced = OrderKeyManager.fresh(orderKeySeed());
    await send(
      rollup,
      next.setOrderKeys(maker.owner.publicKey, replaced.publicKeys),
      maker.owner,
    );
    expect(
      (await viewThroughThePort(maker.owner.publicKey)).orderKeys.map(String),
    ).to.deep.equal(replaced.publicKeys.map(String));
    const first = maker.keys;
    maker.keys = replaced;
    story.maker = maker;

    const rested = await placed(
      maker,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, PRICE, LOTS),
    );
    expect(rested.status).to.equal(RESULT_STATUS.rested);

    const taker = (await openedOnNext(true)).trader;
    await seated(taker, DEPOSIT);
    story.taker = taker;
    const before = await reserves();
    const bought = await placed(
      taker,
      PERP,
      order(SIDE.bid, ORDER_TYPE.limit, PRICE, LOTS),
    );
    expect(
      [bought.status, bought.filled, bought.filledNotional, bought.fee],
      "10 lots at 100,000 for 1,000,000 and a fee of 500",
    ).to.deep.equal([RESULT_STATUS.filled, LOTS, NOTIONAL, FEE]);

    const makerSeat = await seatOf(maker);
    const short = positionOn(makerSeat, PERP);
    expect(
      [makerSeat.collateral, short.base, short.quote, short.openOrders],
      "a maker pays no fee: its 2,000,000 stays, and it sold 10 lots for 1,000,000",
    ).to.deep.equal([DEPOSIT, -LOTS, NOTIONAL, 0]);
    const takerSeat = await seatOf(taker);
    const long = positionOn(takerSeat, PERP);
    expect(
      [takerSeat.collateral, long.base, long.quote],
      "2,000,000 less the fee of 500, and 10 lots bought for 1,000,000",
    ).to.deep.equal([DEPOSIT - FEE, LOTS, -NOTIONAL]);
    const after = await reserves();
    expect(
      [after.insurance - before.insurance, after.fees - before.fees],
      "100 of the fee to insurance, 400 to the fee seat",
    ).to.deep.equal([FEE_TO_INSURANCE, FEE - FEE_TO_INSURANCE]);

    await refuses(
      attempted(
        { ...maker, keys: first },
        placing(maker, PERP, order(SIDE.ask, ORDER_TYPE.postOnly, ABOVE, LOTS)),
      ),
      "NotOrderKey",
      "an order signed by a key the owner replaced",
    );
  });

  it("refuses a cancel by a replaced key, takes the owner's signed replacement, and refuses a replacement nobody but the owner signed", async () => {
    const { maker } = story;
    const rested = await placed(
      maker,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, ABOVE, LOTS),
    );
    expect(rested.status).to.equal(RESULT_STATUS.rested);

    const replaced = OrderKeyManager.fresh(orderKeySeed());
    const { ownerNonce } = await viewThroughThePort(maker.owner.publicKey);
    expect(ownerNonce, "the plain replacement above raised it once").to.equal(
      1,
    );
    await send(
      rollup,
      await signedReplacement(maker, replaced.publicKeys),
      stranger,
    );
    const view = await viewThroughThePort(maker.owner.publicKey);
    expect(view.orderKeys.map(String)).to.deep.equal(
      replaced.publicKeys.map(String),
    );
    expect(view.ownerNonce, "and the signed one again").to.equal(2);
    const stale = maker.keys;
    maker.keys = replaced;

    const cancelOne = cancellingOrder(maker, rested.orderSeq);
    await refuses(
      attempted({ ...maker, keys: stale }, cancelOne),
      "NotOrderKey",
      "a cancel by the key the signed replacement retired",
    );
    await refuses(
      attempted({ ...maker, keys: stale }, syncing(maker)),
      "NotOrderKey",
      "a sync by it",
    );
    const cancelled = await resultOf(maker, cancelOne);
    expect([cancelled.kind, cancelled.cancelled]).to.deep.equal([
      RESULT_KIND.cancel,
      1n,
    ]);
    const synced = await resultOf(maker, syncing(maker));
    expect(synced.kind).to.equal(RESULT_KIND.sync);

    const before = await viewBytes(maker);
    const anyKeys = OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    const byStranger = next.setOrderKeys(stranger.publicKey, anyKeys);
    byStranger.keys[1] = {
      ...byStranger.keys[1],
      pubkey: addresses.view(maker.owner.publicKey),
    };
    await refuses(
      send(rollup, byStranger, stranger),
      "ConstraintSeeds",
      "a stranger signing as the owner of another's view",
    );
    await refuses(
      send(rollup, await signedReplacement(maker, anyKeys, stranger), stranger),
      "InvalidOwnerProof",
      "a message the stranger signed for the owner's view",
    );
    expect(await viewBytes(maker), "the view is unchanged").to.deep.equal(
      before,
    );
  });

  it("moves balances by the current rule, valued from the risk rows: exactly up to initial margin, never past it, and never without every perp market's page", async () => {
    const { maker } = story;
    const moved = await resultOf(maker, moving(maker, false, MOVABLE));
    expect([moved.kind, moved.filled]).to.deep.equal([
      RESULT_KIND.transfer,
      MOVABLE,
    ]);
    const after = await seatOf(maker);
    expect(
      [after.collateral, after.spot[NUSD].available],
      "2,000,000 less 1,900,000 leaves exactly the 100,000 of initial margin",
    ).to.deep.equal([DEPOSIT - MOVABLE, MOVABLE]);

    await refuses(
      attempted(maker, moving(maker, false, 1n)),
      "InsufficientMargin",
      "one atom past initial margin",
    );
    await refuses(
      attempted(maker, moving(maker, true, MOVED_BACK, [])),
      "RiskPageMismatch",
      "no risk page, which leaves out PERP's row",
    );
    expect(await seatOf(maker), "the refusals change nothing").to.deep.equal(
      after,
    );

    await resultOf(maker, moving(maker, true, MOVED_BACK));
    const back = await seatOf(maker);
    expect(
      [back.collateral, back.spot[NUSD].available],
      "100,000 plus 900,000, and 1,900,000 less 900,000",
    ).to.deep.equal([1_000_000n, 1_000_000n]);
  });

  it("refuses moving collateral out without the page too, and a move either way while another market the seat holds has a row older than its max price age, while a seat holding nothing there still moves", async () => {
    const { maker } = story;
    const unmoved = await seatOf(maker);
    await refuses(
      attempted(maker, moving(maker, false, 1n, [])),
      "RiskPageMismatch",
      "out of collateral with no risk page, which leaves out PERP's row",
    );
    expect(await seatOf(maker)).to.deep.equal(unmoved);

    const counter = await seatedWith(DEPOSIT);
    story.counter = counter;
    const both = await seatedWith(DEPOSIT);
    await rested(
      counter,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, PRICE, LOTS),
    );
    const onPerpMarket = await placed(
      both,
      PERP,
      order(SIDE.bid, ORDER_TYPE.limit, PRICE, LOTS),
    );
    expect([onPerpMarket.filled, onPerpMarket.fee]).to.deep.equal([LOTS, FEE]);
    await walkedTo(UNFINISHED, UNFINISHED_PRICE);
    await movedTo(UNFINISHED, UNFINISHED_PRICE);
    await rested(
      counter,
      UNFINISHED,
      order(SIDE.ask, ORDER_TYPE.postOnly, UNFINISHED_PRICE, LOTS),
    );
    const onUnfinished = await placed(
      both,
      UNFINISHED,
      order(SIDE.bid, ORDER_TYPE.limit, UNFINISHED_PRICE, LOTS),
    );
    expect(
      [onUnfinished.filled, onUnfinished.fee],
      "10 lots at 150,000 and 5 bps of 1,500,000",
    ).to.deep.equal([LOTS, UNFINISHED_FEE]);
    await resultOf(both, moving(both, false, SPOT_PART));

    const old = BigInt(await rollupNow()) - UNFINISHED_LIMITS.maxPriceAge - 1n;
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, UNFINISHED, UNFINISHED_PRICE, old),
        next.resumeMarket(admin.publicKey, UNFINISHED, [0]),
      ],
      admin,
    );
    const stale = await riskRowOnChain(UNFINISHED);
    expect([stale.mark, stale.publishTime, stale.status]).to.deep.equal([
      UNFINISHED_PRICE,
      old,
      MARKET_STATUS.active,
    ]);
    const perpRow = await riskRowOnChain(PERP);
    expect(
      BigInt(await rollupNow()) - perpRow.publishTime <=
        PERP_WITH_SHARES.maxPriceAge,
      "PERP's own row is fresh, so only UNFINISHED's age is in question",
    ).to.equal(true);

    /*
     * The rule: a move between balances debits one of them as a withdrawal does, and a
     * withdrawal values every market the seat holds a position on from its row, refusing
     * with StalePrice while any of those rows is older than its market's max price age.
     * That holds in both directions, since moving into collateral debits the spot
     * balance through the same check, and it reads the age of no market the seat holds
     * nothing on. Page 0 is named every time.
     */
    const held = await seatOf(both);
    expect(
      [held.collateral, held.spot[NUSD].available],
      "2,000,000 less the fees of 500 and 750, and 100,000 moved to the nUSD balance",
    ).to.deep.equal([DEPOSIT - FEE - UNFINISHED_FEE - SPOT_PART, SPOT_PART]);
    await refuses(
      attempted(both, moving(both, false, 1n)),
      "StalePrice",
      "out of collateral, with UNFINISHED's page named",
    );
    await refuses(
      attempted(both, moving(both, true, 1n)),
      "StalePrice",
      "into collateral",
    );
    expect(await seatOf(both), "the refusals change nothing").to.deep.equal(
      held,
    );
    const makerHeld = await holdings(maker);
    await resultOf(maker, moving(maker, false, 1n));
    await resultOf(maker, moving(maker, true, 1n));
    expect(
      await holdings(maker),
      "the maker holds nothing on UNFINISHED and moves both ways",
    ).to.deep.equal(makerHeld);

    await movedTo(UNFINISHED, UNFINISHED_PRICE);
    expect((await riskRowOnChain(UNFINISHED)).publishTime > old).to.equal(true);
    await resultOf(both, moving(both, true, SPOT_PART));
    const fresh = await seatOf(both);
    expect([fresh.collateral, fresh.spot[NUSD].available]).to.deep.equal([
      DEPOSIT - FEE - UNFINISHED_FEE,
      0n,
    ]);
  });

  it("counts the views it opens against the daily seat limit and refuses the one past it with DailySeatLimitReached", async () => {
    const cap = (maxSeatsPerDay: number) =>
      send(
        rollup,
        instructions.updateExchange(admin.publicKey, {
          ...settings(),
          maxSeatsPerDay,
        }),
        admin,
      );
    const today = BigInt(await rollupNow()) / SECONDS_PER_DAY;
    const counted = await exchangeOnChain();
    const openedToday = counted.seatsDay === today ? counted.seatsOpened : 0;

    await cap(openedToday + 1);
    story.idle = (await openedOnNext()).trader;
    const full = await exchangeOnChain();
    expect([full.seatsDay, full.seatsOpened]).to.deep.equal([
      today,
      openedToday + 1,
    ]);
    const refused = Keypair.generate();
    const keys = OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    await refuses(opening(refused, keys), "DailySeatLimitReached");
    await refuses(
      send(rollup, await signedOpening(refused, keys), gate),
      "DailySeatLimitReached",
      "the signed form",
    );
    expect(
      await rollup.getAccountInfo(addresses.view(refused.publicKey)),
    ).to.equal(null);
    expect((await exchangeOnChain()).seatsOpened).to.equal(openedToday + 1);
    await cap(SEATS_PER_DAY);
  });

  it("refuses opening, depositing and moving balances while the core switch is closed or the exchange is paused, and still replaces keys, syncs, withdraws and closes", async () => {
    const { maker, taker, idle } = story;
    const newKeys = () => OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    const admission = async (error: string) => {
      await refuses(
        opening(Keypair.generate(), newKeys()),
        error,
        "open_trader_v4",
      );
      await refuses(
        send(rollup, await signedOpening(Keypair.generate(), newKeys()), gate),
        error,
        "open_trader_signed_v4",
      );
      await refuses(depositing(taker, 1n), error, "deposit_v4");
      await refuses(
        attempted(maker, moving(maker, true, 1n)),
        error,
        "transfer_between_balances_v4",
      );
    };
    const exits = async (when: string) => {
      const replaced = OrderKeyManager.fresh(orderKeySeed());
      await send(
        rollup,
        next.setOrderKeys(taker.owner.publicKey, replaced.publicKeys),
        taker.owner,
      );
      taker.keys = replaced;
      expect(
        (await resultOf(taker, syncing(taker))).kind,
        `a sync ${when}`,
      ).to.equal(RESULT_KIND.sync);
      const paid = await balanceOf(tokens);
      await withdrawing(taker, 1n);
      expect((await balanceOf(tokens)) - paid, `a withdrawal ${when}`).to.equal(
        1n,
      );
    };
    const tokens = tokenAccount(taker, mints.nUSD);

    await send(rollup, next.setFeatures(admin.publicKey, 0), admin);
    expect(await gatesOnChain()).to.equal(0);
    await admission("FeatureGateClosed");
    await exits("with the switch closed");
    const rent = await exchangeBalance();
    await reportedUnits("close_trader_v4", await closing(idle));
    expect(
      await rollup.getAccountInfo(addresses.view(idle.owner.publicKey)),
      "a view that never took a seat closes with the switch closed",
    ).to.equal(null);
    expect((await exchangeBalance()) - rent).to.equal(TRADER_RENT);

    await send(
      rollup,
      [
        next.setFeatures(admin.publicKey, CORE4),
        next.setFeatures(admin.publicKey, TRADING),
        instructions.setPaused(admin.publicKey, true),
      ],
      admin,
    );
    expect((await exchangeOnChain()).paused).to.equal(true);
    await admission("ExchangePaused");
    await exits("while paused");
    await send(rollup, await exchangePausing(false), admin);
    expect(
      (await seatOf(taker)).collateral,
      "2,000,000 less the fee of 500 and the two atoms withdrawn",
    ).to.equal(DEPOSIT - FEE - 2n);
  });

  it("refuses to close a view whose seat holds an order, a position or a balance, closes it once the seat is given back, and a new wallet's deposit takes that seat", async () => {
    const { maker, taker } = story;
    const refusedToClose = async (holding: string) => {
      const seat = await seatOf(maker);
      const view = await viewBytes(maker);
      await refuses(closing(maker), "SeatNotEmpty", holding);
      expect(await seatOf(maker)).to.deep.equal(seat);
      expect(await viewBytes(maker)).to.deep.equal(view);
    };

    const rested = await placed(
      maker,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, ABOVE, LOTS),
    );
    expect(rested.status).to.equal(RESULT_STATUS.rested);
    await refusedToClose("an order, a position and a balance");
    expect((await resultOf(maker, cancellingAll(maker))).cancelled).to.equal(
      1n,
    );
    await refusedToClose("a position and a balance");

    const offered = await placed(
      taker,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, PRICE, LOTS),
    );
    expect(offered.status).to.equal(RESULT_STATUS.rested);
    const bought = await placed(maker, PERP, {
      ...order(SIDE.bid, ORDER_TYPE.limit, PRICE, LOTS),
      reduceOnly: true,
    });
    expect([bought.status, bought.filled, bought.fee]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
      FEE,
    ]);
    const flat = await seatOf(maker);
    const position = positionOn(flat, PERP);
    expect(
      [position.base, position.quote, flat.collateral],
      "sold and bought back at 100,000: nothing left on PERP, and 1,000,000 less the fee of 500",
    ).to.deep.equal([0n, 0n, 1_000_000n - FEE]);
    expect(positionOn(await seatOf(taker), PERP).base).to.equal(0n);
    await refusedToClose("a balance");

    await resultOf(maker, moving(maker, true, 1_000_000n));
    const all = 2_000_000n - FEE;
    expect(
      (await seatOf(maker)).collateral,
      "999,500 plus the 1,000,000 moved back",
    ).to.equal(all);
    const freed = maker.seat;
    await withdrawing(maker, all);
    const ledger = await ledgerThroughThePort();
    expect(
      ledger.seats[freed].status,
      "emptying the seat gives it back",
    ).to.equal(SEAT_CLOSED);
    expect(
      ledger.freeHead,
      "the seat freed last is the first free one",
    ).to.equal(freed + 1);
    expect((await viewThroughThePort(maker.owner.publicKey)).seat).to.equal(
      NO_SEAT,
    );

    const rent = await exchangeBalance();
    await closing(maker);
    expect(
      await rollup.getAccountInfo(addresses.view(maker.owner.publicKey)),
    ).to.equal(null);
    expect((await exchangeBalance()) - rent).to.equal(TRADER_RENT);

    const arrival = await seatedWith(USD);
    expect(arrival.seat, "the seat the maker gave back").to.equal(freed);
    const fresh = await seatOf(arrival);
    expect(fresh.owner.toBase58()).to.equal(arrival.owner.publicKey.toBase58());
    expect(fresh.collateral).to.equal(USD);
    expect(fresh.spot[NUSD].available).to.equal(0n);
    expect(positionOn(fresh, PERP).base).to.equal(0n);
  });

  it("refuses to close a seat for each holding alone: an order with only the collateral it rests on, collateral, a spot balance, and a position with nothing else", async () => {
    const { counter } = story;
    const { trader: lone } = await openedOnNext();
    await fundedWith(lone, mints.nUSD, ORDER_BACKING + TOP_UP);
    await depositing(lone, ORDER_BACKING - 1n);
    lone.seat = (await viewThroughThePort(lone.owner.publicKey)).seat;
    expect(lone.seat).to.not.equal(NO_SEAT);

    const ask = order(SIDE.ask, ORDER_TYPE.postOnly, ABOVE, LOTS);
    await refuses(
      placed(lone, PERP, ask),
      "InsufficientMargin",
      "100,500: one atom short of the margin and the fee the ask reserves",
    );
    await depositing(lone, 1n);
    const orderSeq = await rested(lone, PERP, ask);
    expect(
      await holdings(lone),
      "the least an order rests on: the order, and exactly the collateral it reserves",
    ).to.deep.equal({
      collateral: ORDER_BACKING,
      spot: 0n,
      base: 0n,
      quote: 0n,
      orders: 1,
    });
    await closeRefused(lone, "an order and the collateral it rests on");

    await cancelled(lone, orderSeq);
    expect(await holdings(lone)).to.deep.equal({
      collateral: ORDER_BACKING,
      spot: 0n,
      base: 0n,
      quote: 0n,
      orders: 0,
    });
    await closeRefused(lone, "collateral alone");

    await resultOf(lone, moving(lone, false, ORDER_BACKING));
    expect(await holdings(lone)).to.deep.equal({
      collateral: 0n,
      spot: ORDER_BACKING,
      base: 0n,
      quote: 0n,
      orders: 0,
    });
    await closeRefused(lone, "a spot balance alone");

    await resultOf(lone, moving(lone, true, ORDER_BACKING));
    await rested(
      counter,
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, PRICE, LOTS),
    );
    const bought = await placed(
      lone,
      PERP,
      order(SIDE.bid, ORDER_TYPE.limit, PRICE, LOTS),
    );
    expect([bought.status, bought.filled, bought.fee]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
      FEE,
    ]);
    await walkedTo(PERP, HIGH);
    await withdrawing(lone, ORDER_BACKING - FEE);
    expect(
      await holdings(lone),
      "100,501 less the fee of 500 withdrawn whole, which the profit at 111,112 backs",
    ).to.deep.equal({
      collateral: 0n,
      spot: 0n,
      base: LOTS,
      quote: -NOTIONAL,
      orders: 0,
    });
    await closeRefused(lone, "a position alone");

    await rested(
      counter,
      PERP,
      order(SIDE.bid, ORDER_TYPE.postOnly, SOLD_BACK_AT, LOTS),
    );
    await depositing(lone, TOP_UP);
    const sold = await placed(lone, PERP, {
      ...order(SIDE.ask, ORDER_TYPE.immediateOrCancel, SOLD_BACK_AT, LOTS),
      reduceOnly: true,
    });
    expect([sold.status, sold.filled, sold.fee]).to.deep.equal([
      RESULT_STATUS.filled,
      LOTS,
      SOLD_BACK_FEE,
    ]);
    const left = TOP_UP - SOLD_BACK_FEE + LOTS * SOLD_BACK_AT - NOTIONAL;
    expect(
      await holdings(lone),
      "1,000 less the fee of 556, and 1,111,000 for what cost 1,000,000",
    ).to.deep.equal({
      collateral: left,
      spot: 0n,
      base: 0n,
      quote: 0n,
      orders: 0,
    });
    await withdrawing(lone, left);
    expect((await ledgerThroughThePort()).seats[lone.seat].status).to.equal(
      SEAT_CLOSED,
    );
    await closing(lone);
    expect(
      await rollup.getAccountInfo(addresses.view(lone.owner.publicKey)),
    ).to.equal(null);
    await walkedTo(PERP, PRICE);
  });

  it("refuses to close a view opened on its owner's signed message until the message expires, so the message can never reopen it with the keys the owner retired", async () => {
    const owner = Keypair.generate();
    const first = OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    /* 20 s: room for the open, the key replacement and the refused close before it passes. */
    const expiresAt = BigInt((await rollupNow()) + 20);
    const message = ownerActionMessage(
      "open",
      PROGRAM_ID,
      owner.publicKey,
      first,
      expiresAt,
    );
    const signedOpen = () => [
      instructions.openTraderProof(
        owner.publicKey,
        first,
        expiresAt,
        nacl.sign.detached(message, owner.secretKey),
      ),
      next.openTraderSigned(gate.publicKey, owner.publicKey, first, expiresAt),
    ];
    const view = () => viewThroughThePort(owner.publicKey);
    await send(rollup, signedOpen(), gate);
    expect((await view()).orderKeys.map(String)).to.deep.equal(
      first.map(String),
    );

    const rotated = OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    await send(rollup, next.setOrderKeys(owner.publicKey, rotated), owner);
    const replaced = await view();
    expect(replaced.orderKeys.map(String)).to.deep.equal(rotated.map(String));
    expect(replaced.ownerNonce).to.equal(1);

    /*
     * An owner's signed open is bounded by its expiry alone: its text carries no counter,
     * and the counter that makes a signed key replacement stale lives in the view. A view
     * closed before the message expires could be opened again by the same message, with
     * the keys the owner retired. So the view keeps the message's expiry, and
     * `close_trader_v4` refuses it until that has passed; after it, the message is
     * refused as expired.
     */
    expect(BigInt(await rollupNow()) <= expiresAt).to.equal(true);
    await refuses(
      send(rollup, next.closeTrader(owner.publicKey), owner),
      "SignedOpenStillValid",
    );
    expect((await view()).orderKeys.map(String)).to.deep.equal(
      rotated.map(String),
    );
    await until(
      async () => BigInt(await rollupNow()) > expiresAt,
      "the owner's signed open to expire",
      40_000,
      250,
    );
    await send(rollup, next.closeTrader(owner.publicKey), owner);
    expect(
      await rollup.getAccountInfo(addresses.view(owner.publicKey)),
    ).to.equal(null);
    await refuses(send(rollup, signedOpen(), gate), "Expired");
    expect(
      await rollup.getAccountInfo(addresses.view(owner.publicKey)),
    ).to.equal(null);
  });

  it("refuses the current layout's open, deposit, key, sync, transfer and close with the layout error", async () => {
    const { taker } = story;
    const owner = taker.owner.publicKey;
    const keys = OrderKeyManager.fresh(orderKeySeed()).publicKeys;
    const wallet = Keypair.generate();
    const expiresAt = BigInt((await rollupNow()) + 90);
    const openMessage = ownerActionMessage(
      "open",
      PROGRAM_ID,
      wallet.publicKey,
      keys,
      expiresAt,
    );
    const { ownerNonce } = await viewThroughThePort(owner);
    const replaceMessage = ownerActionMessage(
      "replace",
      PROGRAM_ID,
      owner,
      keys,
      expiresAt,
      ownerNonce,
    );
    const current: [string, () => Promise<unknown>][] = [
      [
        "open_trader",
        () =>
          send(
            rollup,
            instructions.openTrader(gate.publicKey, wallet.publicKey, keys),
            gate,
            [wallet],
          ),
      ],
      [
        "open_trader_signed",
        () =>
          send(
            rollup,
            [
              instructions.openTraderProof(
                wallet.publicKey,
                keys,
                expiresAt,
                nacl.sign.detached(openMessage, wallet.secretKey),
              ),
              instructions.openTraderSigned(
                gate.publicKey,
                wallet.publicKey,
                keys,
                expiresAt,
              ),
            ],
            gate,
          ),
      ],
      [
        "deposit",
        () =>
          send(
            rollup,
            instructions.deposit(
              owner,
              tokenAccount(taker, mints.nUSD),
              custodyOf(mints.nUSD),
              owner,
              COLLATERAL,
              1n,
            ),
            taker.owner,
          ),
      ],
      [
        "set_order_keys",
        () => send(rollup, instructions.setOrderKeys(owner, keys), taker.owner),
      ],
      [
        "set_order_keys_signed",
        () =>
          send(
            rollup,
            [
              instructions.setOrderKeysProof(
                owner,
                keys,
                ownerNonce,
                expiresAt,
                nacl.sign.detached(replaceMessage, taker.owner.secretKey),
              ),
              instructions.setOrderKeysSigned(
                owner,
                keys,
                ownerNonce,
                expiresAt,
              ),
            ],
            stranger,
          ),
      ],
      [
        "close_trader",
        () => send(rollup, instructions.closeTrader(owner), taker.owner),
      ],
    ];
    for (const [name, sending] of current) {
      await refuses(sending(), "LayoutAlreadyActive", name);
    }
    await refuses(
      attempted(taker, (use, clientOrderId, expiresAt) =>
        instructions.syncView(call(taker, use, PERP, clientOrderId, expiresAt)),
      ),
      "LayoutAlreadyActive",
      "sync_view",
    );
    await refuses(
      attempted(taker, (use, clientOrderId, expiresAt) =>
        instructions.transferBetweenBalances(
          call(taker, use, PERP, clientOrderId, expiresAt),
          true,
          NUSD,
          1n,
        ),
      ),
      "LayoutAlreadyActive",
      "transfer_between_balances",
    );
    expect(
      await rollup.getAccountInfo(addresses.view(wallet.publicKey)),
    ).to.equal(null);
  });

  it("keeps custody equal to the ledger", async () => {
    await custodyMatchesLedger();
  });
});
