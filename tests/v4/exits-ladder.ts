/**
 * Up to eight exits a position, and exits sent with the order, on the next layout
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, sections 7.4 and 12, and
 * docs/next-layout/07-orders-seats-and-trader-calls.md, section 3.2). With attached
 * exits open again on G, an order that fills at once carries its take profit and its stop
 * loss in one transaction, and both arm on the lots it opened, in the places its position
 * claimed. A position ladders out through three take profits of fixed shares and keeps
 * five stop losses beside them: the six beyond its pair are best effort, each a slot of
 * its own and one of the heap's best-effort records, and a ninth exit is refused; the take
 * profits fill one by one as the mark rises past each, and the one that closes the position
 * takes every other exit with it in the same pass. A resting order's exits arm as it fills
 * and keep the part filled once the rest is cancelled, and the exits of orders that never
 * fill, cancelled or expired, cost the heap nothing once reaped. Exits on a reduce-only
 * order, on an order against the position or while attached exits is closed are refused.
 * The helper sends eight exits beside an order in one rollup transaction, and for a
 * base-chain packet splits them into the order with what fits and sets of the rest, which
 * arm all eight. The admin alone audits the heap, a range at a time. Runs after the take
 * profit and stop loss stories, on their market G, and closes attached exits again at the
 * end.
 */
import { expect } from "chai";
import {
  ComputeBudgetProgram,
  Keypair,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  ATTACHED_EXITS,
  AUDIT_RANGE_MAX,
  EXIT_KIND,
  EXIT_LIMIT,
  EXIT_RECORD_BELOW,
  EXIT_RECORD_GUARANTEED,
  EXIT_RECORD_PARENT_DONE,
  EXIT_RECORD_PLACE,
  HEAP_REGION,
  MAX_COMPUTE_UNITS,
  MAX_FIRES_PER_PASS,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  RESULT_KIND,
  RESULT_STATUS,
  SIDE,
  TRIGGER_RESULT_KIND,
  auditHeap,
  decodeHeap,
  exitHandleOf,
  exitParentOf,
  exitRecordOf,
  heapBestEffortOf,
  orderWithExits,
  randomClientOrderId,
  transactionBytes,
  type ExitSpec,
  type OrderInput,
  type OrderResult,
  type PlaceOrderV4Call,
} from "../../sdk/dist/index.js";
import {
  admin,
  rollup,
  rollupNow,
  send,
  throughThePort,
  until,
} from "../support";
import {
  USD,
  order,
  refuses,
  soon,
  stranger,
  type Trader,
} from "../orderbook/world";
import { bid, offer, reportedUnits, writableWithPayer } from "./markets";
import {
  G,
  LOTS,
  PRICE,
  bought,
  closed,
  clearedOnG,
  fired,
  grownForTheLedger,
  homePage,
  ledgerSeats,
  ordered,
  perpsOnChain,
  reaped,
  reduceOnlySell,
  restingBid,
  resultsFor,
  roomOnHomePage,
  sentOnRollup,
  settingAll,
  stopLoss,
  story,
} from "./protection-support";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  resultOf,
  walkedTo,
  type KeyedBuild,
} from "./tracer";

/**
 * A position that ladders out through three take profits of three, three and four tenths,
 * each of them at least G's smallest order near these prices (seven lots at 152,000).
 */
const LADDER_LOTS = 30n;
const LADDER = [152_000n, 153_000n, 154_000n];
const LADDER_SHARES = [3_000, 3_000, 4_000];
const LADDER_FILLS = [9n, 9n, 12n];
/** Five stop losses under the mark, each of the whole position. */
const STOPS = [148_000n, 147_500n, 147_000n, 146_500n, 146_000n];
/** A pair's take profit, over every price the ladder walks to, and its stop loss. */
const TAKE = 155_500n;
const STOP = 147_000n;
/** A resting bid under the mark, the lots a maker sells into it, and the smallest order. */
const RESTING = 149_000n;
const MAKER_FILL = 8n;
const SMALLEST = 8n;
/** How long the expiring order rests. */
const EXPIRES_IN = 5n;
/** What the program answers a refused exit with. */
const EXIT_LIMIT_CODE = 204;
const EXIT_ON_CLOSING_ORDER = 209;
/** The bytes a base-chain node accepts. */
const PACKET = 1_232;

