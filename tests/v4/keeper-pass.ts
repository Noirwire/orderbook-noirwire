/**
 * One keeper's account-wide liquidation pass over a full seat table, measured on the
 * local network (`make test-keeper-pass`). After the next layout's story, every free
 * seat of the 2,048-seat ledger is taken by a new wallet that buys seven lots on each
 * of the pool story's twelve perp markets from one dealer, so it holds twelve
 * positions, four in its own slots and eight in the pool. Then a keeper's pass, its
 * order keys' calls in flight at once as `ops/keeper.ts` sends them, values every
 * seat of the table once, and the same pass split between two keepers by seat range
 * (`shardSeats`) is timed beside it. Setting the twelve marks back to 150,000 can leave
 * a seat of the earlier stories under maintenance, which the first pass takes over; the
 * second finds nothing due. A call over seats no one holds prices the skip.
 */
import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  LEDGER_PREFIX,
  MARKET_STATUS,
  MAX_COMPUTE_UNITS,
  MeterInstructionsV4,
  ORDER_KEYS,
  OrderKeyManager,
  POOL_GROW_SLOTS,
  POOL_PAGE_NUMBERS,
  RESULT_KIND,
  RESULT_STATUS,
  SEAT_LEN,
  accountsCursor,
  decodeMeter,
  decodePoolPage,
  homePageOf,
  marketsWithExt,
  overflowCountOf,
  randomClientOrderId,
  type OrderInput,
  type OrderKeyUse,
  type OrderResult,
} from "../../sdk/dist/index.js";
import {
  accountsLanes,
  afterAccountsCall,
  shardSeats,
  spreadLanes,
  sweepOf,
  type AccountsLane,
} from "../../ops/keeper-accounts";
import { riskPagesOf } from "../../ops/keeper-layout";
import { rangesAfterFailure, worstPriceFor } from "../../ops/upkeep";
import {
  PROGRAM_ID,
  addresses,
  admin,
  computeUnits,
  instructions,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  USD,
  custodyOf,
  funded,
  gate,
  mints,
  orderKeySeed,
  settings,
  soon,
  type Trader,
} from "../orderbook/world";
import { bid, measured, offer, reportedUnits } from "./markets";
import { ledgerSeats, perpsOnChain } from "./protection-support";
import { seatedWith } from "./seats";
import {
  heapedMarkets,
  keyedCall,
  marketOf,
  next,
  nextAddresses,
  riskRowOnChain,
  type KeyedBuild,
} from "./tracer";

/** The pool story's twelve perp markets, five decimals, 10% initial and 5% maintenance margin. */
const MARKETS = [24, 25, 26, 27, 28, 32, 29, 30, 31, 33, 34, 35];
const PRICE = 150_000n;
/**
 * Each new seat buys `LOTS` of every market at `BUY_PRICE`, inside the 400 bp band and
 * above the bids the earlier stories leave resting, which the dealer's post-only offer
 * must not meet.
 */
const BUY_PRICE = 152_000n;
/** Seven lots at 150,000 is 1,050,000, over the minimum order of 1,000,000. */
const LOTS = 7n;
/**
 * 84 lots: an initial margin of 10% of 84 * 152,000 = 1,276,800 and about 6,400 of fees,
 * a loss of 168,000 at the mark, against 2,000,000; maintenance is 630,000.
 */
const SEAT_COLLATERAL = 2n * USD;
const KEEPER_COLLATERAL = 2n * USD;
/** New wallets in flight at once while the table fills. */
const FILLING = 32;
/** The takeovers the keeper lets one call make. */
const TAKEOVERS_PER_CALL = 4;
/** The price steps the sizing check lets a keeper take at a minimum publish gap of 1 s (`keeper_steps` 3). */
const KEEPER_STEP_SECONDS = 3;

const meters = new MeterInstructionsV4(PROGRAM_ID);

/** A wallet the table is filled with: its owner, its order keys and its seat. */
type Filler = Pick<Trader, "owner" | "keys" | "seat">;

const story = {} as {
  perps: number[];
  pages: number[];
  extended: number[];
  capacity: number;
  keepers: Trader[];
  fillers: Filler[];
};

/** The seats that hold no owner, and the first seat of the run of them that ends the table. */
async function freeSeats(): Promise<{ free: number[]; tail: number }> {
  const { seats } = await ledgerThroughThePort();
  const free: number[] = [];
  let tail = 0;
  seats.forEach(({ owner }, at) => {
    if (!owner.equals(PublicKey.default)) tail = at + 1;
    else free.push(at);
  });
  return { free, tail };
}

