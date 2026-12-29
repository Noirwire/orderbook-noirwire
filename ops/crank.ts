/**
 * Keeps every perp market and the USDC guard synced to MagicBlock's price
 * accounts. It holds a
 * websocket subscription (`ops/watching.ts`) on every account it decides from
 * (the exchange, each market and price feed, each bound price account, the
 * guard's) and keeps the latest copy of each in memory. Whenever one changes
 * it runs a round, after a short delay that is the same on every start and
 * differs between two cranks (`CRANK_PHASE_SEED`), and a round sends
 * `sync_price` or `sync_quote` when the price account holds an observation
 * newer than the one the program recorded. So a new MagicBlock stamp is synced
 * as soon as it arrives, and a round with nothing newer sends nothing and
 * reads nothing from the network. `CRANK_EVERY_MS` (200 by default; the whole
 * seconds of `CRANK_EVERY` still work) is the
 * most time between two rounds when nothing changes, so ages and staleness are
 * still judged on time. The rollup's clock is read once and counted forward,
 * and read again every 30 s.
 *
 * A socket is not trusted blindly. While MagicBlock's account, which publishes
 * about ten times a second, says nothing for 2 s, every account is read by
 * hand once a second until it speaks; with the socket healthy, every account
 * is read once every 10 s and compared with what the socket said. A change a
 * read shows that the socket has not delivered 1.5 s later is a socket fault:
 * it counts as a failure under the name `Rollup websocket` (so the crank gives
 * up and its supervisor starts it afresh, and no ping is sent meanwhile), the
 * crank reads by hand and subscribes again, with a longer wait each time. An
 * account that has not changed on the reads is the oracle's silence and not
 * a fault, as below. A move beyond the market's
 * `max_move_bps` between two observations the program takes dislocates the
 * market (RULES 9), so a crank that reads too seldom, or falls behind while it
 * backs off, turns a fast but continuous move into a dislocation and then a
 * settlement. A perp market whose market or price feed account cannot be read
 * counts as an unreadable source under its own name, like a price account that
 * cannot. Per source it logs the rollup clock minus the observation's publish
 * time, what came of it, and the state the program then records: the
 * market's status and price health, or the guard's state; a line that would
 * repeat the last one is held back for ten seconds. The crank exits non-zero,
 * so its supervisor starts it afresh, only on its own faults, which a restart
 * may mend: a rollup read that fails, a socket fault or a round past its
 * deadline, for `CRANK_GIVE_UP` seconds (and at least three rounds) in a row
 * (`ops/crank-sources.ts`). One source's trouble never stops it: a price
 * incident (a dislocated or settling market, a depegged guard) is alerted when
 * it begins, every three minutes and when it ends, and goes on being synced,
 * since only a sync settles it; a sync the program refuses, an account that
 * cannot be read and a send that does not answer within the source's own
 * deadline (two thirds of the round's) put that source alone on a backoff that
 * doubles from `CRANK_EVERY_MS` to 10 s. Every source's sync is sent at once,
 * so the others are synced every round meanwhile. Either holds the dead-man's
 * switch while it lasts and shows in the health file (`sources`: each
 * source's outcome, its failed rounds in a row and when it is tried again).
 *
 * The age logged for a source is signed: the rollup clock minus the
 * observation's publish time. A print stamped after the clock (negative age,
 * which the program refuses as `PriceFromTheFuture`) is not a failure: the
 * crank logs an `ALERT` line with the signed age and sends the print again a
 * second later, and it never counts toward the give-up.
 *
 * An oracle that publishes nothing newer (its newest observation is older
 * than the source's max age) is not the crank's failure and a restart cannot
 * mend it: the crank goes on, the source does not count toward the give-up,
 * one `ALERT` line says the oracle has published nothing for N seconds, one
 * `RECOVERED` line says it is back, and the alert is repeated every three
 * minutes while it lasts. The dead-man's switch keeps being pinged
 * meanwhile, since the crank is healthy; the alert is what tells someone.
 *
 * Two cranks on the same markets run side by side and wake on the same
 * change. Each waits 0 to 49 ms before its round, a delay worked out from its
 * key and `CRANK_PHASE_SEED` (set a different one on each when they share a
 * key), so the one with the shorter delay sends and the other usually finds
 * the mark already moved.
 *
 * Every source is read at MagicBlock's account, which lives only inside the
 * rollup, and synced with it as the one account beside the market's own. The
 * crank syncs a source when that account holds an observation newer than the
 * one the program recorded. A move beyond the limit is a refusal and counts as
 * a failure, so a stuck mark reaches whoever the supervisor tells before it
 * goes stale.
 *
 * After a round has synced its sources, each perp market whose sync landed,
 * or whose last pass was at least `FIRE_EVERY_MS` (1 s) ago, gets one
 * `fire_triggers` pass (take-profit and stop-loss orders the mark has
 * reached), at most `MAX_FIRES_PER_PASS` of them. On the next layout the pass
 * is `fire_triggers_v4`, only on a market whose trigger heap exists with the
 * pool on, and the round sends such a market's sync in one transaction with a
 * pass (`syncedWithPass`), so nobody acts between the mark the sync sets and
 * the pass that fires on it, unless the market still has a pass in flight or
 * its last such transaction failed. Each pass asks for one fire
 * (`NEXT_LAYOUT_FIRES_PER_PASS`), so none fails on what the private exits
 * behind it hold. The transaction with the sync is sent once and waited
 * on for at most half the round's deadline (`bundleWaitMs`): if it lands it
 * was the market's first pass of the round; on any failure (the program
 * refusing the pass, the pass running out of compute, no answer in that time)
 * the sync is sent alone at once, so a price never waits on a pass, the
 * market's next syncs go alone until one of its passes on its own lands, and
 * its pass is started on its own with the round's other passes, after every
 * sync. A sync the program refused inside that transaction is logged as the
 * sync's refusal, not the pass's. On the next layout a pass says nothing of
 * what it fired, so the crank reads the market's traded volume in the public
 * statistics around it: a pass after which the volume moved is followed at
 * once by another, up to `NEXT_LAYOUT_PASSES_PER_ROUND` in a round, and one
 * after which it did not ends the market's round. An exit that fired and
 * filled nothing moves no volume, so those behind it wait for the next round.
 * On the current layout the book is sealed, but the public stats account counts
 * each order a pass places, so the crank reads that counter around a pass: a
 * pass that may have left work is followed at once by another, up to four in
 * a round, and a round whose fourth pass is saturated too logs one `ALERT`
 * line. A pass with nothing due changes nothing, so an extra pass costs a fee
 * and no more; other passes and orders in the same moment can only cause one.
 * Otherwise a cascade, a retry coming due and the fairness cursor drain at a
 * pass a second or more with no new price, since rounds come at least every
 * `CRANK_EVERY_MS`.
 * A round starts the passes and does not wait for them, so a slow send never
 * delays the next price sync. At most one pass per market is in flight; a
 * market that still has one is skipped. Each pass ends on its own after
 * `CRANK_DEADLINE` seconds, which frees its market. A pass that fails is
 * logged on one line and holds back the ping to the dead-man's switch, in
 * every round, until that market's next pass succeeds; it never stops, delays
 * or counts toward giving up on the price rounds.
 *
 * On the next layout a round also starts, not awaited, one `update_funding_v4`
 * for each finished perp market whose last one was `FUNDING_EVERY_MS` (60 s)
 * ago, with the market's extension when the root record lists one, and each
 * sync names that extension too (`ops/crank-funding.ts`). A funding update
 * that fails is logged on one line and counts toward nothing.
 *
 * With `HEALTHCHECK_URL` set, a round with no error and no failing source or
 * open incident, then sends a plain GET to it, for a dead-man's switch outside the server, so the switch
 * means healthy and not only alive. A ping that fails is logged and dropped.
 *
 * An error while reading or sending in a round (an endpoint's 5xx or 429, a
 * refused connection, a timeout) does not stop it: it is logged and counts as
 * a failure for the source it hit, which backs off alone, or for the rollup
 * read, after which the pause before the next round doubles up to 60 s, back
 * to the usual pause after a good one. A round also has a deadline, `CRANK_DEADLINE` seconds (15 by default):
 * a request that never answers, as one can in a network outage, ends the round
 * as failed instead of holding the crank for as long as it hangs. Only a wrong
 * setup (a key file that cannot be read, an exchange not in the rollup, no
 * market bound to a price) stops it at once.
 *
 * On the next layout a stock or metal market may be closed (its session on
 * chain, or its schedule in `ops/session-calendar-data.json`). The program syncs a
 * closed market's price like an open one's, so the crank goes on syncing it,
 * but its silent feed is said once instead of alerted every three minutes,
 * and a price incident there, or within `CRANK_REOPEN_GRACE` seconds (1,800 by
 * default) after it opens, is alerted and not counted toward the give-up
 * (`ops/crank-hours.ts`): a gap at an open never restarts the crank and stops
 * every other market's sync. `CRANK_HEALTH_FILE`, when set, takes its health
 * (`ops/bot-health.ts`): each source's last sync and standing, each market's
 * mark age, funding age and hours, and the funding updates that failed.
 *
 * It skips preflight on the rollup and sends every round on the rollup
 * charging nothing for its calls, so every 5 s, as it writes its health, it
 * reads its key's balance there (`rollupFees`, `ops/upkeep.ts`): a fall at all
 * is an ALERT for an hour, as is a spend past `ROLLUP_SPEND_ALERT_PER_HOUR`
 * lamports in the last hour, and either holds back the ping; the health file
 * carries `rollupFees`.
 *
 * The Makefile is the way in (`make rehearsal-crank`).
 */
