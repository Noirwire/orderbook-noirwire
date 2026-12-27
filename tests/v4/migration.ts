/**
 * The exchange the order book's own set-up leaves, on the current layout with its
 * markets traded, moves to the next layout through the admin's steps: paused, frozen,
 * every take profit and stop loss dropped, every account of the next layout created and
 * sized by the steps themselves, every seat counted, the meter written from the count,
 * and the switch. Before the switch an abort gives the current layout back as the freeze
 * found it, but for the take profits and stop losses already dropped, which stay
 * dropped, and the admin alone then closes the accounts the steps created; after the
 * switch no step runs again. A balance of a token other than the collateral rides the
 * move untouched and is paid out after it.
 *
 * It runs on its own (`tests/v4-migration.test.ts`, `make test-migration`; on a ledger
 * grown to 8,192 seats, `tests/v4-migration-8192.test.ts`,
 * `make test-migration-8192`), not where the test seam that moves the exchange in one
 * call (`devActivate` in `./tracer`) runs: the steps also create the pool, the sidecar, each perp market's heap and extension,
 * which the stories after that seam create themselves. It ends as the seam does: every
 * feature gate closed, the exchange unpaused, a row for every market.
 */
import { createHash } from "crypto";
import { expect } from "chai";
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  ASSET_CLASS,
  ATTACHED_EXITS,
  AddressesV4,
  CORE4,
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  HEAP_GROW_ENTRIES,
  HOME_PAGES_ON,
  InstructionsV4,
  LAYOUT_FROZEN,
  MIGRATION_POOL_PAGES_ALL,
  MIGRATION_RISK_PAGES_ALL,
  MIGRATION_STEP,
  MIGRATION_STEPS_ALL,
  MOVED_KIND,
  MigrationInstructionsV4,
  NEW_CLAIMS,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  RESULT_STATUS,
  SIDE,
  TRIGGER_KIND,
  decodeExchange,
  decodeMeter,
  decodeMigration,
  decodeRoot4,
  homedSeats,
  launchExtSettings,
  marketsWithExt,
  migrationCalls,
  randomSecret,
  setupMarket,
  transactionBytes,
  type AssetKind,
  type MigrationState,
  type MovedKind,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
