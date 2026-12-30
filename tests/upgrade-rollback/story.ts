/**
 * The upgrade in stages of docs/LAUNCH.md run from the build mainnet runs, with the way
 * back tried at every state "Going back to the previous binary" names. The network
 * starts with that build at the program's address. It is set up and used as mainnet
 * uses it on the current layout (`live-exchange.ts`), and a round of the calls live
 * clients send is recorded on it. Then:
 *
 * 1. This build deployed in place, every new feature off: its bytes, the layout, every
 *    account and balance as before, the round's outcomes and money as on the earlier
 *    build, and the orders and stop the earlier build wrote still read.
 * 2. The saved build deployed back before any freeze: the same, read the other way.
 * 3. This build again, the move frozen and run to its decide step; the saved build
 *    deployed there refuses everything and has no abort; this build again, the abort,
 *    and every account the move created closed.
 * 4. The saved build deployed back after the abort: the same reads and round, a stop
 *    set straight onto the trigger book the move cleared and fired, and a cancel
 *    with no stop left that changes nothing.
 * 5. This build again and the whole move: the abort still taken at the decide step,
 *    the switch, then no way back on either build, and the repair forward.
 */
import { readFileSync } from "fs";
import { expect } from "chai";
import {
  AddressesV4,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  InstructionsV4,
  LAYOUT_FROZEN,
  MARKET_STATUS,
  MOVED_KIND,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  SIDE,
  TRIGGER_RESULT_KIND,
  decodeRoot4,
  marketsWithExt,
  setupLedger,
  setupMarket,
  type MigrationState,
} from "../../sdk/dist/index.js";
import { ensureExchange } from "../../ops/exchange";
import { riskPagesOf } from "../../ops/keeper-layout";
import { nextMove } from "../../ops/next-layouting";
import { moneyDifferences } from "../../ops/rehearse-clone";
import { airdropped, simulatedError } from "../../ops/sending";
import {
  createMint,
  ensureCustody,
  fundRentPda,
  registeredToken,
} from "../../ops/tokens";
import {
  PROGRAM_ID,
  VALIDATOR,
  addresses,
  admin,
  balanceOf,
  instructions,
  publicMarket,
  refusal,
  rollup,
  rollupNow,
  send,
  solana,
  throughThePort,
} from "../support";
import {
  COLLATERAL,
  EXCHANGE_FLOAT,
  MARK,
  NUSD,
  PERP,
  PERP_BIT,
  SEATS_PER_DAY,
  custodyOf,
  freshMark,
  gate,
  mints,
  oracle,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  withdrawCollateral,
} from "../orderbook/world";
import { EARLIER_BUILD_FILE, earlierBuildKept } from "../upgrade/deploy";
import { NO_SUCH_INSTRUCTION } from "../upgrade/earlier-build";
import {
  buildFile,
  deployedAndRunning,
  deployedBytes,
  holdsFile,
  programHolds,
  strangersAbort,
} from "./builds";
import {
  LOTS,
  STOPPED,
  accountBytes,
  balances,
  baseOf,
  cast,
  changedAccounts,
  currentCallsRefusals,
  marked,
  placed,
  quoted,
  requoted,
  round,
  seatedHouse,
  seatedTrader,
  stopCancelled,
  stopHeld,
  stopSet,
  unlistedMakersRefusal,
  type Balances,
  type Round,
} from "./live-exchange";
import {
  layout,
  moved,
  movedAccountsClosed,
  movedAccountsHeld,
  moves,
  record,
} from "./move";

const next = new InstructionsV4(PROGRAM_ID);
const nextAddresses = new AddressesV4(PROGRAM_ID);
const DEPLOYS_AND_MOVES_MS = 3_600_000;

async function marketStatusSet(status: number): Promise<void> {
  await send(
    rollup,
    status === MARKET_STATUS.active
      ? instructions.resumeMarket(admin.publicKey, PERP, [PERP])
      : instructions.restrictMarket(admin.publicKey, PERP, status),
    admin,
  );
  expect((await publicMarket(PERP)).params.status).to.equal(status);
}

