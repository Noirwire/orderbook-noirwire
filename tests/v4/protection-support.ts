/**
 * What the take profit and stop loss stories (`tests/v4/protection.ts`) share: their
 * market G and the seats they set up, the calls they make on G and the reads they check,
 * so that file reads as stories.
 */
import { expect } from "chai";
import {
  ComputeBudgetProgram,
  TransactionInstruction,
  type Keypair,
} from "@solana/web3.js";
import {
  ATTACHED_EXITS,
  CORE4,
  EXIT_KIND,
  EXIT_WHOLE,
  LEDGER_PREFIX,
  MAX_COMPUTE_UNITS,
  MAX_OPEN_ORDERS,
  NEW_CLAIMS,
  ORDER_TYPE,
  POOL_GROW_SLOTS,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  RESULT_STATUS,
  SEAT_LEN,
  SIDE,
  decodeExchange,
  decodeHeap,
  decodePoolPage,
  decodePriceFeed,
  decodeRoot4,
  decodeStats4,
  decodeTape,
  exitBucketOf,
  heapBestEffortOf,
  homePageOf,
  overflowCountOf,
  placeholderOf,
  positionOn,
  randomClientOrderId,
  signed,
  type ExitSpec,
  type OrderInput,
  type PoolHandle,
} from "../../sdk/dist/index.js";
import {
  addresses,
  admin,
  rollup,
  rollupNow,
  send,
  shownBy,
  throughThePort,
  until,
} from "../support";
import {
  attempted,
  order,
  resultFor,
  soon,
  stranger,
  type Trader,
} from "../orderbook/world";
import { bid, offer } from "./markets";
import {
  gatesOnChain,
  heapedMarkets,
  keyedCall,
  next,
  nextAddresses,
  resultOf,
  seatOf,
  type KeyedBuild,
} from "./tracer";

/** The stories' market. */
export const G = 40;
export const PRICE = 150_000n;
export const LOTS = 10n;
/** No takeover of a short is priced below this. */
const LOWEST_TAKEOVER = 1n;
/** Three markets that fill a seat's other slots, and the seat's fifth. */
export const OTHERS = [41, 42, 43];
export const FIFTH = 44;
/** A pool slot's tag and kind as its page stores them. */
export const SLOT_FREE = 1;
export const SLOT_LIVE = 2;
const KIND_POSITION = 1;
export const KIND_EXIT = 2;
/** Where the spec count of a set's data sits: the discriminator, then expiry, replacement, client id and market. */
const SPEC_COUNT_AT = 8 + 8 + 32 + 8 + 1;

export const story = {} as {
  /** Every perp market's risk page, G's included. */
  pages: number[];
  trader: Trader;
  /** Offers and bids on G. */
  maker: Trader;
  /** Holds nothing on G. */
  bystander: Trader;
  crowd: Trader[];
};

const secret = () => order(SIDE.bid, ORDER_TYPE.limit, 1n, 1n).secret;

export const stopLoss = (
  trigger: bigint,
  over: Partial<ExitSpec> = {},
): ExitSpec => ({
  kind: EXIT_KIND.stopLoss,
  flags: EXIT_WHOLE,
  trigger,
  secret: secret(),
  ...over,
});

export const restingBid = (price: bigint, lots: bigint): OrderInput =>
  order(SIDE.bid, ORDER_TYPE.postOnly, price, lots);
export const reduceOnlySell = (price: bigint, lots: bigint): OrderInput => ({
  ...order(SIDE.ask, ORDER_TYPE.immediateOrCancel, price, lots),
  reduceOnly: true,
});

/** An order on `marketId`, valued against every perp market's page, naming the pool. */
export const orderedOn = (
  trader: Trader,
  marketId: number,
  sample: OrderInput,
) =>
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
export const ordered = (trader: Trader, sample: OrderInput) =>
  orderedOn(trader, G, sample);

