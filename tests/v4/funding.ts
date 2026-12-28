/**
 * Funding and market sessions on the next layout
 * (docs/next-layout/05-markets-risk-funding-and-sessions.md, sections 6 and 7). No
 * market has an extension, and none closes, until the admin opens `new_funding` or
 * `sessions`. Then a stock perp market, S, and a crypto one, K, get their extensions. Only the admin or the session authority the root record names may
 * set a session, and a crypto market never closes. While S is closed an order that
 * would open or grow a position is refused, a reduce-only one takes only what shrinks
 * its maker, and cancels and withdrawals of free collateral work. With `new_funding`
 * open the clock charges nothing while S is closed and nothing for the closed span once
 * it opens again. Anyone may settle funding at any time, as often as they like, and a
 * call on a market with an extension that does not name it is refused. A pause and its
 * resume settle the clock, and no paused second is charged. A rise of maintenance sent
 * with a pause is only announced in the extension, and is refused until a full day has
 * passed in which neither the exchange nor the market was paused. Only the admin changes the
 * settings, within the market's cap. The clock counts the house seat's whole position,
 * whatever order moved it. Runs after the vault story.
 */
import { expect } from "chai";
import { Keypair } from "@solana/web3.js";
import {
  ASSET_CLASS,
  MARKET_STATUS,
  NEW_FUNDING,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  SESSION,
  SESSIONS,
  SHARED_BUDGET,
  VaultInstructionsV4,
  decodeMarketExt,
  decodeRoot4,
  marketExtAddress,
  marketsWithExt,
  positionOn,
  type MarketExtSettings,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import { limitsOf } from "../../ops/limits";
import {
  PROGRAM_ID,
  admin,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import {
  SPOT,
  attempted,
  perpMarket,
  refuses,
  stranger,
  type Trader,
} from "../orderbook/world";
import { bid, measured, offer, reportedUnits } from "./markets";
import { perpsOnChain, reduceOnlySell, restingBid } from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  exchangeOnChain,
  exchangePausing,
  gatesOnChain,
  keyedCall,
  marketOf,
  next,
  nextAddresses,
  resultOf,
  riskRowOnChain,
  seatOf,
  withdrawing,
  type KeyedBuild,
} from "./tracer";

const S = 48;
const K = 49;
const vault = new VaultInstructionsV4(PROGRAM_ID);
const FIVE_DECIMALS = 5;
const PRICE = 150_000n;
const LOTS = 10n;

const settings = (assetClass: number): MarketExtSettings => ({
  assetClass,
  baseMicroBp: 1_250_000,
  skewMaxMicroBp: 3_000_000,
  scaleAtoms: 1_000_000_000_000n,
  multPpm: 500_000,
});

const story = {} as {
  pages: number[];
  gates: number;
  trader: Trader;
  maker: Trader;
  authority: Keypair;
};

const extOf = async (marketId: number) =>
  decodeMarketExt(await throughThePort(marketExtAddress(PROGRAM_ID, marketId)));

const attaching = (marketId: number, assetClass: number) =>
  send(
    rollup,
    next.attachMarketExt(admin.publicKey, marketId, settings(assetClass)),
    admin,
  );

const setting = (signer: Keypair, marketId: number, session: number) =>
  send(rollup, next.setSession(signer.publicKey, marketId, session), signer);

async function settled(marketId: number) {
  const signature = await send(
    rollup,
    next.updateFunding(marketId, true),
    stranger,
  );
  await reportedUnits(
    "update_funding_v4 with the extension, seconds behind",
    signature,
  );
  return signature;
}

const featuring = async (bits: number) =>
  send(rollup, next.setFeatures(admin.publicKey, bits), admin);

/**
 * An order on S, valued against every perp market's page, naming the pool and, unless
 * `withExt` is false, S's extension writable.
 */
const orderBuild =
  (trader: Trader, sample: OrderInput, withExt = true): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, S, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
        withExt,
      },
      sample,
    );

