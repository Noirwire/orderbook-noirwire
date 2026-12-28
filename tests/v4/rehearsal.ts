/**
 * The move to the next layout rehearsed on a clone of the live exchange's shape
 * (`make rehearse-migration`, docs/REHEARSAL.md). The live seat ledger and books are
 * sealed, so the clone is built from the public facts `make rehearse-facts` records
 * (`FACTS`, the sample `tests/fixtures/rehearsal-facts.json` by default): the
 * exchange on the current layout at their seat capacity, their perp market at their
 * settings and mark, then `SEATS` seats `SEED` draws (`ops/rehearse-clone.ts`) in
 * every state the current layout allows: flat, long, short, resting orders on both
 * sides at many prices, take profits and stop losses armed, a balance of a second
 * token, pending funding, below maintenance and below zero after the mark falls,
 * keys replaced over an armed stop loss, beside the fee, insurance and keeper seats
 * and the counterparty every position was taken from.
 *
 * Then the drill. A snapshot of every account's bytes and lamports and every seat's
 * money. An abort part way through the move: every account as the snapshot holds it
 * but the dropped take profits and stop losses and the exchange's lamports, the
 * move's accounts closed with their rent back, every seat still able to withdraw and
 * trade. The whole move, with a call lost to a stopped run and resumed from the
 * record and a step sent twice, then the switch: every old account byte for byte as
 * before but the layout word and the dropped records, every seat's money to the
 * atom, the census's booked sum equal to the one computed here, every new feature
 * off, the old instructions refused; then the keeper's pass liquidates the seats
 * below maintenance, a position closes, and every seat withdraws its free
 * collateral. The move is driven by its tool's own decisions (`nextMove` and its
 * neighbours in `ops/next-layouting.ts`); the calls, seconds and lamports of each
 * step and the longest time no seat could withdraw are written to `REPORT`.
 */
import { mkdirSync, readFileSync, writeFileSync } from "fs";
import { dirname } from "path";
import { expect } from "chai";
import {
  Keypair,
  type PublicKey,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  AddressesV4,
  CORE4,
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  FEE_SEAT,
  INSURANCE_SEAT,
  InstructionsV4,
  LAYOUT_FROZEN,
  MARKET_IDS,
  MigrationInstructionsV4,
  NEW_CLAIMS,
  ORDER_TYPE,
  OrderKeyManager,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  SIDE,
  TRIGGER_KIND,
  decodeExchange,
  decodeLedger,
  decodeMarket,
  decodeMeter,
  decodeMigration,
  decodePriceFeed,
  decodeRoot4,
  decodeStats,
  decodeStats4,
  extendLedgerTo,
  marketsWithExt,
  migrationCalls,
  positionOn,
  randomSecret,
  setupLedger,
  setupMarket,
  type AssetKind,
  type MigrationState,
  type OrderInput,
  type OrderKeyUse,
  type PlaceOrderV4Call,
} from "../../sdk/dist/index.js";
import {
  accountsLanes,
  afterAccountsCall,
  sweepOf,
  type AccountsLane,
} from "../../ops/keeper-accounts";
import { riskPagesOf } from "../../ops/keeper-layout";
import {
  censusCallSize,
  idsOf,
  moveInstruction,
  movedAccounts,
  nextMove,
  recordShows,
  type Move,
} from "../../ops/next-layouting";
import {
  COUNTERPARTY_TICKS,
  ROLES,
  abortAfter,
  bookedSum,
  cloneOf,
  costReport,
  crashBps,
  heldDifferences,
  leastLotsAt,
  moneyDifferences,
  moneyOf,
  parseFacts,
  population,
  rehearsalSettings,
  type Held,
  type PlannedSeat,
  type SeatMoney,
  type StepCost,
} from "../../ops/rehearse-clone";
import { namedAccounts } from "../../ops/rehearse-facts";
import { simulatedError } from "../../ops/sending";
import {
  createMint,
  ensureCustody,
  fundRentPda,
  registeredToken,
} from "../../ops/tokens";
import { worstPriceFor } from "../../ops/upkeep";
import {
  PROGRAM_ID,
  VALIDATOR,
  addresses,
  admin,
  balanceOf,
  fundingThroughThePort,
  instructions,
  rollup,
  rollupNow,
  send,
  solana,
  throughThePort,
  until,
} from "../support";
import { decodeTriggerBook } from "../trigger-book";
import {
  COLLATERAL,
  NSOL,
  NUSD,
  SEATS_PER_DAY,
  USD,
  attempted,
  call,
  custodyOf,
  freshMark,
  funded,
  fundedTrader,
  mints,
  openedTrader,
  oracle,
  order,
  orderKeySeed,
  refuses,
  resultFor,
  seatRecorded,
  settings,
  soon,
  type Trader,
} from "../orderbook/world";