import {
  Connection,
  PublicKey,
  type Keypair,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  AddressesV4,
  EXCHANGE_LAYOUT_NEXT,
  MARKET_STATUS,
  MAX_FIRES_PER_PASS,
  NEW_FUNDING,
  ORACLE_HEALTH,
  QUOTE_STATE,
  clockOf,
  decodeExchange,
  decodeMarket,
  decodeRoot4,
  decodeStats,
  decodeStats4,
} from "../sdk/dist/index.js";
import { BOUND_EXPO, observationIn } from "../sdk/dist/operator/index.js";
import { errorLine, keyPath, run, sendingAs, type Target } from "./deployment";
import { HEARTBEAT_LABEL, at, heartbeatTo, heartbeatUrl } from "./heartbeat";
import {
  extendedMarkets,
  fundingDue,
  fundingSendable,
  fundingSettled,
  fundingTargets,
  startFundingUpdate,
  type FundingTarget,
} from "./crank-funding";
import {
  NEXT_LAYOUT_FIRES_PER_PASS,
  firePass,
  priceSync,
} from "./keeper-layout";
import { finishedPerps, marketsWithHeaps, perpMarketIds } from "./keeper-reads";
import { Health, healthFile } from "./bot-health";
import {
  fundingAges,
  riskRows,
  sessionStatesOf,
  woundDownMarkets,
} from "./bot-reads";
import { afterHeld, countedByHours, type Held } from "./crank-hours";
import {
  ROLLUP_READ,
  ROUND,
  SOCKET,
  crankFaults,
  sourceBackoff,
  sourceDeadlineSeconds,
  sourceDue,
  withoutWoundDown,
  type SourceBackoff,
} from "./crank-sources";
import { CALENDAR } from "./session-calendar";
import {
  REOPEN_GRACE_SECONDS,
  marketHours,
  type Hours,
  type MarketSessionState,
} from "./session-plan";
import { keyAt } from "./keys";
import { botStarts } from "./program";
import { send, sleep, withFullBudget } from "./sending";
import {
  CRANK_DELAY_SPAN_MS,
  SetupError,
  afterFire,
  afterOutcome,
  afterSilence,
  backoffMs,
  bundleWaitMs,
  configuredEveryMs,
  crankEveryMs,
  crankPhaseMs,
  errorCode,
  failedInstruction,
  failingSince,
  firePasses,
  futurePrintAlert,
  givenUp,
  guardIncident,
  MAX_DEADLINE_SECONDS,
  firesToStart,
  marketIncident,
  mayPing,
  nameIn,
  MAX_PASSES_PER_ROUND,
  NEXT_LAYOUT_PASSES_PER_ROUND,
  positiveInteger,
  refusalOutcome,
  resendDue,
  rollupFees,
  roundErrorKind,
  roundLineDue,
  roundWasGood,
  saturatedPassAlert,
  signedAgeSeconds,
  startUntilSettled,
  syncDecision,
  syncedWithPass,
  withDeadline,
  withIncident,
  type Silent,
  type Standing,
  type SyncOutcome,
  type SyncedSource,
} from "./upkeep";
import { AccountWatch, RollupClock, Wakeup } from "./watching";

