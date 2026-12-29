/**
 * The deposit inbox's crediting bot (`ops/inbox-credit.ts`), killed and started again
 * as a process: after the inbox admin has marked deposits and before any is credited,
 * while it is crediting a run of them, and between a sweep on Solana and its
 * acknowledgment in the rollup. Every time, each deposit ends up credited to its
 * depositor's seat once: none twice and none lost. The bot holds no state a restart
 * could lose, so what it resumes from is the cursor alone. Runs after the bots,
 * through `make test-restart`.
 */
import { spawn, type ChildProcess } from "child_process";
import { expect } from "chai";
import {
  associatedTokenAddress,
  decodeCursor,
  decodeExchange,
  decodeInbox,
  decodeMeter,
  FINAL_SECONDS,
  INBOX_CREDIT,
  INBOX_MODE,
  InboxInstructionsV4,
  MeterInstructionsV4,
  packedMarks,
  principalOf,
  RECORD_STATE,
} from "../../sdk/dist/index.js";
import { createTransferInstruction } from "@solana/spl-token";
import { minted, movedIntoRollup, tokenBalance } from "../../ops/tokens";
import {
  PROGRAM_ID,
  VALIDATOR,
  addresses,
  admin,
  balanceOf,
  ledgerThroughThePort,
  rollup,
  rollupNow,
  send,
  solana,
  throughThePort,
  until,
} from "../support";
import { custodyOf, mints, type Trader } from "../orderbook/world";
import { featuring } from "./pool-on";
import { seatedWith } from "./seats";
import { gatesOnChain, nextAddresses } from "./tracer";

const DEPOSIT = 50_000n;
const SEATED = 1_000_000n;
/** Records of the run the bot is killed in the middle of: more than one call of eight credits. */
const HALF_WAY_RECORDS = 12;
/** Long enough for a running bot to take several rounds, one a second. */
const SETTLE_MS = 6_000;
const START_WAIT_MS = 120_000;
const STARTED = "crediting the deposit inbox on";

const meters = new MeterInstructionsV4(PROGRAM_ID);
const inbox = new InboxInstructionsV4(PROGRAM_ID);

const story = {} as { gates: number; a: Trader; b: Trader };
let bot: ChildProcess | null = null;
let botSaid = "";

const cursorOnChain = async () =>
  decodeCursor(await throughThePort(inbox.cursor));
const inboxInTheRollup = async () =>
  decodeInbox(await throughThePort(inbox.inbox));
const inboxOnSolana = async () => {
  const account = await solana.getAccountInfo(inbox.inbox);
  if (!account) throw new Error("the inbox is not on Solana");
  return decodeInbox(account.data);
};
const meterBooked = async () =>
  decodeMeter(await throughThePort(meters.meter)).booked;
const custodyHeld = () => balanceOf(addresses.custody(custodyOf(mints.nUSD)));
const pause = (milliseconds: number) =>
  new Promise((done) => setTimeout(done, milliseconds));

/** What the seats of A and B hold: collateral and, the pool being on, principal. */
async function seatsNow() {
  const [ledger, sidecar] = [
    await ledgerThroughThePort(),
    await throughThePort(nextAddresses.sidecar),
  ];
  return [story.a, story.b].map(({ seat }) => ({
    collateral: ledger.seats[seat].collateral,
    principal: principalOf(sidecar, seat),
  }));
}

type Seats = Awaited<ReturnType<typeof seatsNow>>;

/** `before` with `toA` and `toB` atoms more on each seat, as collateral and as principal. */
const credited = (before: Seats, toA: bigint, toB: bigint): Seats =>
  [toA, toB].map((amount, at) => ({
    collateral: before[at].collateral + amount,
    principal: before[at].principal + amount,
  }));

const books = async () => {
  const cursor = await cursorOnChain();
  return {
    seats: await seatsNow(),
    nextSeq: cursor.nextSeq,
    creditedTotal: cursor.creditedTotal,
    sweptAckedTotal: cursor.sweptAckedTotal,
    booked: await meterBooked(),
    custody: await custodyHeld(),
  };
};