const story = rehearsalSettings(process.env);
const clone = cloneOf(parseFacts(readFileSync(story.facts, "utf8")));
const planned = population(story.seed, story.seats, clone.market, clone.mark);
const ID = clone.marketId;
const PERPS = [ID];
const PAGES = riskPagesOf(PERPS);
const { tick } = clone.market;
const BPS = 10_000n;
const MARK = clone.mark;
const CRASHED = (() => {
  const fallen = (MARK * (BPS - crashBps(clone.market))) / BPS;
  return fallen - (fallen % tick);
})();
const LEAST = leastLotsAt(clone.market, MARK);
/** Lots the counterparty keeps on each side past what the population takes: more than any one seat holds. */
const DEPTH = LEAST * 20n;
const KEEPER_COLLATERAL = 50_000n * USD;
/** The population's trading sends half of each taker fee to the fee seat; the facts' share is set back after it. */
const FEE_SEAT_SHARE_BPS = 5_000;
/** Seats a census call reads: half the most, so the census leaves compute to spare on a test build. */
const COUNT = COUNT_SEATS_PER_CALL / 2;
/** Where the layout word sits in the exchange's bytes. */
const EXCHANGE_LAYOUT_AT = 536;
const SOL: AssetKind = { spot: NSOL };
const PARALLEL = 8;
const FRESH_EVERY_MS = 3_000;
const TRIGGER_TICKS = 50n;
const TRIGGER_BOOK = `trigger book ${ID}`;

const moves = new MigrationInstructionsV4(PROGRAM_ID);
const next = new InstructionsV4(PROGRAM_ID);
const nextAddresses = new AddressesV4(PROGRAM_ID);
const token = () => custodyOf(mints.nUSD);
const calls = migrationCalls(clone.seatCapacity);
/**
 * The fewest calls the move makes before its switch: every pool page takes at
 * least one call and page 1 the most, every other step exactly its count.
 */
const FEWEST_CALLS =
  PERPS.length * calls.clear +
  1 +
  6 +
  POOL_PAGE_NUMBERS.length +
  calls.sidecar +
  PERPS.length * (calls.heap + 1) +
  Math.ceil(clone.seatCapacity / COUNT) +
  1;

type Member = { trader: Trader; plan: PlannedSeat };
const cast = {} as {
  dealer: Trader;
  keeper: Trader;
  funder: Keypair;
  from: PublicKey;
  solFrom: PublicKey;
  members: Member[];
};

const report = {
  abortedAfter: 0,
  abortCosts: [] as StepCost[],
  moveCosts: [] as StepCost[],
  outages: [] as number[],
  rentNotReturned: 0,
  heapCallsAcrossTheStop: 0,
};

/** Runs `each` over `items`, `PARALLEL` at a time. */
async function inParallel<T>(
  items: T[],
  each: (item: T) => Promise<void>,
): Promise<void> {
  let cursor = 0;
  const worker = async () => {
    while (cursor < items.length) {
      const item = items[cursor];
      cursor += 1;
      await each(item);
    }
  };
  await Promise.all(Array.from({ length: PARALLEL }, worker));
}

const feedNow = async () =>
  decodePriceFeed(await throughThePort(addresses.priceFeed(ID)));

/** The mark published again as it stands through the next layout, so it is younger than the market's price age. */
async function freshOnNext(): Promise<void> {
  const { price, acceptedAt } = await feedNow();
  await until(
    async () => (await rollupNow()) > Number(acceptedAt),
    "the rollup clock to pass the last accepted price",
    30_000,
    50,
  );
  await send(
    rollup,
    next.publishPrice(
      oracle.publicKey,
      ID,
      price,
      BigInt(await rollupNow()),
      true,
    ),
    oracle,
  );
}

/** Keeps the mark younger than the market's price age while `work` runs, publishing it again every few seconds. */
async function keptFresh<T>(
  work: () => Promise<T>,
  refresh: () => Promise<unknown> = () => freshMark(ID),
): Promise<T> {
  let running = true;
  const publishing = (async () => {
    while (running) {
      await refresh();
      await new Promise((done) => setTimeout(done, FRESH_EVERY_MS));
    }
  })();
  try {
    return await work();
  } finally {
    running = false;
    await publishing;
  }
}

const resetOnCurrent = async (price: bigint) =>
  send(
    rollup,
    instructions.resetPrice(
      admin.publicKey,
      ID,
      price,
      BigInt(await rollupNow()),
    ),
    admin,
  );

const resetOnNext = async (price: bigint) =>
  send(
    rollup,
    next.resetPrice(
      admin.publicKey,
      ID,
      price,
      BigInt(await rollupNow()),
      true,
    ),
    admin,
  );

const exchangeSettings = (maxSeatsPerDay: number, minSeatDeposit: bigint) =>
  instructions.updateExchange(admin.publicKey, {
    ...settings({ maxSteps: clone.maxSteps }),
    maxSeatsPerDay,
    minSeatDeposit,
  });

/** An order key's call on the market as the next layout takes it. */
function nextCall(
  trader: Trader,
  use: OrderKeyUse,
  clientOrderId: bigint,
  expiresAt: bigint,
): PlaceOrderV4Call {
  const { riskMarkets: _, ...keyed } = call(
    trader,
    use,
    ID,
    clientOrderId,
    expiresAt,
    PERPS,
  );
  return {
    ...keyed,
    riskPages: PAGES,
    poolPages: POOL_PAGE_NUMBERS,
    withExt: true,
  };
}

type Keyed = (
  use: OrderKeyUse,
  clientOrderId: bigint,
  expiresAt: bigint,
) => TransactionInstruction;

/** Sends an order-key call of `trader` and waits for its result. */
async function resulting(trader: Trader, build: Keyed) {
  const { clientOrderId } = await attempted(trader, build);
  return resultFor(trader, clientOrderId);
}

const onCurrent =
  (trader: Trader, sample: OrderInput): Keyed =>
  (use, clientOrderId, expiresAt) =>
    instructions.placeOrder(
      call(trader, use, ID, clientOrderId, expiresAt, PERPS),
      sample,
    );