/** A good round pings the dead-man's switch at most this often, since rounds come as fast as accounts change. */
const PING_EVERY_MS = 5_000;

/** What a round works with: the target, the held accounts and clock, the crank's key, its pace, its reopening grace and its health. */
type Rig = {
  on: Target;
  watch: AccountWatch;
  everyMs: number;
  clock: RollupClock;
  key: Keypair;
  reopenGraceSeconds: number;
  health: Health;
};
/** A good round writes the health file at most this often. */
const HEALTH_EVERY_MS = 5_000;
/**
 * The longest a round may take (`CRANK_DEADLINE`). A request that never
 * answers in an outage would otherwise hold the loop for as long as it hangs;
 * past this the round counts as failed and the next one starts. A round is a
 * few reads and at most a send per source, so this is long for one.
 */
const DEADLINE_SECONDS = 15;
/**
 * `CRANK_GIVE_UP`, in seconds: how long one source may fail, or stay in an
 * incident, before the crank exits. A time and not a count of rounds, so it
 * means the same at 200 ms between rounds as at a second.
 */
const GIVE_UP_SECONDS = 6;

type Settings = {
  everyMs: number | null;
  giveUpSeconds: number;
  deadlineSeconds: number;
  healthcheck: string | null;
  phaseSeed: string;
  reopenGraceSeconds: number;
  healthPath: string | undefined;
};

function settings(): Settings {
  return {
    everyMs: configuredEveryMs(
      process.env.CRANK_EVERY_MS,
      process.env.CRANK_EVERY,
    ),
    giveUpSeconds: positiveInteger(
      "CRANK_GIVE_UP",
      process.env.CRANK_GIVE_UP,
      GIVE_UP_SECONDS,
    ),
    deadlineSeconds: positiveInteger(
      "CRANK_DEADLINE",
      process.env.CRANK_DEADLINE,
      DEADLINE_SECONDS,
      MAX_DEADLINE_SECONDS,
    ),
    healthcheck: heartbeatUrl(process.env.HEALTHCHECK_URL),
    phaseSeed: process.env.CRANK_PHASE_SEED ?? "",
    reopenGraceSeconds: positiveInteger(
      "CRANK_REOPEN_GRACE",
      process.env.CRANK_REOPEN_GRACE,
      REOPEN_GRACE_SECONDS,
    ),
    healthPath: process.env.CRANK_HEALTH_FILE,
  };
}

/** What the program records for a source after a round, and how it is logged. */
type SourceState = { incident: SyncOutcome | null; shown: string };

/**
 * One MagicBlock price account the program takes the mark or the guard from,
 * and what syncing it takes. `oracle` names whoever publishes `account`, for
 * the alert when it is silent.
 */
type Source = {
  name: string;
  /** The perp market the source feeds, or null for the USDC guard. */
  marketId: number | null;
  oracle: string;
  account: PublicKey;
  /** The exponent the source is bound at: the guard's eight decimals, or a market binding's three, five or eight. */
  expo: number;
  /** The publish time of the newest observation the program took from it. */
  recorded: number;
  maxAge: number;
  sync: TransactionInstruction;
  /**
   * On the next layout, for a perp market whose trigger heap exists, the
   * transaction that carries the sync with a trigger pass of at most `max`
   * fires (`firePass`); null where the sync goes alone.
   */
  withPass: ((max: number) => TransactionInstruction[]) | null;
  /** The program's accounts a sync changes, read by hand after one is sent, ahead of their notifications. */
  touched: PublicKey[];
  state: () => Promise<SourceState>;
};

