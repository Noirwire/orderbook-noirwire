/**
 * The bots on the next layout (`ops/crank.ts`, `ops/sessions.ts`, `ops/keeper.ts`),
 * driven by the same functions they run: the session bot opens and closes the stock
 * market S by its calendar with the session authority's key, never names a crypto
 * market, and sends nothing once the chain agrees; the crank's sync of a closed
 * market is never refused as closed, and the closed hours keep its incidents out of
 * the give-up; one keeper pass over every perp market the story holds (liquidation
 * ranges halved as the keeper halves them, a funding settle and a trigger pass each)
 * is measured against the pass's deadline; and the shortfall is reconciled through
 * the custody meter's scan and apply within the calls a pass may send. Runs after
 * the sizing story.
 */
import { expect } from "chai";
import { Keypair, PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  Instructions,
  LIQUIDATION_STATUS,
  MARKET_STATUS,
  MAX_COMPUTE_UNITS,
  MeterInstructionsV4,
  ORDER_KEYS,
  POOL_PAGE_NUMBERS,
  RESULT_KIND,
  RESULT_STATUS,
  SESSION,
  SESSIONS,
  accountsCursor,
  decodeMeter,
  marketsWithExt,
  positionOn,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { readerOf, riskRows, sessionStatesOf } from "../../ops/bot-reads";
import { countedByHours } from "../../ops/crank-hours";
import {
  accountsLanes,
  afterAccountsCall,
  spreadLanes,
  sweepOf,
  type AccountsLane,
} from "../../ops/keeper-accounts";
import {
  firePass,
  keeperCalls,
  priceSync,
  riskPagesOf,
} from "../../ops/keeper-layout";
import {
  meterCallsPerPass,
  meterRefusal,
  nextMeterStep,
} from "../../ops/keeper-pass";
import { finishedPerps } from "../../ops/keeper-reads";
import { CALENDAR } from "../../ops/session-calendar";
import {
  REOPEN_GRACE_SECONDS,
  marketHours,
  sessionPlan,
} from "../../ops/session-plan";
import {
  errorCode,
  passDeadlineSeconds,
  rangesAfterFailure,
  refusalOutcome,
  restOfRange,
  seatRanges,
  sweepRangeSeats,
  worstPriceFor,
  type SeatRange,
} from "../../ops/upkeep";
import {
  PROGRAM_ID,
  addresses,
  admin,
  computeUnits,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  throughThePort,
} from "../support";
import { oracle, refuses, stranger, type Trader } from "../orderbook/world";
import { bid, measured, offer, reportedUnits } from "./markets";
import { ledgerSeats, perpsOnChain } from "./protection-support";
import { seatedWith } from "./seats";
import {
  afterLastAccepted,
  gatesOnChain,
  keyedCall,
  next,
  nextAddresses,
  riskRowOnChain,
  seatOf,
  type KeyedBuild,
} from "./tracer";

/** The stock market the funding story gave an extension, and its crypto neighbour. */
const S = 48;
const K = 49;
/** A Wednesday at 16:00 and the next morning at 10:00, New York time: the close and the open. */
const CLOSE = Date.parse("2027-02-10T21:00:00Z");
const OPEN = Date.parse("2027-02-11T15:00:00Z");
/** `SessionClosed`: the program does not return it for a sync as built. */
const SESSION_CLOSED = 6220;
/** The keeper's range off the next layout (`KEEPER_RANGE`), which a metered range does not read. */
const KEEPER_RANGE = 64;
/** The takeovers the keeper lets one range make. */
const TAKEOVERS_PER_CALL = 4;
/** The scan's window the keeper starts at. */
const SCAN_SEATS = 2_048;

const current = new Instructions(PROGRAM_ID);
const reader = readerOf({
  getAccountInfo: async (address: PublicKey) => ({
    data: await throughThePort(address),
  }),
});
const held = {
  get: async (address: PublicKey) => ({
    data: await throughThePort(address),
  }),
  fresh: async () => {},
  markBusy: () => {},
};

const story = {} as {
  gates: number;
  authority: Keypair;
  closed: number[];
  rangeCalls: number;
};

/** The market the account-wide story's seat holds, at five times leverage with maintenance at 5%, and another it holds nothing on. */
const OWN = 47;
const OTHER = 52;
const ENTRY = 150_000n;
const VICTIM_LOTS = 10n;
/** Buys ten lots at `ENTRY` for a fee of 750 and is left 399,250: sound there, and at `FALLEN` worth 49,250 against a maintenance of 57,500. */
const VICTIM_COLLATERAL = 400_000n;
const FALLEN = 115_000n;

async function sessionsOnChain() {
  const ids = marketsWithExt(await throughThePort(nextAddresses.root4));
  return sessionStatesOf(await riskRows(PROGRAM_ID, reader, ids));
}

/**
 * The oracle prints market `marketId`'s mark again, unchanged, stamped now, as the
 * crank keeps a market's mark fresh up to its close: a close on a mark older than the
 * market's max price age is refused, and S's last print came from the funding story.
 */
async function markedFresh(marketId: number) {
  await afterLastAccepted(marketId);
  const { mark } = await riskRowOnChain(marketId);
  await send(
    rollup,
    next.publishPrice(
      oracle.publicKey,
      marketId,
      mark,
      BigInt(await rollupNow()),
      true,
    ),
    oracle,
  );
}

/** Every call the session bot's plan holds at `nowMs`, sent as the session authority. */
async function sessionRound(nowMs: number) {
  const plan = sessionPlan(await sessionsOnChain(), CALENDAR, nowMs, true);
  for (const { marketId, to } of plan.steps) {
    await send(
      rollup,
      next.setSession(story.authority.publicKey, marketId, to),
      story.authority,
    );
  }
  return plan;
}

/** The seats below the highest one that has an owner. */
async function seatsInUse(): Promise<number> {
  const { seats } = await ledgerThroughThePort();
  let highest = 0;
  seats.forEach(({ owner }, at) => {
    if (!owner.equals(PublicKey.default)) highest = at + 1;
  });
  return highest;
}

describe("the bots on the next layout", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    story.authority = Keypair.generate();
    story.closed = [];
    await send(
      rollup,
      next.setFeatures(admin.publicKey, story.gates | SESSIONS),
      admin,
    );
    await send(
      rollup,
      next.setSessionAuthority(admin.publicKey, story.authority.publicKey),
      admin,
    );
  });

  after(async () => {
    for (const id of story.closed) {
      if ((await riskRowOnChain(id)).session !== SESSION.closed) continue;
      await send(
        rollup,
        next.setSession(admin.publicKey, id, SESSION.open),
        admin,
      );
    }
    await send(rollup, next.setFeatures(admin.publicKey, story.gates), admin);
  });

  it("opens and closes a stock market by its calendar as the session authority, never names a crypto market, and sends nothing once the chain agrees", async () => {
    const opening = await sessionRound(OPEN);
    expect(opening.wanted.has(K), "a crypto market has no schedule").to.equal(
      false,
    );
    expect((await riskRowOnChain(S)).session).to.equal(SESSION.open);
    expect((await sessionRound(OPEN)).steps).to.deep.equal([]);
    await markedFresh(S);
    const closing = await sessionRound(CLOSE);
    story.closed = closing.steps
      .filter(({ to }) => to === SESSION.closed)
      .map(({ marketId }) => marketId);
    expect(closing.steps).to.deep.include({ marketId: S, to: SESSION.closed });
    expect(closing.steps.some(({ marketId }) => marketId === K)).to.equal(
      false,
    );
    expect((await riskRowOnChain(S)).session).to.equal(SESSION.closed);
    expect((await sessionRound(CLOSE)).steps).to.deep.equal([]);
    await refuses(
      send(
        rollup,
        next.setSession(story.authority.publicKey, S, SESSION.closed),
        story.authority,
      ),
      "SessionTransitionInvalid",
    );
  });

  it("syncs a closed stock market as the crank does, never refused as closed, and counts none of its incidents toward the give-up", async () => {
    const row = await riskRowOnChain(S);
    expect(row.session).to.equal(SESSION.closed);
    const { layout, finished } = await finishedPerps(addresses, held);
    expect(layout).to.equal(EXCHANGE_LAYOUT_NEXT);
    const market = finished.find(({ id }) => id === S);
    if (!market) throw new Error(`market ${S} is not a finished perp market`);
    const sync = priceSync(current, layout)(
      S,
      market.feed.binding.account,
      true,
    );
    const outcome = await send(rollup, sync, stranger).then(
      () => "synced",
      (error: Error) => {
        expect(errorCode(error.message), error.message).not.to.equal(
          SESSION_CLOSED,
        );
        return refusalOutcome(error.message);
      },
    );
    console.log(`      sync of closed market ${S}: ${outcome}`);
    const hours = marketHours(
      {
        marketId: S,
        assetClass: row.assetClass,
        session: row.session,
        sessionChangedAt: Number(row.sessionChangedAt),
      },
      CALENDAR,
      await rollupNow(),
      Date.now(),
      REOPEN_GRACE_SECONDS,
    );
    expect(hours).to.equal("closed");
    for (const each of ["silent", "dislocated", "settling"] as const) {
      expect(countedByHours(each, hours).counted).to.equal("unchanged");
    }
  });

  it("measures one keeper pass over every perp market, each market's whole table in one range per order key that goes on from where its compute ended, a funding settle and a trigger pass each, against the pass's deadline", async () => {
    const perps = await perpsOnChain();
    const pages = riskPagesOf(perps);
    const extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    const capacity = await ledgerSeats();
    const inUse = Math.min(capacity, await seatsInUse());
    const rangeSeats = sweepRangeSeats(
      true,
      capacity,
      KEEPER_RANGE,
      ORDER_KEYS,
    );
    const liquidator = await seatedWith(2_000_000n);
    const units: number[] = [];
    const failures: string[] = [];
    let halved = 0;
    let swept = 0;
    let liquidationSeconds = 0;
    const began = Date.now();
    for (const id of perps) {
      const row = await riskRowOnChain(id);
      if (row.mark === 0n || row.status === MARKET_STATUS.paused) continue;
      swept += 1;
      const withExt = extended.includes(id);
      const pending: SeatRange[] = seatRanges(capacity, rangeSeats);
      const sweepBegan = Date.now();
      while (pending.length > 0) {
        const range = pending.shift() as SeatRange;
        try {
          const ranged = await measured(
            liquidator,
            (use, clientOrderId, expiresAt) =>
              next.liquidateRange(
                {
                  ...keyedCall(liquidator, use, id, clientOrderId, expiresAt),
                  riskPages: pages,
                  poolPages: POOL_PAGE_NUMBERS,
                  withExt,
                },
                {
                  ...range,
                  size: row.openInterestCap,
                  worstPrice: worstPriceFor(row.mark),
                  maxTakeovers: TAKEOVERS_PER_CALL,
                },
              ),
          );
          units.push(await computeUnits(ranged.signature));
          const rest = restOfRange(range, ranged.result);
          if (rest !== null) pending.unshift(rest);
        } catch (error) {
          const message = error instanceof Error ? error.message : `${error}`;
          const again = rangesAfterFailure(range, message);
          if (again.length === 0) {
            failures.push(`market ${id} seat ${range.start}: ${message}`);
            continue;
          }
          halved += 1;
          pending.unshift(...again);
        }
      }
      liquidationSeconds += (Date.now() - sweepBegan) / 1_000;
      if (withExt) {
        await reportedUnits(
          "update_funding_v4 in a keeper pass",
          await send(rollup, next.updateFunding(id, true), stranger),
        );
      }
      await send(
        rollup,
        firePass(current, id, 8, perps, null, withExt),
        stranger,
      ).then(
        (signature) =>
          reportedUnits("fire_triggers_v4 in a keeper pass", signature),
        () => undefined,
      );
    }
    const tookSeconds = (Date.now() - began) / 1_000;
    const calls = Math.max(1, units.length + halved + failures.length);
    const callSeconds = liquidationSeconds / calls;
    const wholePassSeconds = liquidationSeconds / ORDER_KEYS;
    const deadline = passDeadlineSeconds(
      null,
      180,
      capacity,
      rangeSeats,
      ORDER_KEYS,
      swept,
    );
    console.log(
      `      keeper pass over ${swept} perp markets, ${inUse} of ${capacity} seats in use, ${rangeSeats} seats asked of a call: ${units.length} range calls, ${halved} halved, the most ${Math.max(0, ...units)} units, ${(callSeconds * 1_000).toFixed(0)} ms a call, ${tookSeconds.toFixed(1)} s with the funding settles and trigger passes; the liquidation ranges ${ORDER_KEYS} calls at a time would take about ${wholePassSeconds.toFixed(1)} s against a deadline of ${deadline} s`,
    );
    expect(failures, failures.join("\n")).to.deep.equal([]);
    expect(halved, "a range ends where its compute ends").to.equal(0);
    expect(
      units.every((each) => each <= MAX_COMPUTE_UNITS),
      "every range that landed fit one transaction",
    ).to.equal(true);
    expect(wholePassSeconds).to.be.below(deadline);
    story.rangeCalls = calls;
  });

  it("sweeps the table account-wide: a seat under maintenance on one market is named to a call that acts on another and taken over by the call that acts on its own, and a whole pass, each seat valued once, is fewer calls than a sweep per market", async () => {
    const perps = await perpsOnChain();
    const pages = riskPagesOf(perps);
    const extended = marketsWithExt(await throughThePort(nextAddresses.root4));
    const capacity = await ledgerSeats();
    const priced = async (id: number, price: bigint) => {
      await send(
        rollup,
        [
          next.resetPrice(
            admin.publicKey,
            id,
            price,
            BigInt(await rollupNow()),
          ),
          next.resumeMarket(admin.publicKey, id, pages),
        ],
        admin,
      );
      expect((await riskRowOnChain(id)).mark, `market ${id}`).to.equal(price);
    };
    const keyed = (
      trader: Trader,
      id: number,
      [use, clientOrderId, expiresAt]: Parameters<KeyedBuild>,
    ) => ({
      ...keyedCall(trader, use, id, clientOrderId, expiresAt),
      riskPages: pages,
      poolPages: POOL_PAGE_NUMBERS,
      withExt: extended.includes(id),
    });
    const ordered = async (trader: Trader, sample: OrderInput) =>
      (
        await measured(trader, (...call) =>
          next.placeOrder(keyed(trader, OWN, call), sample),
        )
      ).result;
    const sweeping = (liquidator: Trader, lane: AccountsLane, mark: bigint) =>
      measured(liquidator, (...call) =>
        next.liquidateAccounts(
          keyed(liquidator, lane.acting, call),
          sweepOf(lane, VICTIM_LOTS, worstPriceFor(mark), TAKEOVERS_PER_CALL),
        ),
      );

    await priced(OWN, ENTRY);
    await priced(OTHER, ENTRY);
    const maker = await seatedWith(20_000_000n);
    const liquidator = await seatedWith(20_000_000n);
    const victim = await seatedWith(VICTIM_COLLATERAL);
    expect((await ordered(maker, offer(ENTRY, VICTIM_LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    expect((await ordered(victim, bid(ENTRY, VICTIM_LOTS))).filled).to.equal(
      VICTIM_LOTS,
    );
    const alone = { start: victim.seat, count: 1, fromMarket: 0 };

    const sound = await sweeping(
      liquidator,
      { ...alone, acting: OTHER },
      ENTRY,
    );
    expect(
      [sound.result.kind, sound.result.code, sound.result.status],
      "a sound seat is passed",
    ).to.deep.equal([RESULT_KIND.liquidateAccounts, 0, RESULT_STATUS.done]);
    expect(accountsCursor(sound.result.orderSeq)).to.deep.equal({
      nextStart: victim.seat + 1,
      nextMarket: 0,
      named: false,
    });

    await priced(OWN, FALLEN);
    const named = await sweeping(
      liquidator,
      { ...alone, acting: OTHER },
      ENTRY,
    );
    await reportedUnits(
      "liquidate_accounts_v4, one seat named for another market",
      named.signature,
    );
    expect(named.result.code, "nothing is taken on another market").to.equal(0);
    expect(accountsCursor(named.result.orderSeq)).to.deep.equal({
      nextStart: victim.seat,
      nextMarket: OWN,
      named: true,
    });
    expect(positionOn(await seatOf(victim), OWN).base).to.equal(VICTIM_LOTS);
    const handed = afterAccountsCall(
      { ...alone, acting: OTHER },
      named.result,
      [OWN, OTHER],
    );
    expect(handed).to.deep.equal({ ...alone, fromMarket: OWN, acting: OWN });

    const taken = await sweeping(liquidator, handed as AccountsLane, FALLEN);
    await reportedUnits(
      "liquidate_accounts_v4, one seat taken over on its market",
      taken.signature,
    );
    expect(taken.result.code, "one takeover").to.equal(1);
    const lots = taken.result.filled;
    expect(lots > 0n && lots <= VICTIM_LOTS, `${lots} lots`).to.equal(true);
    expect(positionOn(await seatOf(victim), OWN).base).to.equal(
      VICTIM_LOTS - lots,
    );
    expect(positionOn(await seatOf(liquidator), OWN).base).to.equal(lots);
    expect(
      afterAccountsCall(handed as AccountsLane, taken.result, [OWN, OTHER]),
      "the seat is done",
    ).to.equal(null);

    const usable: number[] = [];
    const marks = new Map<number, bigint>();
    for (const id of perps) {
      const row = await riskRowOnChain(id);
      if (row.mark === 0n || row.status === MARKET_STATUS.paused) continue;
      usable.push(id);
      marks.set(id, row.mark);
    }
    const units: number[] = [];
    let pending = accountsLanes(0, capacity, ORDER_KEYS, usable[0]);
    const began = Date.now();
    while (pending.length > 0 && usable.length > 0) {
      expect(units.length, "the pass ends").to.be.below(2_000);
      const after: AccountsLane[] = [];
      for (const lane of spreadLanes(pending, ORDER_KEYS)) {
        const swept = await sweeping(
          liquidator,
          lane,
          marks.get(lane.acting) as bigint,
        );
        units.push(await computeUnits(swept.signature));
        if (
          swept.result.status === LIQUIDATION_STATUS.stalePrice &&
          usable.includes(lane.acting)
        ) {
          usable.splice(usable.indexOf(lane.acting), 1);
        }
        const rest = afterAccountsCall(lane, swept.result, usable);
        if (rest !== null) after.push(rest);
      }
      pending = after;
    }
    const seconds = (Date.now() - began) / 1_000;
    console.log(
      `      account-wide keeper pass over ${capacity} seats: ${units.length} calls where the sweep per market sent ${story.rangeCalls}, the most ${Math.max(0, ...units)} units, ${((seconds * 1_000) / Math.max(1, units.length)).toFixed(0)} ms a call, about ${(seconds / ORDER_KEYS).toFixed(1)} s ${ORDER_KEYS} calls at a time`,
    );
    expect(
      units.every((each) => each <= MAX_COMPUTE_UNITS),
      "every call fit one transaction",
    ).to.equal(true);
    expect(units.length).to.be.below(story.rangeCalls);
  });

  it("reconciles through the custody meter's scan and apply within the calls a pass may send, and only ever lowers what the markets record", async () => {
    const perps = await perpsOnChain();
    const meter = keeperCalls(current, EXCHANGE_LAYOUT_NEXT, perps, true).meter;
    if (!meter) throw new Error("no meter call on the next layout");
    const { meter: meterAddress } = new MeterInstructionsV4(PROGRAM_ID);
    const recorded = async () =>
      Promise.all(
        perps.map(async (id) => (await riskRowOnChain(id)).uncoveredShortfall),
      );
    const before = await recorded();
    const most = meterCallsPerPass(await ledgerSeats(), SCAN_SEATS, perps);
    let applied = false;
    let scanSeats = SCAN_SEATS;
    for (let call = 1; call <= most; call += 1) {
      const state = decodeMeter(await throughThePort(meterAddress));
      const step = nextMeterStep(state, scanSeats);
      if (step.kind === "scan" && applied) break;
      const instruction =
        step.kind === "scan" ? meter.scan(step.count) : meter.apply(step.page);
      const failed = await send(rollup, instruction, stranger).then(
        () => null,
        (error: Error) => error.message,
      );
      const refusal = failed === null ? null : meterRefusal(failed);
      if (refusal === null && step.kind === "apply") applied = true;
      if (refusal === null || refusal === "reread") continue;
      if (refusal === "compute" && step.kind === "scan") {
        scanSeats = Math.max(1, Math.floor(scanSeats / 2));
        continue;
      }
      expect(refusal, `${step.kind}: ${failed}`).to.equal("clear");
      break;
    }
    const after = await recorded();
    after.forEach((each, at) =>
      expect(each <= before[at], `market ${perps[at]}`).to.equal(true),
    );
  });
});