/** Starts the crediting bot on the local network as its own process and waits until it says it has started. */
async function startBot(): Promise<void> {
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    NETWORK: "localnet",
    KEYS_DIR: ".localnet",
    SOLANA_URL: "http://127.0.0.1:8899",
    PUBLIC_SOLANA_URL: "http://127.0.0.1:8899",
    ROLLUP_URL: "http://127.0.0.1:7799",
    PRIVATE_URL: "http://127.0.0.1:6699",
    DEPOSIT_URL: "http://127.0.0.1:7799",
    GENESIS: "local",
    CUSTODY: "sealed",
    VALIDATOR: VALIDATOR.toBase58(),
    EXCHANGE_FLOAT_LAMPORTS: "200000000",
    DEPLOYMENT: ".localnet/deployment.json",
    INBOX_CREDIT_EVERY: "1",
  };
  delete env.PROFILE;
  delete env.PROGRAM_ID;
  delete env.HEALTHCHECK_URL;
  delete env.INBOX_CREDIT_HEALTH_FILE;
  const child = spawn(
    process.execPath,
    ["node_modules/.bin/ts-node", "-P", "tsconfig.json", "ops/inbox-credit.ts"],
    { env, stdio: ["ignore", "pipe", "pipe"] },
  );
  bot = child;
  botSaid = "";
  const hear = (chunk: Buffer) => {
    botSaid += chunk.toString();
  };
  child.stdout?.on("data", hear);
  child.stderr?.on("data", hear);
  await until(
    async () => child.exitCode !== null || botSaid.includes(STARTED),
    "the crediting bot to start",
    START_WAIT_MS,
  );
  expect(child.exitCode, `the bot ended by itself: ${botSaid}`).to.equal(null);
}

/** Kills the bot with no chance to finish anything, and waits until it is gone. */
async function killBot(): Promise<void> {
  const child = bot;
  if (child === null) return;
  bot = null;
  expect(child.exitCode, `the bot was still running: ${botSaid}`).to.equal(
    null,
  );
  const gone = new Promise((done) => child.once("exit", done));
  child.kill("SIGKILL");
  await gone;
}

/** `base_deposit` of `DEPOSIT` by each of `owners` in turn, minted on Solana first, then every one marked bound for credit. */
async function depositedAndMarked(owners: Trader[]) {
  const first = (await inboxOnSolana()).nextSeq;
  for (const { owner } of owners) {
    await minted(solana, admin, mints.nUSD, owner.publicKey, DEPOSIT);
    await send(
      solana,
      inbox.baseDeposit(owner.publicKey, mints.nUSD, DEPOSIT),
      admin,
      [owner],
    );
  }
  const last = first + BigInt(owners.length) - 1n;
  await send(
    solana,
    inbox.ackInbox(
      admin.publicKey,
      last,
      packedMarks(owners.map(() => RECORD_STATE.credited)),
    ),
    admin,
  );
  const seen = await until(async () => {
    const shown = await inboxInTheRollup();
    return shown.nextSeq === last + 1n && shown.creditAck === last && shown;
  }, `the rollup to see records and marks up to ${last}`);
  const record = seen.records.find((each) => each.seq === last);
  if (!record) throw new Error(`no record ${last}`);
  return { first, last, finalAt: record.time + BigInt(FINAL_SECONDS) };
}

const finalInTheRollup = (finalAt: bigint) =>
  until(
    async () => BigInt(await rollupNow()) >= finalAt,
    "the last record to be final",
    3 * FINAL_SECONDS * 1_000,
  );

/** Waits until the cursor has decided record `seq`, and says what the bot printed when it does not. */
async function decidedUpTo(seq: bigint, everyMs?: number): Promise<void> {
  await until(
    async () => (await cursorOnChain()).nextSeq > seq,
    `the cursor to decide record ${seq}`,
    60_000,
    everyMs,
  ).catch((error: Error) => {
    throw new Error(`${error.message}; the bot said: ${botSaid}`);
  });
}

/** Lets a running bot take several more rounds, then expects the books not to have moved. */
async function unchangedByMoreRounds() {
  const held = await books();
  await pause(SETTLE_MS);
  expect(await books(), "nothing is credited again").to.deep.equal(held);
}

