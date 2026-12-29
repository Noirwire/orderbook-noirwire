/**
 * Opens and closes each stock and metal market's session on the next layout
 * by the calendar in `ops/session-calendar-data.json`, with `set_session_v4`
 * signed by the session authority key. Every `SESSIONS_EVERY` seconds (15 by
 * default) it reads the root record and each market's risk row, works out
 * what each market's schedule says now, and sends a call only for a market
 * whose session on chain differs: a round in steady state sends nothing, and
 * a restart at any moment sends only what is still due. It never names a
 * crypto or index market, which the program never closes. A close is due 30
 * seconds before its scheduled time, so that it lands on a mark still fresh.
 * The program records every close it is sent: one that found no frozen mark
 * (its mark stale, zero or unhealthy) is an ALERT once, and a refusal
 * `SessionTransitionInvalid` means the market was closed already. Any other
 * refusal is said and the call sent again every round. A close waits while the
 * `sessions` bit is clear; an open never waits. A market the calendar has no
 * answer for (past its dates) is left as it is.
 *
 * It says, once a market's session has differed from its calendar for longer
 * than `SESSIONS_ALERT_AFTER` seconds (120 by default), an ALERT line, again
 * every three minutes while it lasts, and a line when it ends; an ALERT when
 * the root record does not name its key as the session authority, so nothing
 * it sent would land; and an ALERT when a schedule's dates run out within 60
 * days. After a round in which every read and call went through it pings
 * `HEALTHCHECK_URL` when set, and writes its health to `SESSIONS_HEALTH_FILE`
 * when set. A round that fails is said and retried with a growing pause; only
 * a wrong setup stops it.
 *
 * With `SESSIONS_OVERRIDE_FILE` it reads that file at its start and again
 * whenever it changes (`ops/session-override.ts`): unscheduled closures added
 * to a schedule, and markets the admin closed by hand, which it keeps closed
 * until they are taken out of the file. So a closure needs no new image, and a
 * manual close is not undone at the next scheduled open.
 *
 * It skips preflight on the rollup and sends on the rollup charging nothing
 * for its calls, so each round it reads its key's balance there
 * (`rollupFees`, `ops/upkeep.ts`): a fall at all is an ALERT for an hour, as
 * is a spend past `ROLLUP_SPEND_ALERT_PER_HOUR` lamports in the last hour, and
 * either holds back the ping; the health file carries `rollupFees`.
 *
 * Its key is kept at the deployment's `session` key path and made there on
 * the first start; the admin names it with `set_session_authority_v4`.
 *
 * The Makefile is the way in (`make rehearsal-sessions`, `make mainnet-sessions`).
 */
import type { Keypair } from "@solana/web3.js";
import {
  AddressesV4,
  InstructionsV4,
  SESSION,
  SESSIONS,
  decodeRoot4,
  marketsWithExt,
  sessionAuthorityOf,
} from "../sdk/dist/index.js";
import { Health, healthFile } from "./bot-health";
import {
  readerOf,
  riskRows,
  sessionStatesOf,
  woundDownMarkets,
} from "./bot-reads";
import { errorLine, keyPath, run, sendingAs, type Target } from "./deployment";
import { at, heartbeatTo, heartbeatUrl } from "./heartbeat";
import { keyAt } from "./keys";
import { botStarts } from "./program";
import {
  CALENDAR,
  coverageAlert,
  schedulesOf,
  type ScheduleName,
} from "./session-calendar";
import {
  DISAGREE_ALERT_SECONDS,
  afterDisagreement,
  announceLateCloses,
  announceWoundDown,
  authorityRefusal,
  disagreements,
  refusedCall,
  sessionPlan,
  type MarketSessionState,
  type Standing,
} from "./session-plan";
import {
  overrideReader,
  withOverride,
  type SessionOverride,
} from "./session-override";
import { send, sleep } from "./sending";
import {
  MAX_DEADLINE_SECONDS,
  backoffMs,
  errorCode,
  positiveInteger,
  rollupFees,
  roundErrorKind,
  withDeadline,
} from "./upkeep";