/** An order of the current layout by `trader` on the market, landed with `status`. */
async function ordered(trader: Trader, sample: OrderInput, status: number) {
  const result = await resulting(trader, onCurrent(trader, sample));
  expect(result.status, `seat ${trader.seat}, error ${result.code}`).to.equal(
    status,
  );
}

const priced = (side: number, ticks: bigint) =>
  side === SIDE.bid ? MARK - ticks * tick : MARK + ticks * tick;
const takerPrice = (side: number) =>
  priced(side === SIDE.bid ? SIDE.ask : SIDE.bid, BigInt(COUNTERPARTY_TICKS));

/** A view opened by the gate and seated by the funder's deposit of `collateral`. */
async function seatedMember(collateral: bigint): Promise<Trader> {
  const trader = await openedTrader();
  await send(
    rollup,
    instructions.deposit(
      cast.funder.publicKey,
      cast.from,
      token(),
      trader.owner.publicKey,
      COLLATERAL,
      collateral,
    ),
    cast.funder,
  );
  await seatRecorded(trader);
  return trader;
}

const holdsLong = (plan: PlannedSeat) =>
  plan.lots > 0n && plan.role !== "short";

/** Arms a take profit or stop loss of `kind` at `trigger` on `trader`'s whole position. */
async function armed(trader: Trader, kind: number, trigger: bigint) {
  const result = await resulting(trader, (use, clientOrderId, expiresAt) =>
    instructions.setTrigger(
      call(trader, use, ID, clientOrderId, expiresAt, PERPS),
      {
        kind,
        triggerPrice: trigger,
        worstPrice: trigger - 2n * TRIGGER_TICKS * tick,
        size: 0n,
        expiry: 0n,
        secret: randomSecret(),
      },
    ),
  );
  expect(
    result.status,
    `seat ${trader.seat}, error ${result.code}`,
  ).to.not.equal(RESULT_STATUS.refused);
}

/** Puts `plan` on a new seat: its collateral, its second token, its position, its resting orders, its triggers, its keys. */
async function placed(plan: PlannedSeat): Promise<Member> {
  const trader = await seatedMember(plan.collateral);
  if (plan.spot > 0n) {
    await send(
      rollup,
      instructions.deposit(
        cast.funder.publicKey,
        cast.solFrom,
        custodyOf(mints.nSOL),
        trader.owner.publicKey,
        SOL,
        plan.spot,
      ),
      cast.funder,
    );
  }
  if (plan.lots > 0n) {
    const side = holdsLong(plan) ? SIDE.bid : SIDE.ask;
    await ordered(
      trader,
      order(side, ORDER_TYPE.limit, takerPrice(side), plan.lots),
      RESULT_STATUS.filled,
    );
  }
  for (const resting of plan.resting) {
    const side = resting.side === "bid" ? SIDE.bid : SIDE.ask;
    await ordered(
      trader,
      order(
        side,
        ORDER_TYPE.postOnly,
        priced(side, BigInt(resting.ticks)),
        resting.lots,
      ),
      RESULT_STATUS.rested,
    );
  }
  if (plan.role === "guarded") {
    await armed(trader, TRIGGER_KIND.takeProfit, MARK + TRIGGER_TICKS * tick);
  }
  if (plan.role === "guarded" || plan.role === "keyReset") {
    await armed(trader, TRIGGER_KIND.stopLoss, MARK - TRIGGER_TICKS * tick);
  }
  if (plan.role === "keyReset") {
    const keys = OrderKeyManager.fresh(orderKeySeed());
    await send(
      rollup,
      instructions.setOrderKeys(trader.owner.publicKey, keys.publicKeys),
      trader.owner,
    );
    trader.keys = keys;
  }
  return { trader, plan };
}

const members = (role: PlannedSeat["role"]) =>
  cast.members.filter(({ plan }) => plan.role === role);
const richFlat = () =>
  members("flat").find(({ plan }) => plan.collateral > 1n) as Member;

const ledgerNow = async () =>
  decodeLedger(
    await throughThePort(addresses.ledger),
    decodeExchange(await throughThePort(addresses.exchange)).layout,
  );

type Snapshot = {
  held: Map<string, Held>;
  money: SeatMoney[];
  fundingIndex: bigint;
};

/** Every account the story knows by name as the port serves it now, each trader's view among them. */
async function heldNow(): Promise<Map<string, Held | null>> {
  const exchange = decodeExchange(await throughThePort(addresses.exchange));
  const traders = [
    cast.dealer,
    cast.keeper,
    ...cast.members.map(({ trader }) => trader),
  ];
  const named: [string, PublicKey][] = [
    ...namedAccounts(instructions, exchange),
    ...traders.map(({ owner }): [string, PublicKey] => [
      `view ${owner.publicKey.toBase58()}`,
      addresses.view(owner.publicKey),
    ]),
  ];
  const held = new Map<string, Held | null>();
  for (let at = 0; at < named.length; at += 100) {
    const part = named.slice(at, at + 100);
    const infos = await rollup.getMultipleAccountsInfo(
      part.map(([, address]) => address),
    );
    part.forEach(([name], nth) => {
      const info = infos[nth];
      held.set(
        name,
        info ? { data: info.data, lamports: info.lamports } : null,
      );
    });
  }
  return held;
}

async function snapshot(): Promise<Snapshot> {
  const held = new Map<string, Held>();
  for (const [name, account] of await heldNow()) {
    if (account !== null) held.set(name, account);
  }
  return {
    held,
    money: moneyOf((await ledgerNow()).seats),
    fundingIndex: (await fundingThroughThePort(ID)).index,
  };
}