async function marketState(rig: Rig, id: number): Promise<SourceState> {
  const account = await rig.watch.get(rig.on.instructions.addresses.market(id));
  if (!account) return { incident: "unreadable", shown: "market unreadable" };
  const { status, oracleHealth } = decodeMarket(account.data).params;
  return {
    incident: marketIncident(oracleHealth),
    shown: `status ${nameIn(MARKET_STATUS, status)}, health ${nameIn(ORACLE_HEALTH, oracleHealth)}`,
  };
}

async function guardState(rig: Rig): Promise<SourceState> {
  const account = await rig.watch.get(rig.on.instructions.addresses.exchange);
  if (!account) return { incident: "unreadable", shown: "guard unreadable" };
  const { state } = decodeExchange(account.data).quote;
  return {
    incident: guardIncident(state),
    shown: `guard ${nameIn(QUOTE_STATE, state)}`,
  };
}

/**
 * Every bound source as the exchange, its markets and their price feeds now
 * say, and the name of each perp market whose market or price feed account
 * could not be read, so its failure is counted rather than skipped. A market
 * bound to no source has nothing to sync and is neither, and so is a perp
 * market of the next layout that the admin has not finished, whose sync the
 * program refuses (`finishedPerps`, the keeper's reader too). `perp` is every
 * perp market of the exchange's layout (the root record's on the next layout),
 * which a trigger pass names as its risk markets. Each sync is the layout's own
 * (`priceSync`). `heaped` is every perp market of the next layout whose trigger
 * heap exists with the pool on (`marketsWithHeaps`), the markets a pass goes to
 * there, each with its sync in the pass's transaction.
 */
async function sources(rig: Rig): Promise<{
  found: Source[];
  unreadable: string[];
  perp: number[];
  layout: number;
  heaped: number[];
  funding: FundingTarget[];
  extended: number[];
  sessions: MarketSessionState[];
  woundDown: Set<number>;
}> {
  const { on, watch } = rig;
  const { addresses } = on.instructions;
  const exchangeAccount = await watch.get(addresses.exchange);
  if (!exchangeAccount) {
    throw new SetupError("The exchange is not in the rollup.");
  }
  const exchange = decodeExchange(exchangeAccount.data);
  const found: Source[] = [];
  const {
    layout,
    ids: perp,
    finished,
    unreadable: missing,
  } = await finishedPerps(addresses, watch);
  const unreadable = missing.map((id) => `market ${id}`);
  const syncPrice = priceSync(on.instructions, layout);
  const root4 = await watch.get(new AddressesV4(addresses.programId).root4);
  const extended = extendedMarkets(layout, root4?.data ?? null);
  const heaped =
    layout === EXCHANGE_LAYOUT_NEXT
      ? await marketsWithHeaps(
          addresses.programId,
          watch,
          perp,
          (await perpMarketIds(addresses, watch)).poolOn,
        )
      : [];
  for (const { id, params, feed } of finished) {
    const { binding, source } = feed;
    if (binding.account.equals(PublicKey.default)) continue;
    const sync = syncPrice(id, binding.account, extended.includes(id));
    found.push({
      name: `market ${id}`,
      marketId: id,
      oracle: "MagicBlock's oracle",
      account: binding.account,
      expo: binding.expo,
      recorded: Number(source.publishTime),
      maxAge: Number(params.maxPriceAge),
      sync,
      withPass: heaped.includes(id)
        ? (max) =>
            firePass(
              on.instructions,
              id,
              max,
              perp,
              sync,
              extended.includes(id),
            )
        : null,
      touched: [addresses.market(id), addresses.priceFeed(id)],
      state: () => marketState(rig, id),
    });
  }
  const { quote } = exchange;
  if (!quote.account.equals(PublicKey.default)) {
    watch.markBusy(quote.account);
    found.push({
      name: "USDC guard",
      marketId: null,
      oracle: "MagicBlock's oracle",
      account: quote.account,
      expo: BOUND_EXPO,
      recorded: Number(quote.publishTime),
      maxAge: Number(quote.maxAge),
      sync: on.instructions.syncQuote(quote.account),
      withPass: null,
      touched: [addresses.exchange],
      state: () => guardState(rig),
    });
  }
  const funding = fundingSendable(
    fundingTargets(
      layout,
      finished.map(({ id }) => id),
      extended,
    ),
    root4 !== null && (decodeRoot4(root4.data).gates & NEW_FUNDING) !== 0,
    exchange.paused,
    new Set(
      finished
        .filter(({ params }) => params.status === MARKET_STATUS.paused)
        .map(({ id }) => id),
    ),
  );
  const woundDown = await woundDownMarkets(
    addresses.programId,
    watch,
    extended,
  );
  const sessions = sessionStatesOf(
    await riskRows(addresses.programId, watch, extended),
    woundDown,
  );
  return {
    found,
    unreadable,
    perp,
    layout,
    heaped,
    funding,
    extended,
    sessions,
    woundDown,
  };
}

/**
 * A source's round: its outcome, how old the newest observation is, and
 * whether its sync landed, which moved the mark.
 */
type Round = {
  outcome: SyncOutcome;
  ageSeconds: number | null;
  moved: boolean;
  /** Whether a trigger pass landed in the sync's transaction and left no sign of more work, so the round sends the market no other. */
  passed?: boolean;
  /** Whether that pass filled an order, so another follows it at once. */
  passFired?: boolean;
};

