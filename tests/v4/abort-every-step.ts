/**
 * The move to the next layout aborted at every boundary between its kinds of step:
 * right after the freeze, then after each kind of step the move tool's own loop
 * (`stepsToSwitch` in `ops/next-layout-steps.ts`) sends, up to the decide step before
 * the switch. Each time the abort gives the current layout back, every seat holds what
 * it held at the freeze to the atom, the accounts the move created are closed, and
 * every seat withdraws, rests an order, cancels it and trades. An abort before the
 * clearing step, after any step that creates an account, finds every take profit and
 * stop loss as the freeze found it; one after the clearing finds them dropped. It runs
 * on the exchange the order book's own set-up leaves, on its own
 * (`tests/v4-abort-every-step.test.ts`).
 */
import { expect } from "chai";
import {
  EXCHANGE_LAYOUT,
  LAYOUT_FROZEN,
  MigrationInstructionsV4,
  ORDER_TYPE,
  RESULT_STATUS,
  SIDE,
  TRIGGER_KIND,
  COUNT_SEATS_PER_CALL,
  decodeExchange,
  decodeMigration,
  setupMarket,
  type AssetKind,
  type MigrationState,
} from "../../sdk/dist/index.js";
import { stepsToSwitch, type StepsIo } from "../../ops/next-layout-steps";
import { movedAccounts, nextMove, type Move } from "../../ops/next-layouting";
import { moneyDifferences, moneyOf } from "../../ops/rehearse-clone";
import {
  PROGRAM_ID,
  addresses,
  admin,
  balanceOf,
  instructions,
  ledgerThroughThePort,
  rollup,
  send,
  solana,
  throughThePort,
} from "../support";
import { decodeTriggerBook } from "../trigger-book";
import {
  BOUND,
  COLLATERAL,
  NSOL,
  PERP,
  SPOT,
  TICK,
  TINY,
  UNFINISHED,
  USD,
  VIA_FILTER,
  custodyOf,
  deposited,
  freshMark,
  fundedTrader,
  fundedWith,
  landed,
  leastLots,
  mints,
  order,
  perpMarket,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { UNFINISHED_LIMITS } from "./liquidation-seats";

/** The kinds of step the move sends before its switch, in the order its tool sends them. */
const STEP_KINDS: Move["step"][] = [
  "migrate_root_v4",
  "migrate_risk_page_v4",
  "migrate_pool_page_v4",
  "migrate_sidecar_v4",
  "migrate_heap_v4",
  "migrate_market_ext_v4",
  "clear_triggers_v4",
  "count_seats_v4",
  "migrate_meter_v4",
];
/** Every market the set-up leaves. */
const EXISTING = [SPOT, PERP, TINY, UNFINISHED, BOUND, VIA_FILTER];
const PERPS = [PERP, UNFINISHED];
/** The most the meter books on the local network. */
const CAP = 1n << 60n;
const COUNT = COUNT_SEATS_PER_CALL / 2;
const SOL: AssetKind = { spot: NSOL };
const SOL_HELD = 2_500_000n;
const WALLET = 1_000n * USD;
/** Ticks from the mark a resting order that is cancelled again is placed. */
const AWAY = 10n;

const moves = new MigrationInstructionsV4(PROGRAM_ID);
const token = () => custodyOf(mints.nUSD);

const cast = {} as {
  long: Trader;
  short: Trader;
  maker: Trader;
  flat: Trader;
  holder: Trader;
};
const everySeat = (): [string, Trader][] => Object.entries(cast);

const record = async (): Promise<MigrationState> =>
  decodeMigration(await throughThePort(moves.migration));
/** Each perp market's trigger book as the rollup's port serves it, or null where it has none. */
const triggerBooks = () =>
  Promise.all(
    PERPS.map(
      async (id) =>
        (await rollup.getAccountInfo(addresses.triggers(id)))?.data ?? null,
    ),
  );
const layout = async () =>
  decodeExchange(await throughThePort(addresses.exchange)).layout;
const pause = (paused: boolean) =>
  send(rollup, instructions.setPaused(admin.publicKey, paused), admin);

/** Every seat's money, both custody balances and every trader's collateral token account. */
async function balances() {
  const wallets: bigint[] = [];
  for (const [, trader] of everySeat()) {
    wallets.push(await balanceOf(tokenAccount(trader, mints.nUSD)));
  }
  return {
    seats: moneyOf((await ledgerThroughThePort()).seats),
    custody: await balanceOf(addresses.custody(token())),
    otherCustody: await balanceOf(addresses.custody(custodyOf(mints.nSOL))),
    wallets,
  };
}

/** `trader`'s order of the least lots on `PERP`, landed with `status`; its sequence number. */
async function ordered(
  trader: Trader,
  side: number,
  type: number,
  price: bigint,
  status: number,
): Promise<bigint> {
  const result = landed(
    await trader.client.placeOrder(
      PERP,
      order(side, type, price, leastLots(price)),
    ),
  );
  expect(result.status, `error ${result.code}`).to.equal(status);
  return result.orderSeq;
}

/** One trade at `mark` between the long and the short, and the trade that takes it back. */
async function tradedThereAndBack(mark: bigint) {
  for (const [rests, takes] of [
    [cast.short, cast.long],
    [cast.long, cast.short],
  ]) {
    const restingSide = rests === cast.short ? SIDE.ask : SIDE.bid;
    const takingSide = rests === cast.short ? SIDE.bid : SIDE.ask;
    await ordered(
      rests,
      restingSide,
      ORDER_TYPE.postOnly,
      mark,
      RESULT_STATUS.rested,
    );
    await ordered(
      takes,
      takingSide,
      ORDER_TYPE.limit,
      mark,
      RESULT_STATUS.filled,
    );
  }
}

/** A stop loss on the long's position, so each move has one to drop. */
async function stopArmed(mark: bigint) {
  const stop = await cast.long.client.setTrigger(PERP, {
    kind: TRIGGER_KIND.stopLoss,
    triggerPrice: mark - 1_000n,
    worstPrice: mark - 3_000n,
    size: 0n,
  });
  expect(stop.status, `refused with error ${stop.code}`).to.not.equal(
    RESULT_STATUS.refused,
  );
}

/** Every seat withdraws an atom, rests an order and cancels it, and the long and the short trade. */
async function everySeatWithdrawsAndTrades() {
  const mark = await freshMark(PERP);
  for (const [name, trader] of everySeat()) {
    const to = tokenAccount(trader, mints.nUSD);
    const before = await balanceOf(to);
    await send(
      rollup,
      instructions.withdraw(
        trader.owner.publicKey,
        to,
        token(),
        COLLATERAL,
        1n,
        PERPS,
      ),
      trader.owner,
    );
    expect((await balanceOf(to)) - before, `${name} withdraws`).to.equal(1n);
    const resting = await ordered(
      trader,
      SIDE.bid,
      ORDER_TYPE.postOnly,
      mark - AWAY * TICK,
      RESULT_STATUS.rested,
    );
    const cancelled = await trader.client.cancelOrder(PERP, resting);
    expect(cancelled.status, `${name}, error ${cancelled.code}`).to.not.equal(
      RESULT_STATUS.refused,
    );
  }
  await tradedThereAndBack(mark);
}

/**
 * Runs the move from the record until it is about to send a step of a kind past the
 * first `kinds`; resolves to the kinds of step that were sent.
 */
async function movedThrough(kinds: number): Promise<Move["step"][]> {
  const sent: Move["step"][] = [];
  let stopped = false;
  const io: StepsIo = {
    send: async (move, built) => {
      if (!STEP_KINDS.slice(0, kinds).includes(move.step)) {
        stopped = true;
        throw new Error("the run stops at the boundary");
      }
      const signature = await send(rollup, built, admin);
      if (sent[sent.length - 1] !== move.step) sent.push(move.step);
      return signature;
    },
    record,
    switched: async () => false,
    showInbox: async () => {},
    custodyNow: async () =>
      `${await balanceOf(addresses.custody(token()))} atoms, read now`,
    chains: { solana, rollup },
  };
  try {
    await stepsToSwitch(
      {
        admin: admin.publicKey,
        moves,
        request: { activate: false, cap: CAP, countPerCall: COUNT },
        context: { created: EXISTING, token: token() },
        io,
      },
      await record(),
    );
  } catch (error) {
    if (!stopped) throw error;
  }
  return sent;
}

/** Closes every account the move created, as the admin alone does after an abort. */
async function movedAccountsClosed() {
  const float = () => rollup.getBalance(addresses.exchange);
  const before = await float();
  let rent = 0;
  for (const [kind, id] of movedAccounts(PERPS)) {
    const held = await rollup.getAccountInfo(moves.movedAccount(kind, id));
    if (held === null) continue;
    rent += held.lamports;
    await send(
      rollup,
      moves.closeMovedAccount(admin.publicKey, kind, id),
      admin,
    );
    expect(
      await rollup.getAccountInfo(moves.movedAccount(kind, id)),
      `kind ${kind}, id ${id}, closed`,
    ).to.equal(null);
  }
  expect((await float()) - before, "rent came back").to.be.at.least(rent);
}

describe("the move aborted at every boundary between its steps", () => {
  before(async () => {
    await setupMarket(rollup, admin, UNFINISHED, perpMarket());
    await send(
      rollup,
      instructions.updateMarket(admin.publicKey, UNFINISHED, UNFINISHED_LIMITS),
      admin,
    );
    cast.long = await fundedTrader(WALLET);
    cast.short = await fundedTrader(WALLET);
    cast.maker = await fundedTrader(WALLET);
    cast.flat = await fundedTrader(WALLET);
    cast.holder = await fundedTrader(WALLET);
    await fundedWith(cast.holder, mints.nSOL, SOL_HELD);
    await deposited(cast.holder, mints.nSOL, SOL, SOL_HELD);

    const mark = await freshMark(PERP);
    await ordered(
      cast.short,
      SIDE.ask,
      ORDER_TYPE.postOnly,
      mark,
      RESULT_STATUS.rested,
    );
    await ordered(
      cast.long,
      SIDE.bid,
      ORDER_TYPE.limit,
      mark,
      RESULT_STATUS.filled,
    );
    await ordered(
      cast.maker,
      SIDE.bid,
      ORDER_TYPE.postOnly,
      mark - 2n * AWAY * TICK,
      RESULT_STATUS.rested,
    );
    await ordered(
      cast.maker,
      SIDE.ask,
      ORDER_TYPE.postOnly,
      mark + 2n * AWAY * TICK,
      RESULT_STATUS.rested,
    );
  });

  for (let kinds = 0; kinds <= STEP_KINDS.length; kinds += 1) {
    const boundary =
      kinds === 0 ? "the freeze" : `the last ${STEP_KINDS[kinds - 1]} call`;
    it(`aborted after ${boundary}, keeps every balance as the freeze found it, keeps every take profit and stop loss unless the clearing ran, and every seat withdraws and trades on the current layout`, async function () {
      this.timeout(3_600_000);
      await stopArmed(await freshMark(PERP));
      await pause(true);
      const atFreeze = await balances();
      const booksAtFreeze = await triggerBooks();
      await send(rollup, moves.freeze(admin.publicKey), admin);
      expect(await layout()).to.equal(LAYOUT_FROZEN);

      expect(await movedThrough(kinds)).to.deep.equal(
        STEP_KINDS.slice(0, kinds),
      );
      expect(nextMove(await record()).step).to.equal(
        STEP_KINDS[kinds] ?? "activate_layout_v4",
      );

      await send(rollup, moves.abort(admin.publicKey), admin);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      const after = await balances();
      expect(moneyDifferences(atFreeze.seats, after.seats)).to.deep.equal([]);
      expect(after).to.deep.equal(atFreeze);
      const cleared = STEP_KINDS.slice(0, kinds).includes("clear_triggers_v4");
      if (!cleared) {
        expect(
          await triggerBooks(),
          "every take profit and stop loss as the freeze found it",
        ).to.deep.equal(booksAtFreeze);
      }
      expect(
        decodeTriggerBook(await throughThePort(addresses.triggers(PERP))).slots[
          cast.long.seat
        ].stopLoss.active,
        cleared
          ? "the long's stop loss, dropped by the clearing"
          : "the long's stop loss, still resting",
      ).to.equal(!cleared);

      await movedAccountsClosed();
      await pause(false);
      await everySeatWithdrawsAndTrades();
      await send(
        rollup,
        instructions.withdraw(
          cast.holder.owner.publicKey,
          tokenAccount(cast.holder, mints.nSOL),
          custodyOf(mints.nSOL),
          SOL,
          1n,
          PERPS,
        ),
        cast.holder.owner,
      );
    });
  }
});
