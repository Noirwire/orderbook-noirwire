/**
 * The maker vault and shared-budget orders on the next layout
 * (docs/next-layout/04-vault.md and docs/next-layout/02-money-margin-and-liquidation.md,
 * section 6). Both are off until the admin opens them: with `vault` and `shared_budget`
 * clear no vault can be created and no budget given. Once `vault` is open the admin creates
 * the vault, and it is closed: every deposit request is refused, the operator's own
 * included, and the operator puts in its token bootstrap, signed by the admin and by
 * the operator's seat. With the door an allowlist only an allowed owner may ask to
 * deposit, and the door never opens to everyone; the money waits in the escrow seat until
 * a close the cutoff has not reached, and a cancel returns it as a claim. While the
 * exchange is paused no money comes in and every way out stays open. Only the bot key
 * the admin names trades the vault seat, under the seat's own margin; the admin may pull
 * its quotes, and a revoked key places nothing. Clearing the gate stops new deposit
 * requests and nothing else. The vault is left closed.
 *
 * Then a seat the admin gives a shared budget rests post-only bids on two new perp
 * markets whose combined margin is more than its collateral, which plain orders cannot;
 * a seat with no budget, or naming another seat's, is refused. A fill on the first market
 * is taken whole, and the fill on the second is clipped to what the seat's collateral
 * still margins, the rest of that order cancelled. Runs after the margin story.
 *
 * The markets, A and B, are perps created here with the order book's default limits (10%
 * initial margin) and priced by the oracle at 150,000.
 */
import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  NEW_CLAIMS,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  SHARED_BUDGET,
  SIDE,
  VAULT,
  VAULT_MODE,
  VaultInstructionsV4,
  decodeSharedBudget,
  decodeVault,
  decodeVaultOrderResult,
  positionOn,
  vaultEntryOf,
  type OrderInput,
  type VaultLimits,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  PROGRAM_ID,
  admin,
  instructions,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  attempted,
  order,
  perpMarket,
  refuses,
  type Trader,
} from "../orderbook/world";
import { bid, reportedUnits } from "./markets";
import { perpsOnChain, restingBid } from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  exchangePausing,
  gatesOnChain,
  heapedMarkets,
  keyedCall,
  next,
  resultOf,
  seatOf,
  type KeyedBuild,
} from "./tracer";

const A = 52;
const B = 53;
const FIVE_DECIMALS = 5;
const PRICE = 150_000n;
const LOTS = 20n;
/** One order's initial margin at 10%: 20 lots at 150,000 is 3,000,000 of notional. */
const ONE_ORDER_MARGIN = 300_000n;
/** More than one order's margin and less than two. */
const HOUSE_BUDGET = 400_000n;
const BOOT = 1_000_000n;
const DEPOSIT = 50_000n;

const vault = new VaultInstructionsV4(PROGRAM_ID);

const LIMITS: VaultLimits = {
  capTotal: 1n << 40n,
  capHolder: 1n << 40n,
  minDeposit: 1_000n,
  floor: 1_000n,
  epochSeconds: 3_600n,
  impairGrace: 3_600n,
  markAge: 60n,
};

const story = {} as {
  pages: number[];
  operator: Trader;
  holder: Trader;
  stranger: Trader;
  house: Trader;
  taker: Trader;
};

const vaultOnChain = async () => decodeVault(await throughThePort(vault.vault));

/** The return data of a landed transaction. */
const returnedBy = async (signature: string) => {
  const shown = await rollup.getTransaction(signature, {
    commitment: "confirmed",
    maxSupportedTransactionVersion: 0,
  });
  const prefix = "Program return: ";
  const line = shown?.meta?.logMessages
    ?.filter((message) => message.startsWith(prefix))
    .pop();
  if (line === undefined) throw new Error(`no return data for ${signature}`);
  return Buffer.from(line.slice(prefix.length).split(" ")[1] ?? "", "base64");
};