/** Seconds between rounds, unless `SESSIONS_EVERY` says another. */
const EVERY_SECONDS = 15;
/** The longest a round may take, unless `SESSIONS_DEADLINE` says another. */
const DEADLINE_SECONDS = 30;
/** How often a standing refusal or a calendar running out is said again. */
const SAY_AGAIN_MS = 180_000;
const CALENDAR_SAY_AGAIN_MS = 6 * 3_600_000;

type Settings = {
  everySeconds: number;
  alertAfterSeconds: number;
  deadlineSeconds: number;
  healthcheck: string | null;
  healthPath: string | undefined;
  overridePath: string | undefined;
};

function settings(): Settings {
  return {
    everySeconds: positiveInteger(
      "SESSIONS_EVERY",
      process.env.SESSIONS_EVERY,
      EVERY_SECONDS,
    ),
    alertAfterSeconds: positiveInteger(
      "SESSIONS_ALERT_AFTER",
      process.env.SESSIONS_ALERT_AFTER,
      DISAGREE_ALERT_SECONDS,
    ),
    deadlineSeconds: positiveInteger(
      "SESSIONS_DEADLINE",
      process.env.SESSIONS_DEADLINE,
      DEADLINE_SECONDS,
      MAX_DEADLINE_SECONDS,
    ),
    healthcheck: heartbeatUrl(process.env.HEALTHCHECK_URL),
    healthPath: process.env.SESSIONS_HEALTH_FILE,
    overridePath: process.env.SESSIONS_OVERRIDE_FILE,
  };
}

/** What the bot keeps between rounds. */
type Memory = {
  standing: Map<number, Standing>;
  refusalSaidAt: number;
  calendarSaidAt: Map<ScheduleName, number>;
  /** The wound-down markets already said to be left alone. */
  woundDownSaid: Set<number>;
  /** The close of each market already said to have found no frozen mark. */
  lateCloseSaid: Map<number, number>;
  /** The override file as last read (`overrideReader`). */
  override: () => SessionOverride | null;
};

/**
 * One round at `nowMs`: the reads, the calls due, and the lines. Resolves to
 * whether every read and call went through and nothing stands refused.
 */
