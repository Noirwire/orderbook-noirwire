/**
 * Credits the deposits that arrive through the deposit inbox on Solana to
 * their depositors' seats on the next layout (docs/next-layout/03-deposits.md,
 * 5.9). Every `INBOX_CREDIT_EVERY` seconds (2 by default), and again at once
 * after a round whose send landed, it reads the inbox as the rollup reads it,
 * the cursor, the custody meter, the root record and the rollup clock, and
 * sends at most one call (`ops/inbox-credit-plan.ts`): `inbox_credit_v4` over
 * the next final records the inbox admin has marked, in cursor order, up to
 * eight, naming the sidecar once the pool is on; or `inbox_claim_v4` for a
 * record bound for credit at which the last credit stopped, so a depositor
 * with no usable view or seat holds nobody up. It then pays one refund on
 * Solana, `refund_deposit`, for a record the inbox admin marked refundable.
 * Anyone may send these three, so its key holds no power: it never marks,
 * sweeps, acknowledges a sweep, skips or changes the route, which are the
 * inbox admin's and the exchange admin's.
 *
 * It sends nothing to the rollup while the cursor's mode is 0, gate bit 8 is
 * clear or the exchange is paused, and nothing at all before the exchange is
 * on the next layout. It says an ALERT once the oldest record the cursor has
 * not decided has waited `INBOX_CREDIT_ALERT_AFTER` seconds (300 by default)
 * on the rollup clock, naming what it waits on, again every three minutes
 * while it lasts, and a line when it ends. A round whose read or rollup send
 * fails is said and the next waits longer, doubling up to 60 s; a refund that
 * fails is tried again a minute later and holds up nothing else. A round
 * takes at most `INBOX_CREDIT_DEADLINE` seconds (60 by default). After a
 * round in which nothing failed and no ALERT stands it pings
 * `HEALTHCHECK_URL` when set, and writes its health to
 * `INBOX_CREDIT_HEALTH_FILE` when set, with the records waiting, the oldest
 * one's age, what it waits on, the credits, claims and refunds sent and the
 * failures.
 *
 * Its key is kept at the deployment's `inbox-credit` key path and made there
 * on the first start. It pays the fee of each refund on Solana, so it holds a
 * little SOL there.
 */
import type { Keypair } from "@solana/web3.js";
import {
  INBOX_CREDIT,
  InboxInstructionsV4,
  MeterInstructionsV4,
  clockOf,
  decodeCursor,
  decodeExchange,
  decodeInbox,
  decodeMeter,
  decodeRoot4,
} from "../sdk/dist/index.js";
import { Health, healthFile } from "./bot-health";
import {
  errorLine,
  keyPath,
  rollupIsRunBy,
  run,
  sendingAs,
  type Target,
} from "./deployment";
import { at, heartbeatTo, heartbeatUrl } from "./heartbeat";
import {
  WAIT_ALERT_SECONDS,
  freshMemory,
  inboxHealthReport,
  inboxRound,
  instructionFor,
  type InboxIo,
  type RoundOutcome,
} from "./inbox-credit-plan";
import { keyAt } from "./keys";
import { send, sendOnSolana, sleep } from "./sending";
import {
  MAX_DEADLINE_SECONDS,
  backoffMs,
  positiveInteger,
  roundErrorKind,
  withDeadline,
} from "./upkeep";

/** Seconds between rounds, unless `INBOX_CREDIT_EVERY` says another. */
const EVERY_SECONDS = 2;
/** The longest a round may take, unless `INBOX_CREDIT_DEADLINE` says another: a refund on Solana waits for its confirmation. */
const DEADLINE_SECONDS = 60;

function settings() {
  return {
    everySeconds: positiveInteger(
      "INBOX_CREDIT_EVERY",
      process.env.INBOX_CREDIT_EVERY,
      EVERY_SECONDS,
    ),
    alertAfterSeconds: positiveInteger(
      "INBOX_CREDIT_ALERT_AFTER",
      process.env.INBOX_CREDIT_ALERT_AFTER,
      WAIT_ALERT_SECONDS,
    ),
    deadlineSeconds: positiveInteger(
      "INBOX_CREDIT_DEADLINE",
      process.env.INBOX_CREDIT_DEADLINE,
      DEADLINE_SECONDS,
      MAX_DEADLINE_SECONDS,
    ),
    healthcheck: heartbeatUrl(process.env.HEALTHCHECK_URL),
    healthPath: process.env.INBOX_CREDIT_HEALTH_FILE,
  };
}