type Keyed = Parameters<KeyedBuild>;

const secret = () => order(SIDE.bid, ORDER_TYPE.limit, 1n, 1n).secret;
const wholeStop = (trigger: bigint): ExitSpec => stopLoss(trigger);
const wholeTake = (trigger: bigint): ExitSpec =>
  stopLoss(trigger, { kind: EXIT_KIND.takeProfit });
const takeShare = (trigger: bigint, shareBps: number): ExitSpec => ({
  kind: EXIT_KIND.takeProfit,
  flags: 0,
  shareBps,
  trigger,
  secret: secret(),
});
const ladder = (): ExitSpec[] => [
  ...LADDER.map((trigger, at) => takeShare(trigger, LADDER_SHARES[at])),
  ...STOPS.map(wholeStop),
];

const budget = () =>
  ComputeBudgetProgram.setComputeUnitLimit({ units: MAX_COMPUTE_UNITS });

/** The call of an order key on G, naming every perp market's page and the pool. */
const callOnG = (trader: Trader, ...keyed: Keyed): PlaceOrderV4Call => ({
  ...keyedCall(trader, keyed[0], G, keyed[1], keyed[2]),
  riskPages: story.pages,
  poolPages: POOL_PAGE_NUMBERS,
});

/** A call of the same accounts with keys no view holds, which sizes a transaction as well as any. */
const shapeOnG = (): PlaceOrderV4Call => ({
  orderKey: Keypair.generate().publicKey,
  owner: Keypair.generate().publicKey,
  expiresAt: soon(),
  replacement: Keypair.generate().publicKey,
  clientOrderId: 0n,
  marketId: G,
  riskPages: story.pages,
  poolPages: POOL_PAGE_NUMBERS,
});

/** `sample` on G by `trader`, carrying `exits`. */
const placingWith =
  (trader: Trader, sample: OrderInput, exits: ExitSpec[]) =>
  (...keyed: Keyed) =>
    next.placeOrder(callOnG(trader, ...keyed), sample, exits);

/**
 * Sends what `build` makes of one of `trader`'s order keys as one rollup transaction,
 * which may be larger than a base-chain packet, after `first`, a compute budget unless
 * told otherwise, and returns the call's client id.
 */
async function sentWithKey(
  trader: Trader,
  build: (...keyed: Keyed) => TransactionInstruction | TransactionInstruction[],
  first: TransactionInstruction[] = [budget()],
  measuredAs?: string,
): Promise<bigint> {
  const use = trader.keys.take();
  const clientOrderId = randomClientOrderId();
  try {
    const instructions = [...first, build(use, clientOrderId, soon())].flat();
    const signature = await sentOnRollup(instructions, use.keypair, []);
    trader.keys.confirm(use);
    if (measuredAs) {
      const writable = writableWithPayer(instructions, use.keypair.publicKey);
      await reportedUnits(
        `${measuredAs}, ${writable} writable, ${transactionBytes(instructions, use.keypair.publicKey)} bytes`,
        signature,
      );
    }
    return clientOrderId;
  } catch (error) {
    trader.keys.release(use);
    throw error;
  }
}

/** G's heap: its records, its best-effort count, its capacity and its regions' lengths. */
async function heapOfG() {
  const data = await throughThePort(nextAddresses.heap(G));
  const { records, capacity, lengths } = decodeHeap(data);
  return { records, bestEffort: heapBestEffortOf(data), capacity, lengths };
}

/** Grows G's heap until `wanted` more best-effort records fit beside two entries a ledger seat. */
async function bestEffortRoom(wanted: number) {
  const seats = await ledgerSeats();
  for (;;) {
    const { capacity, bestEffort } = await heapOfG();
    if (capacity - 2 * seats - bestEffort >= wanted) return;
    await send(rollup, next.growHeap(admin.publicKey, G), admin);
  }
}

/** The exit records `trader` owns on its home page. */
async function recordsOf(trader: Trader) {
  const { slots } = await homePage(trader);
  return slots
    .filter((slot) => slot.ownerSeat === trader.seat)
    .flatMap((slot) => {
      const record = exitRecordOf(slot);
      return record ? [{ record, parent: exitParentOf(slot) }] : [];
    });
}

