/**
 * The loss bounds' settings on the next layout (docs/next-layout/08-loss-bounds.md,
 * sections 3 and 4). The admin alone writes how long profit waits after the last perp
 * market settles and how long a mark must be stale before a wind-down may start, each
 * within its bounds (the dead-feed age is never 0 once written, and the wind-down bit
 * stays shut until it is), and alone clears a market's insurance spend. The group caps bit is
 * taken only beside the sizing bit, and the profit wait only once the pool is on. Nothing
 * is set by default. Runs after the sizing story.
 */
import { expect } from "chai";
import { TransactionInstruction } from "@solana/web3.js";
import {
  GROUP_CAPS,
  LAUNCH_SIZING,
  MAX_DEAD_AFTER,
  MAX_PROFIT_WAIT,
  MIN_DEAD_AFTER,
  PROFIT_WAIT,
  SIZING,
  WIND_DOWN,
  decodeRoot4,
  lossSettingsOf,
  principalOf,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  admin,
  balanceOf,
  rollup,
  send,
  throughThePort,
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  custodyOf,
  fundedWith,
  mints,
  refuses,
  stranger,
  tokenAccount,
} from "../orderbook/world";
import { perpsOnChain } from "./protection-support";
import { openedOnNext } from "./seats";
import {
  gatesOnChain,
  next,
  nextAddresses,
  riskRowOnChain,
  seatOf,
} from "./tracer";

const story = { gates: 0 };
/** What the trader of the principal step deposits: 2 nUSD. */
const DEPOSIT = 2_000_000n;

const featuring = (bits: number) =>
  send(rollup, next.setFeatures(admin.publicKey, bits), admin);

const settingLoss = (profitWait: number, deadAfter: number, signer = admin) =>
  send(
    rollup,
    next.setLossSettings(signer.publicKey, profitWait, deadAfter),
    signer,
  );

const lossSettingsOnChain = async () =>
  lossSettingsOf(await throughThePort(nextAddresses.root4));