const settingGates = async (gates: number) =>
  send(rollup, next.setFeatures(admin.publicKey, gates), admin);

const valued = () => ({ riskPages: story.pages });

const requestingDeposit = (trader: Trader, amount: bigint) =>
  send(
    rollup,
    vault.requestDeposit(trader.owner.publicKey, trader.seat, amount, valued()),
    trader.owner,
  );

/** A shared-budget order of `trader` on `marketId`, naming the budget of `budgetSeat`. */
const sharedBuild =
  (
    trader: Trader,
    marketId: number,
    sample: OrderInput,
    budgetSeat = trader.seat,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    vault.placeSharedOrder(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      budgetSeat,
      sample,
    );

/** A plain order on the next layout, valued against every perp market's page, naming the pool. */
const orderedOn = (trader: Trader, marketId: number, sample: OrderInput) =>
  resultOf(trader, (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      sample,
    ),
  );

/** A sell that takes what rests and keeps nothing. */
const offerNow = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.ask, ORDER_TYPE.immediateOrCancel, price, lots);

describe("the maker vault and shared-budget orders on the next layout", () => {
  before(async () => {
    expect((await gatesOnChain()) & NEW_CLAIMS, "new claims are open").to.equal(
      NEW_CLAIMS,
    );
    for (const id of [A, B]) {
      await creating(id, perpMarket(), FIVE_DECIMALS);
      await grownAndFinalised(id);
    }
    story.pages = riskPagesOf(await perpsOnChain());
    const now = BigInt(await rollupNow());
    for (const id of [A, B]) {
      await send(
        rollup,
        [
          next.resetPrice(admin.publicKey, id, PRICE, now),
          next.resumeMarket(admin.publicKey, id, story.pages),
        ],
        admin,
      );
    }
    story.operator = await seatedWith(2n * BOOT);
    story.holder = await seatedWith(10n * DEPOSIT);
    story.stranger = await seatedWith(10n * DEPOSIT);
    story.house = await seatedWith(HOUSE_BUDGET);
    story.taker = await seatedWith(20_000_000n);
  });

  it("creates no vault and gives no budget while both gates are clear", async () => {
    const gates = await gatesOnChain();
    expect(gates & VAULT, "the vault is off by default").to.equal(0);
    expect(gates & SHARED_BUDGET, "shared budgets are off by default").to.equal(
      0,
    );
    await refuses(
      send(rollup, vault.init(admin.publicKey, LIMITS), admin),
      "FeatureGateClosed",
    );
    await refuses(
      send(
        rollup,
        vault.enableSharedBudget(
          admin.publicKey,
          story.house.seat,
          PRICE * LOTS,
        ),
        admin,
      ),
      "FeatureGateClosed",
    );
  });

  it("creates the vault closed, with two seats of its own, for the admin alone", async () => {
    await settingGates((await gatesOnChain()) | VAULT);
    const stranger = Keypair.generate();
    await refuses(
      send(rollup, vault.init(stranger.publicKey, LIMITS), admin, [stranger]),
      "NotAdmin",
    );
    await send(rollup, vault.init(admin.publicKey, LIMITS), admin);
    const state = await vaultOnChain();
    expect([state.mode, state.totalShares, state.holderCount]).to.deep.equal([
      VAULT_MODE.closed,
      0n,
      0,
    ]);
    const seats = (await ledgerThroughThePort()).seats;
    for (const seat of [state.seat, state.escrowSeat]) {
      expect(seats[seat].owner.equals(vault.vault), `seat ${seat}`).to.equal(
        true,
      );
    }
    await refuses(
      send(rollup, vault.init(admin.publicKey, LIMITS), admin),
      "AccountExists",
    );
  });

  it("is funded by the operator through the bootstrap, once", async () => {
    const { operator } = story;
    const bootstrap = vault.bootstrap(
      admin.publicKey,
      operator.owner.publicKey,
      operator.seat,
      BOOT,
      BOOT,
      valued(),
    );
    await send(rollup, bootstrap, admin, [operator.owner]);
    const state = await vaultOnChain();
    expect([state.totalShares, state.lockedShares, state.equity]).to.deep.equal(
      [BOOT, BOOT, BOOT],
    );
    const seats = (await ledgerThroughThePort()).seats;
    expect(seats[state.seat].collateral).to.equal(BOOT);
    expect((await seatOf(operator)).collateral).to.equal(BOOT);
    await refuses(
      send(rollup, bootstrap, admin, [operator.owner]),
      "VaultAlreadyBootstrapped",
    );
  });

  it("refuses every deposit request while the door is closed, the operator's too", async () => {
    for (const trader of [story.stranger, story.operator]) {
      const before = (await seatOf(trader)).collateral;
      await refuses(requestingDeposit(trader, DEPOSIT), "VaultClosed");
      expect((await seatOf(trader)).collateral).to.equal(before);
    }
    expect((await vaultOnChain()).pendingDeposits).to.equal(0n);
  });

  it("takes a request only from an allowed owner while the door is an allowlist", async () => {
    const { holder, stranger } = story;
    await refuses(
      send(rollup, vault.setMode(admin.publicKey, VAULT_MODE.open), admin),
      "VaultModeRefused",
      "the door never opens to everyone",
    );
    await send(
      rollup,
      vault.setMode(admin.publicKey, VAULT_MODE.allowlist),
      admin,
    );
    await send(
      rollup,
      vault.allow(admin.publicKey, holder.owner.publicKey, true),
      admin,
    );
    await refuses(requestingDeposit(stranger, DEPOSIT), "VaultNotAllowed");
    const before = (await seatOf(holder)).collateral;
    await requestingDeposit(holder, DEPOSIT);
    expect((await seatOf(holder)).collateral).to.equal(before - DEPOSIT);
    const state = await vaultOnChain();
    expect(state.pendingDeposits).to.equal(DEPOSIT);
    const seats = (await ledgerThroughThePort()).seats;
    expect(seats[state.escrowSeat].collateral).to.equal(DEPOSIT);
    expect(
      vaultEntryOf(state, holder.owner.publicKey)?.pendingDeposit,
    ).to.equal(DEPOSIT);
  });

  it("closes no epoch before the cutoff, and a cancel returns the deposit as a claim", async () => {
    const { holder } = story;
    await refuses(
      send(rollup, vault.closeEpoch(admin.publicKey, valued()), admin),
      "VaultCutoff",
    );
    const before = (await seatOf(holder)).collateral;
    await send(
      rollup,
      vault.cancelDeposit(holder.owner.publicKey),
      holder.owner,
    );
    expect(
      vaultEntryOf(await vaultOnChain(), holder.owner.publicKey)?.claim,
    ).to.equal(DEPOSIT);
    await send(
      rollup,
      vault.claim(holder.owner.publicKey, holder.seat, true),
      holder.owner,
    );
    expect((await seatOf(holder)).collateral).to.equal(before + DEPOSIT);
    await refuses(
      send(
        rollup,
        vault.claim(holder.owner.publicKey, holder.seat, true),
        holder.owner,
      ),
      "VaultNothingPending",
    );
  });

  it("takes no money in while the exchange is paused, and keeps every way out", async () => {
    const { holder } = story;
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    await refuses(requestingDeposit(holder, DEPOSIT), "ExchangePaused");
    await refuses(
      send(
        rollup,
        vault.requestWithdraw(holder.owner.publicKey, 1n),
        holder.owner,
      ),
      "VaultInsufficientShares",
      "a withdrawal request runs past the pause",
    );
    await send(rollup, await exchangePausing(false), admin);
    expect((await vaultOnChain()).pendingDeposits).to.equal(0n);
  });

  it("lets the bot key alone trade the vault seat, under its margin, and the admin pull its quotes", async () => {
    const vaultSeat = (await vaultOnChain()).seat;
    const bot = Keypair.generate();
    const stranger = Keypair.generate();
    const placing = async (key: Keypair, sample: OrderInput) =>
      send(
        rollup,
        vault.vaultPlace(
          {
            botKey: key.publicKey,
            expiresAt: BigInt(await rollupNow()) + 60n,
            clientOrderId: 1n,
            marketId: A,
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
            withHeap: heapedMarkets.has(A),
          },
          sample,
        ),
        admin,
        key === admin ? [] : [key],
      );
    const cancelling = async (key: Keypair, orderSeq: bigint | "all") =>
      send(
        rollup,
        vault.vaultCancel(
          {
            signer: key.publicKey,
            expiresAt: BigInt(await rollupNow()) + 60n,
            clientOrderId: 2n,
            marketId: A,
            poolPages: POOL_PAGE_NUMBERS,
          },
          orderSeq,
        ),
        admin,
        key === admin ? [] : [key],
      );
    const restingOnA = async () =>
      positionOn((await ledgerThroughThePort()).seats[vaultSeat], A).openOrders;

    await refuses(
      placing(bot, restingBid(PRICE, LOTS)),
      "VaultBotKey",
      "no bot key yet",
    );
    await send(rollup, vault.setBot(admin.publicKey, bot.publicKey), admin);
    for (const key of [stranger, admin]) {
      await refuses(placing(key, restingBid(PRICE, LOTS)), "VaultBotKey");
    }
    expect(4n * ONE_ORDER_MARGIN > BOOT, "beyond the seat's margin").to.equal(
      true,
    );
    await refuses(
      placing(bot, restingBid(PRICE, 4n * LOTS)),
      "InsufficientMargin",
      "the vault seat's own margin holds",
    );
    const restedSignature = await placing(bot, restingBid(PRICE, LOTS));
    await reportedUnits(
      "vault_place_v4, a bid of the bot that rests",
      restedSignature,
    );
    const rested = decodeVaultOrderResult(await returnedBy(restedSignature));
    expect(rested.status).to.equal(RESULT_STATUS.rested);
    expect(await restingOnA()).to.equal(1);

    await refuses(cancelling(stranger, rested.orderSeq), "VaultBotKey");
    const pulled = decodeVaultOrderResult(
      await returnedBy(await cancelling(admin, rested.orderSeq)),
    );
    expect(pulled.cancelled, "the admin pulls the quote").to.equal(1n);
    expect(await restingOnA()).to.equal(0);

    await placing(bot, restingBid(PRICE, LOTS));
    const cleared = decodeVaultOrderResult(
      await returnedBy(await cancelling(bot, "all")),
    );
    expect(cleared.cancelled).to.equal(1n);
    expect(await restingOnA()).to.equal(0);

    await send(rollup, vault.setBot(admin.publicKey, PublicKey.default), admin);
    await refuses(
      placing(bot, restingBid(PRICE, LOTS)),
      "VaultBotKey",
      "a revoked bot key places nothing",
    );
  });

  it("stops new deposit requests with the gate clear, and nothing else, and is left closed", async () => {
    const { holder } = story;
    await settingGates((await gatesOnChain()) & ~VAULT);
    await refuses(requestingDeposit(holder, DEPOSIT), "FeatureGateClosed");
    await refuses(
      send(rollup, vault.cancelDeposit(holder.owner.publicKey), holder.owner),
      "VaultNothingPending",
      "a cancel runs past the gate",
    );
    await send(
      rollup,
      vault.setMode(admin.publicKey, VAULT_MODE.closed),
      admin,
    );
    expect((await vaultOnChain()).mode).to.equal(VAULT_MODE.closed);
  });

  it("gives a shared budget only through the admin, bound to the seat's owner", async () => {
    const { house } = story;
    await settingGates((await gatesOnChain()) | SHARED_BUDGET);
    const stranger = Keypair.generate();
    await refuses(
      send(
        rollup,
        vault.enableSharedBudget(stranger.publicKey, house.seat, PRICE * LOTS),
        admin,
        [stranger],
      ),
      "NotAdmin",
    );
    await refuses(
      send(
        rollup,
        vault.enableSharedBudget(admin.publicKey, house.seat, 0n),
        admin,
      ),
      "InvalidSettings",
    );
    await send(
      rollup,
      vault.enableSharedBudget(admin.publicKey, house.seat, PRICE * LOTS),
      admin,
    );
    const budget = decodeSharedBudget(
      await throughThePort(vault.budget(house.seat)),
    );
    expect([budget.seat, budget.showCap]).to.deep.equal([
      house.seat,
      PRICE * LOTS,
    ]);
    expect(budget.owner.equals(house.owner.publicKey)).to.equal(true);
  });

  it("rests shared bids on two markets beyond what plain margin allows, for the budget's seat alone", async () => {
    const { house, taker } = story;
    expect(2n * ONE_ORDER_MARGIN > HOUSE_BUDGET).to.equal(true);
    await refuses(
      attempted(taker, sharedBuild(taker, A, restingBid(PRICE, LOTS))),
      "WrongOwner",
      "a seat with no budget",
    );
    await refuses(
      attempted(
        taker,
        sharedBuild(taker, A, restingBid(PRICE, LOTS), house.seat),
      ),
      "WrongDerivation",
      "another seat's budget",
    );
    await refuses(
      attempted(house, sharedBuild(house, A, bid(PRICE, LOTS))),
      "SharedOrderInvalid",
      "an order that may take",
    );
    await refuses(
      attempted(house, sharedBuild(house, A, restingBid(PRICE, LOTS + 1n))),
      "SharedOrderInvalid",
      "above the largest notional",
    );
    for (const id of [A, B]) {
      const rested = await resultOf(
        house,
        sharedBuild(house, id, restingBid(PRICE, LOTS)),
      );
      expect(rested.status, `market ${id}`).to.equal(RESULT_STATUS.rested);
    }
    expect((await seatOf(house)).collateral, "nothing is locked").to.equal(
      HOUSE_BUDGET,
    );
  });

  it("takes the first fill whole and clips the second to what the budget still margins", async () => {
    const { house, taker } = story;
    const first = await orderedOn(taker, A, offerNow(PRICE, LOTS));
    expect(first.filled).to.equal(LOTS);
    expect(positionOn(await seatOf(house), A).base).to.equal(LOTS);

    const second = await orderedOn(taker, B, offerNow(PRICE, LOTS));
    expect(second.filled > 0n, "part of it fills").to.equal(true);
    expect(second.filled < LOTS, "not all of it").to.equal(true);
    const seat = await seatOf(house);
    const held = positionOn(seat, A).base + positionOn(seat, B).base;
    expect(
      (held * PRICE) / 10n <= seat.collateral,
      "the fills stay within initial margin",
    ).to.equal(true);

    const after = await orderedOn(taker, B, offerNow(PRICE, LOTS));
    expect(after.filled, "the rest of the clipped order is cancelled").to.equal(
      0n,
    );
  });

  it("closes the budget for the admin, and refuses a stranger while the seat keeps its owner", async () => {
    const { house } = story;
    const stranger = Keypair.generate();
    await refuses(
      send(rollup, vault.closeBudget(stranger.publicKey, house.seat), admin, [
        stranger,
      ]),
      "NotAdmin",
    );
    await send(rollup, vault.closeBudget(admin.publicKey, house.seat), admin);
    expect(
      (await rollup.getAccountInfo(vault.budget(house.seat))) === null,
      "the budget is gone",
    ).to.equal(true);
    await refuses(
      attempted(house, sharedBuild(house, A, restingBid(PRICE, LOTS))),
      "WrongOwner",
      "no new shared order without a budget",
    );
    await settingGates((await gatesOnChain()) & ~SHARED_BUDGET);
  });
});