const bytesOf = (held: Map<string, Held | null>, name: string) =>
  held.get(name)?.data ?? Buffer.alloc(0);

/** Every take profit and stop loss in `now` was in `then` unchanged. */
function triggersASubset(then: Buffer, now: Buffer): void {
  const [before, after] = [decodeTriggerBook(then), decodeTriggerBook(now)];
  after.slots.forEach((slot, seat) => {
    for (const kind of ["takeProfit", "stopLoss"] as const) {
      if (slot[kind].active) {
        expect(slot[kind], `seat ${seat}`).to.deep.equal(
          before.slots[seat][kind],
        );
      }
    }
  });
}

const record = async (): Promise<MigrationState> =>
  decodeMigration(await throughThePort(moves.migration));
const layout = async () =>
  decodeExchange(await throughThePort(addresses.exchange)).layout;

/** Sends `built` as the admin and records the call's seconds, the exchange's rent and the admin's fee. */
async function timed(
  step: string,
  built: TransactionInstruction,
  costs: StepCost[],
): Promise<void> {
  const [float, paying] = [
    await rollup.getBalance(addresses.exchange),
    await rollup.getBalance(admin.publicKey),
  ];
  const began = Date.now();
  await send(rollup, built, admin);
  costs.push({
    step,
    seconds: (Date.now() - began) / 1_000,
    rent: float - (await rollup.getBalance(addresses.exchange)),
    fees: paying - (await rollup.getBalance(admin.publicKey)),
  });
}

const capFor = (state: MigrationState) => 2n * state.booked + 1n;

/** The instruction the move's tool sends for `move` on the record `state`. */
const nextInstruction = (state: MigrationState, move: Move) =>
  moveInstruction(move, moves, admin.publicKey, {
    created: PERPS,
    perps: idsOf(state.perps),
    token: token(),
    census: censusCallSize(state.counted, COUNT, 0),
    cap: capFor(state),
  });

/**
 * Runs the move from its record as the tool does, each call read back before the
 * next, at most `most` calls; stops before the switch, or before a step
 * `stopBefore` names. Returns the calls sent.
 */
async function driven(
  costs: StepCost[],
  most = Number.MAX_SAFE_INTEGER,
  stopBefore: (move: Move) => boolean = () => false,
): Promise<number> {
  for (let sent = 0; sent < most; sent += 1) {
    const state = await record();
    const move = nextMove(state);
    if (move.step === "activate_layout_v4" || stopBefore(move)) return sent;
    await timed(move.step, nextInstruction(state, move), costs);
    await until(async () => {
      const now = await record();
      return recordShows(move, state, now) ? now : null;
    }, "the record to read back the step");
  }
  return most;
}

const pause = (paused: boolean) =>
  send(rollup, instructions.setPaused(admin.publicKey, paused), admin);

/** Why a withdrawal of `amount` of collateral by `trader` would be refused on the current layout, or null. */
const withdrawalRefusal = (trader: Trader, amount: bigint) =>
  simulatedError(
    rollup,
    [
      instructions.withdraw(
        trader.owner.publicKey,
        cast.from,
        token(),
        COLLATERAL,
        amount,
        PERPS,
      ),
    ],
    trader.owner,
  );

/** Why a resting bid of the least lots by `trader` would be refused on the current layout, or null. */
async function orderRefusal(trader: Trader): Promise<string | null> {
  const use = trader.keys.take();
  try {
    return await simulatedError(
      rollup,
      [
        onCurrent(
          trader,
          order(
            SIDE.bid,
            ORDER_TYPE.postOnly,
            priced(SIDE.bid, BigInt(COUNTERPARTY_TICKS) + 1n),
            LEAST,
          ),
        )(use, 1n, soon()),
      ],
      use.keypair,
    );
  } finally {
    trader.keys.release(use);
  }
}

const withdrawOnNext = (
  trader: Trader,
  asset: AssetKind,
  amount: bigint,
  to: PublicKey,
) =>
  next.withdraw(
    trader.owner.publicKey,
    to,
    custodyOf(asset === COLLATERAL ? mints.nUSD : mints.nSOL),
    asset,
    amount,
    PAGES,
    POOL_PAGE_NUMBERS,
  );

/** The free collateral of `trader` on the next layout as the program decides it: the most a withdrawal passes in simulation. */
async function freeOnNext(trader: Trader, held: bigint): Promise<bigint> {
  const passes = async (amount: bigint) =>
    (await simulatedError(
      rollup,
      [withdrawOnNext(trader, COLLATERAL, amount, cast.from)],
      trader.owner,
    )) === null;
  let [low, high] = [0n, held];
  while (low < high) {
    const middle = (low + high + 1n) / 2n;
    if (await passes(middle)) low = middle;
    else high = middle - 1n;
  }
  return low;
}

/** Withdraws `amount` of `asset` from `trader`'s seat on the next layout, to the funder's account; what arrived there. */
async function withdrawnOnNext(
  trader: Trader,
  asset: AssetKind,
  amount: bigint,
): Promise<bigint> {
  const to = asset === COLLATERAL ? cast.from : cast.solFrom;
  const before = await balanceOf(to);
  await send(rollup, withdrawOnNext(trader, asset, amount, to), trader.owner);
  return (await balanceOf(to)) - before;
}

const custodyHolds = () => balanceOf(addresses.custody(token()));