/** The record a set's result names. */
async function recordAt(trader: Trader, stored: bigint) {
  const handle = exitHandleOf(stored);
  expect(handle, "a set names a handle").to.not.equal(null);
  const slot = (await homePage(trader)).slots[handle!.slot];
  return { record: exitRecordOf(slot)!, parent: exitParentOf(slot) };
}

/** Every result `trader`'s calls `ids` wrote, once there are `count` of them. */
const resultsOfAll = (trader: Trader, ids: bigint[], count: number) =>
  until(async () => {
    const found = (await trader.client.view()).results.filter((result) =>
      ids.includes(result.clientOrderId),
    );
    return found.length === count && found;
  }, `${count} results`);

/** Sets attached exits on or off, the one bit, with every perp market's heap grown for the ledger first. */
async function attachedExits(open: boolean) {
  if (open) {
    for (const marketId of await perpsOnChain()) {
      await grownForTheLedger(marketId);
    }
  }
  const gates = await gatesOnChain();
  await send(
    rollup,
    next.setFeatures(
      admin.publicKey,
      open ? gates | ATTACHED_EXITS : gates & ~ATTACHED_EXITS,
    ),
    admin,
  );
}

describe("eight exits a position, and exits sent with the order", () => {
  let maker: Trader;

  before(async () => {
    await attachedExits(true);
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, G, PRICE, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, G, story.pages),
      ],
      admin,
    );
    maker = await seatedWith(20n * USD);
    await roomOnHomePage(maker);
  });

  after(async () => {
    await attachedExits(false);
  });

  it("carries a take profit and a stop loss on an order that fills at once, in one transaction: the order's result comes first, and both arm on the lots it opened, each in a place its position claimed", async () => {
    const holder = await seatedWith(2n * USD);
    await roomOnHomePage(holder);
    expect((await ordered(maker, offer(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const before = await heapOfG();

    const id = await sentWithKey(
      holder,
      placingWith(holder, bid(PRICE, LOTS), [wholeTake(TAKE), wholeStop(STOP)]),
    );
    const [placed, ...sets] = await resultsFor(holder, id, 3);
    expect(
      [placed.kind, placed.status, placed.filled],
      "the order filled",
    ).to.deep.equal([RESULT_KIND.place, RESULT_STATUS.filled, LOTS]);
    expect(
      sets.map((result) => [result.kind, result.status]),
      "one result an exit, after the order's",
    ).to.deep.equal([
      [TRIGGER_RESULT_KIND.setTrigger, RESULT_STATUS.done],
      [TRIGGER_RESULT_KIND.setTrigger, RESULT_STATUS.done],
    ]);
    const [profit, loss] = await Promise.all(
      sets.map((result) => recordAt(holder, result.orderSeq)),
    );
    expect(
      [profit.record.kind, profit.record.flags, profit.record.shareBps],
      "the take profit covers all the order filled, and its order is done",
    ).to.deep.equal([
      EXIT_KIND.takeProfit,
      EXIT_RECORD_PLACE | EXIT_RECORD_PARENT_DONE,
      10_000,
    ]);
    expect([loss.record.kind, loss.record.flags]).to.deep.equal([
      EXIT_KIND.stopLoss,
      EXIT_RECORD_BELOW | EXIT_RECORD_PLACE | EXIT_RECORD_PARENT_DONE,
    ]);
    expect(
      [profit.parent, loss.parent],
      "each covers the lots the order opened",
    ).to.deep.equal([
      { orderSeq: 0n, filled: Number(LOTS) },
      { orderSeq: 0n, filled: Number(LOTS) },
    ]);
    const after = await heapOfG();
    expect(
      [after.records - before.records, after.bestEffort - before.bestEffort],
      "two heap entries, neither best effort",
    ).to.deep.equal([2, 0]);
  });

  it("ladders out a position through three take profits of fixed shares beside five stop losses, eight exits of which the six beyond its pair are best effort, refuses a ninth, fills each take profit as the mark rises past it, and lets the one that closes the position take every other exit with it", async () => {
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder, EXIT_LIMIT);
    await bestEffortRoom(EXIT_LIMIT - 2);
    expect((await ordered(maker, offer(PRICE, LADDER_LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const before = await heapOfG();

    await refuses(
      sentWithKey(
        holder,
        placingWith(holder, bid(PRICE, LADDER_LOTS), [
          ...ladder(),
          wholeStop(145_500n),
        ]),
      ),
      "ExitLimit",
      "a ninth exit rides on no order",
    );
    const id = await sentWithKey(
      holder,
      placingWith(holder, bid(PRICE, LADDER_LOTS), ladder()),
      undefined,
      "place_order_v4 that fills at once with eight exits",
    );
    const [placed, ...sets] = await resultsFor(holder, id, 1 + EXIT_LIMIT);
    expect(placed.filled).to.equal(LADDER_LOTS);
    expect(
      sets.map((result) => result.status),
      "all eight set",
    ).to.deep.equal(Array(EXIT_LIMIT).fill(RESULT_STATUS.done));
    const records = await recordsOf(holder);
    const flagged = (flag: number) =>
      records.filter(({ record }) => record.flags & flag).length;
    expect(
      [
        records.length,
        flagged(EXIT_RECORD_PLACE),
        flagged(EXIT_RECORD_GUARANTEED),
      ],
      "the pair in its places, the six others in slots of their own",
    ).to.deep.equal([EXIT_LIMIT, 2, 0]);
    const armed = await heapOfG();
    expect(
      [armed.records - before.records, armed.bestEffort - before.bestEffort],
      "eight heap entries, six of them best effort",
    ).to.deep.equal([EXIT_LIMIT, EXIT_LIMIT - 2]);

    const ninth = await resultOf(
      holder,
      settingAll(holder, [wholeStop(145_500n)]),
    );
    expect(
      [ninth.status, ninth.code],
      "a ninth exit, as a result only the owner reads",
    ).to.deep.equal([RESULT_STATUS.refused, EXIT_LIMIT_CODE]);
    expect(await heapOfG(), "nothing changed").to.deep.equal(armed);

    let left = LADDER_LOTS;
    for (const [at, trigger] of LADDER.entries()) {
      await walkedTo(G, trigger);
      expect(
        (await ordered(maker, restingBid(trigger, LADDER_FILLS[at]))).status,
      ).to.equal(RESULT_STATUS.rested);
      await fired(MAX_FIRES_PER_PASS);
      left -= LADDER_FILLS[at];
      expect(
        (await recordsOf(holder)).length,
        `the exits left after the take profit at ${trigger}`,
      ).to.equal(left === 0n ? 0 : EXIT_LIMIT - 1 - at);
    }
    expect(
      await heapOfG(),
      "the close took the five stops with it, in the same pass",
    ).to.deep.include({
      records: before.records,
      bestEffort: before.bestEffort,
    });
    await walkedTo(G, PRICE);
  });

  it("sets eight whole exits on an open position in one call, measured, a record each, and gives every one back to a reap once the position closes", async () => {
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder, EXIT_LIMIT);
    await bestEffortRoom(EXIT_LIMIT - 2);
    await bought(maker, holder, LOTS, PRICE);
    const before = await heapOfG();
    const eight = [...LADDER.map(wholeTake), ...STOPS.map(wholeStop)];
    expect(eight).to.have.length(EXIT_LIMIT);

    const id = await sentWithKey(
      holder,
      settingAll(holder, eight),
      undefined,
      "set_trigger_v4, eight exits on an open position",
    );
    const sets = await resultsFor(holder, id, EXIT_LIMIT);
    expect(
      sets.map((result) => result.status),
      "all eight set",
    ).to.deep.equal(Array(EXIT_LIMIT).fill(RESULT_STATUS.done));
    expect((await heapOfG()).records, "a record each").to.equal(
      before.records + EXIT_LIMIT,
    );

    await closed(maker, holder, PRICE);
    await reaped(holder);
    expect(await heapOfG(), "the reap gives every record back").to.deep.include(
      {
        records: before.records,
        bestEffort: before.bestEffort,
      },
    );
  });

  it("arms a resting order's exits as it fills and keeps them on the part filled once the rest is cancelled; the exits of orders that never fill, one cancelled and one expired, cost the heap nothing once reaped", async () => {
    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder);
    await bought(maker, holder, LOTS, PRICE);
    const before = await heapOfG();

    const id = await sentWithKey(
      holder,
      placingWith(holder, restingBid(RESTING, 2n * LOTS), [
        wholeStop(STOP),
        wholeTake(TAKE),
      ]),
    );
    const [rested, ...sets] = await resultsFor(holder, id, 3);
    expect([rested.status, rested.filled]).to.deep.equal([
      RESULT_STATUS.rested,
      0n,
    ]);
    const waiting = await Promise.all(
      sets.map((result) => recordAt(holder, result.orderSeq)),
    );
    expect(
      waiting.map(({ parent, record }) => [
        parent,
        record.flags & EXIT_RECORD_PARENT_DONE,
      ]),
      "both wait on the resting order",
    ).to.deep.equal([
      [{ orderSeq: rested.orderSeq, filled: 0 }, 0],
      [{ orderSeq: rested.orderSeq, filled: 0 }, 0],
    ]);

    const sold = await ordered(
      maker,
      order(SIDE.ask, ORDER_TYPE.immediateOrCancel, RESTING, MAKER_FILL),
    );
    expect(sold.filled, "the maker sells into the resting bid").to.equal(
      MAKER_FILL,
    );
    const filled = await Promise.all(
      sets.map((result) => recordAt(holder, result.orderSeq)),
    );
    expect(
      filled.map(({ parent }) => parent?.filled),
      "a maker fill arms its part",
    ).to.deep.equal([Number(MAKER_FILL), Number(MAKER_FILL)]);
    await clearedOnG(holder);
    await reaped(holder);
    expect(
      (await heapOfG()).records - before.records,
      "the part filled keeps both once the rest is gone",
    ).to.equal(2);

    const never = await seatedWith(4n * USD);
    await roomOnHomePage(never);
    await bought(maker, never, LOTS, PRICE);
    const unfilled = await heapOfG();
    const cancelledId = await sentWithKey(
      never,
      placingWith(never, restingBid(RESTING, SMALLEST), [wholeStop(STOP)]),
    );
    expect((await resultsFor(never, cancelledId, 2))[0].status).to.equal(
      RESULT_STATUS.rested,
    );
    await clearedOnG(never);
    const expiry = BigInt(await rollupNow()) + EXPIRES_IN;
    const expiringId = await sentWithKey(
      never,
      placingWith(never, { ...restingBid(RESTING, SMALLEST), expiry }, [
        wholeStop(STOP),
      ]),
    );
    expect((await resultsFor(never, expiringId, 2))[0].status).to.equal(
      RESULT_STATUS.rested,
    );
    await until(
      async () => BigInt(await rollupNow()) > expiry,
      "the resting order to expire",
    );
    await reaped(never);
    expect(
      await heapOfG(),
      "nothing lasting from orders that never filled",
    ).to.deep.include({
      records: unfilled.records,
      bestEffort: unfilled.bestEffort,
    });
  });

  it("refuses exits on a reduce-only order and while attached exits is closed, fails take profits of more than the order fills, and refuses as a result only the owner reads, changing nothing, exits on an order against the position", async () => {
    const holder = await seatedWith(2n * USD);
    await roomOnHomePage(holder);
    await bought(maker, holder, LOTS, PRICE);
    const before = await heapOfG();

    await refuses(
      sentWithKey(
        holder,
        placingWith(holder, reduceOnlySell(PRICE, LOTS), [wholeStop(STOP)]),
      ),
      "InvalidOrderFlags",
      "a reduce-only order carries no exits",
    );
    await refuses(
      sentWithKey(
        holder,
        placingWith(holder, bid(PRICE, LOTS), [
          takeShare(TAKE, 6_000),
          takeShare(TAKE + 1_000n, 6_000),
        ]),
      ),
      "ExitInvalid",
      "take profits of more than all the order fills",
    );
    const against = await sentWithKey(
      holder,
      placingWith(
        holder,
        order(SIDE.ask, ORDER_TYPE.immediateOrCancel, PRICE, LOTS),
        [wholeStop(TAKE)],
      ),
    );
    const [refused] = await resultsFor(holder, against, 1);
    expect(
      [refused.kind, refused.status, refused.code],
      "an order against the position carries no exits",
    ).to.deep.equal([
      RESULT_KIND.place,
      RESULT_STATUS.refused,
      EXIT_ON_CLOSING_ORDER,
    ]);
    expect(await heapOfG(), "nothing changed").to.deep.equal(before);

    await attachedExits(false);
    try {
      await refuses(
        sentWithKey(
          holder,
          placingWith(holder, bid(PRICE, LOTS), [wholeStop(STOP)]),
        ),
        "FeatureGateClosed",
      );
    } finally {
      await attachedExits(true);
    }
  });

  it("sends eight exits beside an order in one rollup transaction; for a base-chain packet it sends the order with what fits, the pair first, and sets of the rest, which arm all eight on the lots it opened", async () => {
    const sample = bid(PRICE, LADDER_LOTS);
    expect(
      orderWithExits(next, shapeOnG(), sample, ladder(), {
        before: [budget()],
      }),
      "one rollup transaction",
    ).to.have.length(1);

    const holder = await seatedWith(4n * USD);
    await roomOnHomePage(holder, EXIT_LIMIT);
    await bestEffortRoom(EXIT_LIMIT - 2);
    expect((await ordered(maker, offer(PRICE, LADDER_LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    const before = await heapOfG();
    const transactions = orderWithExits(next, shapeOnG(), sample, ladder(), {
      reach: "baseChain",
      before: [budget()],
    });
    expect(transactions.length, "split for a packet").to.be.greaterThan(1);
    const ids: bigint[] = [];
    let placed: OrderResult | undefined;
    for (const transaction of transactions) {
      const built = (...keyed: Keyed) => {
        const instructions = transaction(callOnG(holder, ...keyed), placed);
        expect(
          transactionBytes(instructions, keyed[0].keypair.publicKey),
          "each fits a packet",
        ).to.be.at.most(PACKET);
        return instructions;
      };
      ids.push(await sentWithKey(holder, built, []));
      placed ??= await until(async () => {
        const { results } = await holder.client.view();
        return results.find(
          (result) =>
            result.clientOrderId === ids[0] &&
            result.kind === RESULT_KIND.place,
        );
      }, "the order's result");
    }
    expect(
      transactions[1](shapeOnG(), { filled: LADDER_LOTS - 1n, rested: 1n }),
      "no set follows an order that rested part of its size",
    ).to.deep.equal([]);
    const results = await resultsOfAll(holder, ids, 1 + EXIT_LIMIT);
    expect(
      results
        .filter((result) => result.kind === RESULT_KIND.place)
        .map((result) => result.filled),
      "the order filled",
    ).to.deep.equal([LADDER_LOTS]);
    expect(
      results
        .filter((result) => result.kind === TRIGGER_RESULT_KIND.setTrigger)
        .map((result) => result.status),
      "every exit set",
    ).to.deep.equal(Array(EXIT_LIMIT).fill(RESULT_STATUS.done));
    expect((await recordsOf(holder)).length, "all eight armed").to.equal(
      EXIT_LIMIT,
    );
    expect((await heapOfG()).records - before.records).to.equal(EXIT_LIMIT);
  });

  it("lets the admin alone audit G's heap, a range at a time, and refuses a range past the region's end", async () => {
    const pages = POOL_PAGE_NUMBERS;
    const below = HEAP_REGION.exitBelow;
    await refuses(
      send(
        rollup,
        auditHeap(next, stranger.publicKey, G, below, 0, 1, pages),
        stranger,
      ),
      "NotAdmin",
    );
    const length = (await heapOfG()).lengths[below - 1];
    expect(length, "the stops the stories left").to.be.greaterThan(0);
    for (let cursor = 0; cursor < length; cursor += AUDIT_RANGE_MAX) {
      await send(
        rollup,
        auditHeap(
          next,
          admin.publicKey,
          G,
          below,
          cursor,
          AUDIT_RANGE_MAX,
          pages,
        ),
        admin,
      );
    }
    await refuses(
      send(
        rollup,
        auditHeap(next, admin.publicKey, G, below, length + 1, 1, pages),
        admin,
      ),
      "HeapAuditRange",
    );
  });
});