import { decodeTriggerBook } from "../trigger-book";
import {
  PROGRAM_ID,
  addresses,
  admin,
  balanceOf,
  computeUnits,
  instructions,
  ledgerThroughThePort,
  rollup,
  send,
  throughThePort,
} from "../support";
import {
  BOUND,
  NSOL,
  PERP,
  SPOT,
  TINY,
  UNFINISHED,
  USD,
  VIA_FILTER,
  attempted,
  call,
  custodyOf,
  deposited,
  freshMark,
  fundedTrader,
  fundedWith,
  landed,
  leastLots,
  mints,
  order,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { UNFINISHED_LIMITS } from "./liquidation-seats";

const moves = new MigrationInstructionsV4(PROGRAM_ID);
const nextAddresses = new AddressesV4(PROGRAM_ID);
const nextCalls = new InstructionsV4(PROGRAM_ID);
/** Every market the set-up leaves, each finalised by the time the root step runs. */
const EXISTING = [SPOT, PERP, TINY, UNFINISHED, BOUND, VIA_FILTER];
/** The perp markets among them, by rising id. */
const PERPS = [PERP, UNFINISHED];
/** The most the meter books on the local network. */
const CAP = 1n << 60n;
/** The most exits one `fire_triggers_v4` fires. */
const FIRES_PER_PASS = 4;
/** Fewer seats a call than the most, so the census leaves compute to spare on a test build. */
const COUNT = COUNT_SEATS_PER_CALL / 2;
/** A balance of a token other than the collateral, which the meter does not book. */
const SOL: AssetKind = { spot: NSOL };
const SOL_HELD = 2_500_000n;
const solCustody = () => addresses.custody(custodyOf(mints.nSOL));

/** Every account of the current layout the move reads, but the exchange and the trigger books. */
const oldAccounts = (): PublicKey[] => [
  addresses.ledger,
  addresses.stats,
  ...EXISTING.flatMap((id) => [
    addresses.market(id),
    addresses.book(id),
    addresses.priceFeed(id),
  ]),
  addresses.custody(token()),
  solCustody(),
];
/** The bytes of each account the freeze found, by address. */
const atFreeze = new Map<string, Buffer>();
const snapshot = async (address: PublicKey) =>
  atFreeze.set(address.toBase58(), Buffer.from(await throughThePort(address)));

const record = async (): Promise<MigrationState> =>
  decodeMigration(await throughThePort(moves.migration));
const layout = async () =>
  decodeExchange(await throughThePort(addresses.exchange)).layout;
const token = () => custodyOf(mints.nUSD);

const STEPS = [
  "freeze_v4",
  "abort_migration_v4",
  "close_moved_account_v4",
  "migrate_root_v4",
  "migrate_risk_page_v4",
  "migrate_pool_page_v4",
  "migrate_sidecar_v4",
  "migrate_heap_v4",
  "migrate_market_ext_v4",
  "clear_triggers_v4",
  "count_seats_v4",
  "migrate_meter_v4",
  "activate_layout_v4",
  "set_features_v4",
  "fire_triggers_v4",
];
const stepOf = (built: TransactionInstruction) =>
  STEPS.find((name) =>
    createHash("sha256")
      .update(`global:${name}`)
      .digest()
      .subarray(0, 8)
      .equals(built.data.subarray(0, 8)),
  );
type Cost = { units: number; writable: number; bytes: number };
/** The costliest call of each step the story sent, by its compute. */
const costliest = new Map<string, Cost>();

async function asAdmin(built: TransactionInstruction): Promise<string> {
  const signature = await send(rollup, built, admin);
  const step = stepOf(built);
  if (step) {
    const units = await computeUnits(signature);
    if (units > (costliest.get(step)?.units ?? -1)) {
      const writable = new Set([
        admin.publicKey.toBase58(),
        ...built.keys
          .filter((key) => key.isWritable)
          .map((key) => key.pubkey.toBase58()),
      ]).size;
      costliest.set(step, {
        units,
        writable,
        bytes: transactionBytes([built], admin.publicKey),
      });
    }
  }
  return signature;
}
const pause = (paused: boolean) =>
  asAdmin(instructions.setPaused(admin.publicKey, paused));
/** The resume after the switch, which names every market extension the root record lists. */
const resumed = async () =>
  asAdmin(
    nextCalls.resume(
      admin.publicKey,
      marketsWithExt(await throughThePort(nextAddresses.root4)),
    ),
  );

/** Sends `built` until the record shows `done`, at most `most` times; the count it took. */
async function repeated(
  built: () => TransactionInstruction,
  done: (state: MigrationState) => boolean,
  most: number,
): Promise<number> {
  for (let call = 1; call <= most; call += 1) {
    await asAdmin(built());
    if (done(await record())) return call;
  }
  throw new Error(`not done after ${most} calls`);
}

/** The slots each pool page is taken to: the seats homed on it. */
const slotsFor = (page: number, seats: number) =>
  Math.max(1, homedSeats(page, seats));

const triggerBook = async () =>
  decodeTriggerBook(await throughThePort(addresses.triggers(PERP)));

describe("the move to the next layout", () => {
  const cast = {} as { trader: Trader; seller: Trader; holder: Trader };

  after(() => {
    for (const [step, { units, writable, bytes }] of costliest) {
      console.log(
        `      CU | ${step}, the costliest call, ${writable} writable, ${bytes} bytes | ${units}`,
      );
    }
  });

  before(async () => {
    cast.trader = await fundedTrader(5n * USD);
    cast.seller = await fundedTrader(100n * USD);
    cast.holder = await fundedTrader(USD);
    await fundedWith(cast.holder, mints.nSOL, SOL_HELD);
    await deposited(cast.holder, mints.nSOL, SOL, SOL_HELD);
    await setupMarket(rollup, admin, UNFINISHED, perpMarket());
    await asAdmin(
      instructions.updateMarket(admin.publicKey, UNFINISHED, UNFINISHED_LIMITS),
    );
    const mark = await freshMark(PERP);
    const lots = leastLots(mark);
    const ask = await cast.seller.client.placeOrder(
      PERP,
      order(SIDE.ask, ORDER_TYPE.postOnly, mark, lots),
    );
    expect(landed(ask).status).to.equal(RESULT_STATUS.rested);
    const bid = await cast.trader.client.placeOrder(
      PERP,
      order(SIDE.bid, ORDER_TYPE.limit, mark, lots),
    );
    expect(landed(bid).status).to.equal(RESULT_STATUS.filled);
    const stop = await cast.trader.client.setTrigger(PERP, {
      kind: TRIGGER_KIND.stopLoss,
      triggerPrice: mark - 1_000n,
      worstPrice: mark - 3_000n,
      size: 0n,
    });
    expect(stop.status, `refused with error ${stop.code}`).to.not.equal(
      RESULT_STATUS.refused,
    );
  });

  it("runs no step before the freeze, and freezes only a paused exchange for the admin", async () => {
    await refuses(
      asAdmin(moves.migrateRoot(admin.publicKey, EXISTING)),
      "LayoutNotActive",
      "a step on the current layout",
    );
    await refuses(asAdmin(moves.freeze(admin.publicKey)), "MigrationNotPaused");
    await pause(true);
    await refuses(
      send(rollup, moves.freeze(stranger.publicKey), stranger),
      "NotAdmin",
    );
    expect(await layout()).to.equal(EXCHANGE_LAYOUT);
  });

  it("freezes the exchange, after which no trader, keeper or pause call changes anything", async () => {
    await snapshot(addresses.exchange);
    await asAdmin(moves.freeze(admin.publicKey));
    expect(await layout()).to.equal(LAYOUT_FROZEN);
    for (const address of [...oldAccounts(), addresses.triggers(PERP)]) {
      await snapshot(address);
    }
    const ledger = await throughThePort(addresses.ledger);
    const { trader } = cast;
    await refuses(
      attempted(trader, (use, clientOrderId, expiresAt) =>
        instructions.placeOrder(
          call(trader, use, PERP, clientOrderId, expiresAt),
          order(SIDE.bid, ORDER_TYPE.postOnly, 1n, 1n),
        ),
      ),
      "LayoutNotActive",
      "a trader's order",
    );
    await refuses(
      attempted(trader, (use, clientOrderId, expiresAt) =>
        instructions.setTrigger(
          call(trader, use, PERP, clientOrderId, expiresAt),
          {
            kind: TRIGGER_KIND.takeProfit,
            triggerPrice: 1n << 40n,
            worstPrice: 1n,
            size: 0n,
            expiry: 0n,
            secret: randomSecret(),
          },
        ),
      ),
      "LayoutNotActive",
      "a take profit set while frozen",
    );
    expect(
      (await triggerBook()).slots[trader.seat].stopLoss.active,
      "the stop set before the freeze is dropped only by the clearing step",
    ).to.equal(true);
    await refuses(pause(false), "LayoutNotActive", "the pause stays on");
    await refuses(
      asAdmin(moves.freeze(admin.publicKey)),
      "LayoutNotActive",
      "frozen twice",
    );
    expect(Buffer.from(await throughThePort(addresses.ledger))).to.deep.equal(
      Buffer.from(ledger),
    );
  });

  it("closes after an abort, for the admin alone, the accounts the move created, sealed or not, and gives their rent back to the exchange", async () => {
    await asAdmin(moves.migrateRoot(admin.publicKey, EXISTING));
    await asAdmin(moves.migratePoolPage(admin.publicKey, 1));
    await asAdmin(moves.migrateHeap(admin.publicKey, PERP));
    await asAdmin(
      moves.migrateMarketExt(
        admin.publicKey,
        PERP,
        launchExtSettings(ASSET_CLASS.crypto),
      ),
    );
    const created: [MovedKind, number][] = [
      [MOVED_KIND.record, 0],
      [MOVED_KIND.census, 0],
      [MOVED_KIND.root4, 0],
      [MOVED_KIND.stats4, 0],
      [MOVED_KIND.riskPage, 0],
      [MOVED_KIND.poolPage, 1],
      [MOVED_KIND.heap, PERP],
      [MOVED_KIND.marketExt, PERP],
    ];
    await refuses(
      asAdmin(moves.closeMovedAccount(admin.publicKey, MOVED_KIND.root4)),
      "LayoutNotActive",
      "while frozen",
    );
    await asAdmin(moves.abort(admin.publicKey));
    await refuses(
      send(
        rollup,
        moves.closeMovedAccount(stranger.publicKey, MOVED_KIND.root4),
        stranger,
      ),
      "NotAdmin",
    );
    const float = () => rollup.getBalance(addresses.exchange);
    const before = await float();
    let rent = 0;
    for (const [kind, id] of created) {
      const address = moves.movedAccount(kind, id);
      const held = await rollup.getAccountInfo(address);
      expect(held, `kind ${kind}, id ${id}`).to.not.equal(null);
      rent += held?.lamports ?? 0;
      await asAdmin(moves.closeMovedAccount(admin.publicKey, kind, id));
      expect(
        await rollup.getAccountInfo(address),
        `kind ${kind}, id ${id}, closed`,
      ).to.equal(null);
    }
    expect((await float()) - before).to.be.at.least(rent);
    await asAdmin(moves.freeze(admin.publicKey));
    expect((await record()).freezes, "a new record").to.equal(1);
  });

  it("gives back on an abort every account as the freeze found it, paused, but the take profits and stop losses already dropped, which stay dropped, and freezes again with every step to do again", async () => {
    await asAdmin(moves.migrateRoot(admin.publicKey, EXISTING));
    const steps = MIGRATION_STEP.root4 | MIGRATION_STEP.stats4;
    expect((await record()).steps).to.equal(steps);
    const { trader } = cast;
    await repeated(
      () => moves.clearTriggers(admin.publicKey, PERP),
      (state) => state.clearedTo[PERP] > trader.seat,
      migrationCalls((await record()).seats).clear,
    );
    await refuses(
      send(rollup, moves.abort(stranger.publicKey), stranger),
      "NotAdmin",
    );
    await asAdmin(moves.abort(admin.publicKey));
    expect(await layout()).to.equal(EXCHANGE_LAYOUT);
    expect(
      decodeExchange(await throughThePort(addresses.exchange)).paused,
    ).to.equal(true);
    for (const address of [addresses.exchange, ...oldAccounts()]) {
      expect(
        Buffer.from(await throughThePort(address)),
        `${address.toBase58()} as the freeze found it`,
      ).to.deep.equal(atFreeze.get(address.toBase58()));
    }
    const frozenBook = decodeTriggerBook(
      atFreeze.get(addresses.triggers(PERP).toBase58()) ?? Buffer.alloc(0),
    );
    const book = await triggerBook();
    book.slots.forEach((slot, seat) => {
      for (const kind of ["takeProfit", "stopLoss"] as const) {
        if (slot[kind].active) {
          expect(
            slot[kind],
            `seat ${seat}, a record held at the freeze`,
          ).to.deep.equal(frozenBook.slots[seat][kind]);
        }
      }
    });
    expect(frozenBook.slots[trader.seat].stopLoss.active).to.equal(true);
    expect(
      book.slots[trader.seat].stopLoss.active,
      "a stop loss dropped before the abort stays dropped",
    ).to.equal(false);
    expect((await record()).steps, "the abort reads no record").to.equal(steps);
    await asAdmin(moves.freeze(admin.publicKey));
    const state = await record();
    expect(state.freezes).to.equal(2);
    expect([state.steps, state.counted, state.cleared]).to.deep.equal([
      0, 0, 0,
    ]);
  });

  it("refuses the steps out of order", async () => {
    await refuses(
      asAdmin(moves.migrateHeap(admin.publicKey, PERP)),
      "MigrationStepOrder",
      "a heap before the root record",
    );
    await refuses(
      asAdmin(moves.countSeats(admin.publicKey, COUNT, PERPS)),
      "MigrationStepOrder",
      "the census before every trigger book is cleared",
    );
    await refuses(
      asAdmin(moves.migrateMeter(admin.publicKey, CAP, token())),
      "MigrationStepOrder",
      "the meter before the census",
    );
  });

  it("drops every take profit and stop loss as their owners cancelling them would, and a repeat changes nothing", async () => {
    const { seats } = await record();
    for (const marketId of PERPS) {
      const bit = 1 << marketId;
      await repeated(
        () => moves.clearTriggers(admin.publicKey, marketId),
        (state) => (state.cleared & bit) !== 0,
        migrationCalls(seats).clear,
      );
    }
    const book = await triggerBook();
    expect(
      book.slots.filter(
        (slot) => slot.takeProfit.active || slot.stopLoss.active,
      ),
    ).to.deep.equal([]);
    const cleared = Buffer.from(await throughThePort(addresses.triggers(PERP)));
    await asAdmin(moves.clearTriggers(admin.publicKey, PERP));
    expect(
      Buffer.from(await throughThePort(addresses.triggers(PERP))),
    ).to.deep.equal(cleared);
    await refuses(
      send(rollup, moves.clearTriggers(stranger.publicKey, PERP), stranger),
      "NotAdmin",
    );
  });

  it("creates the root record, the risk pages, the pool pages with their reserves, the sidecar, the heaps and the extensions, each step safe to send again", async () => {
    await asAdmin(moves.migrateRoot(admin.publicKey, EXISTING));
    await asAdmin(moves.migrateRoot(admin.publicKey, EXISTING));
    for (let page = 1; page < 7; page += 1) {
      await asAdmin(moves.migrateRiskPage(admin.publicKey, page));
    }
    await asAdmin(moves.migrateRiskPage(admin.publicKey, 1));
    expect((await record()).riskPages).to.equal(MIGRATION_RISK_PAGES_ALL);

    const { seats } = await record();
    for (const page of POOL_PAGE_NUMBERS) {
      const slots = slotsFor(page, seats);
      const bit = 1 << page;
      await repeated(
        () => moves.migratePoolPage(admin.publicKey, page),
        (state) => (state.poolPages & bit) !== 0,
        migrationCalls(seats).poolPage,
      );
      const state = await record();
      expect(state.pageReserve[page - 1]).to.equal(homedSeats(page, seats));
      expect(state.pageCapacity[page - 1]).to.equal(slots);
    }
    expect((await record()).poolPages).to.equal(MIGRATION_POOL_PAGES_ALL);

    const sidecarCalls = await repeated(
      () => moves.migrateSidecar(admin.publicKey),
      (state) => (state.steps & MIGRATION_STEP.sidecar) !== 0,
      migrationCalls(seats).sidecar,
    );
    expect(sidecarCalls).to.equal(migrationCalls(seats).sidecar);
    expect(
      decodeRoot4(await throughThePort(nextAddresses.root4)).homePages,
    ).to.equal(HOME_PAGES_ON);

    for (const marketId of PERPS) {
      const bit = 1 << marketId;
      const heapCalls = await repeated(
        () => moves.migrateHeap(admin.publicKey, marketId),
        (state) => (state.heaps & bit) !== 0,
        migrationCalls(seats).heap,
      );
      expect(heapCalls, "one call a growth step").to.equal(
        migrationCalls(seats).heap,
      );
      await asAdmin(
        moves.migrateMarketExt(
          admin.publicKey,
          marketId,
          launchExtSettings(ASSET_CLASS.crypto),
        ),
      );
    }
    await refuses(
      asAdmin(
        moves.migrateMarketExt(
          admin.publicKey,
          SPOT,
          launchExtSettings(ASSET_CLASS.crypto),
        ),
      ),
      "MigrationMarketMismatch",
      "a spot market",
    );
    const root = decodeRoot4(await throughThePort(nextAddresses.root4));
    expect(root.gates, "every feature gate stays closed").to.equal(0);
  });

  it("counts every seat once, and the census agrees with every book", async () => {
    const { seats } = await record();
    const calls = Math.ceil(seats / COUNT);
    await repeated(
      () => moves.countSeats(admin.publicKey, COUNT, PERPS),
      (state) => state.finished,
      calls,
    );
    await refuses(
      asAdmin(moves.countSeats(admin.publicKey, COUNT, PERPS)),
      "MigrationStepOrder",
      "a count after the last seat",
    );
    expect((await record()).counted).to.equal(seats);
  });

  it("writes the meter at what the census found and switches, and no step runs after", async () => {
    const { booked } = await record();
    await refuses(
      asAdmin(moves.migrateMeter(admin.publicKey, booked - 1n, token())),
      "MigrationCapBelowBooked",
    );
    await asAdmin(moves.migrateMeter(admin.publicKey, CAP, token()));
    const meter = decodeMeter(await throughThePort(moves.meter));
    expect([meter.booked, meter.highWater, meter.cap]).to.deep.equal([
      booked,
      booked,
      CAP,
    ]);
    expect((await record()).steps).to.equal(MIGRATION_STEPS_ALL);

    await asAdmin(moves.activate(admin.publicKey, token()));
    expect(await layout()).to.equal(EXCHANGE_LAYOUT_NEXT);
    await refuses(asAdmin(moves.abort(admin.publicKey)), "LayoutNotActive");
    await refuses(
      asAdmin(moves.activate(admin.publicKey, token())),
      "LayoutNotActive",
    );
    await resumed();
  });

  it("pays out after the switch a balance of a token other than the collateral, which the move left on its seat and the meter does not book", async () => {
    const { holder } = cast;
    const seatHolds = async () =>
      (await ledgerThroughThePort()).seats[holder.seat].spot[NSOL];
    expect(await seatHolds()).to.deep.equal({
      available: SOL_HELD,
      locked: 0n,
    });
    const to = tokenAccount(holder, mints.nSOL);
    const [paid, held, booked] = [
      await balanceOf(to),
      await balanceOf(solCustody()),
      decodeMeter(await throughThePort(moves.meter)).booked,
    ];
    await send(
      rollup,
      nextCalls.withdraw(
        holder.owner.publicKey,
        to,
        custodyOf(mints.nSOL),
        SOL,
        SOL_HELD,
        [0],
      ),
      holder.owner,
    );
    expect((await balanceOf(to)) - paid).to.equal(SOL_HELD);
    expect(held - (await balanceOf(solCustody()))).to.equal(SOL_HELD);
    expect((await seatHolds()).available).to.equal(0n);
    expect(decodeMeter(await throughThePort(moves.meter)).booked).to.equal(
      booked,
    );
  });

  it("builds each perp market's heap at two entries a seat in whole growth steps, on which attached exits open and a keeper's pass runs", async () => {
    const { seats } = await record();
    const { heapCapacities } = decodeRoot4(
      await throughThePort(nextAddresses.root4),
    );
    for (const marketId of PERPS) {
      expect(heapCapacities[marketId]).to.be.at.least(2 * seats);
      expect(heapCapacities[marketId] - HEAP_GROW_ENTRIES).to.be.below(
        2 * seats,
      );
    }
    for (const gates of [
      CORE4,
      CORE4 | NEW_CLAIMS,
      CORE4 | NEW_CLAIMS | ATTACHED_EXITS,
    ]) {
      await asAdmin(nextCalls.setFeatures(admin.publicKey, gates));
    }
    for (const marketId of PERPS) {
      await asAdmin(
        nextCalls.fireTriggers(
          marketId,
          FIRES_PER_PASS,
          riskPagesOf(PERPS),
          POOL_PAGE_NUMBERS,
          true,
        ),
      );
    }
    await asAdmin(nextCalls.setFeatures(admin.publicKey, 0));
  });
});