/** `set_trigger_v4` of every spec of `specs` in one call on `marketId`, G unless told otherwise, by `trader`, naming the pool unless told otherwise. */
export const settingAll =
  (
    trader: Trader,
    specs: ExitSpec[],
    poolPages: number[] | null = POOL_PAGE_NUMBERS,
    marketId = G,
  ): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.setTrigger(
      {
        ...keyedCall(trader, use, marketId, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: poolPages ?? undefined,
      },
      ...specs,
    );
export const setting = (
  trader: Trader,
  spec: ExitSpec,
  poolPages: number[] | null = POOL_PAGE_NUMBERS,
) => settingAll(trader, [spec], poolPages);

export const set = (trader: Trader, spec: ExitSpec) =>
  resultOf(trader, setting(trader, spec));

/** The `count` results one call of `trader` wrote, oldest first, once all are in its view. */
export const resultsFor = (
  trader: Trader,
  clientOrderId: bigint,
  count: number,
) =>
  until(async () => {
    const found = (await trader.client.view()).results.filter(
      (result) => result.clientOrderId === clientOrderId,
    );
    return found.length === count && found.reverse();
  }, `${count} results for ${clientOrderId}`);

/** `cancel_trigger_v4` of the exit on G that `handle` names, with the accounts of a set. */
export const cancelling =
  (trader: Trader, handle: bigint): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.cancelTrigger(
      {
        ...keyedCall(trader, use, G, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      handle,
    );

export const cancel = (trader: Trader, handle: bigint) =>
  resultOf(trader, cancelling(trader, handle));

/** `reap_exits_v4` of `trader`'s exits on G, naming its home page. */
export const reaping = (trader: Trader, max: number = REAP_MAX) =>
  next.reapExits(trader.seat, G, max, [homePageOf(trader.seat)]);
export const reaped = (trader: Trader) =>
  send(rollup, reaping(trader), stranger);

/**
 * Sends `instructions` as one rollup transaction, which may be larger than a base-chain
 * packet, and throws with the program's logs if it fails.
 */
export async function sentOnRollup(
  instructions: TransactionInstruction[],
  feePayer: Keypair,
  signers: Keypair[],
): Promise<string> {
  const { raw } = await signed(
    rollup,
    instructions,
    feePayer,
    signers,
    undefined,
    {
      reach: "rollup",
    },
  );
  const signature = await rollup.sendRawTransaction(raw, {
    skipPreflight: true,
  });
  const status = await until(async () => {
    const { value } = await rollup.getSignatureStatus(signature);
    return value && value.confirmationStatus !== "processed" ? value : null;
  }, "the transaction to land");
  if (status.err) {
    const { logs } = await shownBy(rollup, signature);
    throw new Error(`${JSON.stringify(status.err)}\n${logs.join("\n")}`);
  }
  return signature;
}

/**
 * Sends one call by `trader` as a rollup transaction, which may be larger than a
 * base-chain packet, with the most compute a transaction has, and returns the program's
 * result for it.
 */
export async function resultOnRollupOf(trader: Trader, build: KeyedBuild) {
  const { clientOrderId } = await sentByKeyOnRollup(trader, build);
  return resultFor(trader, clientOrderId);
}

/** `resultOnRollupOf` for a call that writes `count` results, oldest first, and its signature. */
export async function resultsOnRollupOf(
  trader: Trader,
  build: KeyedBuild,
  count: number,
) {
  const { clientOrderId, signature } = await sentByKeyOnRollup(trader, build);
  return {
    results: await resultsFor(trader, clientOrderId, count),
    signature,
  };
}

async function sentByKeyOnRollup(trader: Trader, build: KeyedBuild) {
  const use = trader.keys.take();
  const clientOrderId = randomClientOrderId();
  try {
    const signature = await sentOnRollup(
      [
        ComputeBudgetProgram.setComputeUnitLimit({ units: MAX_COMPUTE_UNITS }),
        build(use, clientOrderId, soon()),
      ],
      use.keypair,
      [],
    );
    trader.keys.confirm(use);
    return { clientOrderId, signature };
  } catch (error) {
    trader.keys.release(use);
    throw error;
  }
}

/** The call of an exit on G by `trader`, valued against every perp market's page, naming the pool. */
const exitCallOnG = (
  trader: Trader,
  use: Parameters<KeyedBuild>[0],
  clientOrderId: bigint,
  expiresAt: bigint,
) => ({
  ...keyedCall(trader, use, G, clientOrderId, expiresAt),
  riskPages: story.pages,
  poolPages: POOL_PAGE_NUMBERS,
});

/** `list_exits_v4` of `trader`'s exits on G, with the accounts of a set. */
export const listing =
  (trader: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.listExits(exitCallOnG(trader, use, clientOrderId, expiresAt));

/** `replace_trigger_v4` of the exit on G that `handle` names with `spec`, with the accounts of a set. */
export const replacing =
  (trader: Trader, handle: bigint, spec: ExitSpec): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.replaceTrigger(
      exitCallOnG(trader, use, clientOrderId, expiresAt),
      handle,
      spec,
    );

/** `cancel_exits_v4` of every exit of `trader`'s position on G, with the accounts of a set. */
export const cancellingAll =
  (trader: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.cancelExits(exitCallOnG(trader, use, clientOrderId, expiresAt));

/** Grows G's heap until `wanted` more best-effort records fit beside two entries a ledger seat. */
export async function bestEffortRoomOnG(wanted: number) {
  const seats = await ledgerSeats();
  for (;;) {
    const data = await throughThePort(nextAddresses.heap(G));
    const { capacity } = decodeHeap(data);
    if (capacity - 2 * seats - heapBestEffortOf(data) >= wanted) return;
    await send(rollup, next.growHeap(admin.publicKey, G), admin);
  }
}

/** A pass over G's exits that anyone may send, here a wallet with no seat. */
export const firing = (max: number) =>
  next.fireTriggers(G, max, story.pages, POOL_PAGE_NUMBERS);
export const fired = (max: number) => send(rollup, firing(max), stranger);

export const heap = async (marketId = G) =>
  decodeHeap(await throughThePort(nextAddresses.heap(marketId)));
/** What anyone reads of a market's trading: the order and fill counters, its columns and its tape. */
export async function publicCounters(marketId = G) {
  const stats = decodeStats4(await throughThePort(nextAddresses.stats4));
  const tape = decodeTape(await throughThePort(addresses.tape(marketId)));
  return {
    orders: stats.orders,
    fills: stats.fills,
    volume: stats.volume[marketId],
    openInterest: stats.openInterest[marketId],
    tape: tape.written,
  };
}
export const homePage = async (trader: Trader) =>
  decodePoolPage(
    await throughThePort(nextAddresses.poolPage(homePageOf(trader.seat))),
  );
export const held = async (trader: Trader, marketId = G) =>
  positionOn(await seatOf(trader), marketId);
/** The list of exits the slot of the position on `marketId` heads, read from the sidecar. */
export async function bucket(trader: Trader, marketId = G) {
  const { slot } = await held(trader, marketId);
  if (slot === null) {
    throw new Error(`seat ${trader.seat} has no slot on ${marketId}`);
  }
  return exitBucketOf(
    await throughThePort(nextAddresses.sidecar),
    trader.seat,
    slot,
  );
}

/**
 * A list's held byte names each place a placeholder keeps by the kind of exit it keeps
 * the place of: 1 the take profit's, 2 the stop loss's.
 */
export const BOTH_PLACES = EXIT_KIND.takeProfit | EXIT_KIND.stopLoss;

/** The handles of the placeholders keeping `trader`'s places on G, by the kind of exit each keeps the place of; null where it keeps none. */
export async function placesOf(trader: Trader) {
  const { slots } = await homePage(trader);
  const handleOf = (kind: number): PoolHandle | null => {
    const found = slots.find((slot) => {
      const place = placeholderOf(slot);
      return (
        slot.ownerSeat === trader.seat &&
        place?.marketId === G &&
        place.kind === kind
      );
    });
    return found ? { slot: found.index, generation: found.generation } : null;
  };
  return {
    takeProfit: handleOf(EXIT_KIND.takeProfit),
    stopLoss: handleOf(EXIT_KIND.stopLoss),
  };
}

/** The list of a position on G that holds both its places and no exit: the take profit's placeholder heads it. */
export const placedList = async (trader: Trader) => ({
  head: (await placesOf(trader)).takeProfit,
  count: 0,
  held: BOTH_PLACES,
});

/** The handle the slot of `handle` holds once a set or a release has written it again. */
export const reissued = (handle: PoolHandle): PoolHandle => ({
  slot: handle.slot,
  generation: handle.generation + 1,
});

/**
 * Runs `body` with `trader`'s home page reserving every slot it has free, so that no
 * ordinary claim fits there, and gives the page back the reserve it had after.
 */
export async function atItsReserve<T>(
  trader: Trader,
  body: () => Promise<T>,
): Promise<T> {
  const page = homePageOf(trader.seat);
  const { free, reserve } = await homePage(trader);
  const reserving = (slots: number) =>
    send(rollup, next.devPoolReserve(admin.publicKey, page, slots), admin);
  await reserving(free);
  try {
    return await body();
  } finally {
    await reserving(reserve);
  }
}
export const seatBytes = async (trader: Trader) => {
  const at = LEDGER_PREFIX + trader.seat * SEAT_LEN;
  return Buffer.from(await throughThePort(addresses.ledger)).subarray(
    at,
    at + SEAT_LEN,
  );
};
/** The live slots `trader` owns on its home page: its positions, and its exits and placeholders. */
export async function ownedSlots(trader: Trader) {
  const owned = (await homePage(trader)).slots.filter(
    (slot) => slot.tag === SLOT_LIVE && slot.ownerSeat === trader.seat,
  );
  const ofKind = (kind: number) =>
    owned.filter((slot) => slot.kind === kind).length;
  return { positions: ofKind(KIND_POSITION), exits: ofKind(KIND_EXIT) };
}

/** What an exit call may change: the heap's counts, the seat's list and position, and the exit slots it owns on its home page. */
export async function exitsOf(trader: Trader) {
  const [{ records, lengths }, list, position, owned] = await Promise.all([
    heap(),
    bucket(trader),
    held(trader),
    ownedSlots(trader),
  ]);
  return {
    records,
    lengths,
    list,
    base: position.base,
    exitSlots: owned.exits,
  };
}

/** The slot of `trader`'s position on G in the pool, or null when it keeps none there. */
export async function poolSlotOnG(trader: Trader) {
  const { slots } = await homePage(trader);
  return (
    slots.find(
      (slot) =>
        slot.tag === SLOT_LIVE &&
        slot.kind === KIND_POSITION &&
        slot.ownerSeat === trader.seat &&
        slot.position.marketId === G,
    ) ?? null
  );
}

/** What an exit on a position in the pool may change: its lots and list, and the pool positions its seat counts. */
export async function inThePool(trader: Trader) {
  const slot = await poolSlotOnG(trader);
  return {
    base: slot?.position.base ?? 0n,
    exits: slot?.position.exits ?? null,
    counted: overflowCountOf(await seatBytes(trader)),
  };
}

/** Puts OTHERS and FIFTH back at `PRICE`, published now, and open for trading, so the orders resting there are valued on a fresh mark. */
export async function freshOthers() {
  for (const id of [...OTHERS, FIFTH]) {
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, id, PRICE, BigInt(await rollupNow())),
        next.resumeMarket(admin.publicKey, id, story.pages),
      ],
      admin,
    );
  }
}

/** Grows the seat's home page until an ordinary claim there has room for `wanted` slots. */
export async function roomOnHomePage(trader: Trader, wanted = 2) {
  const page = homePageOf(trader.seat);
  for (;;) {
    const { free, reserve } = await homePage(trader);
    if (free - reserve >= wanted) return;
    await send(
      rollup,
      next.growPoolPage(admin.publicKey, page, POOL_GROW_SLOTS),
      admin,
    );
  }
}

/** Cancels every order `trader` rests on G, so a later post-only order there crosses none of them. */
export const clearedOnG = (trader: Trader) =>
  attempted(trader, (use, clientOrderId, expiresAt) =>
    next.cancelAll(
      {
        ...keyedCall(trader, use, G, clientOrderId, expiresAt),
        poolPages: [homePageOf(trader.seat)],
      },
      MAX_OPEN_ORDERS,
    ),
  );

/** `maker` offers `lots` on G at `price` and `taker` buys all of them. */
export async function bought(
  maker: Trader,
  taker: Trader,
  lots: bigint,
  price: bigint,
) {
  expect(
    (await ordered(maker, offer(price, lots))).status,
    "the offer",
  ).to.equal(RESULT_STATUS.rested);
  const result = await ordered(taker, bid(price, lots));
  expect([result.status, result.filled], "the buy").to.deep.equal([
    RESULT_STATUS.filled,
    lots,
  ]);
}

/** `maker` bids `lots` on G at `price` and `trader` sells its position into it, reduce-only. */
export async function closed(maker: Trader, trader: Trader, price: bigint) {
  expect((await ordered(maker, restingBid(price, LOTS))).status).to.equal(
    RESULT_STATUS.rested,
  );
  expect(
    (await ordered(trader, reduceOnlySell(price, LOTS))).filled,
    "the close",
  ).to.equal(LOTS);
}

/** `maker` bids `lots` on G at `price` and `taker` sells all of them. */
export async function sold(
  maker: Trader,
  taker: Trader,
  lots: bigint,
  price: bigint,
) {
  expect(
    (await ordered(maker, restingBid(price, lots))).status,
    "the bid",
  ).to.equal(RESULT_STATUS.rested);
  const result = await ordered(
    taker,
    order(SIDE.ask, ORDER_TYPE.immediateOrCancel, price, lots),
  );
  expect([result.status, result.filled], "the sale").to.deep.equal([
    RESULT_STATUS.filled,
    lots,
  ]);
}

/** `maker` offers one lot on `marketId` at `PRICE` and `taker` buys it. */
export async function oneLotOn(maker: Trader, taker: Trader, marketId: number) {
  expect(
    (await orderedOn(maker, marketId, offer(PRICE, 1n))).status,
    `the offer on ${marketId}`,
  ).to.equal(RESULT_STATUS.rested);
  expect(
    (await orderedOn(taker, marketId, bid(PRICE, 1n))).filled,
    `the buy on ${marketId}`,
  ).to.equal(1n);
}

/**
 * A take profit at `profit` and a stop loss at `loss`, both of the whole position, set in
 * one call, sent as a rollup transaction: with every risk page and the eight pool pages
 * named it is larger than a base-chain packet.
 */
export async function pairSet(trader: Trader, profit: bigint, loss: bigint) {
  const { results } = await resultsOnRollupOf(
    trader,
    settingAll(trader, [
      stopLoss(profit, { kind: EXIT_KIND.takeProfit }),
      stopLoss(loss),
    ]),
    2,
  );
  expect(
    results.map((result) => result.status),
    "both set",
  ).to.deep.equal([RESULT_STATUS.done, RESULT_STATUS.done]);
}

/** `liquidate_v4` of `target`'s short on G by `liquidator`, as much as the rule allows. */
export const liquidating =
  (liquidator: Trader, target: Trader): KeyedBuild =>
  (use, clientOrderId, expiresAt) =>
    next.liquidate(
      {
        ...keyedCall(liquidator, use, G, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      target.seat,
      LOTS,
      LOWEST_TAKEOVER,
    );

/** Every perp market the root record names. */
export async function perpsOnChain() {
  const { perpMask } = decodeRoot4(await throughThePort(nextAddresses.root4));
  return Array.from({ length: 64 }, (_, id) => id).filter(
    (id) => (perpMask >> BigInt(id)) & 1n,
  );
}

/** The seats the ledger holds, as the exchange records them. */
export async function ledgerSeats(): Promise<number> {
  const { seatCapacity } = decodeExchange(
    await throughThePort(addresses.exchange),
  );
  expect(seatCapacity, "the exchange records its ledger").to.not.equal(null);
  return seatCapacity ?? 0;
}

/** The capacity the root record publishes for market `marketId`'s heap. */
export async function publishedHeap(marketId: number): Promise<number> {
  return decodeRoot4(await throughThePort(nextAddresses.root4)).heapCapacities[
    marketId
  ];
}

/**
 * Grows market `marketId`'s heap, creating it first when it has none, until it holds two
 * entries a ledger seat, and checks after each call that the root record publishes the
 * capacity the heap itself has.
 */
export async function grownForTheLedger(marketId: number) {
  const seats = await ledgerSeats();
  if ((await publishedHeap(marketId)) === 0) {
    await send(rollup, next.addHeap(admin.publicKey, marketId), admin);
  }
  heapedMarkets.add(marketId);
  for (;;) {
    const { capacity } = decodeHeap(
      await throughThePort(nextAddresses.heap(marketId)),
    );
    expect(
      await publishedHeap(marketId),
      `market ${marketId}'s heap as the root record publishes it`,
    ).to.equal(capacity);
    if (capacity >= 2 * seats) return;
    await send(rollup, next.growHeap(admin.publicKey, marketId), admin);
  }
}

/**
 * Opens new claims, then attached exits, one bit a call, from the core switch alone, once
 * every perp market's heap holds two entries a ledger seat (`grownForTheLedger`), which
 * attached exits need.
 */
export async function opened() {
  await send(
    rollup,
    next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS),
    admin,
  );
  for (const marketId of await perpsOnChain()) {
    await grownForTheLedger(marketId);
  }
  await send(
    rollup,
    next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS | ATTACHED_EXITS),
    admin,
  );
  expect(await gatesOnChain()).to.equal(CORE4 | NEW_CLAIMS | ATTACHED_EXITS);
}

/** Waits until G's mark is older than `seconds`. */
export async function olderThan(seconds: bigint) {
  const { publishTime } = decodePriceFeed(
    await throughThePort(addresses.priceFeed(G)),
  );
  await until(
    async () => BigInt(await rollupNow()) - publishTime > seconds,
    "G's mark to age",
  );
}

/**
 * `ix` with an empty list of specs. A list of three, one longer than a set takes, does
 * not fit a transaction with the call's accounts, so the empty list is the malformed one
 * the program itself refuses.
 */
export function noSpecs(ix: TransactionInstruction): TransactionInstruction {
  const data = Buffer.from(ix.data.subarray(0, SPEC_COUNT_AT + 4));
  data.writeUInt32LE(0, SPEC_COUNT_AT);
  return new TransactionInstruction({ ...ix, data });
}