/** What the crank remembers of a source between rounds. */
type Memory = {
  /** The observation the program last refused, and when, so the same one is not sent every round. */
  refused: { publishTime: number; atMs: number; outcome: SyncOutcome } | null;
  /** The outcome last logged for it, and when. */
  logged: { outcome: SyncOutcome; atMs: number } | undefined;
  /** While the source is failing, when it is tried again (`sourceBackoff`). */
  backoff: SourceBackoff | null;
};

const memories = new Map<string, Memory>();

const memoryOf = (name: string): Memory => {
  const held = memories.get(name) ?? {
    refused: null,
    logged: undefined,
    backoff: null,
  };
  memories.set(name, held);
  return held;
};

/** The perp markets whose last pass sent with its sync failed for the pass: their syncs go alone until a pass on its own lands. */
const syncsAlone = new Set<number>();

/** When the crank last started each perp market's funding update (`fundingDue`). */
const fundingSentAtMs = new Map<number, number>();

/** Each perp market's funding updates that failed in a row (`fundingSettled`). */
const fundingFailures = new Map<number, number>();

/** Index of the sync in the transaction that carries it with a pass (`firePass`): after the compute request. */
const SYNC_IN_BUNDLE = 1;

/**
 * The public counter that says whether a trigger pass may have left work, read
 * now (`afterPass`): on the current layout the stats account's orders, which a
 * pass that used every fire slot moves by as many; on the next layout the
 * volume `marketId` has traded, which a fired order that filled moves.
 */
async function passCounter(
  on: Target,
  marketId: number,
  next: boolean,
): Promise<bigint> {
  const account = await on.rollup.getAccountInfo(
    next
      ? new AddressesV4(on.instructions.programId).stats4
      : on.instructions.addresses.stats,
  );
  if (!account) throw new SetupError("The stats account is not in the rollup.");
  return next
    ? decodeStats4(account.data).volume[marketId]
    : decodeStats(account.data).orders;
}

/**
 * The volume `marketId` has traded as last heard, without a read ahead of a
 * sync. It is never newer than the network's, so measuring from it can only
 * send one pass too many.
 */
async function heardVolume(rig: Rig, marketId: number): Promise<bigint> {
  const account = await rig.watch
    .get(new AddressesV4(rig.on.instructions.programId).stats4)
    .catch(() => null);
  return account ? decodeStats4(account.data).volume[marketId] : 0n;
}

/**
 * One sync of one source, and the line that logs it; with a trigger pass in its
 * transaction when `besidePass`, the source has one (`withPass`) and its
 * market's last pass with its sync did not fail. The round waits on that
 * transaction at most `bundleWaitMs` of its deadline before it sends the sync
 * alone.
 */
async function synced(
  rig: Rig,
  source: Source,
  clock: number,
  besidePass: boolean,
  deadlineSeconds: number,
): Promise<Round> {
  const { on, key: crank } = rig;
  const account = await rig.watch.get(source.account);
  const observation = account ? observationIn(account.data, source.expo) : null;
  const decision = syncDecision(
    observation?.publishTime ?? null,
    source.recorded,
    clock,
    source.maxAge,
  );
  const now = Date.now();
  const memory = memoryOf(source.name);
  let detail = "";
  let outcome: SyncOutcome = decision === "send" ? "synced" : decision;
  let sent = false;
  let moved = false;
  let passed = false;
  let passFired = false;
  if (decision === "send" && observation) {
    const { refused } = memory;
    if (
      refused?.publishTime === observation.publishTime &&
      !resendDue(refused.atMs, now)
    ) {
      outcome = refused.outcome;
    } else {
      sent = true;
      memory.refused = null;
      const connection = await sendingAs(on, crank);
      const landed = () => {
        moved = true;
      };
      const refused = (error: Error) => {
        detail = `: ${errorLine(error)}`;
        outcome = refusalOutcome(error.message);
        if (errorCode(error.message) !== null) {
          memory.refused = {
            publishTime: observation.publishTime,
            atMs: now,
            outcome,
          };
        }
      };
      const { marketId } = source;
      const bundled =
        besidePass && marketId !== null && !syncsAlone.has(marketId)
          ? source.withPass
          : null;
      if (bundled && marketId !== null) {
        const heard = await heardVolume(rig, marketId);
        await syncedWithPass(
          (instructions) => send(connection, instructions, crank),
          source.sync,
          bundled(NEXT_LAYOUT_FIRES_PER_PASS),
          bundleWaitMs(deadlineSeconds),
        ).then(async (bundleError) => {
          landed();
          if (bundleError === null) {
            const volume = await passCounter(on, marketId, true).catch(
              () => heard,
            );
            passFired = volume > heard;
            passed = !passFired;
            return;
          }
          if (failedInstruction(bundleError) === SYNC_IN_BUNDLE) {
            console.log(
              `${at()} ${source.name.padEnd(11)} sync refused in the transaction with its trigger pass, then sent alone: ${errorLine(bundleError)}`,
            );
            return;
          }
          syncsAlone.add(marketId);
          console.log(
            `${at()} ${source.name.padEnd(11)} trigger pass with the sync failed, the sync sent alone and the pass to follow on its own: ${errorLine(bundleError)}`,
          );
        }, refused);
      } else {
        await send(connection, source.sync, crank).then(landed, refused);
      }
    }
  }
  if (sent) await rig.watch.fresh(source.touched);
  const { incident, shown } = await source.state();
  const result = withIncident(outcome, incident);
  const ageSeconds = observation
    ? signedAgeSeconds(clock, observation.publishTime)
    : null;
  if (roundLineDue(memory.logged, result, sent, now)) {
    memory.logged = { outcome: result, atMs: now };
    const age = ageSeconds === null ? "unread" : `${ageSeconds} s`;
    console.log(
      `${at()} ${source.name.padEnd(11)} clock - publish ${age.padStart(6)}  ${result}${detail}; ${shown}`,
    );
    const alert =
      outcome === "future" && (ageSeconds === null || ageSeconds >= 0)
        ? `ALERT ${source.name}: the program refused the newest print as stamped after its clock; the crank sends it again in a second`
        : futurePrintAlert(source.name, ageSeconds);
    if (alert) console.log(`${at()} ${alert}`);
  }
  return { outcome: result, ageSeconds, moved, passed, passFired };
}