/** Runs `each` over `items`, `width` at a time as a pool of workers. */
async function inParallel<T>(
  items: T[],
  width: number,
  each: (item: T, at: number) => Promise<void>,
): Promise<void> {
  let cursor = 0;
  const worker = async () => {
    while (cursor < items.length) {
      const at = cursor;
      cursor += 1;
      await each(items[at], at);
    }
  };
  await Promise.all(Array.from({ length: width }, worker));
}

/** The market's mark set to `PRICE` and the market paused and resumed, as the admin does on the test network. */
async function pricedAndOpen(id: number) {
  await send(
    rollup,
    next.resetPrice(admin.publicKey, id, PRICE, BigInt(await rollupNow())),
    admin,
  );
  if ((await riskRowOnChain(id)).status !== MARKET_STATUS.paused) {
    await send(
      rollup,
      next.restrictMarket(admin.publicKey, id, MARKET_STATUS.paused),
      admin,
    );
  }
  await send(
    rollup,
    next.resumeMarket(admin.publicKey, id, story.pages),
    admin,
  );
  const after = await riskRowOnChain(id);
  const { status } = await marketOf(id);
  expect(
    [after.mark, after.status, status],
    `market ${id}, its session ${after.session} and health ${after.oracleHealth}`,
  ).to.deep.equal([PRICE, MARKET_STATUS.active, MARKET_STATUS.active]);
}

/** An order by `filler` on `id` with its next order key, naming every perp page and the pool. */
async function ordering(filler: Filler, id: number, sample: OrderInput) {
  const use: OrderKeyUse = filler.keys.take();
  try {
    await send(
      rollup,
      next.placeOrder(
        {
          orderKey: use.keypair.publicKey,
          owner: filler.owner.publicKey,
          expiresAt: soon(),
          replacement: use.replacement.publicKey,
          clientOrderId: randomClientOrderId(),
          marketId: id,
          riskPages: story.pages,
          poolPages: POOL_PAGE_NUMBERS,
          withExt: story.extended.includes(id),
          withHeap: heapedMarkets.has(id),
        },
        sample,
      ),
      use.keypair,
    );
    filler.keys.confirm(use);
  } catch (error) {
    filler.keys.release(use);
    throw error;
  }
}

/** A new wallet's view, opened by the gate and seated by `funder`'s deposit of `SEAT_COLLATERAL`, which keeps the seat's principal, the pool being on. */
async function seatedFiller(funder: Keypair, from: PublicKey): Promise<Filler> {
  const owner = Keypair.generate();
  const keys = OrderKeyManager.fresh(orderKeySeed());
  await send(
    rollup,
    next.openTrader(gate.publicKey, owner.publicKey, keys.publicKeys),
    gate,
    [owner],
  );
  await send(
    rollup,
    next.deposit(
      funder.publicKey,
      from,
      custodyOf(mints.nUSD),
      owner.publicKey,
      COLLATERAL,
      SEAT_COLLATERAL,
      true,
    ),
    funder,
  );
  const { seat } = await viewThroughThePort(owner.publicKey);
  return { owner, keys, seat };
}

/** Pool page `page` grown until `wanted` of its slots are free. */
async function grownTo(page: number, wanted: number) {
  for (;;) {
    const { free } = decodePoolPage(
      await throughThePort(nextAddresses.poolPage(page)),
    );
    if (free >= wanted) return;
    await send(
      rollup,
      next.growPoolPage(admin.publicKey, page, POOL_GROW_SLOTS),
      admin,
    );
  }
}

/** What one keeper's pass did: its calls, the signatures they landed with, and the halvings it needed. */
type Pass = {
  results: OrderResult[];
  signatures: string[];
  halved: number;
};

/**
 * One keeper's account-wide pass over the seats from `from` to below `to`, as
 * `ops/keeper.ts` sends it: its lanes spread over its order keys, a round's calls
 * in flight at once, each lane going on from the cursor its call returned.
 */
async function keeperPass(
  keeper: Trader,
  from: number,
  to: number,
  usable: number[],
  asked: Map<number, Asked>,
): Promise<Pass> {
  const pass: Pass = { results: [], signatures: [], halved: 0 };
  let pending = accountsLanes(from, to, ORDER_KEYS, usable[0]);
  while (pending.length > 0) {
    expect(pass.results.length, "the pass ends").to.be.below(4_000);
    const batch = spreadLanes(pending, ORDER_KEYS);
    const after = await Promise.all(
      batch.map(async (lane): Promise<AccountsLane[]> => {
        try {
          const swept = await measured(keeper, sweeping(keeper, lane, asked));
          pass.results.push(swept.result);
          pass.signatures.push(swept.signature);
          const rest = afterAccountsCall(lane, swept.result, usable);
          return rest === null ? [] : [rest];
        } catch (error) {
          const message = error instanceof Error ? error.message : `${error}`;
          const again = rangesAfterFailure(lane, message);
          if (again.length === 0) throw error;
          pass.halved += 1;
          return again.map((range) => ({ ...lane, ...range }));
        }
      }),
    );
    pending = after.flat();
  }
  return pass;
}

