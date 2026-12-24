/**
 * Take profits and stop losses on the next layout
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, sections 6, 7, 10 and 12).
 * The admin creates a perp market's trigger heap, sealed and paid by the exchange, and
 * grows it a step. No exit is set until the admin opens new claims and then attached
 * exits, each only beside the bits it needs. A seat sets a stop loss on its position with
 * the accounts of an order and the heap: the record takes a slot of the exit kind on the
 * seat's home page and one heap entry, and no byte of the seat changes. A refusal that
 * depends on the seat is a result only the owner reads, and changes nothing; a malformed
 * call fails. Anyone may fire, and chooses only how many: nothing happens above the
 * trigger or while the mark is stale, and once the mark crosses, with those two bits
 * closed again, the owner's own reduce-only sell closes the whole position against a
 * resting bid and the exit is released. A stop on a position that
 * closed since never fires for the one opened after. An exit is set while the exchange
 * is paused and nothing fires until it is not; then the deepest crossing fires first, and
 * four stops fire in one pass, measured. The owner cancels an exit by its handle, with
 * the gates closed; another seat's cancel or a second one is a result only the canceller
 * reads. Anyone reaps an exit that outlived its position, and nothing else; an exit past
 * its expiry is released with no order. An exit that outlived its position keeps its
 * slot from another market and keeps its seat from being given back or closed, until a
 * reap. A stop whose close crosses no bid goes to the retry region and holds up none
 * behind it; it is tried again once its retry time comes. A take profit of part of a
 * position and a stop loss of all of it are set in one call, measured; the take profit
 * fills part, then places nothing for what is left below the smallest order and is
 * marked, and the stop loss closes only what the position still holds. A position held
 * in the pool keeps its exits on its body: a set there is measured, a cancel works, a
 * stop that outlived its position keeps the slot until a reap gives both back, a
 * position opened again in that slot never inherits the stop, and one pass fires the
 * stops of four positions in the pool, measured, each slot given back after its record.
 * A reap is measured for a seat whose stop protects its position, one whose stop
 * outlived it and one with no exit, and the crank's own pass fires a due stop on an
 * inline position and one in the pool. An ordinary order that flips a position, or
 * closes it whole, leaves both its exits dead: neither fires, a reap frees those of the
 * closed one and one pass those of the flipped one. A liquidator takes over whole a
 * short held inline and one held in the pool, each listing both exits: neither stop
 * fires, no lot of the liquidator's is closed, a reap frees the inline slot for another
 * market and one pass gives back the pool slot. On a market bound to a price account the
 * crank sends the sync in one transaction with a pass, which fires on the mark the sync
 * set, measured. Runs after the pool story, which turns the pool on.
 *
 * The story's market, G, is a perp created here with the order book's default limits,
 * priced by the oracle at 150,000: 1,000 bps of initial margin, 500 of maintenance, a
 * 400 bps band, a tick of 100 and a 5 bps taker fee.
 */
