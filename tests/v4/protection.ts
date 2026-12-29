/**
 * Take profits and stop losses on the next layout
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, sections 6, 7, 10 and 12).
 * The admin creates a perp market's trigger heap, sealed and paid by the exchange, and
 * grows it a step. No exit is set until the admin opens new claims and then attached
 * exits, each only beside the bits it needs. While they are open, a position that opens on
 * a market with a heap claims two places on the seat's home page, a take profit's and a
 * stop loss's. A seat sets a stop loss on its position with the accounts of an order and
 * the heap: the record takes the stop loss's place under a new handle and one heap entry,
 * and no byte of the seat changes; a cancel, a release or a fire gives the place back, and
 * the places go with the position. A refusal that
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
 * short held inline and one held in the pool, each listing both exits, into a home page
 * with no ordinary claim left, and takes no place from its reserve: neither stop fires, no
 * lot of the liquidator's is closed, a reap frees the inline slot for another market and
 * one pass gives back the pool slot. With no ordinary claim left on their home pages, a
 * position inline and one in the pool each set their pair into their places, while a
 * position opened on a market before it had a heap holds none, and its stop is refused
 * for room. On a market bound to a price account the crank sends the sync in one
 * transaction with a pass, which fires on the mark the sync set, measured. An order with
 * eight exits from a seat whose exits rode on a bid it cancelled is measured against a full
 * side of bids, beside the same order from a seat with none. Runs after the
 * pool story, which turns the pool on, and closes attached exits again at the end, so the
 * stories after it claim no places.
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
  EXIT_LIMIT,
  EXIT_RECORD_BELOW,
  EXIT_RECORD_GUARANTEED,
  EXIT_RECORD_PLACE,
  EXIT_RECORD_UNFILLABLE,
  EXIT_RECORD_WHOLE,
  HEAP_CREATE_ENTRIES,
  HEAP_GROW_ENTRIES,
  HEAP_REGION,
  HOME_PAGES_ON,
  LIQUIDATION_STATUS,
  MARKET_STATUS,
  MAX_FIRES_PER_PASS,
  MAX_OPEN_ORDERS,
  NEW_CLAIMS,
  NO_SEAT,
  ORACLE_HEALTH,
  ORDERS_PER_SIDE,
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
  placeholderOf,
  positionOn,
  randomClientOrderId,
  rollupRent,
  EXIT_RESULT_KIND,
  EXIT_VIEW_FLAG,
  EXIT_VIEW_STATE,
  MAX_COMPUTE_UNITS,
  PROGRAM_ID,
  TraderClient,
  exitsOfView,
  type ExitLine,
  type ExitSpec,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { permissionPdaFromAccount } from "@magicblock-labs/ephemeral-rollups-sdk";
import { firePass, priceSync, riskPagesOf } from "../../ops/keeper-layout";
import { finishedPerps, marketsWithHeaps } from "../../ops/keeper-reads";
import { send as sentAsTheCrankSends } from "../../ops/sending";
import { bundleWaitMs, firesToStart, syncedWithPass } from "../../ops/upkeep";
import { NEXT_FEEDS, PUBLISH_TIME_AT } from "../upgrade/price-fixtures";
import { nextFixturesOnSolana, sentWith } from "../upgrade/served-prices";
import {
  addresses,
  admin,
  anonymous,
  computeUnits,
  instructions,
  ledgerThroughThePort,
  readingAs,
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
  bid,
  measured,
  offer,
  reportedUnits,
  updating,
} from "./markets";
import {
  BOTH_PLACES,
  FIFTH,
  G,
  KIND_EXIT,
  LOTS,
  OTHERS,
  PRICE,
  SLOT_FREE,
  SLOT_LIVE,
  atItsReserve,
  bestEffortRoomOnG,
  bought,
  bucket,
  cancel,
  cancelling,
  cancellingAll,
  clearedOnG,
  closed,
  exitsOf,
  fired,
  firing,
  freshOthers,
  heap,
  held,
  grownForTheLedger,
  homePage,
  inThePool,
  ledgerSeats,
  liquidating,
  listing,
  noSpecs,
  olderThan,
  oneLotOn,
  opened,
  ordered,
  orderedOn,
  ownedSlots,
  pairSet,
  perpsOnChain,
  placedList,
  placesOf,
  poolSlotOnG,
  publicCounters,
  publishedHeap,
  reaped,
  reaping,
  reduceOnlySell,
  reissued,
  replacing,
  restingBid,
  resultsFor,
  roomOnHomePage,
  seatBytes,
  sentOnRollup,
  set,
  setting,
  settingAll,
  resultOnRollupOf,
  resultsOnRollupOf,
  sold,
  stopLoss,
  story,
} from "./protection-support";
import { inBatches } from "./pool-on";
import { creating, grownAndFinalised } from "./risk-pages";
import { seated, seatedWith } from "./seats";
import {
  afterLastAccepted,
  exchangePausing,
  gatesOnChain,
  heapedMarkets,
  keyedCall,
  movedTo,
  next,
  nextAddresses,
  restricting,
  resultOf,
  riskRowOnChain,
  seatOf,
  TRADING,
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
/** Under 130,000: a stop whose worst price is its trigger, which no bid meets, and where the mark falls past it. */
const QUIET_STOP = 129_500n;
const QUIET_FALL = 129_000n;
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
/** A pair on longs bought at `LIQUIDATED_PAST`, which no later price of G reaches. */
const PLACED_TAKE_PROFIT = 150_000n;
const PLACED_STOP = 145_000n;
/** The smallest notional of the other markets while seats hold one lot there, and of G while walls of one-lot bids rest there: one lot at 150,000 clears it. */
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
const EXIT_LIMIT_CODE = 204;
const EXIT_NOT_FOUND = 205;
const POOL_RESERVE_ONLY = 84;
/** The most writable accounts a transaction may have. */
const MAX_WRITABLE = 37;
/** G's tick. */
const G_TICK = 100n;
/**
 * A log line the runtime writes for any call: its start, its compute and its success.
 * Return data shows as a `Program return:` line, so it is none of them.
 */
const RUNTIME_LOG =
  /^Program \S+ (invoke \[\d+\]|consumed \d+ of \d+ compute units|success)$/;
/** The flat seats that rest every bid they may on G to wall a fired stop. */
const WALL_SEATS = 4;
/** The orders a fired order passes under a stop and still fills behind (the engine's `FIRED_ORDER_PASSES`). */
const FIRED_ORDER_PASSES = 76;
/** The held-back orders one attempt of a fired order removes at most (the engine's `FIRED_ORDER_REMOVALS`). */
const FIRED_ORDER_REMOVALS = 10;
/** Ticks under G's mark: the bid a seat rests with two exits and cancels, and the bids that fill the side below it. */
const PARENT_TICKS_UNDER = 2n;
const WALL_TICKS_UNDER = 3n;
/** What the searches by price for an order exits rode on and the releases of eight exits add to an order at most, however full the side. */
const LOOKS_AND_RELEASES = 66_800;
/** The seats that fill a side of bids at once. */
const WALL_BATCH = 8;

const byHandle = (a: ExitLine, b: ExitLine) =>
  a.handle < b.handle ? -1 : a.handle > b.handle ? 1 : 0;

/**
 * What anyone reads of the accounts a pass over G names but the sealed ones: every byte of
 * the exchange, the root record, G's market, price feed and tape, and the statistics, and
 * G's risk row but its funding index and the time it was found unsettled, which move with
 * the clock alone.
 */