/** What a keeper's call on a market asks: its open interest cap as the size, and a worst price from its mark. */
type Asked = { size: bigint; worstPrice: bigint };

/** The markets a keeper may act on now, by rising id, and what it asks on each. */
async function usableMarkets() {
  const usable: number[] = [];
  const asked = new Map<number, Asked>();
  for (const id of story.perps) {
    const row = await riskRowOnChain(id);
    if (row.mark === 0n || row.status === MARKET_STATUS.paused) continue;
    usable.push(id);
    asked.set(id, {
      size: row.openInterestCap,
      worstPrice: worstPriceFor(row.mark),
    });
  }
  return { usable, asked };
}

/** A keeper's `liquidate_accounts_v4` for `lane`, built as the keeper builds it. */
const sweeping =
  (keeper: Trader, lane: AccountsLane, asked: Map<number, Asked>): KeyedBuild =>
  (use, clientOrderId, expiresAt) => {
    const { size, worstPrice } = asked.get(lane.acting) as Asked;
    return next.liquidateAccounts(
      {
        ...keyedCall(keeper, use, lane.acting, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
        withExt: story.extended.includes(lane.acting),
      },
      sweepOf(lane, size, worstPrice, TAKEOVERS_PER_CALL),
    );
  };

describe("one keeper's account-wide pass over a full seat table", () => {
  before(async () => {
    story.perps = await perpsOnChain();
    story.pages = riskPagesOf(story.perps);
    story.extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    story.capacity = await ledgerSeats();
    story.keepers = [
      await seatedWith(KEEPER_COLLATERAL),
      await seatedWith(KEEPER_COLLATERAL),
    ];
  });

  it("prices a call over seats no one holds, each passed over by its open flag alone", async () => {
    const { tail: from } = await freeSeats();
    expect(from, "a run of seats no one holds ends the table").to.be.below(
      story.capacity,
    );
    const { usable, asked } = await usableMarkets();
    const [keeper] = story.keepers;
    const lane = {
      start: from,
      count: story.capacity - from,
      fromMarket: 0,
      acting: usable[0],
    };
    const skipped = await measured(keeper, sweeping(keeper, lane, asked));
    expect([skipped.result.kind, skipped.result.status]).to.deep.equal([
      RESULT_KIND.liquidateAccounts,
      RESULT_STATUS.done,
    ]);
    const reached = accountsCursor(skipped.result.orderSeq).nextStart - from;
    const units = await computeUnits(skipped.signature);
    await reportedUnits(
      `liquidate_accounts_v4 over ${reached} of ${lane.count} seats no one holds`,
      skipped.signature,
    );
    console.log(
      `      CU | one seat no one holds passed over: at most ${(units / reached).toFixed(1)}, the call's own work included`,
    );
    expect(reached, "the call reaches a seat").to.be.above(0);
  });

  it("fills every free seat of the table with a new wallet holding twelve positions, eight of them in the pool", async function () {
    this.timeout(14_400_000);
    const { free } = await freeSeats();
    const dealerLots = LOTS * BigInt(free.length);
    const dealerCollateral =
      (dealerLots * BUY_PRICE * BigInt(MARKETS.length)) / 5n + 100n * USD;
    const total = SEAT_COLLATERAL * BigInt(free.length - 1);
    const meter = decodeMeter(await throughThePort(meters.meter));
    const wanted = meter.booked + total + dealerCollateral + 10n * USD;
    if (meter.cap < wanted) {
      await send(
        rollup,
        meters.setCustodyCap(
          admin.publicKey,
          custodyOf(mints.nUSD),
          wanted,
          meter.stage,
        ),
        admin,
      );
    }
    await send(
      rollup,
      instructions.updateExchange(admin.publicKey, {
        ...settings(),
        maxSeatsPerDay: 4 * story.capacity,
      }),
      admin,
    );
    for (const id of MARKETS) await pricedAndOpen(id);

    const dealer = await seatedWith(dealerCollateral);
    const fillerSeats = free.filter((seat) => seat !== dealer.seat);
    const slots = new Map<number, number>();
    for (const seat of [dealer.seat, ...fillerSeats]) {
      const page = homePageOf(seat);
      slots.set(page, (slots.get(page) ?? 0) + MARKETS.length - 4);
    }
    for (const [page, wanted] of slots) await grownTo(page, wanted);
    for (const id of MARKETS) {
      const rested = await measured(dealer, (use, clientOrderId, expiresAt) =>
        next.placeOrder(
          {
            ...keyedCall(dealer, use, id, clientOrderId, expiresAt),
            riskPages: story.pages,
            poolPages: POOL_PAGE_NUMBERS,
            withExt: story.extended.includes(id),
          },
          offer(BUY_PRICE, LOTS * BigInt(fillerSeats.length)),
        ),
      );
      expect(rested.result.status, `the dealer's offer on ${id}`).to.equal(
        RESULT_STATUS.rested,
      );
    }

    const funder = Keypair.generate();
    const from = await funded(funder, mints.nUSD, total);
    const fillers: Filler[] = [];
    const began = Date.now();
    await inParallel(fillerSeats, FILLING, async (_, at) => {
      const filler = await seatedFiller(funder, from);
      const order = MARKETS.map(
        (_, step) => MARKETS[(at + step) % MARKETS.length],
      );
      for (const id of order) {
        await ordering(filler, id, bid(BUY_PRICE, LOTS));
      }
      fillers.push(filler);
      if (fillers.length % 256 === 0) {
        console.log(
          `      ${fillers.length} of ${fillerSeats.length} new seats at twelve positions after ${((Date.now() - began) / 1_000).toFixed(0)} s`,
        );
      }
    });
    console.log(
      `      filled ${fillers.length} seats at twelve positions in ${((Date.now() - began) / 1_000).toFixed(0)} s`,
    );

    const ledger = await throughThePort(addresses.ledger);
    const { seats } = await ledgerThroughThePort();
    for (const filler of fillers) {
      const held = seats[filler.seat].positions.filter(
        ({ base }) => base === LOTS,
      ).length;
      expect(
        [held, overflowCountOf(ledger, LEDGER_PREFIX + filler.seat * SEAT_LEN)],
        `seat ${filler.seat}`,
      ).to.deep.equal([4, MARKETS.length - 4]);
    }
    expect(
      (await freeSeats()).free,
      "every seat of the table in use",
    ).to.deep.equal([]);
    story.fillers = fillers;
  });

  it("measures one keeper's account-wide pass over the full table, its order keys' calls in flight at once, and the same pass split between two keepers by seat range, which finds nothing left due", async function () {
    this.timeout(1_800_000);
    const { usable, asked } = await usableMarkets();
    const [first, second] = story.keepers;

    const oneBegan = Date.now();
    const one = await keeperPass(first, 0, story.capacity, usable, asked);
    const oneSeconds = (Date.now() - oneBegan) / 1_000;

    const shards = [0, 1].map((index) =>
      shardSeats({ index, of: 2 }, story.capacity),
    );
    const twoBegan = Date.now();
    const two = await Promise.all(
      [first, second].map((keeper, shard) =>
        keeperPass(keeper, shards[shard].from, shards[shard].to, usable, asked),
      ),
    );
    const twoSeconds = (Date.now() - twoBegan) / 1_000;

    const units = await Promise.all(one.signatures.map(computeUnits));
    const taken = one.results.reduce((sum, { code }) => sum + code, 0);
    const largest = Math.max(...units);
    const valued = story.capacity - 2;
    const seatsPerCall = valued / one.results.length;
    const callSeconds = (oneSeconds * ORDER_KEYS) / one.results.length;
    const inTime = Math.floor((valued * KEEPER_STEP_SECONDS) / oneSeconds);
    console.log(
      `      keeper pass over ${story.capacity} seats, ${story.fillers.length} of them new at twelve positions, ${usable.length} perp markets: one keeper ${one.results.length} calls in ${oneSeconds.toFixed(2)} s, ${ORDER_KEYS} in flight, ${seatsPerCall.toFixed(1)} seats a call, ${(callSeconds * 1_000).toFixed(0)} ms a call, the most ${largest} units, ${taken} takeovers; two keepers by seat range ${two.map(({ results }) => results.length).join(" and ")} calls in ${twoSeconds.toFixed(2)} s; one keeper reaches about ${inTime} seats in ${KEEPER_STEP_SECONDS} s`,
    );
    await reportedUnits(
      `liquidate_accounts_v4 in a full table's pass, ${seatsPerCall.toFixed(1)} seats a call, the most units of ${one.results.length} calls`,
      one.signatures[units.indexOf(largest)],
    );
    expect(
      one.halved + two[0].halved + two[1].halved,
      "no call halved",
    ).to.equal(0);
    expect(
      units.every((each) => each <= MAX_COMPUTE_UNITS),
      "every call fit one transaction",
    ).to.equal(true);
    const takenAfter = two
      .flatMap(({ results }) => results)
      .reduce((sum, { code }) => sum + code, 0);
    expect(takenAfter, "the first pass left no seat due").to.equal(0);
  });
});