import { expect } from "chai";
import {
  SystemProgram,
  TransactionInstruction,
  type PublicKey,
} from "@solana/web3.js";
import {
  ATTACHED_EXITS,
  CORE4,
  EXCHANGE_LAYOUT_NEXT,
  EXIT_KIND,
  EXIT_RECORD_BELOW,
  EXIT_RECORD_UNFILLABLE,
  EXIT_RECORD_WHOLE,
  HEAP_CREATE_ENTRIES,
  HEAP_GROW_ENTRIES,
  HEAP_REGION,
  HOME_PAGES_ON,
  LIQUIDATION_STATUS,
  MARKET_STATUS,
  MAX_FIRES_PER_PASS,
  NEW_CLAIMS,
  NO_SEAT,
  ORACLE_HEALTH,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  TRIGGER_RESULT_KIND,
  decodePriceFeed,
  decodeRoot4,
  exitHandleOf,
  exitRecordOf,
  heapLen,
  homePageOf,
  positionOn,
  randomClientOrderId,
  rollupRent,
  type ExitSpec,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { firePass, priceSync, riskPagesOf } from "../../ops/keeper-layout";
import { finishedPerps, marketsWithHeaps } from "../../ops/keeper-reads";
import { send as sentAsTheCrankSends } from "../../ops/sending";
import { firesToStart, passHalving, syncedWithPass } from "../../ops/upkeep";
import { NEXT_FEEDS, PUBLISH_TIME_AT } from "../upgrade/price-fixtures";
import { nextFixturesOnSolana, sentWith } from "../upgrade/served-prices";
import {
  addresses,
  admin,
  computeUnits,
  instructions,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  SEAT_CLOSED,
  SEAT_OPEN,
  SPOT,
  USD,
  attempted,
  custodyOf,
  exchangeBalance,
  mints,
  oracle,
  order,
  perpMarket,
  refuses,
  soon,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import {
  SEALED_PERMISSION_LEN,
  measured,
  offer,
  reportedUnits,
  updating,
} from "./markets";
import { HEAPED_HERE } from "./pool";
import {
  FIFTH,
  G,
  KIND_EXIT,
  LOTS,
  OTHERS,
  PRICE,
  SLOT_FREE,
  SLOT_LIVE,
  bought,
  bucket,
  cancel,
  cancelling,
  clearedOnG,
  closed,
  exitsOf,
  fired,
  firing,
  freshOthers,
  heap,
  held,
  homePage,
  inThePool,
  liquidating,
  noSpecs,
  olderThan,
  oneLotOn,
  opened,
  ordered,
  orderedOn,
  pairSet,
  perpsOnChain,
  poolSlotOnG,
  publicCounters,
  reaped,
  reaping,
  reduceOnlySell,
  restingBid,
  resultsFor,
  roomOnHomePage,
  seatBytes,
  sentOnRollup,
  set,
  setting,
  settingAll,
  sold,
  stopLoss,
  story,
} from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { seated, seatedWith } from "./seats";
import {
  afterLastAccepted,
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  restricting,
  resultOf,
  riskRowOnChain,
  seatOf,
  walkedTo,
} from "./tracer";

/** A market no story creates. */
const NOT_CREATED = 50;
const FIVE_DECIMALS = 5;
/** 2% under the mark; its default worst price is 10% under it, 132,300, on the tick. */
const STOP = 147_000n;
const DEFAULT_WORST = 132_300n;
/** Below the stop, within two publishes of 2.5%. */
const CROSSED = 146_000n;
/** The second position's stop, and where the mark falls past it. */
const SECOND_STOP = 143_000n;
const SECOND_FALL = 142_000n;
/** The crowd's stops, each 500 apart under 142,000, and where the mark falls past all of them. */
const CROWD_STOPS = [139_000n, 139_500n, 140_000n, 140_500n, 141_000n];
const CROWD_FALL = 138_000n;
/** 2.2% under the mark the crowd left, 138,000, and where the mark falls past it. */
const LATER_STOP = 135_000n;
const LATER_FALL = 134_000n;
/** 2.2% under 134,000, for the stops that outlive their position there. */
const LAST_STOP = 131_000n;
/** Under 134,000: a stop whose worst price is its trigger, the stop behind it, and where the mark falls past both. */
const STUCK_STOP = 132_000n;
const BEHIND_STOP = 131_000n;
const PAST_BOTH = 130_000n;
/** 2.3% under 130,000. */
const FINAL_STOP = 127_000n;
/** A long of twice the lots, bought over the bid the stories leave resting at 130,000. */
const PAIR_ENTRY = 131_000n;
/** Its take profit, of a fixed part of the position, and its stop loss, of all of it. */
const PAIR_TAKE_PROFIT = 133_000n;
const PAIR_TAKE_LOTS = 12;
const PAIR_STOP = 128_000n;
/** Past the stop loss, and above `FINAL_STOP`. */
const PAIR_FALL = 127_500n;
/** A stop over `PAIR_STOP` that outlives its position in the pool, and where the mark falls past it alone. */
const OUTLIVED_STOP = 128_500n;
const OUTLIVED_FALL = 128_200n;
/** The stops a reap is measured on, which no later price reaches. */
const REAPED_STOP = 124_000n;
/** The stops the crank fires, and where the mark falls past them and not past `FINAL_STOP`, whose stop still stands. */
const CRANK_STOP = 127_300n;
const CRANK_FALL = 127_200n;
/**
 * Exits that die without firing, on shorts sold at `CRANK_FALL`: a stop loss over the
 * mark and a take profit under it. From here the mark only rises, so no stop the stories
 * before leave standing, all under it, is crossed.
 */
const DEAD_STOP = 128_000n;
const DEAD_TAKE_PROFIT = 125_000n;
/** Past `DEAD_STOP`. */
const DEAD_PAST = 128_500n;
/**
 * Shorts sold at `DEAD_PAST` that a liquidator takes over at `LIQUIDATED_MARK`, with a
 * stop loss over that mark and a take profit under the sale. A seat holding
 * `INLINE_TARGET_COLLATERAL` and one lot on each of three other markets is left with
 * 24,132 there, one holding `POOLED_TARGET_COLLATERAL` and one lot on each of four with
 * 29,057: both below maintenance, both owing a whole takeover (the lots that restore
 * their margin are 12 and 13 of 10), and both able to pay its penalty of 14,600.
 */
const LIQUIDATED_MARK = 146_000n;
const LIQUIDATED_STOP = 147_000n;
const LIQUIDATED_TAKE_PROFIT = 120_000n;
/** Past `LIQUIDATED_STOP`. */
const LIQUIDATED_PAST = 147_500n;
const INLINE_TARGET_COLLATERAL = 200_000n;
const POOLED_TARGET_COLLATERAL = 205_000n;
/** The smallest notional of the other markets while seats hold one lot there: one lot at 150,000 clears it. */
const ONE_LOT_NOTIONAL = 100_000n;
/**
 * A perp bound to no source, priced by the oracle key, with the decimals of a price
 * account's market (a base of 9 and a quote of 6), so that once bound to the
 * five-decimal account its $150 reads as a mark of 150,000; and the longest max price
 * age a market may have, so the account's stamp is never too old for it.
 */
const BOUND = 45;
const LONGEST_PRICE_AGE = 86_400n;
/** Its mark before the account's price, within the move limit of 150,000. */
const BOUND_MARK = 147_500n;
/** The stop the crank's sync carries the mark past, between the two. */
const BOUND_STOP = 149_000n;
/** The offer its close fills, of the seat that bought the short. */
const BOUND_OFFER = 148_500n;
/** How long before the price account's stamp the reset stamps that market's mark, so the account's price is the later. */
const STAMPED_BEFORE = 10n;
/** G's smallest order near these prices: a notional of 1,000,000 is 8 lots at 132,600. */
const SMALLEST = 8n;
const EXPIRES_IN = 5n;
/** A resting bid under the new markets' mark, inside the band. */
const RESTING = 149_000n;
/** What the program answers a refused exit with. */
const EXIT_INVALID = 203;
const EXIT_LIMIT = 204;
const EXIT_NOT_FOUND = 205;
/** The most writable accounts a transaction may have. */
const MAX_WRITABLE = 37;

describe("take profits and stop losses on the next layout", () => {
  before(async () => {
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.homePages, "the pool is on").to.equal(HOME_PAGES_ON);
    for (const id of [G, ...OTHERS, FIFTH, BOUND, NOT_CREATED]) {
      expect((root.createdMask >> BigInt(id)) & 1n, `market ${id}`).to.equal(
        0n,
      );
    }
    await creating(G, perpMarket(), FIVE_DECIMALS);
    await grownAndFinalised(G);
    const perps = await perpsOnChain();
    expect(perps).to.include(G);
    story.pages = riskPagesOf(perps);
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, G, PRICE, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, G, story.pages),
      ],
      admin,
    );
    const row = await riskRowOnChain(G);
    expect([row.mark, row.status]).to.deep.equal([PRICE, MARKET_STATUS.active]);

    story.trader = await seatedWith(2n * USD);
    story.maker = await seatedWith(20n * USD);
    story.bystander = await seatedWith(USD);
    for (const trader of [story.trader, story.bystander]) {
      await roomOnHomePage(trader);
    }
  });

  it("creates G's trigger heap at one growth step, sealed and paid by the exchange, by the admin alone, refuses a spot market, a market that does not exist and a second heap, and grows it a step", async () => {
    await refuses(
      send(rollup, next.addHeap(stranger.publicKey, G), stranger),
      "NotAdmin",
    );
    await refuses(
      send(rollup, next.addHeap(admin.publicKey, SPOT), admin),
      "NotPerpMarket",
    );
    await refuses(
      send(rollup, next.addHeap(admin.publicKey, NOT_CREATED), admin),
      "RiskRowMissing",
    );

    expect(heapLen(HEAP_CREATE_ENTRIES), "64 + 195 * 52 + 36").to.equal(10_240);
    const before = await exchangeBalance();
    await send(rollup, next.addHeap(admin.publicKey, G), admin);
    expect(before - (await exchangeBalance()), "the heap's rent").to.equal(
      rollupRent(heapLen(HEAP_CREATE_ENTRIES)) +
        rollupRent(SEALED_PERMISSION_LEN),
    );
    const created = await heap();
    expect([
      created.ready,
      created.marketId,
      created.capacity,
      created.lengths,
      created.records,
    ]).to.deep.equal([true, G, HEAP_CREATE_ENTRIES, [0, 0, 0, 0, 0], 0]);
    await refuses(
      send(rollup, next.addHeap(admin.publicKey, G), admin),
      "AccountExists",
    );

    await refuses(
      send(rollup, next.growHeap(stranger.publicKey, G), stranger),
      "NotAdmin",
    );
    const grownCapacity = HEAP_CREATE_ENTRIES + HEAP_GROW_ENTRIES;
    const beforeGrowth = await exchangeBalance();
    await send(rollup, next.growHeap(admin.publicKey, G), admin);
    expect(
      beforeGrowth - (await exchangeBalance()),
      "the growth's rent",
    ).to.equal(
      rollupRent(heapLen(grownCapacity)) -
        rollupRent(heapLen(HEAP_CREATE_ENTRIES)),
    );
    const grown = await heap();
    expect([grown.capacity, grown.records]).to.deep.equal([grownCapacity, 0]);
    expect((await throughThePort(nextAddresses.heap(G))).length).to.equal(
      heapLen(grownCapacity),
    );
  });

  it("refuses an exit while attached exits is closed, and opens new claims and then attached exits one bit a call, each only beside the bits it needs", async () => {
    const { trader } = story;
    expect(
      await gatesOnChain(),
      "the stories before open the core switch only",
    ).to.equal(CORE4);
    const closed = () =>
      refuses(
        attempted(trader, setting(trader, stopLoss(STOP))),
        "FeatureGateClosed",
      );
    await closed();
    for (const [gates, what] of [
      [CORE4 | ATTACHED_EXITS, "attached exits without new claims"],
      [CORE4 | NEW_CLAIMS | ATTACHED_EXITS, "two bits in one call"],
      [NEW_CLAIMS, "new claims without the core switch"],
    ] as const) {
      await refuses(
        send(rollup, next.setFeatures(admin.publicKey, gates), admin),
        "InvalidSettings",
        what,
      );
      expect(await gatesOnChain(), what).to.equal(CORE4);
    }
    await send(
      rollup,
      next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS),
      admin,
    );
    await closed();
    await opened();
    expect((await heap()).records, "nothing was stored").to.equal(0);
  });

  it("sets a stop loss on the seat's position with an order's accounts and the heap: one exit slot on its home page, one heap entry, and no byte of the seat changed", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, PRICE);
    const position = await held(trader);
    const seat = await seatOf(trader);
    const seatBefore = await seatBytes(trader);
    const pageBefore = await homePage(trader);
    const spec = stopLoss(STOP);

    const { result, accounts, signature } = await measured(
      trader,
      setting(trader, spec),
    );
    await reportedUnits("set_trigger_v4, a stop loss", signature);
    expect(
      accounts,
      "11 accounts, the risk pages, the sidecar and 8 pages",
    ).to.equal(11 + story.pages.length + 9);
    expect(
      [result.kind, result.status, result.code],
      "the set's result",
    ).to.deep.equal([TRIGGER_RESULT_KIND.setTrigger, RESULT_STATUS.done, 0]);
    const handle = exitHandleOf(result.orderSeq);
    expect(handle).to.not.equal(null);
    expect(await seatBytes(trader), "no byte of the seat").to.deep.equal(
      seatBefore,
    );

    const page = await homePage(trader);
    expect(page.liveExits).to.equal(pageBefore.liveExits + 1);
    const slot = page.slots[handle!.slot];
    expect(
      [slot.tag, slot.kind, slot.generation, slot.ownerSeat],
      "a live exit slot of the seat",
    ).to.deep.equal([SLOT_LIVE, KIND_EXIT, handle!.generation, trader.seat]);
    const record = exitRecordOf(slot)!;
    expect([
      record.trigger,
      record.worst,
      record.expiry,
      record.kind,
      record.flags,
      record.region,
      record.marketId,
      record.economicGeneration,
      record.keyEpoch,
      record.next,
    ]).to.deep.equal([
      STOP,
      DEFAULT_WORST,
      0n,
      EXIT_KIND.stopLoss,
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW,
      HEAP_REGION.exitBelow,
      G,
      position.generation,
      seat.seatEpoch,
      null,
    ]);
    expect(Buffer.from(record.secret)).to.deep.equal(Buffer.from(spec.secret));
    expect(record.entryId).to.be.greaterThan(0);
    expect(await bucket(trader)).to.deep.equal({ head: handle, count: 1 });
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([1, [0, 1, 0, 0, 0]]);
  });

  it("refuses, as a result only the owner reads and changing nothing, an exit the position or the mark does not allow, and fails a malformed one or one that names no pool", async () => {
    const { trader, bystander } = story;
    const before = await exitsOf(trader);
    const refusals: [Trader, ExitSpec, number, string][] = [
      [trader, stopLoss(STOP), EXIT_LIMIT, "a second exit on the position"],
      [
        trader,
        stopLoss(PRICE - 1_000n, { kind: EXIT_KIND.takeProfit }),
        EXIT_INVALID,
        "a take profit the mark has passed",
      ],
      [
        trader,
        stopLoss(PRICE + 1_000n),
        EXIT_INVALID,
        "a stop that fires at once",
      ],
      [trader, stopLoss(STOP + 50n), EXIT_INVALID, "a stop off the tick"],
      [
        trader,
        stopLoss(STOP, { worst: STOP + 100n }),
        EXIT_INVALID,
        "a worst price above a long's stop",
      ],
      [bystander, stopLoss(STOP), EXIT_INVALID, "no position on G"],
    ];
    for (const [who, spec, code, what] of refusals) {
      const result = await set(who, spec);
      expect([result.status, result.code], what).to.deep.equal([
        RESULT_STATUS.refused,
        code,
      ]);
    }
    expect(await exitsOf(trader), "nothing changed").to.deep.equal(before);

    await refuses(
      attempted(trader, setting(trader, stopLoss(STOP, { kind: 3 }))),
      "ExitInvalid",
    );
    await refuses(
      attempted(trader, setting(trader, stopLoss(STOP, { size: 5 }))),
      "ExitInvalid",
    );
    await refuses(
      attempted(trader, (use, clientOrderId, expiresAt) =>
        noSpecs(setting(trader, stopLoss(STOP))(use, clientOrderId, expiresAt)),
      ),
      "ExitInvalid",
    );
    await refuses(
      attempted(trader, setting(trader, stopLoss(STOP), null)),
      "ChainIncomplete",
    );
    expect(await exitsOf(trader), "nothing changed").to.deep.equal(before);
  });

  it("fires nothing above the trigger, for a budget out of range or with a stale mark, then once the mark crosses, with new claims and attached exits closed, closes the whole position with the owner's reduce-only sell against a resting bid and releases the exit", async () => {
    const { trader, maker } = story;
    const armed = await exitsOf(trader);
    await fired(MAX_FIRES_PER_PASS);
    expect(await exitsOf(trader), "above the trigger").to.deep.equal(armed);
    for (const max of [0, MAX_FIRES_PER_PASS + 1]) {
      await refuses(fired(max), "InvalidSettings", `a budget of ${max}`);
    }

    await walkedTo(G, CROSSED);
    expect((await ordered(maker, restingBid(CROSSED, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    await updating(G, { maxPriceAge: 1n });
    await olderThan(1n);
    await fired(MAX_FIRES_PER_PASS);
    expect(await exitsOf(trader), "a stale mark").to.deep.equal(armed);
    const stale = await set(story.bystander, stopLoss(STOP));
    expect([stale.status, stale.code], "a set on a stale mark").to.deep.equal([
      RESULT_STATUS.refused,
      EXIT_INVALID,
    ]);
    await updating(G, { maxPriceAge: perpMarket().limits.maxPriceAge });

    const page = await homePage(trader);
    const { head } = await bucket(trader);
    const makerBefore = (await held(maker)).base;
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    const signature = await fired(MAX_FIRES_PER_PASS);
    await reportedUnits("fire_triggers_v4, one stop that fills", signature);
    await opened();
    expect((await held(trader)).base, "the whole position is sold").to.equal(
      0n,
    );
    expect((await held(maker)).base - makerBefore, "against the bid").to.equal(
      LOTS,
    );
    expect(await bucket(trader)).to.deep.equal({ head: null, count: 0 });
    const after = await homePage(trader);
    expect(after.liveExits).to.equal(page.liveExits - 1);
    expect(after.slots[head!.slot].tag, "the slot is free").to.equal(SLOT_FREE);
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);

    const spent = await exitsOf(trader);
    await fired(MAX_FIRES_PER_PASS);
    expect(
      await exitsOf(trader),
      "a spent stop never fires again",
    ).to.deep.equal(spent);
  });

  it("releases with no order a stop whose position closed since, and never fires it for the position opened after", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, CROSSED);
    const first = await held(trader);
    expect((await set(trader, stopLoss(SECOND_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    expect((await ordered(maker, restingBid(CROSSED, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect(
      (await ordered(trader, reduceOnlySell(CROSSED, LOTS))).filled,
    ).to.equal(LOTS);
    await bought(maker, trader, LOTS, CROSSED);
    const second = await held(trader);
    expect([second.base, second.slot, second.generation]).to.deep.equal([
      LOTS,
      first.slot,
      first.generation + 1,
    ]);

    await walkedTo(G, SECOND_FALL);
    expect(
      (await ordered(maker, restingBid(SECOND_FALL, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    await fired(MAX_FIRES_PER_PASS);
    expect((await held(trader)).base, "the new position stands").to.equal(LOTS);
    expect((await held(maker)).openBidLots, "the bid stands").to.equal(LOTS);
    expect(await bucket(trader)).to.deep.equal({ head: null, count: 0 });
    expect((await heap()).records).to.equal(0);

    expect(
      (await ordered(trader, reduceOnlySell(SECOND_FALL, LOTS))).filled,
    ).to.equal(LOTS);
  });

  it("sets a stop while the exchange is paused and fires nothing until it is not, then fires the deepest crossing first and four stops in one pass, within the transaction's limits", async () => {
    const { maker } = story;
    story.crowd = [];
    for (let at = 0; at < CROWD_STOPS.length; at += 1) {
      const seat = await seatedWith(2n * USD);
      await roomOnHomePage(seat);
      story.crowd.push(seat);
    }
    for (const seat of story.crowd) {
      await bought(maker, seat, LOTS, SECOND_FALL);
    }
    const paused = story.crowd[CROWD_STOPS.length - 1];
    for (const [at, seat] of story.crowd.entries()) {
      if (seat === paused) continue;
      expect((await set(seat, stopLoss(CROWD_STOPS[at]))).status).to.equal(
        RESULT_STATUS.done,
      );
    }

    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    try {
      const whilePaused = await set(paused, stopLoss(CROWD_STOPS.at(-1)!));
      expect(whilePaused.status, "a set while paused").to.equal(
        RESULT_STATUS.done,
      );
      await walkedTo(G, CROWD_FALL);
      const before = await heap();
      await fired(MAX_FIRES_PER_PASS);
      expect(await heap(), "nothing fires while paused").to.deep.equal(before);
    } finally {
      await send(rollup, instructions.setPaused(admin.publicKey, false), admin);
    }

    const total = BigInt(story.crowd.length) * LOTS;
    expect(
      (await ordered(maker, restingBid(CROWD_FALL, total))).status,
    ).to.equal(RESULT_STATUS.rested);
    await fired(1);
    const bases = await Promise.all(
      story.crowd.map(async (seat) => (await held(seat)).base),
    );
    expect(bases, "the stop 3,000 past its trigger goes first").to.deep.equal([
      LOTS,
      LOTS,
      LOTS,
      LOTS,
      0n,
    ]);

    const ix = firing(MAX_FIRES_PER_PASS);
    const { keys } = ix;
    const signature = await send(rollup, ix, stranger);
    await reportedUnits("fire_triggers_v4, four stops that fill", signature);
    expect(
      await Promise.all(
        story.crowd.map(async (seat) => (await held(seat)).base),
      ),
      "four in one pass",
    ).to.deep.equal([0n, 0n, 0n, 0n, 0n]);
    expect(
      keys.length,
      "10 accounts, the risk pages, the sidecar and 8 pages",
    ).to.equal(10 + story.pages.length + 9);
    expect(keys.filter((key) => key.isWritable).length).to.be.at.most(
      MAX_WRITABLE,
    );
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);
  });

  it("cancels the owner's stop by the handle its set returned, with the gates closed and a set's accounts, and gives back the slot, the place on the list and the heap entry; another seat's cancel and a second cancel are a result only the canceller reads and change nothing", async () => {
    const { trader, maker, bystander } = story;
    await bought(maker, trader, LOTS, CROWD_FALL);
    const unprotected = await exitsOf(trader);
    const placed = await set(trader, stopLoss(LATER_STOP));
    expect(placed.status).to.equal(RESULT_STATUS.done);
    const handle = placed.orderSeq;
    const { slot } = exitHandleOf(handle)!;
    const armed = await exitsOf(trader);
    expect([armed.list.count, armed.records]).to.deep.equal([1, 1]);

    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    const foreign = await cancel(bystander, handle);
    expect(
      [foreign.status, foreign.code],
      "another seat's cancel",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_NOT_FOUND]);
    expect(await exitsOf(trader), "the owner's stop stands").to.deep.equal(
      armed,
    );

    const { result, accounts, signature } = await measured(
      trader,
      cancelling(trader, handle),
    );
    await reportedUnits("cancel_trigger_v4, a stop loss", signature);
    expect(accounts, "the accounts of a set").to.equal(
      11 + story.pages.length + 9,
    );
    expect([
      result.kind,
      result.status,
      result.code,
      result.cancelled,
    ]).to.deep.equal([
      TRIGGER_RESULT_KIND.cancelTrigger,
      RESULT_STATUS.done,
      0,
      1n,
    ]);
    expect(await exitsOf(trader), "as before the set").to.deep.equal(
      unprotected,
    );
    expect((await homePage(trader)).slots[slot].tag).to.equal(SLOT_FREE);

    const again = await cancel(trader, handle);
    expect([again.status, again.code], "a second cancel").to.deep.equal([
      RESULT_STATUS.refused,
      EXIT_NOT_FOUND,
    ]);
    expect(await exitsOf(trader)).to.deep.equal(unprotected);
    await opened();
  });

  it("leaves a stop that protects its position to any reap, refuses a reap budget out of range or a reap without the pool, and once the position closes releases the stop to a stranger's reap while the exchange is paused, measured", async () => {
    const { trader, maker } = story;
    expect((await set(trader, stopLoss(LATER_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    const armed = await exitsOf(trader);
    await reaped(trader);
    expect(
      await exitsOf(trader),
      "a stop that protects its position",
    ).to.deep.equal(armed);
    for (const max of [0, REAP_MAX + 1]) {
      await refuses(
        send(rollup, reaping(trader, max), stranger),
        "InvalidSettings",
        `a budget of ${max}`,
      );
    }
    await refuses(
      send(rollup, next.reapExits(trader.seat, G, REAP_MAX), stranger),
      "ChainIncomplete",
    );

    await closed(maker, trader, CROWD_FALL);
    const outlived = await exitsOf(trader);
    expect(
      [outlived.base, outlived.list.count, outlived.records],
      "the stop outlives its position",
    ).to.deep.equal([0n, 1, 1]);

    const ix = reaping(trader);
    expect(
      ix.keys.length,
      "four accounts, the sidecar and the home page",
    ).to.equal(6);
    expect(
      ix.keys.filter((key) => key.isWritable).length,
      "the ledger, the heap, the sidecar and the home page",
    ).to.equal(4);
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    try {
      const signature = await send(rollup, ix, stranger);
      await reportedUnits("reap_exits_v4, one stop", signature);
    } finally {
      await send(rollup, instructions.setPaused(admin.publicKey, false), admin);
    }
    const after = await exitsOf(trader);
    expect([
      after.list,
      after.records,
      after.lengths,
      after.liveExits,
    ]).to.deep.equal([
      { head: null, count: 0 },
      0,
      [0, 0, 0, 0, 0],
      outlived.liveExits - 1,
    ]);
  });

  it("releases with no order, on the first pass after the mark crosses, a stop whose expiry has passed, and leaves the position and the bid standing", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, CROWD_FALL);
    const expiry = BigInt(await rollupNow()) + EXPIRES_IN;
    expect(
      (await set(trader, stopLoss(LATER_STOP, { expiry }))).status,
    ).to.equal(RESULT_STATUS.done);
    expect((await bucket(trader)).count).to.equal(1);
    await until(
      async () => BigInt(await rollupNow()) > expiry,
      "the stop's expiry to pass",
    );

    await walkedTo(G, LATER_FALL);
    expect(
      (await ordered(maker, restingBid(LATER_FALL, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    await fired(MAX_FIRES_PER_PASS);
    expect((await held(trader)).base, "the position stands").to.equal(LOTS);
    expect((await held(maker)).openBidLots, "the bid stands").to.equal(LOTS);
    expect(await bucket(trader)).to.deep.equal({ head: null, count: 0 });
    expect((await heap()).records).to.equal(0);

    expect(
      (await ordered(trader, reduceOnlySell(LATER_FALL, LOTS))).filled,
    ).to.equal(LOTS);
  });

  it("keeps a slot whose stop outlived its position from another market: with its other three slots in use the seat's fifth market lands in the pool, and after a reap takes the slot", async () => {
    const { trader, maker } = story;
    for (const id of [...OTHERS, FIFTH]) {
      await creating(id, perpMarket(), FIVE_DECIMALS);
      await grownAndFinalised(id);
    }
    story.pages = riskPagesOf(await perpsOnChain());
    await freshOthers();
    await roomOnHomePage(trader, 3);

    await bought(maker, trader, LOTS, LATER_FALL);
    expect((await set(trader, stopLoss(LAST_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    await closed(maker, trader, LATER_FALL);
    const outlived = await held(trader);
    expect([outlived.base, (await bucket(trader)).count]).to.deep.equal([
      0n,
      1,
    ]);

    const rest = (id: number) =>
      orderedOn(trader, id, restingBid(RESTING, LOTS));
    for (const id of OTHERS) {
      expect((await rest(id)).status).to.equal(RESULT_STATUS.rested);
    }
    const full = await seatOf(trader);
    expect(
      [G, ...OTHERS].map((id) => positionOn(full, id).slot).sort(),
      "every inline slot is tagged",
    ).to.deep.equal([0, 1, 2, 3]);

    const page = await homePage(trader);
    const fifth = await rest(FIFTH);
    expect(fifth.status).to.equal(RESULT_STATUS.rested);
    expect(
      positionOn(await seatOf(trader), FIFTH).slot,
      "the fifth market is in the pool",
    ).to.equal(null);
    expect((await homePage(trader)).livePositions).to.equal(
      page.livePositions + 1,
    );
    expect((await held(trader)).slot, "G keeps its slot").to.equal(
      outlived.slot,
    );
    expect((await bucket(trader)).count).to.equal(1);

    await reaped(trader);
    expect(await bucket(trader)).to.deep.equal({ head: null, count: 0 });
    const cancelled = await resultOf(trader, (use, clientOrderId, expiresAt) =>
      next.cancelOrder(
        {
          ...keyedCall(trader, use, FIFTH, clientOrderId, expiresAt),
          poolPages: POOL_PAGE_NUMBERS,
        },
        fifth.orderSeq,
      ),
    );
    expect(cancelled.cancelled).to.equal(1n);
    expect((await homePage(trader)).livePositions).to.equal(page.livePositions);
    expect((await rest(FIFTH)).status).to.equal(RESULT_STATUS.rested);
    expect(
      positionOn(await seatOf(trader), FIFTH).slot,
      "the reaped slot",
    ).to.equal(outlived.slot);
  });

  it("keeps the seat of a trader who withdraws everything while a stop outlives its position, refuses its close, and closes it after a reap", async () => {
    const { maker } = story;
    const leaver = await seatedWith(USD);
    await roomOnHomePage(leaver);
    await bought(maker, leaver, LOTS, LATER_FALL);
    expect((await set(leaver, stopLoss(LAST_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    await closed(maker, leaver, LATER_FALL);
    const { collateral } = await seatOf(leaver);
    const owner = leaver.owner.publicKey;
    await send(
      rollup,
      next.withdraw(
        owner,
        tokenAccount(leaver, mints.nUSD),
        custodyOf(mints.nUSD),
        COLLATERAL,
        collateral,
        story.pages,
        [homePageOf(leaver.seat)],
      ),
      leaver.owner,
    );
    const kept = await seatOf(leaver);
    expect(
      [kept.collateral, kept.status, (await bucket(leaver)).count],
      "the seat stays taken",
    ).to.deep.equal([0n, SEAT_OPEN, 1]);

    const closing = () => send(rollup, next.closeTrader(owner), leaver.owner);
    await refuses(closing(), "SeatNotEmpty", "a stop and nothing else");
    expect(await rollup.getAccountInfo(addresses.view(owner))).to.not.equal(
      null,
    );

    await reaped(leaver);
    const signature = await closing();
    await reportedUnits("close_trader_v4, with the pool on", signature);
    expect(await rollup.getAccountInfo(addresses.view(owner))).to.equal(null);
    expect((await ledgerThroughThePort()).seats[leaver.seat].status).to.equal(
      SEAT_CLOSED,
    );
  });

  it("gives back the seat of a trader who lists no exit and withdraws everything with the pool on, naming the sidecar read only and no pool page", async () => {
    const leaver = await seatedWith(USD);
    const owner = leaver.owner.publicKey;
    const { collateral } = await seatOf(leaver);
    const withdrawal = next.withdraw(
      owner,
      tokenAccount(leaver, mints.nUSD),
      custodyOf(mints.nUSD),
      COLLATERAL,
      collateral,
      story.pages,
    );
    const named = withdrawal.keys.filter((meta) =>
      meta.pubkey.equals(nextAddresses.sidecar),
    );
    expect(
      named.map((meta) => meta.isWritable),
      "the sidecar once, read only",
    ).to.deep.equal([false]);
    await send(rollup, withdrawal, leaver.owner);
    expect(
      (await ledgerThroughThePort()).seats[leaver.seat].status,
      "the seat is given back",
    ).to.equal(SEAT_CLOSED);
    expect((await viewThroughThePort(owner)).seat).to.equal(NO_SEAT);
  });

  it("gives back the seat of a trader who lists no exit and withdraws everything by an order key with the pool on, naming the sidecar read only and no pool page", async () => {
    const leaver = await seatedWith(USD);
    const owner = leaver.owner.publicKey;
    const { collateral } = await seatOf(leaver);
    let sidecarNamed: boolean[] = [];
    await attempted(leaver, (use, _clientOrderId, expiresAt) => {
      const withdrawal = next.withdrawByKey(
        use.keypair.publicKey,
        owner,
        use.replacement.publicKey,
        expiresAt,
        tokenAccount(leaver, mints.nUSD),
        custodyOf(mints.nUSD),
        COLLATERAL,
        collateral,
        story.pages,
      );
      sidecarNamed = withdrawal.keys
        .filter((meta) => meta.pubkey.equals(nextAddresses.sidecar))
        .map((meta) => meta.isWritable);
      return withdrawal;
    });
    expect(sidecarNamed, "the sidecar once, read only").to.deep.equal([false]);
    expect(
      (await ledgerThroughThePort()).seats[leaver.seat].status,
      "the seat is given back",
    ).to.equal(SEAT_CLOSED);
    expect((await viewThroughThePort(owner)).seat).to.equal(NO_SEAT);
  });

  it("fires past a stop whose close crosses no bid: it goes to the retry region and the stop behind it fills in the same pass, measured; it waits for its retry time, is tried again without moving a public counter, and fills once a bid meets its worst price", async () => {
    const { maker } = story;
    const stuck = await seatedWith(2n * USD);
    const behind = await seatedWith(2n * USD);
    for (const seat of [stuck, behind]) {
      await roomOnHomePage(seat);
      await bought(maker, seat, LOTS, LATER_FALL);
    }
    const placed = await set(
      stuck,
      stopLoss(STUCK_STOP, { worst: STUCK_STOP }),
    );
    expect(placed.status).to.equal(RESULT_STATUS.done);
    const { slot } = exitHandleOf(placed.orderSeq)!;
    expect((await set(behind, stopLoss(BEHIND_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    const retried = async () =>
      exitRecordOf((await homePage(stuck)).slots[slot])!;

    await walkedTo(G, PAST_BOTH);
    expect((await ordered(maker, restingBid(PAST_BOTH, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const counted = await publicCounters();
    const signature = await fired(MAX_FIRES_PER_PASS);
    await reportedUnits(
      "fire_triggers_v4, a stop that fills nothing goes to retry and the stop behind it fills",
      signature,
    );
    const moved = await publicCounters();
    expect(
      [moved.orders - counted.orders, moved.fills - counted.fills],
      "only the close that filled is counted",
    ).to.deep.equal([1n, 1n]);
    expect((await held(behind)).base, "the stop behind fills").to.equal(0n);
    expect((await held(stuck)).base, "the stuck stop stands").to.equal(LOTS);
    const first = await retried();
    expect([first.region, (await heap()).lengths]).to.deep.equal([
      HEAP_REGION.retry,
      [0, 0, 0, 0, 1],
    ]);
    expect(first.nextAttempt > 0n, "a retry time").to.equal(true);

    const waiting = await exitsOf(stuck);
    await fired(MAX_FIRES_PER_PASS);
    expect(await exitsOf(stuck), "nothing before its retry time").to.deep.equal(
      waiting,
    );

    await until(
      async () => BigInt(await rollupNow()) >= first.nextAttempt,
      "the stop's retry time",
    );
    const quiet = await publicCounters();
    await fired(MAX_FIRES_PER_PASS);
    expect(
      await publicCounters(),
      "a pass that fills nothing moves no public counter",
    ).to.deep.equal(quiet);
    const second = await retried();
    expect(
      second.nextAttempt > first.nextAttempt,
      "tried again, and to be tried later again",
    ).to.equal(true);
    expect((await held(stuck)).base).to.equal(LOTS);

    expect(
      (await ordered(maker, restingBid(STUCK_STOP, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    await until(
      async () => BigInt(await rollupNow()) >= second.nextAttempt,
      "the stop's next retry time",
    );
    await fired(MAX_FIRES_PER_PASS);
    expect(
      (await held(stuck)).base,
      "a bid at its worst price takes it",
    ).to.equal(0n);
    expect(await bucket(stuck)).to.deep.equal({ head: null, count: 0 });
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);
  });

  it("refuses alike, for a seat with a stop and a seat with no exit, a reap that names no home page", async () => {
    const { maker, bystander } = story;
    const guarded = await seatedWith(2n * USD);
    await roomOnHomePage(guarded);
    await bought(maker, guarded, LOTS, PAST_BOTH);
    expect((await set(guarded, stopLoss(FINAL_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    for (const [seat, what] of [
      [guarded, "a stop"],
      [bystander, "no exit"],
    ] as const) {
      const elsewhere = POOL_PAGE_NUMBERS.filter(
        (page) => page !== homePageOf(seat.seat),
      );
      await refuses(
        send(
          rollup,
          next.reapExits(seat.seat, G, REAP_MAX, elsewhere),
          stranger,
        ),
        "ChainIncomplete",
        `a seat with ${what}`,
      );
    }
  });

  it("refuses a pass sent in one transaction with a price move and a sell into the book, with the sell alone, or beside an instruction of another program, and nothing trades", async () => {
    const { maker } = story;
    const seller = await seatedWith(2n * USD);
    expect((await ordered(maker, restingBid(PAST_BOTH, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const counted = await publicCounters();
    const { price } = decodePriceFeed(
      await throughThePort(addresses.priceFeed(G)),
    );
    await afterLastAccepted(G);
    const priceMove = next.publishPrice(
      oracle.publicKey,
      G,
      price,
      BigInt(await rollupNow()),
    );
    for (const [what, before] of [
      ["a price move and a sell", [priceMove]],
      ["a sell", []],
    ] as const) {
      const use = seller.keys.take();
      try {
        const sell = next.placeOrder(
          {
            ...keyedCall(seller, use, G, randomClientOrderId(), soon()),
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
          },
          order(SIDE.ask, ORDER_TYPE.immediateOrCancel, PAST_BOTH, LOTS),
        );
        await refuses(
          sentOnRollup(
            [...before, sell, firing(MAX_FIRES_PER_PASS)],
            use.keypair,
            before.length > 0 ? [oracle] : [],
          ),
          "FireNotAlone",
          what,
        );
      } finally {
        seller.keys.release(use);
      }
    }
    await refuses(
      sentOnRollup(
        [
          firing(MAX_FIRES_PER_PASS),
          new TransactionInstruction({
            programId: SystemProgram.programId,
            keys: [],
            data: Buffer.alloc(0),
          }),
        ],
        stranger,
        [],
      ),
      "FireNotAlone",
      "an instruction of another program",
    );
    expect(await publicCounters(), "nothing traded").to.deep.equal(counted);
  });

  it("sets a take profit of part of a position and a stop loss of all of it in one call, measured, one result each; refuses a pair of one kind and a second take profit as results only the owner reads; the take profit fills part, then places nothing for what is left below the smallest order and marks it, and the stop loss closes only what the position still holds", async () => {
    const { maker } = story;
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder);
    await bought(maker, holder, 2n * LOTS, PAIR_ENTRY);
    const unprotected = await exitsOf(holder);

    const twoStops = await resultOf(
      holder,
      settingAll(holder, [stopLoss(PAIR_STOP), stopLoss(PAIR_STOP - 500n)]),
    );
    expect(
      [twoStops.status, twoStops.code],
      "two stop losses in one call",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_LIMIT]);
    expect(await exitsOf(holder), "nothing changed").to.deep.equal(unprotected);

    const takeProfit = stopLoss(PAIR_TAKE_PROFIT, {
      kind: EXIT_KIND.takeProfit,
      flags: 0,
      size: PAIR_TAKE_LOTS,
    });
    let named = 0;
    const { clientOrderId, signature } = await attempted(
      holder,
      (use, id, expiresAt) => {
        const built = settingAll(holder, [takeProfit, stopLoss(PAIR_STOP)])(
          use,
          id,
          expiresAt,
        );
        named = built.keys.length;
        return built;
      },
    );
    await reportedUnits(
      "set_trigger_v4, a take profit and a stop loss",
      signature,
    );
    expect(named, "the accounts of a set of one").to.equal(
      11 + story.pages.length + 9,
    );
    const results = await resultsFor(holder, clientOrderId, 2);
    expect(
      results.map((result) => [result.kind, result.status, result.code]),
      "one result a spec",
    ).to.deep.equal([
      [TRIGGER_RESULT_KIND.setTrigger, RESULT_STATUS.done, 0],
      [TRIGGER_RESULT_KIND.setTrigger, RESULT_STATUS.done, 0],
    ]);
    const [profit, loss] = results.map((result) =>
      exitHandleOf(result.orderSeq)!,
    );
    const recordOf = async (handle: typeof profit) =>
      exitRecordOf((await homePage(holder)).slots[handle.slot])!;
    const armed = await exitsOf(holder);
    expect(armed.list, "the stop loss heads the list").to.deep.equal({
      head: loss,
      count: 2,
    });
    expect([
      armed.records - unprotected.records,
      armed.liveExits - unprotected.liveExits,
    ]).to.deep.equal([2, 2]);
    const taking = await recordOf(profit);
    expect([
      taking.kind,
      taking.flags,
      taking.region,
      taking.size,
      taking.executed,
      taking.next,
    ]).to.deep.equal([
      EXIT_KIND.takeProfit,
      0,
      HEAP_REGION.exitAbove,
      PAIR_TAKE_LOTS,
      0,
      null,
    ]);
    const stopping = await recordOf(loss);
    expect([
      stopping.kind,
      stopping.flags,
      stopping.region,
      stopping.next,
    ]).to.deep.equal([
      EXIT_KIND.stopLoss,
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW,
      HEAP_REGION.exitBelow,
      profit,
    ]);
    const secondProfit = await set(
      holder,
      stopLoss(PAIR_TAKE_PROFIT + 1_000n, { kind: EXIT_KIND.takeProfit }),
    );
    expect(
      [secondProfit.status, secondProfit.code],
      "a second take profit",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_LIMIT]);
    expect(await exitsOf(holder), "nothing changed").to.deep.equal(armed);

    await walkedTo(G, PAIR_TAKE_PROFIT);
    expect(
      (await ordered(maker, restingBid(PAIR_TAKE_PROFIT, SMALLEST))).status,
    ).to.equal(RESULT_STATUS.rested);
    await fired(MAX_FIRES_PER_PASS);
    expect(
      (await held(holder)).base,
      "the take profit sells into the bid's eight lots",
    ).to.equal(2n * LOTS - SMALLEST);
    const partly = await recordOf(profit);
    expect([partly.executed, partly.region, partly.flags]).to.deep.equal([
      Number(SMALLEST),
      HEAP_REGION.retry,
      0,
    ]);

    await until(
      async () => BigInt(await rollupNow()) >= partly.nextAttempt,
      "the take profit's retry time",
    );
    const quiet = await publicCounters();
    await fired(MAX_FIRES_PER_PASS);
    const marked = await recordOf(profit);
    expect(
      [marked.executed, marked.region, marked.flags],
      "four lots left of twelve, under the smallest order",
    ).to.deep.equal([
      Number(SMALLEST),
      HEAP_REGION.retry,
      EXIT_RECORD_UNFILLABLE,
    ]);
    expect(marked.nextAttempt > partly.nextAttempt, "tried").to.equal(true);
    expect(await publicCounters(), "nothing placed").to.deep.equal(quiet);
    expect((await held(holder)).base).to.equal(2n * LOTS - SMALLEST);

    await walkedTo(G, PAIR_FALL);
    expect((await ordered(maker, restingBid(PAIR_FALL, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const makerBefore = (await held(maker)).base;
    await fired(MAX_FIRES_PER_PASS);
    expect(
      (await held(holder)).base,
      "the stop loss closes the twelve lots left",
    ).to.equal(0n);
    expect((await held(maker)).base - makerBefore, "and no more").to.equal(
      2n * LOTS - SMALLEST,
    );

    await reaped(holder);
    const after = await exitsOf(holder);
    expect([
      after.list,
      after.records,
      after.lengths,
      after.liveExits,
    ]).to.deep.equal([
      { head: null, count: 0 },
      unprotected.records,
      unprotected.lengths,
      unprotected.liveExits,
    ]);
  });

  it("keeps the exits of a position held in the pool on its body: a set there, measured, and a cancel; a stop that outlived its position keeps the slot until a stranger's reap gives both back; a position opened again in the slot that kept its stop never inherits it; and one pass fires the stops of four positions in the pool, measured, each slot given back after its record", async () => {
    const { maker } = story;
    const holders: Trader[] = [];
    for (let at = 0; at < MAX_FIRES_PER_PASS; at += 1) {
      const holder = await seatedWith(4n * USD);
      await roomOnHomePage(holder, 3);
      holders.push(holder);
    }
    await freshOthers();
    for (const holder of holders) {
      for (const id of [...OTHERS, FIFTH]) {
        expect(
          (await orderedOn(holder, id, restingBid(RESTING, LOTS))).status,
          "every inline slot in use on another market",
        ).to.equal(RESULT_STATUS.rested);
      }
    }
    const pagesBefore = await Promise.all(holders.map(homePage));
    const heapBefore = await heap();
    await walkedTo(G, PAIR_ENTRY);
    await freshOthers();
    for (const holder of holders) {
      await bought(maker, holder, LOTS, PAIR_ENTRY);
      expect(
        positionOn(await seatOf(holder), G).slot,
        "G is in the pool",
      ).to.equal(null);
      expect(await inThePool(holder)).to.deep.equal({
        base: LOTS,
        exits: { head: null, count: 0 },
        counted: 1,
      });
    }
    const [first, outlived, reopened] = holders;

    const seatBefore = await seatBytes(first);
    const body = (await poolSlotOnG(first))!;
    const { result, accounts, signature } = await measured(
      first,
      setting(first, stopLoss(PAIR_STOP)),
    );
    await reportedUnits(
      "set_trigger_v4, a stop loss on a position in the pool",
      signature,
    );
    expect(accounts, "the accounts of a set on an inline slot").to.equal(
      11 + story.pages.length + 9,
    );
    expect([result.kind, result.status, result.code]).to.deep.equal([
      TRIGGER_RESULT_KIND.setTrigger,
      RESULT_STATUS.done,
      0,
    ]);
    const handle = exitHandleOf(result.orderSeq)!;
    const listing = (await poolSlotOnG(first))!;
    expect(
      [listing.index, listing.generation, listing.position.exits],
      "the position's body heads the list",
    ).to.deep.equal([body.index, body.generation, { head: handle, count: 1 }]);
    const record = exitRecordOf((await homePage(first)).slots[handle.slot])!;
    expect([
      record.marketId,
      record.economicGeneration,
      record.region,
      record.flags,
    ]).to.deep.equal([
      G,
      body.position.generation,
      HEAP_REGION.exitBelow,
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW,
    ]);
    expect(await seatBytes(first), "no byte of the seat").to.deep.equal(
      seatBefore,
    );
    expect((await homePage(first)).liveExits).to.equal(
      pagesBefore[0].liveExits + 1,
    );
    const cancelled = await cancel(first, result.orderSeq);
    expect([cancelled.status, cancelled.cancelled]).to.deep.equal([
      RESULT_STATUS.done,
      1n,
    ]);
    expect(
      await inThePool(first),
      "the list is empty and the open position keeps its slot",
    ).to.deep.equal({
      base: LOTS,
      exits: { head: null, count: 0 },
      counted: 1,
    });
    expect((await homePage(first)).liveExits).to.equal(
      pagesBefore[0].liveExits,
    );

    expect((await set(outlived, stopLoss(PAIR_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    await closed(maker, outlived, PAIR_ENTRY);
    const kept = await inThePool(outlived);
    expect(
      [kept.base, kept.exits?.count, kept.counted],
      "flat, and the slot kept while it lists the stop",
    ).to.deep.equal([0n, 1, 1]);
    const { version } = await seatOf(outlived);
    const pageBeforeReap = await homePage(outlived);
    await reaped(outlived);
    expect(
      await inThePool(outlived),
      "a stranger's reap gives back the stop and the slot",
    ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
    expect((await seatOf(outlived)).version, "the seat changed").to.equal(
      version + 1n,
    );
    const pageAfterReap = await homePage(outlived);
    expect([
      pageAfterReap.livePositions,
      pageAfterReap.liveExits,
    ]).to.deep.equal([
      pageBeforeReap.livePositions - 1,
      pageBeforeReap.liveExits - 1,
    ]);

    const outlivedStop = await set(reopened, stopLoss(OUTLIVED_STOP));
    expect(outlivedStop.status).to.equal(RESULT_STATUS.done);
    const staleAt = exitHandleOf(outlivedStop.orderSeq)!.slot;
    const stale = exitRecordOf((await homePage(reopened)).slots[staleAt])!;
    await closed(maker, reopened, PAIR_ENTRY);
    const husk = (await poolSlotOnG(reopened))!;
    expect(
      [husk.position.base, husk.position.exits.count, husk.position.generation],
      "flat, listing the stop, one generation on",
    ).to.deep.equal([0n, 1, stale.economicGeneration + 1]);
    await freshOthers();
    await bought(maker, outlived, LOTS, PAIR_ENTRY);
    await bought(maker, reopened, LOTS, PAIR_ENTRY);
    const again = (await poolSlotOnG(reopened))!;
    expect(
      [
        again.index,
        again.generation,
        again.position.base,
        again.position.exits.count,
        again.position.generation,
      ],
      "opened again in the slot that kept the stop, under the later generation",
    ).to.deep.equal([
      husk.index,
      husk.generation,
      LOTS,
      1,
      husk.position.generation,
    ]);

    await walkedTo(G, OUTLIVED_FALL);
    const quiet = await publicCounters();
    await fired(MAX_FIRES_PER_PASS);
    expect(await publicCounters(), "no order").to.deep.equal(quiet);
    expect(
      await inThePool(reopened),
      "the stop is gone and the position it never protected stands",
    ).to.deep.equal({
      base: LOTS,
      exits: { head: null, count: 0 },
      counted: 1,
    });
    expect(
      (await homePage(reopened)).slots[staleAt].tag,
      "its record given back",
    ).to.equal(SLOT_FREE);

    for (const holder of holders) {
      expect((await set(holder, stopLoss(PAIR_STOP))).status).to.equal(
        RESULT_STATUS.done,
      );
    }
    await walkedTo(G, PAIR_FALL);
    expect(
      (
        await ordered(
          maker,
          restingBid(PAIR_FALL, BigInt(holders.length) * LOTS),
        )
      ).status,
    ).to.equal(RESULT_STATUS.rested);
    const ix = firing(MAX_FIRES_PER_PASS);
    const passed = await send(rollup, ix, stranger);
    await reportedUnits(
      "fire_triggers_v4, four stops on positions in the pool",
      passed,
    );
    expect(
      ix.keys.length,
      "10 accounts, the risk pages, the sidecar and 8 pages",
    ).to.equal(10 + story.pages.length + 9);
    for (const holder of holders) {
      expect(
        await inThePool(holder),
        "closed, and the slot given back after its record",
      ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
    }
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([
      heapBefore.records,
      heapBefore.lengths,
    ]);
    const pagesAfter = await Promise.all(holders.map(homePage));
    expect(
      pagesAfter.map((page) => [page.livePositions, page.liveExits]),
      "every page counts as before the story",
    ).to.deep.equal(
      pagesBefore.map((page) => [page.livePositions, page.liveExits]),
    );
  });

  it("measures a reap of a seat whose stop protects its position, of one whose stop outlived it, and of one that lists no exit: each succeeds and changes nothing a stranger reads, and only the compute units tell them apart", async () => {
    const { maker } = story;
    await clearedOnG(maker);
    const live = await seatedWith(USD);
    const stale = await seatedWith(USD);
    const none = await seatedWith(USD);
    for (const trader of [live, stale]) {
      await roomOnHomePage(trader);
      await bought(maker, trader, LOTS, PAIR_FALL);
      expect((await set(trader, stopLoss(REAPED_STOP))).status).to.equal(
        RESULT_STATUS.done,
      );
    }
    await closed(maker, stale, PAIR_FALL);
    const quiet = await publicCounters();
    const cases = [
      [live, "a stop that protects its position"],
      [stale, "a stop that outlived its position"],
      [none, "a seat that lists no exit"],
    ] as const;
    const units: number[] = [];
    for (const [trader, what] of cases) {
      const signature = await reaped(trader);
      await reportedUnits(`reap_exits_v4, ${what}`, signature);
      units.push(await computeUnits(signature));
    }
    expect(await publicCounters(), "no public counter moved").to.deep.equal(
      quiet,
    );
    expect(
      [(await exitsOf(live)).list.count, (await exitsOf(stale)).list.count],
      "the live stop stays and the stale one goes",
    ).to.deep.equal([1, 0]);
    expect(new Set(units).size, "three costs a sender can tell apart").to.equal(
      3,
    );
  });

  it("fires, as the crank does, a due stop on an inline position and one on a position in the pool: it finds the market by its heap's permission, starts a pass there and on no market without a heap, and its pass closes both", async () => {
    const { maker } = story;
    await clearedOnG(maker);
    const inline = await seatedWith(USD);
    const pooled = await seatedWith(4n * USD);
    await roomOnHomePage(inline);
    await roomOnHomePage(pooled, 3);
    await freshOthers();
    for (const id of [...OTHERS, FIFTH]) {
      expect(
        (await orderedOn(pooled, id, restingBid(RESTING, LOTS))).status,
        "every inline slot in use on another market",
      ).to.equal(RESULT_STATUS.rested);
    }
    for (const holder of [inline, pooled]) {
      await bought(maker, holder, LOTS, PAIR_FALL);
      expect((await set(holder, stopLoss(CRANK_STOP))).status).to.equal(
        RESULT_STATUS.done,
      );
    }
    expect(
      [(await held(inline)).slot === null, (await held(pooled)).slot],
      "one inline, one in the pool",
    ).to.deep.equal([false, null]);
    expect((await inThePool(pooled)).base).to.equal(LOTS);

    const perps = await perpsOnChain();
    const reading = {
      get: (address: PublicKey) => rollup.getAccountInfo(address),
    };
    const heaped = await marketsWithHeaps(
      instructions.programId,
      reading,
      perps,
      true,
    );
    expect(
      heaped,
      "G and the markets the pool's story measured a fire on have a heap",
    ).to.deep.equal([...HEAPED_HERE, G]);
    expect(
      await marketsWithHeaps(instructions.programId, reading, perps, false),
      "none with the pool off",
    ).to.deep.equal([]);
    expect(
      firesToStart(
        EXCHANGE_LAYOUT_NEXT,
        perps.map((marketId) => ({ marketId, moved: true })),
        new Map(),
        0,
        new Set(),
        heaped,
      ),
      "a pass on each market with a heap and on no other",
    ).to.deep.equal(heaped);

    await walkedTo(G, CRANK_FALL);
    expect(
      (await ordered(maker, restingBid(CRANK_FALL, 2n * LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    await freshOthers();
    const fires = await passHalving(
      (transaction: TransactionInstruction[]) =>
        sentAsTheCrankSends(rollup, transaction, stranger),
      (max) => firePass(instructions, G, max, perps),
      MAX_FIRES_PER_PASS,
    );
    expect(fires, "a pass of four fits").to.equal(MAX_FIRES_PER_PASS);
    expect(
      [(await held(inline)).base, (await exitsOf(inline)).list.count],
      "the inline position closed and its stop released",
    ).to.deep.equal([0n, 0]);
    expect(
      await inThePool(pooled),
      "the position in the pool closed, and its slot given back after its record",
    ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
  });

  it("leaves both exits of a position dead when an ordinary order flips it or closes it whole: neither ever fires, a reap frees those of the closed one, and one pass, once the mark crosses, those of the flipped one", async () => {
    await clearedOnG(story.maker);
    const counterparty = await seatedWith(10n * USD);
    const flipped = await seatedWith(USD);
    const closer = await seatedWith(USD);
    const heapBefore = await heap();
    for (const trader of [flipped, closer]) {
      await roomOnHomePage(trader);
      await sold(counterparty, trader, LOTS, CRANK_FALL);
      await pairSet(trader, DEAD_TAKE_PROFIT, DEAD_STOP);
    }
    const closerPage = await homePage(closer);

    await bought(counterparty, flipped, 2n * LOTS, CRANK_FALL);
    await bought(counterparty, closer, LOTS, CRANK_FALL);
    expect(
      [
        (await held(flipped)).base,
        (await bucket(flipped)).count,
        (await held(closer)).base,
        (await bucket(closer)).count,
      ],
      "a long where the short was, a flat position, and both lists kept",
    ).to.deep.equal([LOTS, 2, 0n, 2]);

    await reaped(closer);
    expect(
      [(await bucket(closer)).count, (await homePage(closer)).liveExits],
      "one reap frees both",
    ).to.deep.equal([0, closerPage.liveExits - 2]);

    await walkedTo(G, DEAD_PAST);
    const quiet = await publicCounters();
    await fired(MAX_FIRES_PER_PASS);
    expect(await publicCounters(), "no order").to.deep.equal(quiet);
    expect(
      [(await held(flipped)).base, (await bucket(flipped)).count],
      "the long stands and one pass freed both",
    ).to.deep.equal([LOTS, 0]);
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([
      heapBefore.records,
      heapBefore.lengths,
    ]);
  });

  it("takes over whole a liquidated short held inline and one held in the pool, each listing a stop loss and a take profit: neither stop ever fires, nothing the old owners listed closes a lot of the liquidator's, a reap frees the inline slot for another market, and one pass gives back the pool slot", async () => {
    const counterparty = await seatedWith(10n * USD);
    const liquidator = await seatedWith(5n * USD);
    const inline = await seatedWith(INLINE_TARGET_COLLATERAL);
    const pooled = await seatedWith(POOLED_TARGET_COLLATERAL);
    await roomOnHomePage(inline);
    await roomOnHomePage(pooled, 3);
    const others = [...OTHERS, FIFTH];
    for (const id of others) {
      await updating(id, { minNotional: ONE_LOT_NOTIONAL });
    }
    await freshOthers();
    const heapBefore = await heap();

    await sold(counterparty, inline, LOTS, DEAD_PAST);
    for (const id of OTHERS) await oneLotOn(counterparty, inline, id);
    for (const id of others) await oneLotOn(counterparty, pooled, id);
    await sold(counterparty, pooled, LOTS, DEAD_PAST);
    const inlineSlot = (await held(inline)).slot;
    expect(
      [inlineSlot === null, (await held(pooled)).slot],
      "one inline, one in the pool",
    ).to.deep.equal([false, null]);
    for (const target of [inline, pooled]) {
      await pairSet(target, LIQUIDATED_TAKE_PROFIT, LIQUIDATED_STOP);
    }

    await walkedTo(G, LIQUIDATED_MARK);
    for (const [target, taken] of [
      [inline, LOTS],
      [pooled, 2n * LOTS],
    ] as const) {
      const result = await resultOf(
        liquidator,
        liquidating(liquidator, target),
      );
      expect(
        [result.kind, result.status, result.filled],
        "a whole takeover",
      ).to.deep.equal([
        RESULT_KIND.liquidate,
        LIQUIDATION_STATUS.liquidated,
        LOTS,
      ]);
      expect(positionOn(await seatOf(liquidator), G).base).to.equal(-taken);
    }
    expect(
      [(await held(inline)).base, (await bucket(inline)).count],
      "flat, and the inline slot kept while it lists both",
    ).to.deep.equal([0n, 2]);
    const body = await inThePool(pooled);
    expect(
      [body.base, body.exits?.count, body.counted],
      "flat, and the pool slot kept while it lists both",
    ).to.deep.equal([0n, 2, 1]);

    await reaped(inline);
    expect((await bucket(inline)).count).to.equal(0);
    await seated(inline, USD);
    expect(
      (await orderedOn(inline, FIFTH, restingBid(RESTING, 1n))).status,
    ).to.equal(RESULT_STATUS.rested);
    expect(
      positionOn(await seatOf(inline), FIFTH).slot,
      "another market takes the reaped slot",
    ).to.equal(inlineSlot);

    await walkedTo(G, LIQUIDATED_PAST);
    const quiet = await publicCounters();
    await fired(MAX_FIRES_PER_PASS);
    expect(await publicCounters(), "no order").to.deep.equal(quiet);
    expect(
      positionOn(await seatOf(liquidator), G).base,
      "the liquidator's lots stand",
    ).to.equal(-2n * LOTS);
    expect(
      await inThePool(pooled),
      "the stop released with no order, the take profit with it, and the slot given back",
    ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([
      heapBefore.records,
      heapBefore.lengths,
    ]);
    for (const id of others) {
      await updating(id, { minNotional: perpMarket().limits.minNotional });
    }
  });

  it("sends, as the crank does on a market bound to a price account, the sync in one transaction with a pass: the sync carries the mark past a stop no pass closed before it, and the pass beside it closes the position on that mark, measured", async () => {
    await creating(
      BOUND,
      {
        ...perpMarket(),
        limits: { ...perpMarket().limits, maxPriceAge: LONGEST_PRICE_AGE },
        priceSource: { feed: 0, baseDecimals: 9, quoteDecimals: 6 },
      },
      FIVE_DECIMALS,
    );
    await grownAndFinalised(BOUND);
    story.pages = riskPagesOf(await perpsOnChain());
    await send(
      rollup,
      [
        next.resetPrice(
          admin.publicKey,
          BOUND,
          BOUND_MARK,
          BigInt(await rollupNow()),
        ),
        next.resumeMarket(admin.publicKey, BOUND, story.pages),
      ],
      admin,
    );
    await send(rollup, next.addHeap(admin.publicKey, BOUND), admin);
    const dealer = await seatedWith(5n * USD);
    const holder = await seatedWith(USD);
    await roomOnHomePage(holder);
    const onBound = (trader: Trader, sample: OrderInput) =>
      orderedOn(trader, BOUND, sample);
    const short = async () => positionOn(await seatOf(holder), BOUND).base;
    expect(
      (await onBound(dealer, restingBid(BOUND_MARK, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    expect(
      (
        await onBound(
          holder,
          order(SIDE.ask, ORDER_TYPE.immediateOrCancel, BOUND_MARK, LOTS),
        )
      ).filled,
    ).to.equal(LOTS);
    const stop = await resultOf(holder, (use, clientOrderId, expiresAt) =>
      next.setTrigger(
        {
          ...keyedCall(holder, use, BOUND, clientOrderId, expiresAt),
          riskPages: story.pages,
          poolPages: POOL_PAGE_NUMBERS,
        },
        stopLoss(BOUND_STOP),
      ),
    );
    expect(stop.status).to.equal(RESULT_STATUS.done);
    expect(
      (await onBound(dealer, offer(BOUND_OFFER, LOTS))).status,
      "the dealer's offer closes its long",
    ).to.equal(RESULT_STATUS.rested);

    const served = await nextFixturesOnSolana();
    const account = served.fiveDecimals;
    const stamp = account.data.readBigInt64LE(PUBLISH_TIME_AT);
    await send(
      rollup,
      next.resetPrice(
        admin.publicKey,
        BOUND,
        BOUND_MARK,
        stamp - STAMPED_BEFORE,
      ),
      admin,
    );
    await restricting(BOUND, MARKET_STATUS.paused);
    await sentWith(
      "fiveDecimals",
      account,
      send(
        rollup,
        next.setPriceSource(admin.publicKey, BOUND, NEXT_FEEDS.fiveDecimals),
        admin,
      ),
    );
    await restricting(BOUND, MARKET_STATUS.reduceOnly);
    const rebound = await riskRowOnChain(BOUND);
    expect(
      [rebound.mark, rebound.publishTime, rebound.status],
      "the mark kept, stamped before the account's price",
    ).to.deep.equal([
      BOUND_MARK,
      stamp - STAMPED_BEFORE,
      MARKET_STATUS.reduceOnly,
    ]);

    const quiet = await publicCounters(BOUND);
    await send(
      rollup,
      next.fireTriggers(
        BOUND,
        MAX_FIRES_PER_PASS,
        story.pages,
        POOL_PAGE_NUMBERS,
      ),
      stranger,
    );
    expect(
      await publicCounters(BOUND),
      "no pass closes the short before the sync",
    ).to.deep.equal(quiet);
    expect(await short()).to.equal(-LOTS);

    const reading = {
      get: (address: PublicKey) => rollup.getAccountInfo(address),
      fresh: async () => {},
      markBusy: () => {},
    };
    const { layout, ids, finished } = await finishedPerps(
      instructions.addresses,
      reading,
    );
    const bound = finished.find(({ id }) => id === BOUND)!;
    expect(
      bound.feed.binding.account.equals(account.address),
      "the crank reads the market's binding",
    ).to.equal(true);
    const sync = priceSync(instructions, layout)(
      BOUND,
      bound.feed.binding.account,
    );
    const bundle = firePass(instructions, BOUND, MAX_FIRES_PER_PASS, ids, sync);
    await afterLastAccepted(BOUND);
    let landed = "";
    const refused = await syncedWithPass(
      async (transaction: TransactionInstruction[]) => {
        landed = await sentAsTheCrankSends(rollup, transaction, stranger);
      },
      sync,
      bundle,
    );
    expect(refused, "the sync and the pass landed together").to.equal(null);
    await reportedUnits(
      "a price sync and fire_triggers_v4 in one transaction, one stop on a market bound to a price account",
      landed,
    );
    const synced = await riskRowOnChain(BOUND);
    expect(
      [synced.mark, synced.publishTime, synced.oracleHealth],
      "the account's price is the mark",
    ).to.deep.equal([PRICE, stamp, ORACLE_HEALTH.healthy]);
    expect(
      [await short(), positionOn(await seatOf(dealer), BOUND).base],
      "the short closed against the dealer's offer",
    ).to.deep.equal([0n, 0n]);
    const after = await publicCounters(BOUND);
    expect(
      [after.fills - quiet.fills, after.tape - quiet.tape],
      "one fill",
    ).to.deep.equal([1n, 1n]);
    expect((await heap(BOUND)).records, "the stop released").to.equal(0);
  });
});