const paused = (on: boolean) =>
  send(rollup, instructions.setPaused(admin.publicKey, on), admin);

/** The whole answer of a trigger call of `kind` that went through and removed or replaced nothing. */
const triggerDone = (kind: number) => ({
  filled: 0n,
  filledNotional: 0n,
  rested: 0n,
  cancelled: 0n,
  fee: 0n,
  kind,
  status: RESULT_STATUS.done,
  code: 0,
});

/** Every call of the current layout refused with `error`, and the abort unknown: what the previous build answers on any layout but the current one. */
async function previousBuildRefusesEverything(error: string): Promise<void> {
  for (const [name, text] of Object.entries(await currentCallsRefusals())) {
    expect(text, name).to.include(error);
  }
  expect(
    await refusal(send(rollup, moves.abort(admin.publicKey), admin)),
    "the abort",
  ).to.include(NO_SUCH_INSTRUCTION);
}

describe("an upgrade in place from the build mainnet runs, and the way back from every state the runbook names", () => {
  let reference: Round;

  before(async () => {
    await airdropped(solana, admin.publicKey, 100);
    await airdropped(solana, stranger.publicKey, 5);
  });

  describe("the build mainnet runs, used on the current layout", () => {
    it("starts with that build at the program's address", async () => {
      expect(
        buildFile("previous").equals(buildFile("new")),
        "the two builds are one file",
      ).to.equal(false);
      expect(await programHolds("previous")).to.equal(true);
    });

    it("sets up the exchange on the current layout with its collateral, its ledger and a perp market at the mark, whose maker list is on, on a build without the move's instructions", async () => {
      await ensureExchange({
        solana,
        rollup,
        admin,
        gate: gate.publicKey,
        oracle: oracle.publicKey,
        validator: VALIDATOR,
        floatLamports: EXCHANGE_FLOAT,
        maxSeatsPerDay: SEATS_PER_DAY,
      });
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      await fundRentPda(solana, admin);
      mints.nUSD = await createMint(solana, admin, 6);
      await ensureCustody(
        solana,
        admin,
        addresses,
        custodyOf(mints.nUSD),
        VALIDATOR,
      );
      await registeredToken(
        rollup,
        instructions,
        admin,
        NUSD,
        custodyOf(mints.nUSD),
      );
      await setupLedger(rollup, admin);
      await setupMarket(rollup, admin, PERP, perpMarket());
      await send(
        rollup,
        [
          instructions.resetPrice(
            admin.publicKey,
            PERP,
            MARK,
            BigInt(await rollupNow()),
          ),
          instructions.resumeMarket(admin.publicKey, PERP, [PERP]),
          instructions.setMarketAccess(admin.publicKey, PERP, {
            makersListed: true,
            takersListed: false,
          }),
        ],
        admin,
      );
      expect((await publicMarket(PERP)).params.status).to.equal(
        MARKET_STATUS.active,
      );
      expect(await strangersAbort()).to.include(NO_SUCH_INSTRUCTION);
    });

    it("lists the house maker's seat as the market's maker, takes a long and a short from it, rests its quotes, arms a stop loss on the long and seats a deposit alone", async () => {
      cast.takers = [];
      cast.house = await seatedHouse();
      await send(
        rollup,
        instructions.setSeatAccess(
          admin.publicKey,
          cast.house.owner.publicKey,
          { makerMarkets: PERP_BIT, takerMarkets: 0n, blocked: false },
          [PERP],
        ),
        admin,
      );
      cast.long = await seatedTrader();
      cast.short = await seatedTrader();
      cast.flat = await seatedTrader();
      await freshMark(PERP);
      for (const [taker, side, rests] of [
        [cast.long, SIDE.bid, SIDE.ask],
        [cast.short, SIDE.ask, SIDE.bid],
      ] as const) {
        const resting = await placed(
          cast.house,
          rests,
          ORDER_TYPE.postOnly,
          MARK,
        );
        expect(resting.status).to.equal(RESULT_STATUS.rested);
        const took = await placed(
          taker,
          side,
          ORDER_TYPE.immediateOrCancel,
          MARK,
        );
        expect(took.filled).to.equal(LOTS);
      }
      await quoted();
      await stopSet();
      expect(await stopHeld()).to.equal(true);
      expect([
        await baseOf(cast.long),
        await baseOf(cast.short),
        await baseOf(cast.house),
      ]).to.deep.equal([LOTS, -LOTS, 0n]);
      expect(await unlistedMakersRefusal()).to.include("MakerNotListed");
    });

    it("trades a round whose outcomes and money every later round must repeat", async () => {
      reference = await round();
      const { outcomes, house, taker } = reference;
      expect(outcomes.away.status).to.equal(RESULT_STATUS.rested);
      expect(outcomes.cancel.cancelled).to.equal(1n);
      expect(outcomes.ask.status).to.equal(RESULT_STATUS.rested);
      expect(outcomes.fill.filled).to.equal(LOTS);
      expect([house.base, taker.base]).to.deep.equal([-LOTS, LOTS]);
    });
  });

  describe("this build deployed in place on the current layout, every new feature off", () => {
    let before: Map<string, Buffer>;
    let held: Balances;

    it("restricts the market, saves the running build and deploys this build over it", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await marketStatusSet(MARKET_STATUS.reduceOnly);
      earlierBuildKept();
      expect(
        holdsFile(readFileSync(EARLIER_BUILD_FILE), buildFile("previous")),
        "the saved file is the build mainnet runs",
      ).to.equal(true);
      before = await accountBytes();
      held = await balances();
      await deployedAndRunning("new");
    });

    it("runs this build byte for byte, on the current layout, with every account and balance as before and no account of the next layout", async () => {
      expect(await programHolds("new")).to.equal(true);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      expect(changedAccounts(before, await accountBytes())).to.deep.equal([]);
      expect(await balances()).to.deep.equal(held);
      expect(
        await movedAccountsHeld(),
        "no root record, so every switch is off",
      ).to.equal(0);
    });

    it("resumes, trades the round as the earlier build did, and cancels the quote and the stop the earlier build wrote", async () => {
      await marketStatusSet(MARKET_STATUS.active);
      expect(await round()).to.deep.equal(reference);
      expect(await requoted(), "the earlier build's resting bid").to.equal(1n);
      expect(
        (await stopCancelled()).cancelled,
        "the earlier build's stop loss",
      ).to.equal(1n);
      await stopSet();
      expect(await stopHeld()).to.equal(true);
      expect(await unlistedMakersRefusal()).to.include("MakerNotListed");
    });
  });

  describe("the saved build deployed back before any freeze: the first row of the way back, safe", () => {
    let before: Map<string, Buffer>;
    let held: Balances;

    it("restricts the market and deploys the saved build into the longer program account, zeros past its bytes", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await marketStatusSet(MARKET_STATUS.reduceOnly);
      before = await accountBytes();
      held = await balances();
      const extended = (await deployedBytes()).length;
      expect(extended).to.be.greaterThan(buildFile("previous").length);
      await deployedAndRunning("previous");
      expect(await programHolds("previous")).to.equal(true);
      expect(
        (await deployedBytes()).length,
        "the account keeps its length",
      ).to.equal(extended);
    });

    it("reads the layout, every account and every balance as this build left them", async () => {
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      expect(changedAccounts(before, await accountBytes())).to.deep.equal([]);
      expect(await balances()).to.deep.equal(held);
    });

    it("resumes, cancels the quote and the stop this build wrote, pays the seat this build opened, and trades the round as before", async () => {
      const openedByThisBuild = cast.takers[cast.takers.length - 1];
      await marketStatusSet(MARKET_STATUS.active);
      expect(await requoted(), "this build's resting bid").to.equal(1n);
      expect(
        (await stopCancelled()).cancelled,
        "this build's stop loss",
      ).to.equal(1n);
      await stopSet();
      const wallet = tokenAccount(openedByThisBuild, mints.nUSD);
      const paid = await balanceOf(wallet);
      await withdrawCollateral(openedByThisBuild, 1n);
      expect((await balanceOf(wallet)) - paid).to.equal(1n);
      expect(await round()).to.deep.equal(reference);
      expect(await unlistedMakersRefusal()).to.include("MakerNotListed");
    });
  });

  describe("this build again, the move started and aborted at its decide step, and what it created closed", () => {
    let atFreeze: Map<string, Buffer>;
    let heldAtFreeze: Balances;
    let decided: MigrationState;

    it("deploys this build again over the saved one and resumes", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await marketStatusSet(MARKET_STATUS.reduceOnly);
      await deployedAndRunning("new");
      expect(await programHolds("new")).to.equal(true);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      await marketStatusSet(MARKET_STATUS.active);
    });

    it("pauses, freezes and runs every step to the decide step, the clearing dropping the long's stop loss", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      expect(await stopHeld()).to.equal(true);
      await paused(true);
      atFreeze = await accountBytes();
      heldAtFreeze = await balances();
      await send(rollup, moves.freeze(admin.publicKey), admin);
      expect(await layout()).to.equal(LAYOUT_FROZEN);
      await moved(false);
      decided = await record();
      expect(nextMove(decided).step).to.equal("activate_layout_v4");
      expect(await layout()).to.equal(LAYOUT_FROZEN);
      expect(await stopHeld()).to.equal(false);
    });

    it("never goes back while frozen, the second row: the saved build refuses every call on the frozen layout, has no abort and writes nothing", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await deployedAndRunning("previous");
      expect(await programHolds("previous")).to.equal(true);
      await previousBuildRefusesEverything("LayoutNotActive");
      expect(await layout()).to.equal(LAYOUT_FROZEN);
      expect(await record()).to.deep.equal(decided);
    });

    it("deploys this build again while frozen, and its abort gives back the current layout with every account and balance as the freeze found them but the trigger book", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await deployedAndRunning("new");
      expect(await programHolds("new")).to.equal(true);
      expect(await record()).to.deep.equal(decided);
      await send(rollup, moves.abort(admin.publicKey), admin);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      expect(changedAccounts(atFreeze, await accountBytes())).to.deep.equal([
        "trigger book",
      ]);
      expect(await stopHeld()).to.equal(false);
      expect(await balances()).to.deep.equal(heldAtFreeze);
    });

    it("closes every account the move created, still on this build, as CLOSE=yes does", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await movedAccountsClosed();
      expect(await movedAccountsHeld()).to.equal(0);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
    });
  });

  describe("the saved build deployed back after the abort: the third row of the way back, safe", () => {
    it("deploys the saved build, which reads the layout, every account and every balance as this build left them", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      const before = await accountBytes();
      const held = await balances();
      await deployedAndRunning("previous");
      expect(await programHolds("previous")).to.equal(true);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT);
      expect(changedAccounts(before, await accountBytes())).to.deep.equal([]);
      expect(await balances()).to.deep.equal(held);
    });

    it("unpauses, sets a stop straight onto the cleared trigger book replacing none, fires it, finds a cancel then changes nothing, and trades the round as before", async () => {
      await paused(false);
      expect(await stopHeld(), "the stop the clearing dropped").to.equal(false);
      await freshMark(PERP);
      expect(await stopSet()).to.deep.equal(
        triggerDone(TRIGGER_RESULT_KIND.setTrigger),
      );
      expect(await stopHeld()).to.equal(true);
      await marked(STOPPED);
      await send(rollup, instructions.fireTriggers(PERP, 1, [PERP]), stranger);
      expect(await baseOf(cast.long), "the stop sold the whole long").to.equal(
        0n,
      );
      expect(await stopHeld()).to.equal(false);
      const fired = await throughThePort(addresses.triggers(PERP));
      expect(await stopCancelled(), "a cancel with no stop set").to.deep.equal(
        triggerDone(TRIGGER_RESULT_KIND.cancelTrigger),
      );
      expect(
        (await throughThePort(addresses.triggers(PERP))).equals(fired),
        "the trigger book unchanged",
      ).to.equal(true);
      await marked(MARK);
      expect(await round()).to.deep.equal(reference);
      expect(await requoted(), "the bid the stop sold into").to.equal(1n);
      expect(await unlistedMakersRefusal()).to.include("MakerNotListed");
    });
  });

  describe("this build again and the whole move: forward only once the switch follows the decide step", () => {
    let heldBefore: Balances;

    it("deploys this build again, pauses, freezes and runs to the decide step, where the abort would still be taken", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await marketStatusSet(MARKET_STATUS.reduceOnly);
      await deployedAndRunning("new");
      expect(await programHolds("new")).to.equal(true);
      await marketStatusSet(MARKET_STATUS.active);
      await paused(true);
      heldBefore = await balances();
      await send(rollup, moves.freeze(admin.publicKey), admin);
      await moved(false);
      expect(nextMove(await record()).step).to.equal("activate_layout_v4");
      expect(
        await simulatedError(rollup, [moves.abort(admin.publicKey)], admin),
        "the abort at the decide step",
      ).to.equal(null);
    });

    it("switches to the next layout with every seat's money, custody and wallet as before and every new feature off", async () => {
      await moved(true);
      expect(await layout()).to.equal(EXCHANGE_LAYOUT_NEXT);
      const now = await balances();
      expect(moneyDifferences(heldBefore.seats, now.seats)).to.deep.equal([]);
      expect(now).to.deep.equal(heldBefore);
      expect(
        decodeRoot4(await throughThePort(nextAddresses.root4)).gates,
      ).to.equal(0);
    });

    it("refuses on this build every way back after the switch: the abort, the close, a second freeze and a call of the current layout", async () => {
      await refuses(
        send(rollup, moves.abort(admin.publicKey), admin),
        "LayoutNotActive",
        "the abort",
      );
      await refuses(
        send(
          rollup,
          moves.closeMovedAccount(admin.publicKey, MOVED_KIND.root4),
          admin,
        ),
        "LayoutAlreadyActive",
        "the close",
      );
      await refuses(
        send(rollup, moves.freeze(admin.publicKey), admin),
        "LayoutAlreadyActive",
        "a second freeze",
      );
      await refuses(
        withdrawCollateral(cast.flat, 1n),
        "LayoutAlreadyActive",
        "a withdrawal of the current layout",
      );
    });

    it("never goes back after the switch, the fourth row: the saved build refuses every call on the next layout and has no abort", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await deployedAndRunning("previous");
      expect(await programHolds("previous")).to.equal(true);
      await previousBuildRefusesEverything("LayoutNotActive");
      expect(await layout()).to.equal(EXCHANGE_LAYOUT_NEXT);
    });

    it("repairs forward: this build deployed again resumes on the next layout and pays a withdrawal", async function () {
      this.timeout(DEPLOYS_AND_MOVES_MS);
      await deployedAndRunning("new");
      expect(await programHolds("new")).to.equal(true);
      await send(
        rollup,
        next.resume(
          admin.publicKey,
          marketsWithExt(await throughThePort(nextAddresses.root4)),
        ),
        admin,
      );
      const wallet = tokenAccount(cast.flat, mints.nUSD);
      const paid = await balanceOf(wallet);
      await send(
        rollup,
        next.withdraw(
          cast.flat.owner.publicKey,
          wallet,
          custodyOf(mints.nUSD),
          COLLATERAL,
          1n,
          riskPagesOf([PERP]),
          POOL_PAGE_NUMBERS,
        ),
        cast.flat.owner,
      );
      expect((await balanceOf(wallet)) - paid).to.equal(1n);
    });
  });
});