/**
 * A source's round under its own deadline (`sourceDeadlineSeconds`), with any
 * error that is not a wrong setup caught: it is logged on one line with the
 * source, and counts as an unreadable source, which backs off alone.
 */
async function syncedOrFailed(
  rig: Rig,
  source: Source,
  clock: number,
  besidePass: boolean,
  deadlineSeconds: number,
): Promise<Round> {
  try {
    return await withDeadline(`${source.name}'s sync`, deadlineSeconds, () =>
      synced(rig, source, clock, besidePass, deadlineSeconds),
    );
  } catch (error) {
    if (roundErrorKind(error) === "fatal") throw error;
    console.log(
      `${at()} ${source.name.padEnd(11)} round failed: ${errorLine(error)}`,
    );
    return { outcome: "unreadable", ageSeconds: null, moved: false };
  }
}

/**
 * `fire_triggers` passes on `marketId`. Anyone may send them and only the
 * fee payer signs. On the current layout a pass that may have left work is
 * followed at once by another, up to `MAX_PASSES_PER_ROUND` in all
 * (`afterPass` reads `passCounter` around each pass), and a round whose last
 * allowed pass was saturated too logs an alert. On the next layout each
 * `fire_triggers_v4` asks for `NEXT_LAYOUT_FIRES_PER_PASS` fires, and another
 * follows while the market's volume moves, up to `NEXT_LAYOUT_PASSES_PER_ROUND`
 * less the `sentWithSync` passes the round already sent with its sync. It
 * throws when a send fails or `signal` aborts before one; the caller says so on
 * one line, and the triggers it missed are taken by a later pass.
 */
async function fired(
  rig: Rig,
  marketId: number,
  perp: number[],
  layout: number,
  signal: AbortSignal,
  sentWithSync: number,
): Promise<void> {
  const { on, key: crank } = rig;
  const connection = await sendingAs(on, crank);
  const next = layout === EXCHANGE_LAYOUT_NEXT;
  const root4 = next
    ? await rig.watch.get(new AddressesV4(on.instructions.programId).root4)
    : null;
  const withExt = extendedMarkets(layout, root4?.data ?? null).includes(
    marketId,
  );
  await firePasses(
    async () => {
      await send(
        connection,
        next
          ? firePass(
              on.instructions,
              marketId,
              NEXT_LAYOUT_FIRES_PER_PASS,
              perp,
              null,
              withExt,
            )
          : withFullBudget(
              on.instructions.fireTriggers(marketId, MAX_FIRES_PER_PASS, perp),
            ),
        crank,
      );
      if (next) syncsAlone.delete(marketId);
    },
    () => passCounter(on, marketId, next),
    next ? NEXT_LAYOUT_FIRES_PER_PASS : MAX_FIRES_PER_PASS,
    (passes) => {
      if (!next) console.log(`${at()} ${saturatedPassAlert(marketId, passes)}`);
    },
    () => signal.throwIfAborted(),
    next ? NEXT_LAYOUT_PASSES_PER_ROUND - sentWithSync : MAX_PASSES_PER_ROUND,
  );
}

/** The trigger passes the crank has started: the markets with one in flight, and the markets whose last pass failed. */
type Fires = { inFlight: Set<number>; failing: ReadonlySet<number> };

/**
 * Starts a `fired` pass on `marketId` without waiting for it. A pass that
 * overruns its deadline marks the market failing at once, but the market stays
 * in flight until the send itself ends, so no second pass overlaps it; its
 * real outcome is then recorded in `fires`, and a late success clears the
 * mark.
 */
function startFire(
  rig: Rig,
  fires: Fires,
  marketId: number,
  perp: number[],
  layout: number,
  deadlineSeconds: number,
  sentWithSync: number,
): void {
  fires.inFlight.add(marketId);
  startUntilSettled(
    `Market ${marketId} trigger pass`,
    deadlineSeconds,
    (signal) => fired(rig, marketId, perp, layout, signal, sentWithSync),
    (error) => {
      console.log(
        `${at()} market ${marketId} trigger pass failed: ${errorLine(error)}`,
      );
      fires.failing = afterFire(fires.failing, marketId, true);
    },
    (failed) => settled(fires, marketId, failed),
  );
}

function settled(fires: Fires, marketId: number, failed: boolean): void {
  fires.inFlight.delete(marketId);
  fires.failing = afterFire(fires.failing, marketId, failed);
}

/**
 * What one round came to: the failure streaks after it, each source's silent
 * oracle, and whether an error ended any part of it.
 */
type RoundResult = {
  streaks: Map<string, number>;
  /** Each source the round read: its oracle's silence, or null while it publishes. */
  silent: Map<string, Silent | null>;
  /** Each source the round read: what its market's hours explain of it (`countedByHours`), or null. */
  held: Map<string, Held | null>;
  errored: boolean;
};