describe("the loss bounds' settings on the next layout", () => {
  before(async () => {
    story.gates = await gatesOnChain();
  });

  after(async () => {
    await settingLoss(0, MIN_DEAD_AFTER);
    if ((await gatesOnChain()) !== story.gates) await featuring(story.gates);
  });

  it("writes the loss settings only within their bounds, which only the admin writes", async () => {
    expect(await lossSettingsOnChain(), "nothing by default").to.deep.equal({
      profitWait: 0,
      deadAfter: 0,
    });
    await refuses(
      featuring(story.gates | WIND_DOWN),
      "LossSettingsInvalid",
      "the wind-down, with no dead-feed age stored",
    );
    await refuses(
      settingLoss(MAX_PROFIT_WAIT + 1, MIN_DEAD_AFTER),
      "LossSettingsInvalid",
    );
    for (const deadAfter of [0, MIN_DEAD_AFTER - 1, MAX_DEAD_AFTER + 1]) {
      await refuses(
        settingLoss(0, deadAfter),
        "LossSettingsInvalid",
        `${deadAfter}`,
      );
    }
    await refuses(settingLoss(3_600, MIN_DEAD_AFTER, stranger), "NotAdmin");
    await settingLoss(3_600, MIN_DEAD_AFTER);
    expect(await lossSettingsOnChain()).to.deep.equal({
      profitWait: 3_600,
      deadAfter: MIN_DEAD_AFTER,
    });
  });

  it("takes the group caps bit only beside sizing, and the profit wait only once the pool is on", async () => {
    expect(story.gates & (GROUP_CAPS | PROFIT_WAIT), "off by default").to.equal(
      0,
    );
    const base = story.gates & ~SIZING;
    if (base !== story.gates) await featuring(base);
    await refuses(featuring(base | GROUP_CAPS), "InvalidSettings");
    await send(rollup, next.setSizing(admin.publicKey, LAUNCH_SIZING), admin);
    await featuring(base | SIZING);
    await featuring(base | SIZING | GROUP_CAPS);
    const { homePages } = decodeRoot4(
      await throughThePort(nextAddresses.root4),
    );
    const waiting = featuring(base | SIZING | GROUP_CAPS | PROFIT_WAIT);
    if (homePages === 0) {
      await refuses(waiting, "LossSettingsInvalid");
    } else {
      await waiting;
      expect((await gatesOnChain()) & PROFIT_WAIT).to.equal(PROFIT_WAIT);
    }
  });

  it("with the profit wait on, refuses a deposit or a withdrawal that does not name the sidecar writable, and keeps the principal of those that do", async () => {
    expect(
      (await gatesOnChain()) & PROFIT_WAIT,
      "the profit wait on, the pool being on",
    ).to.equal(PROFIT_WAIT);
    const { trader } = await openedOnNext();
    await fundedWith(trader, mints.nUSD, DEPOSIT);
    const depositing = (principal: boolean) =>
      next.deposit(
        trader.owner.publicKey,
        tokenAccount(trader, mints.nUSD),
        custodyOf(mints.nUSD),
        trader.owner.publicKey,
        COLLATERAL,
        DEPOSIT,
        principal,
      );
    const readOnly = (instruction: TransactionInstruction) => {
      const keys = [...instruction.keys];
      const sidecar = keys.findIndex(({ pubkey }) =>
        pubkey.equals(nextAddresses.sidecar),
      );
      keys[sidecar] = { ...keys[sidecar], isWritable: false };
      return new TransactionInstruction({ ...instruction, keys });
    };
    await refuses(
      send(rollup, depositing(false), trader.owner),
      "PrincipalUnnamed",
      "a deposit that names no sidecar",
    );
    await refuses(
      send(rollup, readOnly(depositing(true)), trader.owner),
      "PrincipalUnnamed",
      "a deposit that names the sidecar read-only",
    );
    await send(rollup, depositing(true), trader.owner);
    trader.seat = (await viewThroughThePort(trader.owner.publicKey)).seat;
    expect((await seatOf(trader)).collateral).to.equal(DEPOSIT);

    const destination = tokenAccount(trader, mints.nUSD);
    const pages = riskPagesOf(await perpsOnChain());
    const withdrawing = (principal: boolean) =>
      next.withdraw(
        trader.owner.publicKey,
        destination,
        custodyOf(mints.nUSD),
        COLLATERAL,
        DEPOSIT / 2n,
        pages,
        undefined,
        principal,
      );
    await refuses(
      send(rollup, withdrawing(false), trader.owner),
      "PrincipalUnnamed",
      "a withdrawal that names the sidecar read-only",
    );
    const paid = await balanceOf(destination);
    await send(rollup, withdrawing(true), trader.owner);
    expect((await balanceOf(destination)) - paid).to.equal(DEPOSIT / 2n);
    expect((await seatOf(trader)).collateral).to.equal(DEPOSIT / 2n);
  });

  it("with the pool on and the profit wait off, still keeps the principal of every collateral deposit, so the wait opens on true figures", async () => {
    const gates = await gatesOnChain();
    await featuring(gates & ~PROFIT_WAIT);
    const { trader } = await openedOnNext();
    await fundedWith(trader, mints.nUSD, DEPOSIT);
    const depositing = (principal: boolean) =>
      next.deposit(
        trader.owner.publicKey,
        tokenAccount(trader, mints.nUSD),
        custodyOf(mints.nUSD),
        trader.owner.publicKey,
        COLLATERAL,
        DEPOSIT,
        principal,
      );
    await refuses(
      send(rollup, depositing(false), trader.owner),
      "PrincipalUnnamed",
      "a deposit that names no sidecar, the wait off",
    );
    await send(rollup, depositing(true), trader.owner);
    trader.seat = (await viewThroughThePort(trader.owner.publicKey)).seat;
    expect(
      principalOf(await throughThePort(nextAddresses.sidecar), trader.seat),
    ).to.equal(DEPOSIT);
    await featuring(gates);
  });

  it("clears a market's insurance spend for the admin alone", async () => {
    const [market] = await perpsOnChain();
    expect(market, "a perp market exists").to.not.equal(undefined);
    await refuses(
      send(
        rollup,
        next.clearInsuranceSpent(stranger.publicKey, market),
        stranger,
      ),
      "NotAdmin",
    );
    await send(
      rollup,
      next.clearInsuranceSpent(admin.publicKey, market),
      admin,
    );
    const row = await riskRowOnChain(market);
    expect(row.insuranceSpent).to.equal(0n);
    expect(row.lossCapped).to.equal(0);
  });
});