async function publicBytesOfAPassOnG(): Promise<Record<string, unknown>> {
  const named = {
    exchange: addresses.exchange,
    root4: nextAddresses.root4,
    market: addresses.market(G),
    priceFeed: addresses.priceFeed(G),
    tape: addresses.tape(G),
    stats4: nextAddresses.stats4,
  };
  const bytes: Record<string, unknown> = {};
  for (const [name, key] of Object.entries(named)) {
    bytes[name] = Buffer.from(await throughThePort(key)).toString("hex");
  }
  const row: Partial<Awaited<ReturnType<typeof riskRowOnChain>>> = {
    ...(await riskRowOnChain(G)),
  };
  delete row.fundingIndex;
  delete row.settledAt;
  bytes.riskRow = row;
  return bytes;
}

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
    for (const trader of [story.trader, story.maker, story.bystander]) {
      await roomOnHomePage(trader);
    }
  });

  after(async () => {
    await send(
      rollup,
      next.setFeatures(
        admin.publicKey,
        (await gatesOnChain()) & ~ATTACHED_EXITS,
      ),
      admin,
    );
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
    heapedMarkets.add(G);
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
    expect(
      await publishedHeap(G),
      "the root record publishes the capacity",
    ).to.equal(HEAP_CREATE_ENTRIES);
    await refuses(
      send(rollup, next.addHeap(admin.publicKey, G), admin),
      "AccountExists",
    );
    expect(await publishedHeap(G), "a refused add writes nothing").to.equal(
      HEAP_CREATE_ENTRIES,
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
    expect(await publishedHeap(G), "and the grown capacity").to.equal(
      grownCapacity,
    );
    await refuses(
      send(rollup, next.growHeap(stranger.publicKey, G), stranger),
      "NotAdmin",
    );
    expect(
      await publishedHeap(G),
      "a stranger's growth writes nothing",
    ).to.equal(grownCapacity);
  });

  it("refuses an exit while attached exits is closed, and opens new claims and then attached exits one bit a call, each only beside the bits it needs", async () => {
    const { trader } = story;
    expect(
      await gatesOnChain(),
      "the stories before open the core switch and new claims",
    ).to.equal(TRADING);
    await send(rollup, next.setFeatures(admin.publicKey, CORE4), admin);
    expect(
      await gatesOnChain(),
      "clearing new claims is never refused",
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
    const seats = await ledgerSeats();
    expect(
      await publishedHeap(G),
      "G's heap, short of two entries a seat",
    ).to.be.below(2 * seats);
    await refuses(
      send(
        rollup,
        next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS | ATTACHED_EXITS),
        admin,
      ),
      "HeapShort",
      "one perp market's heap short of the ledger",
    );
    expect(await gatesOnChain(), "nothing written").to.equal(
      CORE4 | NEW_CLAIMS,
    );
    await opened();
    for (const id of await perpsOnChain()) {
      expect(
        await publishedHeap(id),
        `market ${id}'s heap, grown for the ledger`,
      ).to.be.at.least(2 * seats);
    }
    expect((await heap()).records, "nothing was stored").to.equal(0);
  });

  it("sets a stop loss on the seat's position with an order's accounts and the heap: the stop loss's place, which the position claimed on its home page as it opened, takes the record under a new handle, one heap entry, and no byte of the seat changed", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, PRICE);
    const places = await placesOf(trader);
    expect(
      [places.takeProfit === null, places.stopLoss === null],
      "the position claims both places as it opens",
    ).to.deep.equal([false, false]);
    expect(
      await bucket(trader),
      "the take profit's place heads the list",
    ).to.deep.equal(await placedList(trader));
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
      "an order's 11 accounts, the market's extension among them, the heap, the risk pages, the sidecar and 8 pages",
    ).to.equal(12 + story.pages.length + 9);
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
    expect(
      [page.liveExits, page.free],
      "the place takes the stop: no slot claimed",
    ).to.deep.equal([pageBefore.liveExits, pageBefore.free]);
    expect(handle, "the stop loss's place under a new handle").to.deep.equal(
      reissued(places.stopLoss!),
    );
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
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW | EXIT_RECORD_PLACE,
      HEAP_REGION.exitBelow,
      G,
      position.generation,
      seat.seatEpoch,
      null,
    ]);
    expect(Buffer.from(record.secret)).to.deep.equal(Buffer.from(spec.secret));
    expect(record.entryId).to.be.greaterThan(0);
    expect(
      await bucket(trader),
      "the take profit's place, then the stop",
    ).to.deep.equal({
      head: places.takeProfit,
      count: 1,
      held: EXIT_KIND.takeProfit,
    });
    expect(
      placeholderOf(page.slots[places.takeProfit!.slot])?.next,
      "linked to the stop under its new handle",
    ).to.deep.equal(handle);
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([1, [0, 1, 0, 0, 0]]);
  });

  it("refuses, as a result only the owner reads and changing nothing, an exit the position or the mark does not allow, and fails a malformed one or one that names no pool", async () => {
    const { trader, bystander } = story;
    const before = await exitsOf(trader);
    const refusals: [Trader, ExitSpec[], number, string][] = [
      [
        trader,
        Array(EXIT_LIMIT).fill(stopLoss(STOP)),
        EXIT_LIMIT_CODE,
        "eight more exits beside the stop loss the position holds, one past the limit",
      ],
      [
        trader,
        [stopLoss(PRICE - 1_000n, { kind: EXIT_KIND.takeProfit })],
        EXIT_INVALID,
        "a take profit the mark has passed",
      ],
      [
        trader,
        [stopLoss(PRICE + 1_000n)],
        EXIT_INVALID,
        "a stop that fires at once",
      ],
      [trader, [stopLoss(STOP + 50n)], EXIT_INVALID, "a stop off the tick"],
      [
        trader,
        [stopLoss(STOP, { worst: STOP + 100n })],
        EXIT_INVALID,
        "a worst price above a long's stop",
      ],
      [bystander, [stopLoss(STOP)], EXIT_INVALID, "no position on G"],
    ];
    for (const [who, specs, code, what] of refusals) {
      const result = await resultOnRollupOf(who, settingAll(who, specs));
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

  it("fires nothing above the trigger, for a budget out of range or with a stale mark, then once the mark crosses, with new claims and attached exits closed, closes the whole position with the owner's reduce-only sell against a resting bid and releases the exit and both places", async () => {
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
    const stop = placeholderOf(page.slots[head!.slot])!.next!;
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
    expect(await bucket(trader)).to.deep.equal({
      head: null,
      count: 0,
      held: 0,
    });
    const after = await homePage(trader);
    expect(
      [
        after.slots[stop.slot].tag,
        after.slots[head!.slot].tag,
        (await ownedSlots(trader)).exits,
      ],
      "the stop's slot and the take profit's place are free: both places went with the position",
    ).to.deep.equal([SLOT_FREE, SLOT_FREE, 0]);
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);

    const spent = await exitsOf(trader);
    await fired(MAX_FIRES_PER_PASS);
    expect(
      await exitsOf(trader),
      "a spent stop never fires again",
    ).to.deep.equal(spent);
  });

  it("releases with no order a stop whose position closed since, back to its place, and never fires it for the position opened after", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, CROSSED);
    const first = await held(trader);
    expect((await set(trader, stopLoss(SECOND_STOP))).status).to.equal(
      RESULT_STATUS.done,
    );
    const { head } = await bucket(trader);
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
    expect(
      await bucket(trader),
      "the new position keeps both places, the one it took from the stop again",
    ).to.deep.equal({ head, count: 0, held: BOTH_PLACES });
    expect((await heap()).records).to.equal(0);

    expect(
      (await ordered(trader, reduceOnlySell(SECOND_FALL, LOTS))).filled,
    ).to.equal(LOTS);
    expect(
      await bucket(trader),
      "the places go with the position",
    ).to.deep.equal({ head: null, count: 0, held: 0 });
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
      await send(rollup, await exchangePausing(false), admin);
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
      "11 accounts, the market's extension among them, the risk pages, the sidecar and 8 pages",
    ).to.equal(11 + story.pages.length + 9);
    expect(keys.filter((key) => key.isWritable).length).to.be.at.most(
      MAX_WRITABLE,
    );
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);
  });

  it("cancels the owner's stop by the handle its set returned, with the gates closed and a set's accounts, and gives back the heap entry and the stop loss's place, which keeps its slot under a new handle; another seat's cancel and a second cancel are a result only the canceller reads and change nothing", async () => {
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
      12 + story.pages.length + 9,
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
    const place = (await homePage(trader)).slots[slot];
    expect(
      [place.tag, place.generation, placeholderOf(place)?.kind],
      "the slot keeps the stop loss's place again, under a new handle",
    ).to.deep.equal([
      SLOT_LIVE,
      reissued(exitHandleOf(handle)!).generation,
      EXIT_KIND.stopLoss,
    ]);

    const again = await cancel(trader, handle);
    expect([again.status, again.code], "a second cancel").to.deep.equal([
      RESULT_STATUS.refused,
      EXIT_NOT_FOUND,
    ]);
    expect(await exitsOf(trader)).to.deep.equal(unprotected);
    await opened();
  });

  it("leaves a stop that protects its position to any reap, refuses a reap budget out of range or a reap without the pool, and once the position closes releases the stop and both places to a stranger's reap while the exchange is paused, measured", async () => {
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
      "five accounts, the market's book read only among them, the sidecar and the home page",
    ).to.equal(7);
    expect(
      ix.keys.filter((key) => key.isWritable).length,
      "the ledger, the heap, the sidecar and the home page",
    ).to.equal(4);
    await send(rollup, instructions.setPaused(admin.publicKey, true), admin);
    try {
      const signature = await send(rollup, ix, stranger);
      await reportedUnits("reap_exits_v4, one stop", signature);
    } finally {
      await send(rollup, await exchangePausing(false), admin);
    }
    const after = await exitsOf(trader);
    expect([
      after.list,
      after.records,
      after.lengths,
      outlived.exitSlots,
      after.exitSlots,
    ]).to.deep.equal([
      { head: null, count: 0, held: 0 },
      0,
      [0, 0, 0, 0, 0],
      2,
      0,
    ]);
  });

  it("releases with no order, on the first pass after the mark crosses, a stop whose expiry has passed, back to its place, and leaves the position and the bid standing", async () => {
    const { trader, maker } = story;
    await bought(maker, trader, LOTS, CROWD_FALL);
    const expiry = BigInt(await rollupNow()) + EXPIRES_IN;
    expect(
      (await set(trader, stopLoss(LATER_STOP, { expiry }))).status,
    ).to.equal(RESULT_STATUS.done);
    const { head, count } = await bucket(trader);
    expect(count).to.equal(1);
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
    expect(await bucket(trader), "the stop back in its place").to.deep.equal({
      head,
      count: 0,
      held: BOTH_PLACES,
    });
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
    expect(
      await bucket(trader),
      "the stop and both places given back",
    ).to.deep.equal({ head: null, count: 0, held: 0 });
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

    const closing = () =>
      send(rollup, next.closeTrader(owner, true), leaver.owner);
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

  it("gives back the seat of a trader who lists no exit and withdraws everything with the pool on, naming the sidecar writable for the principal and no pool page", async () => {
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
      undefined,
      true,
    );
    const named = withdrawal.keys.filter((meta) =>
      meta.pubkey.equals(nextAddresses.sidecar),
    );
    expect(
      named.map((meta) => meta.isWritable),
      "the sidecar once, writable",
    ).to.deep.equal([true]);
    await send(rollup, withdrawal, leaver.owner);
    expect(
      (await ledgerThroughThePort()).seats[leaver.seat].status,
      "the seat is given back",
    ).to.equal(SEAT_CLOSED);
    expect((await viewThroughThePort(owner)).seat).to.equal(NO_SEAT);
  });

  it("gives back the seat of a trader who lists no exit and withdraws everything by an order key with the pool on, naming the sidecar writable for the principal and no pool page", async () => {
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
        undefined,
        true,
      );
      sidecarNamed = withdrawal.keys
        .filter((meta) => meta.pubkey.equals(nextAddresses.sidecar))
        .map((meta) => meta.isWritable);
      return withdrawal;
    });
    expect(sidecarNamed, "the sidecar once, writable").to.deep.equal([true]);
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
    expect(await bucket(stuck)).to.deep.equal({
      head: null,
      count: 0,
      held: 0,
    });
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([0, [0, 0, 0, 0, 0]]);
  });

  it("fires a crossed stop whose close no bid meets, as a pass of one fire, and moves no byte of any public account the pass names, as a pass with nothing due moves none", async () => {
    const { maker } = story;
    const stuck = await seatedWith(2n * USD);
    await roomOnHomePage(stuck);
    await bought(maker, stuck, LOTS, PAST_BOTH);
    const placed = await set(
      stuck,
      stopLoss(QUIET_STOP, { worst: QUIET_STOP }),
    );
    expect(placed.status).to.equal(RESULT_STATUS.done);
    const { slot } = exitHandleOf(placed.orderSeq)!;
    await walkedTo(G, QUIET_FALL);

    const aroundAPass = async () => {
      const before = await publicBytesOfAPassOnG();
      await fired(1);
      return { before, after: await publicBytesOfAPassOnG() };
    };
    const fire = await aroundAPass();
    expect(
      fire.after,
      "a pass that fires the stop and fills nothing",
    ).to.deep.equal(fire.before);
    const record = exitRecordOf((await homePage(stuck)).slots[slot])!;
    expect(
      [record.region, (await held(stuck)).base],
      "tried, to be tried again, and the position stands",
    ).to.deep.equal([HEAP_REGION.retry, LOTS]);
    const quiet = await aroundAPass();
    expect(
      quiet.after,
      "a pass with nothing due before the stop's retry time",
    ).to.deep.equal(quiet.before);

    expect((await cancel(stuck, placed.orderSeq)).status).to.equal(
      RESULT_STATUS.done,
    );
    await closed(maker, stuck, QUIET_FALL);
    await walkedTo(G, PAST_BOTH);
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

  it("sets a take profit of part of a position and a stop loss of all of it in one call, measured, one result each, each in the place its position claimed; refuses a pair one of which fires at once, and seven more exits beside the pair, one past the limit of eight a position, as results only the owner reads; the take profit fills part, then places nothing for what is left below the smallest order and marks it, and the stop loss closes only what the position still holds", async () => {
    const { maker } = story;
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder);
    await bought(maker, holder, 2n * LOTS, PAIR_ENTRY);
    const unprotected = await exitsOf(holder);
    const places = await placesOf(holder);

    const oneFiresAtOnce = await resultOnRollupOf(
      holder,
      settingAll(holder, [stopLoss(PAIR_STOP), stopLoss(PAIR_TAKE_PROFIT)]),
    );
    expect(
      [oneFiresAtOnce.status, oneFiresAtOnce.code],
      "a pair whose second stop loss fires at once sets neither",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_INVALID]);
    expect(await exitsOf(holder), "nothing changed").to.deep.equal(unprotected);

    const takeProfit = stopLoss(PAIR_TAKE_PROFIT, {
      kind: EXIT_KIND.takeProfit,
      flags: 0,
      size: PAIR_TAKE_LOTS,
    });
    let named = 0;
    const { results, signature } = await resultsOnRollupOf(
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
      2,
    );
    await reportedUnits(
      "set_trigger_v4, a take profit and a stop loss",
      signature,
    );
    expect(named, "the accounts of a set of one").to.equal(
      12 + story.pages.length + 9,
    );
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
    expect(
      [profit, loss],
      "each in its own place, under a new handle",
    ).to.deep.equal([reissued(places.takeProfit!), reissued(places.stopLoss!)]);
    const armed = await exitsOf(holder);
    expect(armed.list, "the take profit heads the list").to.deep.equal({
      head: profit,
      count: 2,
      held: 0,
    });
    expect(
      [
        armed.records - unprotected.records,
        unprotected.exitSlots,
        armed.exitSlots,
      ],
      "two heap entries and no slot claimed: the pair is in the two places",
    ).to.deep.equal([2, 2, 2]);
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
      EXIT_RECORD_PLACE,
      HEAP_REGION.exitAbove,
      PAIR_TAKE_LOTS,
      0,
      loss,
    ]);
    const stopping = await recordOf(loss);
    expect([
      stopping.kind,
      stopping.flags,
      stopping.region,
      stopping.next,
    ]).to.deep.equal([
      EXIT_KIND.stopLoss,
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW | EXIT_RECORD_PLACE,
      HEAP_REGION.exitBelow,
      null,
    ]);
    const pastTheLimit = await resultOnRollupOf(
      holder,
      settingAll(
        holder,
        Array(EXIT_LIMIT - 1).fill(
          stopLoss(PAIR_TAKE_PROFIT + 1_000n, { kind: EXIT_KIND.takeProfit }),
        ),
      ),
    );
    expect(
      [pastTheLimit.status, pastTheLimit.code],
      "seven more take profits beside the pair, one past the limit",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_LIMIT_CODE]);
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
      EXIT_RECORD_PLACE,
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
      EXIT_RECORD_UNFILLABLE | EXIT_RECORD_PLACE,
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
      after.exitSlots,
    ]).to.deep.equal([
      { head: null, count: 0, held: 0 },
      unprotected.records,
      unprotected.lengths,
      0,
    ]);
  });

  it("keeps the exits of a position held in the pool on its body, beside its places: a set there into its place, measured, and a cancel back to it; a stop that outlived its position keeps the slot until a stranger's reap gives back all of them; a position opened again in the slot that kept its stop never inherits it; and one pass fires the stops of four positions in the pool, measured, each slot given back after its record", async () => {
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
    const ownedBefore = await Promise.all(holders.map(ownedSlots));
    const heapBefore = await heap();
    await walkedTo(G, PAIR_ENTRY);
    await freshOthers();
    for (const holder of holders) {
      await bought(maker, holder, LOTS, PAIR_ENTRY);
      expect(
        positionOn(await seatOf(holder), G).slot,
        "G is in the pool",
      ).to.equal(null);
      expect(
        await inThePool(holder),
        "its body lists both places",
      ).to.deep.equal({
        base: LOTS,
        exits: await placedList(holder),
        counted: 1,
      });
    }
    const [first, outlived, reopened] = holders;

    const seatBefore = await seatBytes(first);
    const body = (await poolSlotOnG(first))!;
    const places = await placesOf(first);
    const placed = await homePage(first);
    const { result, accounts, signature } = await measured(
      first,
      setting(first, stopLoss(PAIR_STOP)),
    );
    await reportedUnits(
      "set_trigger_v4, a stop loss on a position in the pool",
      signature,
    );
    expect(accounts, "the accounts of a set on an inline slot").to.equal(
      12 + story.pages.length + 9,
    );
    expect([result.kind, result.status, result.code]).to.deep.equal([
      TRIGGER_RESULT_KIND.setTrigger,
      RESULT_STATUS.done,
      0,
    ]);
    const handle = exitHandleOf(result.orderSeq)!;
    expect(handle, "the stop loss's place under a new handle").to.deep.equal(
      reissued(places.stopLoss!),
    );
    const listing = (await poolSlotOnG(first))!;
    expect(
      [listing.index, listing.generation, listing.position.exits],
      "the position's body heads the list, the take profit's place first",
    ).to.deep.equal([
      body.index,
      body.generation,
      { head: places.takeProfit, count: 1, held: EXIT_KIND.takeProfit },
    ]);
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
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW | EXIT_RECORD_PLACE,
    ]);
    expect(await seatBytes(first), "no byte of the seat").to.deep.equal(
      seatBefore,
    );
    expect(
      (await homePage(first)).liveExits,
      "the place takes the stop: no slot claimed",
    ).to.equal(placed.liveExits);
    const cancelled = await cancel(first, result.orderSeq);
    expect([cancelled.status, cancelled.cancelled]).to.deep.equal([
      RESULT_STATUS.done,
      1n,
    ]);
    expect(
      await inThePool(first),
      "the list holds both places again and the open position keeps its slot",
    ).to.deep.equal({
      base: LOTS,
      exits: await placedList(first),
      counted: 1,
    });
    expect((await homePage(first)).liveExits).to.equal(placed.liveExits);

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
      "a stranger's reap gives back the stop, the places and the slot",
    ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
    expect((await seatOf(outlived)).version, "the seat changed").to.equal(
      version + 1n,
    );
    const pageAfterReap = await homePage(outlived);
    expect(
      [pageAfterReap.livePositions, pageAfterReap.liveExits],
      "the body, the stop and the take profit's place",
    ).to.deep.equal([
      pageBeforeReap.livePositions - 1,
      pageBeforeReap.liveExits - 2,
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
      "the stop is gone and the position it never protected stands, holding both places",
    ).to.deep.equal({
      base: LOTS,
      exits: await placedList(reopened),
      counted: 1,
    });
    const place = (await homePage(reopened)).slots[staleAt];
    expect(
      [place.tag, placeholderOf(place)?.kind],
      "its record goes back to the stop loss's place",
    ).to.deep.equal([SLOT_LIVE, EXIT_KIND.stopLoss]);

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
      "11 accounts, the market's extension among them, the risk pages, the sidecar and 8 pages",
    ).to.equal(11 + story.pages.length + 9);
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
    expect(
      await Promise.all(holders.map(ownedSlots)),
      "each seat owns on its page what it owned before the story: no body, no exit and no place left",
    ).to.deep.equal(ownedBefore);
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
    const { heapCapacities } = decodeRoot4(
      await throughThePort(nextAddresses.root4),
    );
    expect(
      heaped,
      "the markets whose heap the root record publishes, G among them",
    ).to.deep.equal(perps.filter((id) => heapCapacities[id] > 0));
    expect(heaped).to.include(G);
    for (const id of [...OTHERS, FIFTH]) {
      expect(
        heaped,
        `market ${id}, created after attached exits opened`,
      ).to.not.include(id);
    }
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
    await sentAsTheCrankSends(
      rollup,
      firePass(instructions, G, MAX_FIRES_PER_PASS, perps),
      stranger,
    );
    expect(
      [(await held(inline)).base, (await exitsOf(inline)).list.count],
      "the inline position closed and its stop released",
    ).to.deep.equal([0n, 0]);
    expect(
      await inThePool(pooled),
      "the position in the pool closed, and its slot given back after its record",
    ).to.deep.equal({ base: 0n, exits: null, counted: 0 });
  });

  it("leaves both exits of a position dead when an ordinary order flips it or closes it whole: neither ever fires, a reap frees those of the closed one with its places, and one pass, once the mark crosses, those of the flipped one, whose long keeps both places", async () => {
    await clearedOnG(story.maker);
    const counterparty = await seatedWith(10n * USD);
    const flipped = await seatedWith(USD);
    const closer = await seatedWith(USD);
    const heapBefore = await heap();
    await roomOnHomePage(counterparty);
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
      [(await held(flipped)).base, await bucket(flipped)],
      "the long stands and one pass freed both, each back to its place",
    ).to.deep.equal([LOTS, await placedList(flipped)]);
    const { records, lengths } = await heap();
    expect([records, lengths]).to.deep.equal([
      heapBefore.records,
      heapBefore.lengths,
    ]);
  });

  it("takes over whole a liquidated short held inline and one held in the pool, each listing a stop loss and a take profit, into a liquidator whose home page has no ordinary claim left, which takes no place from its reserve and is not refused for one: neither stop ever fires, nothing the old owners listed closes a lot of the liquidator's, a reap frees the inline slot for another market, and one pass gives back the pool slot", async () => {
    const counterparty = await seatedWith(10n * USD);
    const liquidator = await seatedWith(5n * USD);
    const inline = await seatedWith(INLINE_TARGET_COLLATERAL);
    const pooled = await seatedWith(POOLED_TARGET_COLLATERAL);
    await roomOnHomePage(counterparty);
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
    const liquidatorPage = await homePage(liquidator);
    await atItsReserve(liquidator, async () => {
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
          "a whole takeover, with no ordinary claim left on the liquidator's home page",
        ).to.deep.equal([
          RESULT_KIND.liquidate,
          LIQUIDATION_STATUS.liquidated,
          LOTS,
        ]);
        expect(positionOn(await seatOf(liquidator), G).base).to.equal(-taken);
      }
    });
    expect(
      [await bucket(liquidator), (await homePage(liquidator)).free],
      "the takeover claims no place from the reserve: its short holds none",
    ).to.deep.equal([{ head: null, count: 0, held: 0 }, liquidatorPage.free]);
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

  it("keeps the two places of a position opened while attached exits are open on its home page, inline and in the pool: with no ordinary claim left above the page's reserve its pair sets into them, a third exit and an exit where the seat holds no position take none, an exit cancelled goes back to its place and its handle names nothing after, and the places go with the position; a position opened on a market with no heap holds none once the market has one, so its stop is refused for room there and is best effort", async () => {
    const counterparty = await seatedWith(10n * USD);
    const inline = await seatedWith(2n * USD);
    const pooled = await seatedWith(4n * USD);
    const late = await seatedWith(2n * USD);
    await roomOnHomePage(counterparty);
    await roomOnHomePage(inline);
    await roomOnHomePage(pooled, 3);
    await roomOnHomePage(late);
    await freshOthers();
    for (const id of [...OTHERS, FIFTH]) {
      expect(
        (await orderedOn(pooled, id, restingBid(RESTING, LOTS))).status,
        "every inline slot in use on a market with no heap",
      ).to.equal(RESULT_STATUS.rested);
    }
    for (const holder of [inline, pooled]) {
      await bought(counterparty, holder, LOTS, LIQUIDATED_PAST);
    }
    expect(
      [await bucket(inline), (await inThePool(pooled)).exits],
      "each position lists both its places",
    ).to.deep.equal([await placedList(inline), await placedList(pooled)]);
    const places = await Promise.all([inline, pooled].map(placesOf));

    const pairOf = async (holder: Trader) => {
      const { results } = await resultsOnRollupOf(
        holder,
        settingAll(holder, [
          stopLoss(PLACED_TAKE_PROFIT, { kind: EXIT_KIND.takeProfit }),
          stopLoss(PLACED_STOP),
        ]),
        2,
      );
      expect(
        results.map((result) => result.status),
        `seat ${holder.seat}'s pair`,
      ).to.deep.equal([RESULT_STATUS.done, RESULT_STATUS.done]);
      return results.map((result) => result.orderSeq);
    };
    const pooledPair = await atItsReserve(inline, () =>
      atItsReserve(pooled, async () => {
        const full = await Promise.all([inline, pooled].map(homePage));
        expect(
          full.map((page) => page.free - page.reserve),
          "no ordinary claim left on either home page",
        ).to.deep.equal([0, 0]);
        const pairs = [await pairOf(inline), await pairOf(pooled)];
        expect(
          pairs.map((pair) => pair.map((stored) => exitHandleOf(stored))),
          "each exit in its own place, under a new handle",
        ).to.deep.equal(
          places.map((kept) => [
            reissued(kept.takeProfit!),
            reissued(kept.stopLoss!),
          ]),
        );
        expect(
          (await Promise.all([inline, pooled].map(homePage))).map((page) => [
            page.free,
            page.liveExits,
          ]),
          "no slot claimed",
        ).to.deep.equal(full.map((page) => [page.free, page.liveExits]));
        expect(
          [await bucket(inline), (await inThePool(pooled)).exits],
          "each pair lists both exits and no place",
        ).to.deep.equal(
          pairs.map(([profit]) => ({
            head: exitHandleOf(profit),
            count: 2,
            held: 0,
          })),
        );

        const third = await set(inline, stopLoss(PLACED_STOP - 1_000n));
        const nowhere = await set(late, stopLoss(PLACED_STOP));
        expect(
          [
            [third.status, third.code],
            [nowhere.status, nowhere.code],
          ],
          "a third exit, best effort with no ordinary claim above the reserve, and an exit where the seat holds no position",
        ).to.deep.equal([
          [RESULT_STATUS.refused, POOL_RESERVE_ONLY],
          [RESULT_STATUS.refused, EXIT_INVALID],
        ]);

        const [, stop] = pairs[0];
        const cancelled = await cancel(inline, stop);
        expect([cancelled.status, cancelled.cancelled]).to.deep.equal([
          RESULT_STATUS.done,
          1n,
        ]);
        const place = (await homePage(inline)).slots[exitHandleOf(stop)!.slot];
        expect(
          [place.tag, placeholderOf(place)?.kind, place.generation],
          "the stop back in its place, under a new handle",
        ).to.deep.equal([
          SLOT_LIVE,
          EXIT_KIND.stopLoss,
          reissued(exitHandleOf(stop)!).generation,
        ]);
        const again = await cancel(inline, stop);
        expect(
          [again.status, again.code],
          "its handle names nothing after",
        ).to.deep.equal([RESULT_STATUS.refused, EXIT_NOT_FOUND]);
        const reset = await set(inline, stopLoss(PLACED_STOP));
        expect(
          [reset.status, exitHandleOf(reset.orderSeq)],
          "the place takes a stop again, under the next handle",
        ).to.deep.equal([
          RESULT_STATUS.done,
          reissued(reissued(exitHandleOf(stop)!)),
        ]);
        return pairs[1];
      }),
    );

    await closed(counterparty, inline, LIQUIDATED_PAST);
    expect(
      (await bucket(inline)).count,
      "the pair outlives the position",
    ).to.equal(2);
    await reaped(inline);
    expect(
      [await bucket(inline), await ownedSlots(inline)],
      "a reap gives back the pair, and with it both places",
    ).to.deep.equal([
      { head: null, count: 0, held: 0 },
      { positions: 0, exits: 0 },
    ]);

    for (const exit of pooledPair) {
      expect((await cancel(pooled, exit)).cancelled).to.equal(1n);
    }
    expect(
      [(await inThePool(pooled)).exits, await ownedSlots(pooled)],
      "both exits back in their places",
    ).to.deep.equal([await placedList(pooled), { positions: 1, exits: 2 }]);
    await closed(counterparty, pooled, LIQUIDATED_PAST);
    expect(
      [await inThePool(pooled), await ownedSlots(pooled)],
      "the close gives back the body and both places",
    ).to.deep.equal([
      { base: 0n, exits: null, counted: 0 },
      { positions: 0, exits: 0 },
    ]);

    const [unheaped] = OTHERS;
    await freshOthers();
    expect(
      (await orderedOn(counterparty, unheaped, offer(PRICE, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
    expect((await orderedOn(late, unheaped, bid(PRICE, LOTS))).filled).to.equal(
      LOTS,
    );
    await grownForTheLedger(unheaped);
    expect(
      await bucket(late, unheaped),
      "its slot came into use before the market had a heap",
    ).to.deep.equal({ head: null, count: 0, held: 0 });
    const lateStop = () =>
      settingAll(late, [stopLoss(STOP)], POOL_PAGE_NUMBERS, unheaped);
    await atItsReserve(late, async () => {
      const refused = await resultOf(late, lateStop());
      expect(
        [refused.status, refused.code],
        "no place, and no ordinary claim left",
      ).to.deep.equal([RESULT_STATUS.refused, POOL_RESERVE_ONLY]);
      expect(await bucket(late, unheaped), "nothing written").to.deep.equal({
        head: null,
        count: 0,
        held: 0,
      });
    });
    const bestEffort = await resultOf(late, lateStop());
    expect(bestEffort.status, "set once the page has room").to.equal(
      RESULT_STATUS.done,
    );
    const handle = exitHandleOf(bestEffort.orderSeq)!;
    const record = exitRecordOf((await homePage(late)).slots[handle.slot])!;
    expect(
      [record.flags, await bucket(late, unheaped)],
      "a slot of its own, no place: the first stop of a slot that holds none counts as its place",
    ).to.deep.equal([
      EXIT_RECORD_WHOLE | EXIT_RECORD_BELOW | EXIT_RECORD_GUARANTEED,
      { head: handle, count: 1, held: 0 },
    ]);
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
    heapedMarkets.add(BOUND);
    const dealer = await seatedWith(5n * USD);
    const holder = await seatedWith(USD);
    await roomOnHomePage(dealer);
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
    const settingBoundStop: Parameters<typeof attempted>[1] = (
      use,
      clientOrderId,
      expiresAt,
    ) =>
      next.setTrigger(
        {
          ...keyedCall(holder, use, BOUND, clientOrderId, expiresAt),
          riskPages: story.pages,
          poolPages: POOL_PAGE_NUMBERS,
        },
        stopLoss(BOUND_STOP),
      );
    await refuses(
      attempted(holder, settingBoundStop),
      "HeapShort",
      "a market created with attached exits on, its heap as created",
    );
    await grownForTheLedger(BOUND);
    const stop = await resultOf(holder, settingBoundStop);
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
      bundleWaitMs(15),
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

  it("lists to the owner alone, through a client that knows none of them, the eight exits a position holds, each with the handle that cancels or replaces it, measured, the list naming the same accounts and data for none; cancels one by its listed handle, replaces one in its place under a new handle, measured, after which the old one names nothing, and takes all the rest back at once, measured, leaving the position; a position that closed lists none; and no call writes a log line, return data or a permission member", async () => {
    const { maker } = story;
    let gates = await gatesOnChain();
    for (const bit of [NEW_CLAIMS, ATTACHED_EXITS]) {
      if ((gates & bit) !== 0) continue;
      gates |= bit;
      await send(rollup, next.setFeatures(admin.publicKey, gates), admin);
    }
    const entry = ((await riskRowOnChain(G)).mark / G_TICK) * G_TICK;
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, G, entry, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, G, story.pages),
      ],
      admin,
    );
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder, EXIT_LIMIT);
    await bestEffortRoomOnG(EXIT_LIMIT - 2);
    const owner = holder.owner.publicKey;
    const permissions = async () => {
      const read = async (account: PublicKey) =>
        Buffer.from(await throughThePort(permissionPdaFromAccount(account)));
      return {
        view: await read(addresses.view(owner)),
        heap: await read(nextAddresses.heap(G)),
        page: await read(nextAddresses.poolPage(homePageOf(holder.seat))),
      };
    };
    const sealedBefore = await permissions();
    expect(
      [sealedBefore.heap.length, sealedBefore.page.length],
      "the heap and the home page are sealed with no member",
    ).to.deep.equal([SEALED_PERMISSION_LEN, SEALED_PERMISSION_LEN]);
    expect(
      [
        sealedBefore.view.includes(owner.toBuffer()),
        sealedBefore.view.includes(stranger.publicKey.toBuffer()),
      ],
      "the view's permission names its owner",
    ).to.deep.equal([true, false]);
    const fresh = () =>
      new TraderClient(rollup, holder.reader, owner, holder.keys, PROGRAM_ID, {
        push: false,
        computeUnits: MAX_COMPUTE_UNITS,
      });
    const listedNow = async () => {
      const client = fresh();
      try {
        return (await client.listExits(G)).exits;
      } finally {
        client.close();
      }
    };
    const signatures: Record<string, string> = {};
    let built: TransactionInstruction | undefined;
    const listedAs = async (name: string) => {
      const listed = await measured(holder, (use, clientOrderId, expiresAt) => {
        built = listing(holder)(use, clientOrderId, expiresAt);
        return built;
      });
      signatures[name] = listed.signature;
      expect(
        [listed.result.kind, listed.result.status],
        `${name}: the list's result`,
      ).to.deep.equal([EXIT_RESULT_KIND.listExits, RESULT_STATUS.done]);
      const shape = listed.keys
        .slice(1)
        .map((key) => `${key.pubkey.toBase58()} ${key.isWritable ? "w" : "-"}`);
      return { ...listed, shape, dataLength: built!.data.length };
    };

    const none = await listedAs("list_exits_v4, no exit");
    await reportedUnits("list_exits_v4, no exit", none.signature);
    expect(
      exitsOfView(await throughThePort(addresses.view(owner))),
      "a list of none",
    ).to.deep.equal({ marketId: G, exits: [] });

    await bought(maker, holder, LOTS, entry);
    const above = (steps: bigint) => entry + steps * 1_000n;
    const below = (steps: bigint) => entry - steps * 1_000n;
    const takeProfit = (trigger: bigint) =>
      stopLoss(trigger, { kind: EXIT_KIND.takeProfit });
    const eight = [
      takeProfit(above(3n)),
      stopLoss(below(3n)),
      takeProfit(above(4n)),
      stopLoss(below(4n)),
      takeProfit(above(5n)),
      stopLoss(below(5n)),
      takeProfit(above(6n)),
      stopLoss(below(6n)),
    ];
    const set = await resultsOnRollupOf(
      holder,
      settingAll(holder, eight),
      EXIT_LIMIT,
    );
    signatures["set_trigger_v4, eight exits"] = set.signature;
    expect(
      set.results.map((result) => [result.kind, result.status]),
      "eight exits set",
    ).to.deep.equal(
      Array(EXIT_LIMIT).fill([
        TRIGGER_RESULT_KIND.setTrigger,
        RESULT_STATUS.done,
      ]),
    );
    const page = await homePage(holder);
    const expected = set.results
      .map((result, at): ExitLine => {
        const record = exitRecordOf(
          page.slots[exitHandleOf(result.orderSeq)!.slot],
        )!;
        const loss = eight[at].kind === EXIT_KIND.stopLoss;
        return {
          kind: eight[at].kind,
          state: EXIT_VIEW_STATE.armed,
          flags: EXIT_VIEW_FLAG.whole | (loss ? EXIT_VIEW_FLAG.firesBelow : 0),
          shareBps: 0,
          trigger: eight[at].trigger,
          worst: record.worst,
          expiry: 0n,
          parentSeq: 0n,
          lots: 0,
          executed: 0,
          armed: Number(LOTS),
          cum: 0,
          handle: result.orderSeq,
        };
      })
      .sort(byHandle);

    const listed = await listedNow();
    expect(
      [...listed].sort(byHandle),
      "every exit, as only its owner reads it, with its handle",
    ).to.deep.equal(expected);
    for (const reader of [anonymous, await readingAs(stranger)]) {
      expect(
        await reader.getAccountInfo(addresses.view(owner)),
        "nobody but the owner reads the list",
      ).to.equal(null);
    }
    const full = await listedAs("list_exits_v4, eight exits");
    await reportedUnits("list_exits_v4, eight exits", full.signature);
    expect(
      [full.shape, full.dataLength],
      "a list of eight names what a list of none names, with the same data",
    ).to.deep.equal([none.shape, none.dataLength]);
    for (const marketId of await perpsOnChain()) {
      await grownForTheLedger(marketId);
    }
    const open = await gatesOnChain();
    await send(
      rollup,
      next.setFeatures(admin.publicKey, open & ~ATTACHED_EXITS),
      admin,
    );
    try {
      expect(
        [...(await listedNow())].sort(byHandle),
        "the same list with the attached exits switch closed",
      ).to.deep.equal(expected);
    } finally {
      await send(rollup, next.setFeatures(admin.publicKey, open), admin);
    }

    const dropped = listed[listed.length - 1];
    const cancelled = await measured(
      holder,
      cancelling(holder, dropped.handle),
    );
    signatures["cancel_trigger_v4, a listed handle"] = cancelled.signature;
    expect([cancelled.result.status, cancelled.result.code]).to.deep.equal([
      RESULT_STATUS.done,
      0,
    ]);
    const seven = await listedNow();
    expect(
      seven.map((line) => line.handle),
      "the rest in their order",
    ).to.deep.equal(listed.slice(0, -1).map((line) => line.handle));

    const last = seven.length - 1;
    const moved = seven.findIndex(
      (line, at) => line.kind === EXIT_KIND.stopLoss && at !== last,
    );
    const client = fresh();
    const replaced = await client
      .replaceExit(G, seven[moved].handle, stopLoss(below(7n)))
      .finally(() => client.close());
    expect(
      [replaced.kind, replaced.status, replaced.code],
      "the replacement's result",
    ).to.deep.equal([EXIT_RESULT_KIND.replaceTrigger, RESULT_STATUS.done, 0]);
    expect(replaced.orderSeq, "under a new handle").to.not.equal(
      seven[moved].handle,
    );
    const worst = await measured(
      holder,
      replacing(
        holder,
        seven[last].handle,
        stopLoss(
          seven[last].kind === EXIT_KIND.stopLoss ? below(8n) : above(8n),
          { kind: seven[last].kind },
        ),
      ),
    );
    await reportedUnits(
      "replace_trigger_v4, the last of seven exits",
      worst.signature,
    );
    signatures["replace_trigger_v4, the last of seven"] = worst.signature;
    expect([worst.result.status, worst.result.code]).to.deep.equal([
      RESULT_STATUS.done,
      0,
    ]);
    const after = await listedNow();
    expect(
      after.map((line) => line.handle),
      "each replacement in the place of the exit it replaced",
    ).to.deep.equal(
      seven.map((line, at) =>
        at === moved
          ? replaced.orderSeq
          : at === last
            ? worst.result.orderSeq
            : line.handle,
      ),
    );
    expect(after[moved].trigger).to.equal(below(7n));
    const stale = await resultOf(
      holder,
      cancelling(holder, seven[moved].handle),
    );
    expect(
      [stale.status, stale.code],
      "the replaced handle names nothing",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_NOT_FOUND]);

    const all = await measured(holder, cancellingAll(holder));
    await reportedUnits("cancel_exits_v4, seven exits", all.signature);
    signatures["cancel_exits_v4, seven exits"] = all.signature;
    expect(
      [all.result.kind, all.result.status, all.result.cancelled],
      "every exit taken back",
    ).to.deep.equal([EXIT_RESULT_KIND.cancelExits, RESULT_STATUS.done, 7n]);
    expect(await listedNow(), "none left").to.deep.equal([]);
    expect((await held(holder)).base, "the position stays").to.equal(LOTS);

    await pairSet(holder, above(3n), below(3n));
    expect(await listedNow()).to.have.length(2);
    await closed(maker, holder, entry);
    expect(
      await listedNow(),
      "a position that closed lists none, though its records wait for a reap",
    ).to.deep.equal([]);
    await reaped(holder);

    for (const [name, signature] of Object.entries(signatures)) {
      const shown = await rollup.getTransaction(signature, {
        commitment: "confirmed",
        maxSupportedTransactionVersion: 0,
      });
      const logs = shown?.meta?.logMessages;
      expect(logs, `${name}: its logs`).to.not.equal(undefined);
      expect(
        logs!.filter((line) => !RUNTIME_LOG.test(line)),
        `${name}: no log line and no return data, only the runtime's own lines`,
      ).to.deep.equal([]);
    }
    expect(await permissions(), "no permission gained a member").to.deep.equal(
      sealedBefore,
    );
  });

  it("names G's heap last on every order of G, refuses one without it as a market mismatch before the book is read, against a resting bid with exits and one without, and lets a reduce-only order of that seat reach matching", async function () {
    this.timeout(600_000);
    const { maker } = story;
    await clearedOnG(maker);
    const price = ((await riskRowOnChain(G)).mark / G_TICK) * G_TICK;
    const carrier = await seatedWith(2n * USD);
    const plain = await seatedWith(2n * USD);
    const seller = await seatedWith(2n * USD);
    await roomOnHomePage(carrier);
    await bought(maker, seller, LOTS, price);
    const under = price - G_TICK;
    const onG = (trader: Trader, sample: OrderInput, exits: ExitSpec[] = []) =>
      ((use, clientOrderId, expiresAt) =>
        next.placeOrder(
          {
            ...keyedCall(trader, use, G, clientOrderId, expiresAt),
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
          },
          sample,
          exits,
        )) as Parameters<typeof resultsOnRollupOf>[1];
    const withoutHeap =
      (build: Parameters<typeof resultsOnRollupOf>[1]) =>
      (...call: Parameters<Parameters<typeof resultsOnRollupOf>[1]>) => {
        const built = build(...call);
        expect(built.keys.at(-1)?.pubkey.toBase58()).to.equal(
          nextAddresses.heap(G).toBase58(),
        );
        return new TransactionInstruction({
          programId: built.programId,
          keys: built.keys.slice(0, -1),
          data: built.data,
        });
      };
    const stop = stopLoss(under - 2n * G_TICK);
    await resultsOnRollupOf(
      carrier,
      onG(carrier, restingBid(under, 1n), [stop]),
      2,
    );
    for (const resting of ["with exits", "without exits"]) {
      if (resting === "without exits") {
        await clearedOnG(carrier);
        expect(
          (await ordered(plain, restingBid(under, 1n))).status,
          "a bid that carries none",
        ).to.equal(RESULT_STATUS.rested);
      }
      const before = await throughThePort(addresses.book(G));
      await refuses(
        resultOf(seller, withoutHeap(onG(seller, reduceOnlySell(under, 1n)))),
        "MarketMismatch",
        `an order without the heap, the resting bid ${resting}`,
      );
      expect(
        await throughThePort(addresses.book(G)),
        "the book as it was",
      ).to.deep.equal(before);
    }
    const sold = await ordered(seller, reduceOnlySell(under, 1n));
    expect(sold.filled, "a reduce-only order reaches matching").to.equal(1n);
    await clearedOnG(plain);
    await clearedOnG(carrier);
    await reaped(carrier);
  });

  it("fires a stop on a reduce-only market through a wall of every bid four flat seats may rest, which a fill could only open: each attempt the wall stops removes the first ten it held back, filling nothing, nobody rests them again, and the seventh attempt fills the reducing bid behind them at its own price, measured", async function () {
    this.timeout(1_800_000);
    const { maker } = story;
    await clearedOnG(maker);
    const mark = ((await riskRowOnChain(G)).mark / G_TICK) * G_TICK;
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, G, mark, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, G, story.pages),
      ],
      admin,
    );
    await updating(G, { minNotional: ONE_LOT_NOTIONAL });
    const stop = mark - 5n * G_TICK;
    const fall = stop - G_TICK;
    const holder = await seatedWith(2n * USD);
    await roomOnHomePage(holder);
    await bought(maker, holder, LOTS, mark);
    const placed = await set(holder, stopLoss(stop, { worst: fall - G_TICK }));
    expect(placed.status).to.equal(RESULT_STATUS.done);
    const { slot } = exitHandleOf(placed.orderSeq)!;
    const retryTime = async () =>
      exitRecordOf((await homePage(holder)).slots[slot])!.nextAttempt;
    const reducer = await seatedWith(2n * USD);
    await sold(maker, reducer, 1n, mark);
    expect(
      (await ordered(reducer, restingBid(fall, 1n))).status,
      "a short seat's bid behind the wall, which a fill shrinks",
    ).to.equal(RESULT_STATUS.rested);
    const walls: Trader[] = [];
    for (let at = 0; at < WALL_SEATS; at += 1) {
      const wall = await seatedWith(USD);
      for (let bid = 0; bid < MAX_OPEN_ORDERS; bid += 1) {
        expect(
          (await ordered(wall, restingBid(stop, 1n))).status,
          `flat seat ${at}, bid ${bid}`,
        ).to.equal(RESULT_STATUS.rested);
      }
      walls.push(wall);
    }
    const wallBids = async () =>
      (await Promise.all(walls.map((wall) => held(wall)))).reduce(
        (sum, position) => sum + position.openBidLots,
        0n,
      );
    const wall = WALL_SEATS * MAX_OPEN_ORDERS;
    expect(await wallBids()).to.equal(BigInt(wall));

    await walkedTo(G, fall);
    await restricting(G, MARKET_STATUS.reduceOnly);
    try {
      await refuses(
        ordered(walls[0], restingBid(stop, 1n)),
        "MarketReduceOnly",
        "no bid of the wall rests again while the market is reduce-only",
      );
      const stopped = Math.ceil(
        (wall - FIRED_ORDER_PASSES) / FIRED_ORDER_REMOVALS,
      );
      const passedAtTheFill = wall - stopped * FIRED_ORDER_REMOVALS;
      for (let attempt = 1; attempt <= stopped + 1; attempt += 1) {
        await movedTo(G, fall);
        const signature = await fired(1);
        const label =
          attempt === 1
            ? `fire_triggers_v4 of one stop on a reduce-only market, its order walking past ${wall} bids of ${WALL_SEATS} flat seats and removing ${FIRED_ORDER_REMOVALS} of them, filling nothing`
            : `fire_triggers_v4 of one stop on a reduce-only market, its order walking past ${passedAtTheFill} bids of flat seats and filling the bid behind them, leaving them`;
        if (attempt === 1 || attempt === stopped + 1) {
          await reportedUnits(label, signature);
        }
        if (attempt <= stopped) {
          expect(
            [(await held(holder)).base, await wallBids()],
            `attempt ${attempt}: nothing filled and the first ten it held back are gone`,
          ).to.deep.equal([
            LOTS,
            BigInt(wall - attempt * FIRED_ORDER_REMOVALS),
          ]);
          const due = await retryTime();
          await until(
            async () => BigInt(await rollupNow()) >= due,
            `the stop's retry time after attempt ${attempt}`,
          );
        }
      }
      expect(
        [(await held(holder)).base, (await held(reducer)).base],
        "the reducing bid behind the wall fills, and the short is flat",
      ).to.deep.equal([LOTS - 1n, 0n]);
      expect(
        await wallBids(),
        "the bids it passed before that fill stay",
      ).to.equal(BigInt(passedAtTheFill));
      for (const seat of walls) {
        expect((await held(seat)).base, "no flat seat was opened").to.equal(0n);
      }
    } finally {
      await send(
        rollup,
        next.resumeMarket(admin.publicKey, G, story.pages),
        admin,
      );
    }
    for (const seat of walls) await clearedOnG(seat);
    expect(await wallBids()).to.equal(0n);
    expect((await ordered(maker, restingBid(fall, LOTS - 1n))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect(
      (await ordered(holder, reduceOnlySell(fall, LOTS - 1n))).filled,
      "the rest of the position closes",
    ).to.equal(LOTS - 1n);
    await reaped(holder);
    await updating(G, { minNotional: perpMarket().limits.minNotional });
  });

  it(`measures an order carrying eight exits from a seat whose stop loss and take profit rode on a bid it cancelled with nothing filled, against a side of ${ORDERS_PER_SIDE} bids: the order finds by price that the bid is gone, releases both exits before it runs and sets its eight, and costs at most the bound on those searches and releases more than the same order from a seat with no exit`, async function () {
    this.timeout(3_600_000);
    const { maker } = story;
    let gates = await gatesOnChain();
    for (const bit of [NEW_CLAIMS, ATTACHED_EXITS]) {
      if ((gates & bit) !== 0) continue;
      gates |= bit;
      await send(rollup, next.setFeatures(admin.publicKey, gates), admin);
    }
    await clearedOnG(maker);
    const entry = ((await riskRowOnChain(G)).mark / G_TICK) * G_TICK;
    const pricedAtEntry = async () =>
      send(
        rollup,
        [
          next.resetPrice(admin.publicKey, G, entry, BigInt(await rollupNow())),
          next.resumeMarket(admin.publicKey, G, story.pages),
        ],
        admin,
      );
    await pricedAtEntry();
    await updating(G, { minNotional: ONE_LOT_NOTIONAL });
    const above = (steps: bigint) => entry + steps * 1_000n;
    const below = (steps: bigint) => entry - steps * 1_000n;
    const takeProfit = (trigger: bigint) =>
      stopLoss(trigger, { kind: EXIT_KIND.takeProfit });
    const quarter = (trigger: bigint) =>
      stopLoss(trigger, {
        kind: EXIT_KIND.takeProfit,
        flags: 0,
        shareBps: 2_500,
      });
    const eight = () => [
      quarter(above(3n)),
      stopLoss(below(3n)),
      quarter(above(4n)),
      stopLoss(below(4n)),
      quarter(above(5n)),
      stopLoss(below(5n)),
      quarter(above(6n)),
      stopLoss(below(6n)),
    ];
    const onG =
      (
        seat: Trader,
        sample: OrderInput,
        exits: ExitSpec[],
      ): Parameters<typeof resultsOnRollupOf>[1] =>
      (use, clientOrderId, expiresAt) =>
        next.placeOrder(
          {
            ...keyedCall(seat, use, G, clientOrderId, expiresAt),
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
          },
          sample,
          exits,
        );

    const holder = await seatedWith(4n * USD);
    const plain = await seatedWith(4n * USD);
    for (const seat of [holder, plain]) {
      await roomOnHomePage(seat, EXIT_LIMIT);
      await bought(maker, seat, LOTS, entry);
    }
    const parent = await resultsOnRollupOf(
      holder,
      onG(holder, restingBid(entry - PARENT_TICKS_UNDER * G_TICK, LOTS), [
        stopLoss(below(2n)),
        takeProfit(above(2n)),
      ]),
      3,
    );
    expect(
      parent.results.map((result) => result.status),
      "the bid rests, both its exits waiting on it",
    ).to.deep.equal([
      RESULT_STATUS.rested,
      RESULT_STATUS.done,
      RESULT_STATUS.done,
    ]);
    await clearedOnG(holder);
    expect(
      [(await held(holder)).openBidLots, (await bucket(holder)).count],
      "the bid is gone and both its exits wait for a reap",
    ).to.deep.equal([0n, 2]);

    const wallBid = entry - WALL_TICKS_UNDER * G_TICK;
    const walls: Trader[] = [];
    for (let at = 0; at < ORDERS_PER_SIDE / MAX_OPEN_ORDERS; at += 1) {
      walls.push(await seatedWith(USD));
    }
    await inBatches(walls, WALL_BATCH, async (wall) => {
      for (let bid = 0; bid < MAX_OPEN_ORDERS; bid += 1) {
        const { status } = await ordered(wall, restingBid(wallBid, 1n));
        if (status === RESULT_STATUS.remainderCancelledBookFull) return;
        expect(status, `seat ${wall.seat}, bid ${bid}`).to.equal(
          RESULT_STATUS.rested,
        );
      }
    });
    expect(
      (await ordered(maker, restingBid(wallBid, 1n))).status,
      "the side of bids is full",
    ).to.equal(RESULT_STATUS.remainderCancelledBookFull);
    await grownForTheLedger(G);
    await bestEffortRoomOnG(2 * (EXIT_LIMIT - 2));
    await pricedAtEntry();

    const measuredOrder = async (seat: Trader, label: string) => {
      expect(
        (await ordered(maker, offer(entry, LOTS))).status,
        `${label}: the offer`,
      ).to.equal(RESULT_STATUS.rested);
      const placed = await resultsOnRollupOf(
        seat,
        onG(seat, bid(entry, LOTS), eight()),
        1 + EXIT_LIMIT,
      );
      expect(
        placed.results.map((result) => [result.kind, result.status]),
        `${label}: the order fills and sets eight exits`,
      ).to.deep.equal([
        [RESULT_KIND.place, RESULT_STATUS.filled],
        ...Array(EXIT_LIMIT).fill([
          TRIGGER_RESULT_KIND.setTrigger,
          RESULT_STATUS.done,
        ]),
      ]);
      await reportedUnits(label, placed.signature);
      return computeUnits(placed.signature);
    };
    const none = await measuredOrder(
      plain,
      `place_order_v4 with eight exits on a position, against a side of ${ORDERS_PER_SIDE} bids, its seat holding no exit`,
    );
    const looked = await measuredOrder(
      holder,
      `place_order_v4 with eight exits on a position whose two exits rode on a bid it cancelled, searched for by price on a side of ${ORDERS_PER_SIDE} bids`,
    );
    expect(
      (await bucket(holder)).count,
      "both exits released before the order ran, and its eight set",
    ).to.equal(EXIT_LIMIT);
    console.log(
      `      the searches and the releases: ${looked - none} units, at most ${LOOKS_AND_RELEASES}`,
    );
    expect(looked - none).to.be.at.most(LOOKS_AND_RELEASES);
    expect(looked).to.be.below(MAX_COMPUTE_UNITS);

    await inBatches(walls, WALL_BATCH, async (wall) => {
      await clearedOnG(wall);
    });
    for (const seat of [holder, plain]) {
      await closed(maker, seat, entry);
      await closed(maker, seat, entry);
      await reaped(seat);
      expect((await held(seat)).base, "the position is closed").to.equal(0n);
    }
    await updating(G, { minNotional: perpMarket().limits.minNotional });
  });
});