describe(`the move rehearsed on a clone of ${story.facts}, ${story.seats} seats from seed ${story.seed}`, () => {
  let s0: Snapshot;
  let s1: Snapshot;

  after(() => {
    const written = {
      facts: story.facts,
      seed: story.seed,
      seats: story.seats,
      seatCapacity: clone.seatCapacity,
      population: Object.fromEntries(
        ROLES.map((role) => [
          role,
          planned.filter((plan) => plan.role === role).length,
        ]),
      ),
      abortedAfterCalls: report.abortedAfter,
      rentNotReturnedAfterTheAbort: report.rentNotReturned,
      heapCallsAcrossTheStop: report.heapCallsAcrossTheStop,
      abortDrill: costReport(report.abortCosts, report.outages.slice(0, 1)),
      move: costReport(report.moveCosts, report.outages.slice(1)),
    };
    mkdirSync(dirname(story.report), { recursive: true });
    writeFileSync(story.report, `${JSON.stringify(written, null, 2)}\n`);
    const line = (
      step: string,
      {
        calls,
        seconds,
        rent,
        fees,
      }: Omit<StepCost, "step"> & { calls: number },
    ) =>
      console.log(
        `      MOVE | ${step} | ${calls} calls | ${seconds.toFixed(1)} s | ${rent} lamports of rent | ${fees} lamports of fees`,
      );
    for (const { step, ...cost } of written.move.steps) line(step, cost);
    line("total", written.move.total);
    console.log(
      `      MOVE | no seat could withdraw for ${written.move.longestOutageSeconds.toFixed(1)} s; the abort drill's pause lasted ${written.abortDrill.longestOutageSeconds.toFixed(1)} s`,
    );
    console.log(`      MOVE | report written to ${story.report}`);
  });

  it("builds the exchange the facts describe on the current layout: its tokens, its ledger at their seat capacity, their perp market at its settings and mark", async function () {
    this.timeout(3_600_000);
    await fundRentPda(solana, admin);
    mints.nUSD = await createMint(solana, admin, 6);
    mints.nSOL = await createMint(solana, admin, 9);
    for (const [index, mint, visibility] of [
      [NUSD, mints.nUSD, clone.custodyVisibility],
      [NSOL, mints.nSOL, "sealed"],
    ] as const) {
      await ensureCustody(
        solana,
        admin,
        addresses,
        custodyOf(mint),
        VALIDATOR,
        visibility,
      );
      await registeredToken(
        rollup,
        instructions,
        admin,
        index,
        custodyOf(mint),
        visibility,
      );
    }
    await setupLedger(rollup, admin);
    expect(
      await extendLedgerTo(rollup, admin, clone.seatCapacity, PROGRAM_ID),
    ).to.equal(clone.seatCapacity);
    await setupMarket(rollup, admin, ID, {
      ...clone.market,
      limits: {
        ...clone.market.limits,
        feeInsuranceShareBps: FEE_SEAT_SHARE_BPS,
      },
    });
    await send(
      rollup,
      [
        instructions.resetPrice(
          admin.publicKey,
          ID,
          MARK,
          BigInt(await rollupNow()),
        ),
        instructions.resumeMarket(admin.publicKey, ID, PERPS),
      ],
      admin,
    );
    await send(
      rollup,
      exchangeSettings(Math.max(SEATS_PER_DAY, 2 * planned.length), 0n),
      admin,
    );
    const exchange = decodeExchange(await throughThePort(addresses.exchange));
    expect([exchange.layout, exchange.seatCapacity]).to.deep.equal([
      EXCHANGE_LAYOUT,
      clone.seatCapacity,
    ]);
  });

  it("fills it with the seeded population in every state the current layout allows, beside the fee, insurance and keeper seats and the counterparty", async function () {
    this.timeout(14_400_000);
    const lotsOf = (side: "long" | "short") =>
      planned
        .filter((plan) =>
          side === "long" ? holdsLong(plan) : plan.role === "short",
        )
        .reduce((sum, { lots }) => sum + lots, 0n);
    const [askLots, bidLots] = [
      lotsOf("long") + DEPTH,
      lotsOf("short") + DEPTH,
    ];
    cast.funder = Keypair.generate();
    cast.from = await funded(
      cast.funder,
      mints.nUSD,
      planned.reduce((sum, { collateral }) => sum + collateral, 0n) + USD,
    );
    cast.solFrom = await funded(
      cast.funder,
      mints.nSOL,
      planned.reduce((sum, { spot }) => sum + spot, 0n) + 1n,
    );
    const insuranceFrom = await funded(admin, mints.nUSD, clone.insurance);
    await send(
      rollup,
      instructions.fundInsurance(
        admin.publicKey,
        insuranceFrom,
        token(),
        clone.insurance,
      ),
      admin,
    );
    cast.keeper = await fundedTrader(KEEPER_COLLATERAL);
    cast.dealer = await fundedTrader(
      ((askLots + bidLots) * MARK) / 2n + 1_000n * USD,
    );
    cast.members = [];
    const levels = BigInt(COUNTERPARTY_TICKS);
    await keptFresh(async () => {
      for (let ticks = 1n; ticks <= levels; ticks += 1n) {
        for (const [side, lots] of [
          [SIDE.ask, askLots],
          [SIDE.bid, bidLots],
        ] as const) {
          await ordered(
            cast.dealer,
            order(
              side,
              ORDER_TYPE.postOnly,
              priced(side, ticks),
              (lots + levels - 1n) / levels,
            ),
            RESULT_STATUS.rested,
          );
        }
      }
      await inParallel(planned, async (plan) => {
        cast.members.push(await placed(plan));
      });
    });
    expect(cast.members).to.have.length(planned.length);

    const { lastTime } = await fundingThroughThePort(ID);
    const interval = clone.market.limits.fundingInterval;
    await until(
      async () => BigInt(await rollupNow()) > lastTime + interval,
      "the funding interval to pass",
      Number(interval + 30n) * 1_000,
    );
    await freshMark(ID);
    await send(rollup, instructions.updateFunding(ID), admin);
    await send(
      rollup,
      instructions.updateMarket(admin.publicKey, ID, clone.market.limits),
      admin,
    );
    await send(
      rollup,
      exchangeSettings(clone.maxSeatsPerDay, clone.minSeatDeposit),
      admin,
    );
    await resetOnCurrent(CRASHED);

    const { index } = await fundingThroughThePort(ID);
    expect(
      index,
      "the funding step moved the index, so every position carries pending funding",
    ).to.not.equal(0n);
    const { seats } = await ledgerNow();
    expect(seats[FEE_SEAT].collateral > 0n, "the fee seat holds fees").to.equal(
      true,
    );
    expect(
      seats[INSURANCE_SEAT].collateral >= clone.insurance,
      "the insurance seat holds its fund",
    ).to.equal(true);
    const book = decodeTriggerBook(
      await throughThePort(addresses.triggers(ID)),
    );
    const mm = BigInt(clone.market.limits.mmBps);
    for (const { trader, plan } of cast.members) {
      const seat = seats[trader.seat];
      const position = positionOn(seat, ID);
      const what = `seat ${trader.seat}, ${plan.role}`;
      expect(position.base, what).to.equal(
        plan.role === "short" ? -plan.lots : holdsLong(plan) ? plan.lots : 0n,
      );
      expect(
        [position.openBidLots > 0n, position.openAskLots > 0n],
        what,
      ).to.deep.equal([
        plan.resting.some(({ side }) => side === "bid"),
        plan.resting.some(({ side }) => side === "ask"),
      ]);
      expect(seat.spot[NSOL].available, what).to.equal(plan.spot);
      if (plan.role === "guarded") {
        const slot = book.slots[trader.seat];
        expect(
          [slot.takeProfit.active, slot.stopLoss.active],
          what,
        ).to.deep.equal([true, true]);
      }
      if (plan.role === "keyReset") {
        expect(seat.seatEpoch > 0, `${what}: a new epoch`).to.equal(true);
      }
      const size = position.base < 0n ? -position.base : position.base;
      const equity =
        seat.collateral +
        position.quote +
        position.base * CRASHED -
        position.base * (index - position.fundingCheckpoint);
      const maintenance = (size * CRASHED * mm) / BPS;
      if (plan.role === "liquidatable") {
        expect(
          equity > 0n && equity < maintenance,
          `${what}: equity ${equity}, maintenance ${maintenance}`,
        ).to.equal(true);
      }
      if (plan.role === "underwater") {
        expect(equity < 0n, `${what}: equity ${equity}`).to.equal(true);
      }
    }
    expect(
      seats.some((seat) => seat.status !== 1),
      "empty seats",
    ).to.equal(true);
  });

  it("a. takes the snapshot: every account's bytes and lamports, every seat's money", async () => {
    s0 = await snapshot();
    expect(s0.money.map(({ seat }) => seat)).to.include.members([
      FEE_SEAT,
      INSURANCE_SEAT,
      cast.keeper.seat,
      cast.dealer.seat,
      ...cast.members.map(({ trader }) => trader.seat),
    ]);
  });

  it("b. aborts part way through the move: every account as the snapshot holds it but the dropped take profits and stop losses and the exchange's lamports, the move's accounts closed with their rent back", async function () {
    this.timeout(7_200_000);
    const paused = Date.now();
    await pause(true);
    await timed("freeze_v4", moves.freeze(admin.publicKey), report.abortCosts);
    expect(await layout()).to.equal(LAYOUT_FROZEN);
    report.abortedAfter = abortAfter(story.seed, FEWEST_CALLS);
    expect(await driven(report.abortCosts, report.abortedAfter)).to.equal(
      report.abortedAfter,
    );
    await timed(
      "abort_migration_v4",
      moves.abort(admin.publicKey),
      report.abortCosts,
    );
    expect(await layout()).to.equal(EXCHANGE_LAYOUT);

    const float = () => rollup.getBalance(addresses.exchange);
    const before = await float();
    let rent = 0;
    for (const [kind, id] of movedAccounts(PERPS)) {
      const held = await rollup.getAccountInfo(moves.movedAccount(kind, id));
      if (held === null) continue;
      rent += held.lamports;
      await timed(
        "close_moved_account_v4",
        moves.closeMovedAccount(admin.publicKey, kind, id),
        report.abortCosts,
      );
    }
    for (const [kind, id] of movedAccounts(PERPS)) {
      expect(
        await rollup.getAccountInfo(moves.movedAccount(kind, id)),
        `kind ${kind}, id ${id}, closed`,
      ).to.equal(null);
    }
    expect((await float()) - before, "rent came back").to.be.at.least(rent);
    report.rentNotReturned =
      (s0.held.get("exchange")?.lamports ?? 0) - (await float());
    await pause(false);
    report.outages.push((Date.now() - paused) / 1_000);

    const now = await heldNow();
    expect(
      heldDifferences(
        s0.held,
        now,
        new Map([
          ["exchange", ["lamports"]],
          [TRIGGER_BOOK, ["bytes"]],
        ]),
      ),
    ).to.deep.equal([]);
    triggersASubset(bytesOf(s0.held, TRIGGER_BOOK), bytesOf(now, TRIGGER_BOOK));
    expect(
      moneyDifferences(s0.money, moneyOf((await ledgerNow()).seats)),
    ).to.deep.equal([]);
  });

  it("b. leaves every seat able to withdraw and trade on the current layout after the abort", async function () {
    this.timeout(3_600_000);
    await resetOnCurrent(MARK);
    await keptFresh(async () => {
      await inParallel(cast.members, async ({ trader, plan }) => {
        expect(
          await withdrawalRefusal(trader, 1n),
          `seat ${trader.seat}, ${plan.role}, withdraws`,
        ).to.equal(null);
        if (plan.collateral >= LEAST * MARK) {
          expect(
            await orderRefusal(trader),
            `seat ${trader.seat}, ${plan.role}, places an order`,
          ).to.equal(null);
        }
      });
      const { trader } = richFlat();
      const before = await balanceOf(cast.from);
      await send(
        rollup,
        instructions.withdraw(
          trader.owner.publicKey,
          cast.from,
          token(),
          COLLATERAL,
          1n,
          PERPS,
        ),
        trader.owner,
      );
      expect((await balanceOf(cast.from)) - before).to.equal(1n);
      const [long] = members("long");
      await ordered(
        long.trader,
        order(SIDE.bid, ORDER_TYPE.limit, takerPrice(SIDE.bid), LEAST),
        RESULT_STATUS.filled,
      );
    });
    await resetOnCurrent(CRASHED);
    s1 = await snapshot();
  });

  it("c. moves the whole exchange, a call lost to a stopped run resumed from the record and a step sent twice, and the switch leaves every old byte and every seat's money as it was", async function () {
    this.timeout(14_400_000);
    const paused = Date.now();
    await pause(true);
    const pausedExchange = Buffer.from(
      await throughThePort(addresses.exchange),
    );
    await timed("freeze_v4", moves.freeze(admin.publicKey), report.moveCosts);
    await driven(
      report.moveCosts,
      undefined,
      (move) => move.step === "migrate_heap_v4",
    );
    const stopped = await record();
    const heap = nextMove(stopped);
    expect(heap.step).to.equal("migrate_heap_v4");
    await timed(heap.step, nextInstruction(stopped, heap), report.moveCosts);
    await driven(report.moveCosts);
    report.heapCallsAcrossTheStop = report.moveCosts.filter(
      ({ step }) => step === "migrate_heap_v4",
    ).length;
    expect(
      report.heapCallsAcrossTheStop,
      "no growth call lost or repeated across the stop",
    ).to.equal(calls.heap * PERPS.length);

    const state = await record();
    expect(nextMove(state).step).to.equal("activate_layout_v4");
    const meter = Buffer.from(await throughThePort(moves.meter));
    await timed(
      "migrate_meter_v4",
      moves.migrateMeter(admin.publicKey, capFor(state), token()),
      report.moveCosts,
    );
    expect(
      Buffer.from(await throughThePort(moves.meter)),
      "the meter step sent again",
    ).to.deep.equal(meter);
    expect(await record()).to.deep.equal(state);

    const booked = bookedSum(s1.money, new Map([[ID, s1.fundingIndex]]), NUSD);
    expect(state.booked, "the census books the sum computed here").to.equal(
      booked,
    );
    expect(decodeMeter(meter).booked).to.equal(booked);
    expect(
      (await custodyHolds()) >= booked,
      "custody holds what the census booked",
    ).to.equal(true);

    await timed(
      "activate_layout_v4",
      moves.activate(admin.publicKey, token()),
      report.moveCosts,
    );
    expect(await layout()).to.equal(EXCHANGE_LAYOUT_NEXT);

    const now = await heldNow();
    expect(
      heldDifferences(
        s1.held,
        now,
        new Map([
          ["exchange", ["bytes", "lamports"]],
          [TRIGGER_BOOK, ["bytes"]],
        ]),
      ),
    ).to.deep.equal([]);
    const withoutLayout = (data: Buffer) =>
      Buffer.concat([
        data.subarray(0, EXCHANGE_LAYOUT_AT),
        data.subarray(EXCHANGE_LAYOUT_AT + 4),
      ]);
    expect(
      withoutLayout(bytesOf(now, "exchange")),
      "the exchange changed in its layout word alone",
    ).to.deep.equal(withoutLayout(pausedExchange));
    expect(
      decodeTriggerBook(bytesOf(now, TRIGGER_BOOK)).slots.filter(
        (slot) => slot.takeProfit.active || slot.stopLoss.active,
      ),
      "every take profit and stop loss dropped",
    ).to.deep.equal([]);
    expect(
      moneyDifferences(s1.money, moneyOf((await ledgerNow()).seats)),
    ).to.deep.equal([]);
    const [old, carried] = [
      decodeStats(await throughThePort(addresses.stats)),
      decodeStats4(await throughThePort(nextAddresses.stats4)),
    ];
    const widened = (column: bigint[]) =>
      Array.from({ length: MARKET_IDS }, (_, id) => column[id] ?? 0n);
    expect([
      carried.orders,
      carried.fills,
      carried.volume,
      carried.openInterest,
    ]).to.deep.equal([
      old.orders,
      old.fills,
      widened(old.volume),
      widened(old.openInterest),
    ]);
    const root4 = await throughThePort(nextAddresses.root4);
    expect(decodeRoot4(root4).gates, "every new feature off").to.equal(0);

    await send(
      rollup,
      next.resume(admin.publicKey, marketsWithExt(root4)),
      admin,
    );
    expect(
      await withdrawnOnNext(richFlat().trader, COLLATERAL, 1n),
      "the first withdrawal on the next layout",
    ).to.equal(1n);
    report.outages.push((Date.now() - paused) / 1_000);
    await send(
      rollup,
      next.setFeatures(admin.publicKey, CORE4 | NEW_CLAIMS),
      admin,
    );
    const [long] = members("long");
    await refuses(
      attempted(
        long.trader,
        onCurrent(
          long.trader,
          order(SIDE.bid, ORDER_TYPE.postOnly, CRASHED - tick, LEAST),
        ),
      ),
      "LayoutAlreadyActive",
      "an order of the current layout",
    );
    await refuses(
      send(rollup, moves.abort(admin.publicKey), admin),
      "LayoutNotActive",
      "an abort after the switch",
    );
  });

  it("c. liquidates in the keeper's pass every seat below maintenance, closes a position, and pays every seat its free collateral on the next layout", async function () {
    this.timeout(7_200_000);
    await resetOnNext(CRASHED);
    const before = await ledgerNow();
    const { openInterestCap } = decodeMarket(
      await throughThePort(addresses.market(ID)),
    ).params;
    const tail = before.seats.reduce(
      (end, seat, at) => (seat.status === 1 ? at + 1 : end),
      0,
    );
    await keptFresh(async () => {
      let lane: AccountsLane | null = accountsLanes(0, tail, 1, ID)[0] ?? null;
      for (let pass = 0; lane !== null; pass += 1) {
        expect(pass < 1_000, "the pass ends").to.equal(true);
        const sweeping: AccountsLane = lane;
        const result = await resulting(
          cast.keeper,
          (use, clientOrderId, expiresAt) =>
            next.liquidateAccounts(
              nextCall(cast.keeper, use, clientOrderId, expiresAt),
              sweepOf(sweeping, openInterestCap, worstPriceFor(CRASHED), 4),
            ),
        );
        lane = afterAccountsCall(sweeping, result, PERPS);
      }
    }, freshOnNext);
    const after = await ledgerNow();
    for (const role of ["liquidatable", "underwater"] as const) {
      for (const { trader } of members(role)) {
        const [then, now] = [
          positionOn(before.seats[trader.seat], ID).base,
          positionOn(after.seats[trader.seat], ID).base,
        ];
        expect(now < then, `seat ${trader.seat}, ${role}, liquidated`).to.equal(
          true,
        );
      }
    }

    await resetOnNext(MARK);
    await keptFresh(async () => {
      const [closing] = members("guarded");
      const lots = positionOn(
        (await ledgerNow()).seats[closing.trader.seat],
        ID,
      ).base;
      const closed = await resulting(
        closing.trader,
        (use, clientOrderId, expiresAt) =>
          next.placeOrder(
            nextCall(closing.trader, use, clientOrderId, expiresAt),
            {
              ...order(SIDE.ask, ORDER_TYPE.limit, takerPrice(SIDE.ask), lots),
              reduceOnly: true,
            },
          ),
      );
      expect(closed.status, `error ${closed.code}`).to.equal(
        RESULT_STATUS.filled,
      );
      expect(
        positionOn((await ledgerNow()).seats[closing.trader.seat], ID).base,
      ).to.equal(0n);

      for (const { trader } of members("maker")) {
        await attempted(trader, (use, clientOrderId, expiresAt) => {
          const {
            riskPages: _,
            withExt: __,
            ...cancel
          } = nextCall(trader, use, clientOrderId, expiresAt);
          return next.cancelAll(cancel, 32);
        });
      }

      const custody = await custodyHolds();
      const held = (await ledgerNow()).seats;
      const paid = new Map<number, bigint>();
      await inParallel(cast.members, async ({ trader, plan }) => {
        const seat = held[trader.seat];
        const position = positionOn(seat, ID);
        const flat = position.base === 0n && position.openOrders === 0;
        if (plan.spot > 0n) {
          expect(
            await withdrawnOnNext(trader, SOL, plan.spot),
            `seat ${trader.seat}, its second token`,
          ).to.equal(plan.spot);
        }
        const free = flat
          ? seat.collateral
          : await freeOnNext(trader, seat.collateral);
        if (free > 0n) {
          expect(
            await withdrawnOnNext(trader, COLLATERAL, free),
            `seat ${trader.seat}, ${plan.role}`,
          ).to.equal(free);
        }
        paid.set(trader.seat, free);
        if (!flat && free < seat.collateral) {
          expect(
            await simulatedError(
              rollup,
              [withdrawOnNext(trader, COLLATERAL, 1n, cast.from)],
              trader.owner,
            ),
            `seat ${trader.seat}, ${plan.role}: nothing more is free`,
          ).to.not.equal(null);
        }
      });
      const after = (await ledgerNow()).seats;
      for (const { trader, plan } of cast.members) {
        expect(
          after[trader.seat].collateral,
          `seat ${trader.seat}, ${plan.role}`,
        ).to.equal(
          held[trader.seat].collateral - (paid.get(trader.seat) ?? 0n),
        );
      }
      const total = [...paid.values()].reduce((sum, free) => sum + free, 0n);
      expect(
        custody - (await custodyHolds()),
        "custody paid out what the seats were paid",
      ).to.equal(total);
    }, freshOnNext);
  });
});