/** Each extended market's hours at `clock` and now, by id; a market not named is open. */
const hoursOf = (
  sessions: MarketSessionState[],
  clock: number,
  graceSeconds: number,
): Map<number, Hours> =>
  new Map(
    sessions.map((state) => [
      state.marketId,
      marketHours(state, CALENDAR, clock, Date.now(), graceSeconds),
    ]),
  );

/**
 * One round: every bound source read from what is held, a sync sent for each
 * newer observation, with a trigger pass in its transaction on a market whose
 * heap exists and that has no pass in flight, and then a trigger pass started,
 * not awaited, for each perp market whose sync landed or whose last pass was
 * `FIRE_EVERY_MS` ago, that has no pass in flight and whose pass did not go
 * with its sync. `firedAtMs` holds when each market's last pass started, and the round
 * records in it the passes that went with a sync and those it starts; a pass
 * that went with a sync is a pass that succeeded.
 */
async function round(
  rig: Rig,
  before: ReadonlyMap<string, number>,
  firedAtMs: Map<number, number>,
  fires: Fires,
  deadlineSeconds: number,
): Promise<RoundResult> {
  let streaks = new Map(before);
  const silent = new Map<string, Silent | null>();
  const held = new Map<string, Held | null>();
  let errored = false;
  let found: Source[] = [];
  let perp: number[] = [];
  let heaped: number[] = [];
  let funding: FundingTarget[] = [];
  let extended: number[] = [];
  let hours = new Map<number, Hours>();
  let layout: number | null = null;
  let clock = 0;
  try {
    const socket = await rig.watch.maintain();
    streaks = afterOutcome(
      streaks,
      SOCKET,
      socket.fault === null ? "synced" : "unreadable",
    );
    await rig.clock.ready();
    const read = await sources(rig);
    if (read.found.length === 0 && read.unreadable.length === 0) {
      throw new SetupError("No market or guard is bound to a price account.");
    }
    clock = rig.clock.seconds();
    const live = withoutWoundDown(read.found, read.woundDown, streaks);
    found = live.live;
    streaks = live.streaks;
    for (const name of live.cleared) {
      silent.set(name, null);
      held.set(name, null);
    }
    perp = read.perp;
    heaped = read.heaped;
    funding = read.funding;
    extended = read.extended;
    hours = hoursOf(read.sessions, clock, rig.reopenGraceSeconds);
    layout = read.layout;
    for (const name of read.unreadable) {
      console.log(
        `${at()} ${name.padEnd(11)} market or price feed account unreadable`,
      );
      streaks = afterOutcome(streaks, name, "unreadable");
    }
    streaks = afterOutcome(streaks, ROLLUP_READ, "synced");
  } catch (error) {
    if (roundErrorKind(error) === "fatal") throw error;
    console.log(`${at()} ${ROLLUP_READ} failed: ${errorLine(error)}`);
    streaks = afterOutcome(streaks, ROLLUP_READ, "unreadable");
    errored = true;
  }
  const sourceSeconds = sourceDeadlineSeconds(deadlineSeconds);
  const startedAtMs = Date.now();
  const rounds = await Promise.all(
    found.map((source) =>
      sourceDue(memoryOf(source.name).backoff, startedAtMs)
        ? syncedOrFailed(
            rig,
            source,
            clock,
            source.marketId !== null && !fires.inFlight.has(source.marketId),
            sourceSeconds,
          )
        : null,
    ),
  );
  const results: SyncedSource[] = [];
  const firedWithSync = new Set<number>();
  for (const [index, source] of found.entries()) {
    if (source.marketId !== null) {
      rig.health.market(source.marketId, {
        markAgeSeconds: clock - source.recorded,
        hours: hours.get(source.marketId) ?? "open",
      });
    }
    const result = rounds[index];
    if (result === null) continue;
    if (result.passFired && source.marketId !== null) {
      firedWithSync.add(source.marketId);
    }
    results.push({
      marketId: source.marketId,
      moved: result.moved,
      passed: result.passed,
    });
    const counted = countedByHours(
      result.outcome,
      (source.marketId === null ? undefined : hours.get(source.marketId)) ??
        "open",
    );
    silent.set(
      source.name,
      counted.silent
        ? { oracle: source.oracle, seconds: result.ageSeconds ?? 0 }
        : null,
    );
    held.set(source.name, counted.held);
    streaks = afterOutcome(streaks, source.name, counted.counted);
    const memory = memoryOf(source.name);
    memory.backoff = sourceBackoff(
      memory.backoff,
      result.outcome,
      rig.everyMs,
      Date.now(),
    );
    const failingRounds = streaks.get(source.name) ?? 0;
    rig.health.duty(`sync ${source.name}`, failingRounds === 0, Date.now());
    rig.health.source(source.name, {
      outcome: counted.counted,
      failingRounds,
      retryAtMs: memory.backoff?.retryAtMs ?? null,
    });
  }
  const now = Date.now();
  if (layout === null) return { streaks, silent, held, errored };
  for (const [marketId, age] of await fundingAges(
    rig.on.instructions.programId,
    rig.watch,
    extended,
    clock,
  ).catch(() => new Map<number, number | null>())) {
    rig.health.market(marketId, { fundingAgeSeconds: age });
  }
  for (const { marketId, passed } of results) {
    if (!passed || marketId === null) continue;
    firedAtMs.set(marketId, now);
    fires.failing = afterFire(fires.failing, marketId, false);
  }
  const toFire = firesToStart(
    layout,
    results,
    firedAtMs,
    now,
    fires.inFlight,
    heaped,
  );
  for (const marketId of toFire) {
    firedAtMs.set(marketId, now);
    const sentWithSync = firedWithSync.has(marketId) ? 1 : 0;
    startFire(
      rig,
      fires,
      marketId,
      perp,
      layout,
      deadlineSeconds,
      sentWithSync,
    );
  }
  for (const target of fundingDue(funding, fundingSentAtMs, now)) {
    fundingSentAtMs.set(target.marketId, now);
    startFundingUpdate(
      rig.on.instructions.programId,
      target,
      deadlineSeconds,
      async (update) => send(await sendingAs(rig.on, rig.key), update, rig.key),
      (line) => console.log(`${at()} ${line}`),
      (failed) =>
        fundingSettled(rig.health, fundingFailures, target.marketId, failed),
    );
  }
  return { streaks, silent, held, errored };
}