async function sessionRound(
  on: Target,
  key: Keypair,
  nowMs: number,
  memory: Memory,
  health: Health,
  alertAfterSeconds: number,
): Promise<boolean> {
  const say = (line: string) => console.log(`${at()} ${line}`);
  const { programId } = on.instructions;
  const next = new AddressesV4(programId);
  const root = await on.rollup.getAccountInfo(next.root4);
  if (!root) {
    throw new Error(
      "The root record is not in the rollup: market sessions exist on the next layout only, so there is nothing to set yet",
    );
  }
  const { gates } = decodeRoot4(root.data);
  const ids = marketsWithExt(root.data);
  const rows = await riskRows(programId, readerOf(on.rollup), ids);
  const woundDown = await woundDownMarkets(programId, readerOf(on.rollup), ids);
  const states = sessionStatesOf(rows, woundDown);
  health.duty("read", true, nowMs);
  const announced = announceWoundDown(memory.woundDownSaid, states);
  memory.woundDownSaid = announced.said;
  for (const line of announced.lines) say(line);
  const lateCloses = announceLateCloses(memory.lateCloseSaid, rows);
  memory.lateCloseSaid = lateCloses.said;
  for (const line of lateCloses.lines) say(line);
  for (const id of woundDown) memory.standing.delete(id);
  for (const name of schedulesOf(states.map(({ assetClass }) => assetClass))) {
    const line = coverageAlert(name, CALENDAR[name], nowMs);
    const saidAt = memory.calendarSaidAt.get(name) ?? -Infinity;
    if (line && nowMs - saidAt >= CALENDAR_SAY_AGAIN_MS) {
      memory.calendarSaidAt.set(name, nowMs);
      say(line);
    }
  }
  const override = memory.override();
  const plan = sessionPlan(
    states,
    withOverride(CALENDAR, override),
    nowMs,
    (gates & SESSIONS) !== 0,
    override?.held,
  );
  for (const line of plan.lines) say(line);
  let good = true;
  const landed = new Map<number, number>();
  if (plan.steps.length > 0) {
    const refusal = authorityRefusal(
      sessionAuthorityOf(root.data),
      key.publicKey,
    );
    if (refusal) {
      good = false;
      if (nowMs - memory.refusalSaidAt >= SAY_AGAIN_MS) {
        memory.refusalSaidAt = nowMs;
        say(refusal);
      }
    } else {
      const sender = await sendingAs(on, key);
      const instructions = new InstructionsV4(programId);
      for (const step of plan.steps) {
        const { marketId, to } = step;
        await send(
          sender,
          instructions.setSession(key.publicKey, marketId, to),
          key,
        ).then(
          () => {
            landed.set(marketId, to);
            say(
              `market ${marketId}: session ${to === SESSION.closed ? "closed" : "opened"}`,
            );
          },
          (error: Error) => {
            const refused = refusedCall(
              step,
              errorCode(error.message),
              errorLine(error),
            );
            if (refused.landed) landed.set(marketId, to);
            else good = false;
            say(refused.line);
          },
        );
      }
      health.duty("set", good, nowMs);
    }
  }
  const after = states.map((state) => ({
    ...state,
    session: landed.get(state.marketId) ?? state.session,
  }));
  const disagreeing = afterDisagreement(
    memory.standing,
    disagreements(after, plan.wanted),
    nowMs,
    alertAfterSeconds * 1_000,
  );
  memory.standing = disagreeing.after;
  for (const line of disagreeing.lines) say(line);
  for (const state of after) {
    const calendar = plan.wanted.get(state.marketId);
    health.market(state.marketId, {
      session: state.session === SESSION.closed ? "closed" : "open",
      ...(calendar === undefined ? {} : { calendar }),
    });
  }
  return good;
}

run(async (on) => {
  const { everySeconds, alertAfterSeconds, deadlineSeconds, ...rest } =
    settings();
  await botStarts(on);
  const key = keyAt(keyPath(on, "session"));
  console.log(
    `setting sessions on ${on.network} as ${key.publicKey.toBase58()} every ${everySeconds} s by the calendar in ops/session-calendar-data.json; ` +
      `alerting when a market's session differs from its calendar for ${alertAfterSeconds} s; a round that takes more than ${deadlineSeconds} s counts as failed` +
      `${rest.healthcheck ? "; pinging HEALTHCHECK_URL after good rounds" : ""}` +
      `${rest.healthPath ? "; writing its health to SESSIONS_HEALTH_FILE" : ""}`,
  );
  const alive = heartbeatTo(rest.healthcheck);
  const write = healthFile(rest.healthPath, "SESSIONS_HEALTH_FILE");
  const health = new Health("sessions", on.network);
  const fees = rollupFees(on, key.publicKey, health);
  const memory: Memory = {
    standing: new Map(),
    refusalSaidAt: -Infinity,
    calendarSaidAt: new Map(),
    woundDownSaid: new Set(),
    lateCloseSaid: new Map(),
    override: overrideReader(rest.overridePath, (line) =>
      console.log(`${at()} ${line}`),
    ),
  };
  memory.override();
  let erroredInARow = 0;
  for (;;) {
    const nowMs = Date.now();
    let good = false;
    try {
      good = await withDeadline("The round", deadlineSeconds, () =>
        sessionRound(on, key, nowMs, memory, health, alertAfterSeconds),
      );
      erroredInARow = 0;
    } catch (error) {
      if (roundErrorKind(error) === "fatal") throw error;
      console.log(`${at()} round failed: ${errorLine(error)}`);
      health.duty("read", false, nowMs);
      erroredInARow += 1;
    }
    if (await fees.check(Date.now())) good = false;
    write(health.report(Date.now()));
    if (good) void alive();
    await sleep(backoffMs(everySeconds * 1_000, erroredInARow));
  }
});