/** A shared-budget order on S from `trader`, on its own budget, naming S's extension. */
const sharedOnS =
  (trader: Trader, sample: OrderInput): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    vault.placeSharedOrder(
      {
        ...keyedCall(trader, use, S, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
        withExt: true,
      },
      trader.seat,
      sample,
    );

const restricting = (status: number, withExt = true) =>
  send(rollup, next.restrictMarket(admin.publicKey, S, status, withExt), admin);

const resuming = (withExt = true) =>
  send(
    rollup,
    next.resumeMarket(admin.publicKey, S, story.pages, withExt),
    admin,
  );

const updating = (signer: Keypair, change: Partial<MarketExtSettings>) =>
  send(
    rollup,
    next.updateMarketExt(signer.publicKey, S, {
      ...settings(ASSET_CLASS.stock),
      ...change,
    }),
    signer,
  );

const twoSteps = () => new Promise((done) => setTimeout(done, 5_000));
const orderedOnS = (trader: Trader, sample: OrderInput) =>
  resultOf(trader, orderBuild(trader, sample));

describe("funding and market sessions on the next layout", () => {
  before(async () => {
    for (const id of [S, K]) {
      await creating(id, perpMarket(), FIVE_DECIMALS);
      await grownAndFinalised(id);
    }
    story.pages = riskPagesOf(await perpsOnChain());
    const now = BigInt(await rollupNow());
    await send(
      rollup,
      [S, K].flatMap((id) => [
        next.resetPrice(admin.publicKey, id, PRICE, now),
        next.resumeMarket(admin.publicKey, id, story.pages),
      ]),
      admin,
    );
    expect((await riskRowOnChain(S)).status).to.equal(MARKET_STATUS.active);
    story.gates = await gatesOnChain();
    story.trader = await seatedWith(2_000_000n);
    story.maker = await seatedWith(20_000_000n);
    story.authority = Keypair.generate();
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("attaches no extension until the admin opens new_funding or sessions, then only to a created perp market, once", async () => {
    expect(
      story.gates & (NEW_FUNDING | SESSIONS),
      "both off by default",
    ).to.equal(0);
    await refuses(attaching(S, ASSET_CLASS.stock), "FeatureGateClosed");
    await featuring(story.gates | SESSIONS);
    await attaching(S, ASSET_CLASS.stock);
    await attaching(K, ASSET_CLASS.crypto);
    await refuses(attaching(S, ASSET_CLASS.stock), "AccountExists");
    await refuses(attaching(SPOT, ASSET_CLASS.crypto), "MarketExtRefused");
    expect(
      marketsWithExt(await throughThePort(nextAddresses.root4)),
    ).to.include.members([S, K]);
    const ext = await extOf(S);
    expect([ext.settings, ext.session, ext.running]).to.deep.equal([
      settings(ASSET_CLASS.stock),
      SESSION.open,
      false,
    ]);
    expect((await riskRowOnChain(S)).assetClass).to.equal(ASSET_CLASS.stock);
  });

  it("lets only the admin or the root record's session authority set a session, and never closes a crypto market", async () => {
    await refuses(setting(stranger, S, SESSION.closed), "SessionSignerInvalid");
    await featuring((await gatesOnChain()) & ~SESSIONS);
    await refuses(setting(admin, S, SESSION.closed), "FeatureGateClosed");
    await featuring((await gatesOnChain()) | SESSIONS);
    await send(
      rollup,
      next.setSessionAuthority(admin.publicKey, story.authority.publicKey),
      admin,
    );
    await refuses(
      setting(story.authority, K, SESSION.closed),
      "SessionNotAllowed",
    );
    await refuses(
      setting(story.authority, S, SESSION.open),
      "SessionTransitionInvalid",
    );
    expect((await extOf(S)).session).to.equal(SESSION.open);
  });

  it("refuses an order that would open or grow a position on a closed market, and takes a reduce-only one that shrinks its maker", async () => {
    const { trader, maker } = story;
    expect((await orderedOnS(maker, offer(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect((await orderedOnS(trader, bid(PRICE, LOTS))).filled).to.equal(LOTS);
    expect((await orderedOnS(maker, restingBid(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    await setting(story.authority, S, SESSION.closed);
    const row = await riskRowOnChain(S);
    expect([row.session, (await extOf(S)).session]).to.deep.equal([
      SESSION.closed,
      SESSION.closed,
    ]);
    await refuses(
      attempted(trader, orderBuild(trader, bid(PRICE, 1n))),
      "SessionClosed",
    );
    await refuses(
      attempted(trader, orderBuild(trader, reduceOnlySell(PRICE, 1n), false)),
      "MarketExtMissing",
      "an order that names the extension read-only",
    );
    const sold = await orderedOnS(trader, reduceOnlySell(PRICE, LOTS));
    expect(sold.filled, "the maker was short and its bid shrinks it").to.equal(
      LOTS,
    );
    expect(positionOn(await seatOf(trader), S).base).to.equal(0n);
    const collateral = (await seatOf(trader)).collateral;
    await withdrawing(trader, 1n, story.pages);
    expect((await seatOf(trader)).collateral).to.equal(collateral - 1n);
  });

  it("charges nothing while the market is closed and nothing for the closed span once it opens again", async () => {
    await featuring((await gatesOnChain()) | NEW_FUNDING);
    await settled(S);
    const closed = await extOf(S);
    expect([closed.running, closed.openSeconds]).to.deep.equal([true, 0]);
    await new Promise((done) => setTimeout(done, 3_000));
    await settled(S);
    const later = await extOf(S);
    expect([later.fundingIndex, later.openSeconds]).to.deep.equal([
      closed.fundingIndex,
      0,
    ]);
    await setting(admin, S, SESSION.open);
    const reopened = await extOf(S);
    expect([reopened.session, reopened.fundingIndex]).to.deep.equal([
      SESSION.open,
      closed.fundingIndex,
    ]);
    expect((await riskRowOnChain(S)).session).to.equal(SESSION.open);
  });

  it("lets anyone settle funding at any time, as often as they like, and refuses a call that does not name the extension", async () => {
    await send(
      rollup,
      [next.updateFunding(S, true), next.updateFunding(S, true)],
      stranger,
    );
    const once = await extOf(S);
    await settled(S);
    const again = await extOf(S);
    expect(
      again.lastFundingTime >= once.lastFundingTime,
      "a call only writes the steps that have ended",
    ).to.equal(true);
    expect((await riskRowOnChain(S)).fundingIndex).to.equal(again.fundingIndex);
    await refuses(
      send(rollup, next.updateFunding(S), stranger),
      "MarketExtMissing",
    );
  });

  it("settles the clock at a pause and at the resume, charges nothing while paused, and refuses either call when it does not name the extension", async () => {
    await refuses(restricting(MARKET_STATUS.paused, false), "MarketExtMissing");
    await restricting(MARKET_STATUS.paused);
    expect((await riskRowOnChain(S)).status).to.equal(MARKET_STATUS.paused);
    await twoSteps();
    await settled(S);
    const paused = await extOf(S);
    expect(paused.openSeconds, "no paused second counts").to.equal(0);
    await twoSteps();
    await refuses(resuming(false), "MarketExtMissing");
    await resuming();
    const resumed = await extOf(S);
    expect([resumed.fundingIndex, resumed.openSeconds]).to.deep.equal([
      paused.fundingIndex,
      0,
    ]);
    expect((await riskRowOnChain(S)).status).to.equal(MARKET_STATUS.active);
  });

  it("resumes the exchange only once every running clock has settled since the pause, and charges no second of the pause", async () => {
    const withExt = marketsWithExt(await throughThePort(nextAddresses.root4));
    const resumed = (named: number[]) =>
      send(rollup, next.resume(admin.publicKey, named), admin);
    const settledAll = async () => {
      for (const marketId of withExt) {
        await settled(marketId);
      }
    };
    await settled(S);
    await send(rollup, await exchangePausing(true), admin);
    try {
      await refuses(
        resumed(withExt),
        "PauseNotSettled",
        "no call settled the clock of S since the pause",
      );
      await settledAll();
      await refuses(
        resumed(withExt.slice(0, -1)),
        "MarketExtMissing",
        "a resume that leaves an extension out",
      );
      await twoSteps();
      await settled(S);
      const paused = await extOf(S);
      expect(paused.openSeconds, "no second of the pause counts").to.equal(0);
      await twoSteps();
      await settled(S);
      expect((await extOf(S)).fundingIndex, "and none is charged").to.equal(
        paused.fundingIndex,
      );
    } finally {
      await settledAll();
      await resumed(withExt);
    }
    expect((await exchangeOnChain()).paused).to.equal(false);
  });

  it("only announces a rise of maintenance sent with a pause in one transaction, refuses it until a full day has passed with neither the exchange nor the market paused, and records the market's pause changes in its extension", async () => {
    const withExt = marketsWithExt(await throughThePort(nextAddresses.root4));
    const held = await marketOf(S);
    const risen = held.mmBps + 100;
    const raising = next.updateMarket(
      admin.publicKey,
      S,
      { ...limitsOf(held), mmBps: risen },
      true,
    );
    const rise = async () => {
      const ext = Buffer.from(
        await throughThePort(marketExtAddress(PROGRAM_ID, S)),
      );
      return {
        at: ext.readBigInt64LE(136),
        pauseChangedAt: ext.readBigInt64LE(144),
        bps: ext.readUInt16LE(152),
      };
    };
    await refuses(
      send(rollup, raising, admin),
      "LeverageChangeUnsafe",
      "an active market's margins do not change",
    );
    await restricting(MARKET_STATUS.reduceOnly);
    await send(rollup, [raising, await exchangePausing(true)], admin);
    const announced = await rise();
    try {
      expect(
        [announced.bps, (await marketOf(S)).mmBps],
        "announced, not applied",
      ).to.deep.equal([risen, held.mmBps]);
      await refuses(send(rollup, raising, admin), "MarginRiseWhilePaused");
    } finally {
      for (const marketId of withExt) {
        await settled(marketId);
      }
      await send(rollup, await exchangePausing(false), admin);
    }
    await refuses(
      send(rollup, raising, admin),
      "MarginRiseNotDue",
      "no day has passed since the unpause",
    );
    await restricting(MARKET_STATUS.paused);
    await refuses(send(rollup, raising, admin), "MarketPaused");
    await restricting(MARKET_STATUS.reduceOnly);
    const recorded = await rise();
    expect(
      [recorded.bps, recorded.at, recorded.pauseChangedAt >= announced.at],
      "the announcement stands, and the market's pause is recorded after it",
    ).to.deep.equal([risen, announced.at, true]);
    await refuses(send(rollup, raising, admin), "MarginRiseNotDue");
    expect((await marketOf(S)).mmBps).to.equal(held.mmBps);
    await resuming();
    expect((await riskRowOnChain(S)).status).to.equal(MARKET_STATUS.active);
  });

  it("lets only the admin change an extension's settings, within the market's cap, and never to a class that may not close while the market is closed", async () => {
    await refuses(updating(stranger, { multPpm: 250_000 }), "NotAdmin");
    await refuses(
      updating(admin, { baseMicroBp: 10_000_001 }),
      "FundingSettingsInvalid",
      "a base rate above the market's cap of 10 basis points",
    );
    await refuses(
      updating(admin, { multPpm: 1_000_001 }),
      "FundingSettingsInvalid",
      "a multiplier above one",
    );
    const before = await extOf(S);
    await updating(admin, { multPpm: 250_000 });
    const after = await extOf(S);
    expect(after.settings).to.deep.equal({
      ...settings(ASSET_CLASS.stock),
      multPpm: 250_000,
    });
    expect(
      after.lastFundingTime >= before.lastFundingTime,
      "the clock settled first",
    ).to.equal(true);
    await setting(story.authority, S, SESSION.closed);
    await refuses(
      updating(admin, { assetClass: ASSET_CLASS.crypto }),
      "SessionNotAllowed",
    );
    await setting(admin, S, SESSION.open);
  });

  it("counts the house seat's whole position on the market, from its own orders and its shared quotes alike, and keeps counting it after its budget closes until it is flat", async () => {
    const { trader, maker } = story;
    const house = await seatedWith(20_000_000n);
    const lots = 2n * LOTS;
    const half = LOTS;
    const budgetFor = (seat: number) =>
      send(
        rollup,
        vault.enableSharedBudget(admin.publicKey, seat, PRICE * lots),
        admin,
      );
    const houseOnChain = async () =>
      decodeRoot4(await throughThePort(nextAddresses.root4)).houseSeat;
    const counted = async (lots: bigint, what: string) => {
      expect(positionOn(await seatOf(house), S).base, what).to.equal(lots);
      expect((await extOf(S)).houseNetLots, `the clock, ${what}`).to.equal(
        lots,
      );
    };
    await featuring((await gatesOnChain()) | SHARED_BUDGET);
    expect((await orderedOnS(maker, offer(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect((await orderedOnS(trader, bid(PRICE, LOTS))).filled).to.equal(LOTS);
    await refuses(
      budgetFor(trader.seat),
      "HouseSeatNotFlat",
      "a seat holding a position the clock never counted",
    );
    expect(await houseOnChain(), "no house seat yet").to.equal(null);
    await budgetFor(house.seat);
    expect(await houseOnChain()).to.equal(house.seat);
    await refuses(budgetFor(maker.seat), "HouseSeatBusy");
    await counted(0n, "the house seat is flat");

    expect((await orderedOnS(maker, offer(PRICE, lots))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect((await orderedOnS(house, bid(PRICE, lots))).filled).to.equal(lots);
    await counted(lots, "after an ordinary order of the house seat");

    const { result: shared, signature } = await measured(
      house,
      sharedOnS(house, offer(PRICE, half)),
    );
    await reportedUnits(
      "place_shared_order_v4, a quote of the house seat that rests",
      signature,
    );
    expect(shared.status).to.equal(RESULT_STATUS.rested);
    expect((await orderedOnS(maker, bid(PRICE, half))).filled).to.equal(half);
    await counted(lots - half, "after a fill of its shared quote");

    const outliving = await resultOf(
      house,
      sharedOnS(house, offer(PRICE, half)),
    );
    expect(
      outliving.status,
      "a second shared quote, the first having ended at its fill",
    ).to.equal(RESULT_STATUS.rested);
    await send(rollup, vault.closeBudget(admin.publicKey, house.seat), admin);
    expect(
      await houseOnChain(),
      "still the house seat while it holds a counted position",
    ).to.equal(house.seat);
    expect((await orderedOnS(maker, bid(PRICE, half))).filled).to.equal(half);
    await counted(0n, "after its quote that outlived the budget filled");

    await budgetFor(house.seat);
    await send(rollup, vault.closeBudget(admin.publicKey, house.seat), admin);
    expect(
      await houseOnChain(),
      "a flat seat stops being the house's",
    ).to.equal(null);
  });
});