async function crank(on: Target): Promise<void> {
  const {
    everyMs: configured,
    giveUpSeconds,
    deadlineSeconds,
    healthcheck,
    phaseSeed,
    reopenGraceSeconds,
    healthPath,
  } = settings();
  await botStarts(on);
  const everyMs = crankEveryMs(configured);
  console.log(
    `cranking ${on.network} on every change to the rollup's accounts over its websocket, and at least every ${everyMs} ms; giving up after ${giveUpSeconds} s in a row of its own faults (a failed rollup read, a socket fault, a round that takes more than ${deadlineSeconds} s), never over one source, which is alerted and backs off alone` +
      `${healthcheck ? `; pinging ${HEARTBEAT_LABEL} after good rounds` : ""}` +
      `; a closed market's silent feed or price incident, and an incident within ${reopenGraceSeconds} s of its open, is said and not counted` +
      `${healthPath ? "; writing its health to CRANK_HEALTH_FILE" : ""}`,
  );
  const crankKey = keyAt(keyPath(on, "crank"));
  const alive = heartbeatTo(healthcheck);
  const writeHealth = healthFile(healthPath, "CRANK_HEALTH_FILE");
  let healthAtMs = -Infinity;
  let holds = new Map<string, Standing<Held>>();
  const socket = new Connection(on.rollupUrl, {
    commitment: "confirmed",
    wsEndpoint: process.env.ROLLUP_WS_URL || undefined,
  });
  const watch = new AccountWatch(socket, on.rollup, () => performance.now());
  const wakeup = new Wakeup();
  watch.onChange = () => wakeup.signal();
  const rig: Rig = {
    on,
    watch,
    everyMs,
    clock: new RollupClock(
      () => clockOf(on.rollup),
      () => performance.now(),
    ),
    key: crankKey,
    reopenGraceSeconds,
    health: new Health("crank", on.network),
  };
  const fees = rollupFees(on, crankKey.publicKey, rig.health);
  const delayMs = crankPhaseMs(
    crankKey.publicKey.toBytes(),
    phaseSeed,
    CRANK_DELAY_SPAN_MS,
  );
  const firedAtMs = new Map<number, number>();
  const fires: Fires = { inFlight: new Set(), failing: new Set() };
  let streaks = new Map<string, number>();
  let failing = new Map<string, number>();
  let silences = new Map<string, Standing<Silent>>();
  let erroredInARow = 0;
  let pingedAtMs = -Infinity;
  let woke: "change" | "tick" = "tick";
  for (;;) {
    if (woke === "change") await sleep(delayMs);
    let errored: boolean;
    try {
      const result = await withDeadline("The round", deadlineSeconds, () =>
        round(rig, streaks, firedAtMs, fires, deadlineSeconds),
      );
      streaks = afterOutcome(result.streaks, ROUND, "synced");
      errored = result.errored;
      const silence = afterSilence(silences, result.silent, Date.now());
      silences = silence.after;
      for (const line of silence.lines) console.log(`${at()} ${line}`);
      const hold = afterHeld(
        holds,
        result.held,
        Date.now(),
        reopenGraceSeconds,
      );
      holds = hold.after;
      for (const line of hold.lines) console.log(`${at()} ${line}`);
    } catch (error) {
      if (roundErrorKind(error) === "fatal") throw error;
      console.log(`${at()} round failed: ${errorLine(error)}`);
      streaks = afterOutcome(streaks, ROUND, "unreadable");
      errored = true;
    }
    failing = failingSince(failing, streaks, Date.now());
    const failed = givenUp(
      crankFaults(streaks),
      failing,
      Date.now(),
      giveUpSeconds * 1_000,
    );
    if (failed) {
      throw new Error(
        `${failed} failed for ${giveUpSeconds} s in a row. The crank stops.`,
      );
    }
    const now = Date.now();
    if (
      !fees.alerting &&
      mayPing(roundWasGood(streaks, errored), fires.failing) &&
      now - pingedAtMs >= PING_EVERY_MS
    ) {
      pingedAtMs = now;
      void alive();
    }
    rig.health.duty("round", !errored, now);
    if (errored || now - healthAtMs >= HEALTH_EVERY_MS) {
      healthAtMs = now;
      void fees.check(now);
      writeHealth(rig.health.report(now));
    }
    erroredInARow = errored ? erroredInARow + 1 : 0;
    if (errored) {
      const pause = backoffMs(everyMs, erroredInARow);
      console.log(`${at()} round had errors; next round in ${pause / 1_000} s`);
      await sleep(pause);
      woke = "tick";
    } else {
      woke = await wakeup.wait(everyMs);
    }
  }
}

run(crank);