describe("the crediting bot, killed and started again", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    const [cursor, shown] = [await cursorOnChain(), await inboxInTheRollup()];
    expect(cursor.mode, "the cursor reads the inbox").to.equal(
      INBOX_MODE.readsInbox,
    );
    expect(cursor.nextSeq, "every earlier record decided").to.equal(
      shown.nextSeq,
    );
    expect(
      decodeExchange(await throughThePort(addresses.exchange)).paused,
    ).to.equal(false);
    const { booked, cap } = decodeMeter(await throughThePort(meters.meter));
    const depositing = BigInt(3 + HALF_WAY_RECORDS + 1) * DEPOSIT;
    expect(
      booked + 2n * SEATED + depositing <= cap,
      "room under the custody cap for every deposit here",
    ).to.equal(true);
    await featuring(story.gates | INBOX_CREDIT);
    story.a = await seatedWith(SEATED);
    story.b = await seatedWith(SEATED);
  });

  after(async () => {
    bot?.kill("SIGKILL");
    await featuring(story.gates);
  });

  it("killed after deposits are marked and before any is credited, credits each once when started again, and nothing more when started a third time", async () => {
    await startBot();
    const before = await books();
    const { first, last, finalAt } = await depositedAndMarked([
      story.a,
      story.b,
      story.a,
    ]);
    await killBot();
    expect(
      BigInt(await rollupNow()) < finalAt,
      "killed while the last record could not yet be credited",
    ).to.equal(true);
    await finalInTheRollup(finalAt);
    const down = await books();
    expect(down.nextSeq, "nothing decided with the bot down").to.equal(first);

    await startBot();
    await decidedUpTo(last);
    const after = await books();
    expect(after.seats).to.deep.equal(
      credited(before.seats, 2n * DEPOSIT, DEPOSIT),
    );
    expect(after.creditedTotal).to.equal(before.creditedTotal + 3n * DEPOSIT);
    expect(after.booked).to.equal(before.booked + 3n * DEPOSIT);
    expect(after.custody, "a credit moves no tokens").to.equal(before.custody);
    await unchangedByMoreRounds();
    await killBot();
    await startBot();
    await unchangedByMoreRounds();
    await killBot();
  });

  it("killed in the middle of crediting a run of records, leaves the seats matching the cursor and finishes the run once", async () => {
    const owners = Array.from({ length: HALF_WAY_RECORDS }, (_, at) =>
      at % 2 === 0 ? story.a : story.b,
    );
    const before = await books();
    const { first, last, finalAt } = await depositedAndMarked(owners);
    await finalInTheRollup(finalAt);
    await startBot();
    await decidedUpTo(first, 20);
    await killBot();
    await pause(SETTLE_MS);
    const down = await books();
    const decided = Number(down.nextSeq - first);
    console.log(
      `      killed with ${decided} of ${HALF_WAY_RECORDS} records decided`,
    );
    const ofA = BigInt(Math.ceil(decided / 2));
    const ofB = BigInt(Math.floor(decided / 2));
    expect(down.seats).to.deep.equal(
      credited(before.seats, ofA * DEPOSIT, ofB * DEPOSIT),
    );
    expect(down.booked).to.equal(before.booked + BigInt(decided) * DEPOSIT);

    await startBot();
    await decidedUpTo(last);
    const each = BigInt(HALF_WAY_RECORDS / 2) * DEPOSIT;
    const after = await books();
    expect(after.seats).to.deep.equal(credited(before.seats, each, each));
    expect(after.creditedTotal).to.equal(before.creditedTotal + 2n * each);
    expect(after.booked).to.equal(before.booked + 2n * each);
    await unchangedByMoreRounds();
    await killBot();
  });

  it("killed between a sweep on Solana and its acknowledgment, acknowledges nothing itself when started again, credits what arrived meanwhile once, and the sweep is acknowledged once", async () => {
    await startBot();
    const before = await books();
    const shown = await inboxOnSolana();
    const upTo = before.nextSeq - 1n;
    const sweepTo = associatedTokenAddress(shown.sweepOwner, mints.nUSD);
    const paidBefore = await tokenBalance(solana, sweepTo);
    await send(
      solana,
      inbox.sweepInbox(admin.publicKey, mints.nUSD, sweepTo, upTo),
      admin,
    );
    const sweptTotal = (await inboxOnSolana()).sweptTotal;
    const swept = sweptTotal - shown.sweptTotal;
    expect(swept >= BigInt(3 + HALF_WAY_RECORDS) * DEPOSIT).to.equal(true);
    expect(await tokenBalance(solana, sweepTo)).to.equal(paidBefore + swept);
    await killBot();
    await until(
      async () => (await inboxInTheRollup()).sweptTotal === sweptTotal,
      "the rollup to see the sweep",
    );

    const { last, finalAt } = await depositedAndMarked([story.b]);
    await finalInTheRollup(finalAt);
    await startBot();
    await decidedUpTo(last);
    const waiting = await books();
    expect(waiting.seats).to.deep.equal(credited(before.seats, 0n, DEPOSIT));
    expect(waiting.sweptAckedTotal, "the bot acknowledges no sweep").to.equal(
      before.sweptAckedTotal,
    );

    const carried = await movedIntoRollup(
      solana,
      rollup,
      admin,
      admin,
      mints.nUSD,
      swept,
      VALIDATOR,
    );
    await send(
      rollup,
      createTransferInstruction(
        carried,
        addresses.custody(custodyOf(mints.nUSD)),
        admin.publicKey,
        swept,
      ),
      admin,
    );
    const acknowledging = () =>
      send(
        rollup,
        inbox.acknowledgeSweep(
          admin.publicKey,
          custodyOf(mints.nUSD),
          sweptTotal,
        ),
        admin,
      );
    await acknowledging();
    const acknowledged = await books();
    expect(acknowledged.sweptAckedTotal).to.equal(sweptTotal);
    expect(acknowledged.seats).to.deep.equal(waiting.seats);
    expect(acknowledged.booked).to.equal(before.booked + DEPOSIT);
    expect(acknowledged.custody).to.equal(before.custody + swept);

    await killBot();
    await startBot();
    await acknowledging();
    expect(await books(), "acknowledged once").to.deep.equal(acknowledged);
    await unchangedByMoreRounds();
    await killBot();
  });
});