/** The reads and sends of a round on `on`, signed by `key`. */
function inboxIo(on: Target, key: Keypair): InboxIo {
  const inboxes = new InboxInstructionsV4(on.instructions.programId);
  const meter = new MeterInstructionsV4(on.instructions.programId).meter;
  return {
    async read() {
      const [exchange, root, cursor, custody, inbox, now] = await Promise.all([
        on.rollup.getAccountInfo(inboxes.addresses.exchange),
        on.rollup.getAccountInfo(inboxes.next.root4),
        on.rollup.getAccountInfo(inboxes.cursor),
        on.rollup.getAccountInfo(meter),
        on.rollup.getAccountInfo(inboxes.inbox),
        clockOf(on.rollup),
      ]);
      if (!exchange || !root || !cursor || !custody) return null;
      const { gates, homePages } = decodeRoot4(root.data);
      const { booked, cap } = decodeMeter(custody.data);
      return {
        now: BigInt(now),
        inbox: inbox ? decodeInbox(inbox.data) : null,
        cursor: decodeCursor(cursor.data),
        creditOpen: (gates & INBOX_CREDIT) !== 0,
        paused: decodeExchange(exchange.data).paused,
        poolOn: homePages !== 0,
        booked,
        cap,
      };
    },
    async readBase() {
      const account = await on.solana.getAccountInfo(inboxes.inbox);
      return account ? decodeInbox(account.data) : null;
    },
    async send(call) {
      await send(await sendingAs(on, key), instructionFor(inboxes, call), key);
    },
    async refund(record, mint) {
      await sendOnSolana(
        on.solana,
        inboxes.refundDeposit(mint, record.depositor, record.seq),
        key,
      );
    },
  };
}

run(async (on) => {
  const { everySeconds, alertAfterSeconds, deadlineSeconds, ...rest } =
    settings();
  await rollupIsRunBy(on);
  const key = keyAt(keyPath(on, "inbox-credit"));
  const say = (line: string) => console.log(`${at()} ${line}`);
  console.log(
    `crediting the deposit inbox on ${on.network} as ${key.publicKey.toBase58()} every ${everySeconds} s, and at once after a round whose send landed; ` +
      `alerting when a record has waited ${alertAfterSeconds} s; a round that takes more than ${deadlineSeconds} s counts as failed` +
      `${rest.healthcheck ? "; pinging HEALTHCHECK_URL after good rounds" : ""}` +
      `${rest.healthPath ? "; writing its health to INBOX_CREDIT_HEALTH_FILE" : ""}`,
  );
  const alive = heartbeatTo(rest.healthcheck);
  const write = healthFile(rest.healthPath, "INBOX_CREDIT_HEALTH_FILE");
  const health = new Health("inbox-credit", on.network);
  const memory = freshMemory();
  const io = inboxIo(on, key);
  let erroredInARow = 0;
  for (;;) {
    const nowMs = Date.now();
    let outcome: RoundOutcome = { backOff: true, healthy: false, moved: false };
    try {
      outcome = await withDeadline("The round", deadlineSeconds, (signal) =>
        inboxRound(io, memory, health, {
          nowMs,
          alertAfterSeconds,
          say,
          signal,
        }),
      );
    } catch (error) {
      if (roundErrorKind(error) === "fatal") throw error;
      say(`round failed: ${errorLine(error)}`);
      health.duty("read", false, nowMs);
      memory.counts.failures += 1;
    }
    erroredInARow = outcome.backOff ? erroredInARow + 1 : 0;
    write(inboxHealthReport(health, memory, Date.now()));
    if (outcome.healthy) void alive();
    if (outcome.moved && !outcome.backOff) continue;
    await sleep(backoffMs(everySeconds * 1_000, erroredInARow));
  }
});
