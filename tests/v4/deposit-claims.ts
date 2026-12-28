/**
 * The crediting duty over deposits that arrive on the base chain
 * (docs/next-layout/03-deposits.md, 5.8): four deposits of 250,000 nUSD are recorded on
 * Solana, two by a wallet with a seat, A, around one each by B and C, keys that hold no
 * view. Once the admin marks them bound for credit and they are final, the duty credits
 * in order, and where the cursor stops at a record that waits on its depositor it moves
 * that record to the depositor's claim, paid by the exchange and booked in the custody
 * meter, and goes on: A is credited both, B and C each get a claim. B then opens a view
 * and a seat and credits its claim to it; C takes its claim back to a token account it
 * holds. Each claim is closed as it empties, its rent back to the exchange, and every
 * figure is exact: A's collateral and principal, B's, C's payout, the meter and custody.
 * The pool is on, so every credit names the sidecar and keeps the principal. Runs after
 * the bots, through `make test-deposit-claims`.
 */
import { expect } from "chai";
import { Keypair, type PublicKey } from "@solana/web3.js";
import {
  DISPOSITION,
  FINAL_SECONDS,
  INBOX_CREDIT,
  INBOX_MODE,
  InboxInstructionsV4,
  MAX_CREDITS_PER_CALL,
  MeterInstructionsV4,
  NO_SEAT,
  OrderKeyManager,
  RECORD_STATE,
  decodeCursor,
  decodeDepositClaim,
  decodeInbox,
  decodeMeter,
  dispositionOf,
  packedMarks,
  principalOf,
} from "../../sdk/dist/index.js";
import { minted } from "../../ops/tokens";
import {
  PROGRAM_ID,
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
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  custodyOf,
  exchangeBalance,
  funded,
  gate,
  mints,
  orderKeySeed,
  refuses,
  stranger,
  type Trader,
} from "../orderbook/world";
import { featuring } from "./pool-on";
import { seatedWith } from "./seats";
import { gatesOnChain, next, nextAddresses } from "./tracer";

const DEPOSIT = 250_000n;
const SEATED = 1_000_000n;
const B_SEAT_DEPOSIT = 1_000_000n;
/** The most rounds the duty takes here: a credit and a claim for each record, and one more. */
const DUTY_ROUNDS = 9;

const meters = new MeterInstructionsV4(PROGRAM_ID);
const inbox = new InboxInstructionsV4(PROGRAM_ID);

const story = {} as {
  gates: number;
  a: Trader;
  b: Keypair;
  c: Keypair;
  first: bigint;
  last: bigint;
  booked: bigint;
  custody: bigint;
  rent: bigint;
};

const meterBooked = async () =>
  decodeMeter(await throughThePort(meters.meter)).booked;
const cursorOnChain = async () =>
  decodeCursor(await throughThePort(inbox.cursor));
const inboxInTheRollup = async () =>
  decodeInbox(await throughThePort(inbox.inbox));
const custodyHeld = () => balanceOf(addresses.custody(custodyOf(mints.nUSD)));
const principalOfSeat = async (seat: number) =>
  principalOf(await throughThePort(nextAddresses.sidecar), seat);
const collateralOfSeat = async (seat: number) =>
  (await ledgerThroughThePort()).seats[seat].collateral;
const claimOf = async (depositor: PublicKey) => {
  const account = await rollup.getAccountInfo(inbox.depositClaim(depositor));
  return account === null
    ? null
    : { ...decodeDepositClaim(account.data), lamports: account.lamports };
};

/** `base_deposit` of `amount` nUSD by `owner`, minted to it on Solana first. */
async function depositedOnSolana(owner: Keypair, amount: bigint) {
  await minted(solana, admin, mints.nUSD, owner.publicKey, amount);
  await send(
    solana,
    inbox.baseDeposit(owner.publicKey, mints.nUSD, amount),
    admin,
    [owner],
  );
}

/** Waits until the rollup sees record `last` final on its clock and the base chain's marks up to it. */
async function decidableInTheRollup(last: bigint) {
  const seen = await until(async () => {
    const shown = await inboxInTheRollup();
    return shown.nextSeq === last + 1n && shown.creditAck === last && shown;
  }, `the rollup to see records and marks up to ${last}`);
  const record = seen.records.find((each) => each.seq === last);
  expect(record, `record ${last}`).to.not.equal(undefined);
  await until(
    async () =>
      BigInt(await rollupNow()) >= (record?.time ?? 0n) + BigInt(FINAL_SECONDS),
    "the last record to be final",
    3 * FINAL_SECONDS * 1_000,
  );
}

/**
 * The crediting duty as a bot runs it, by a wallet with no seat: credit the next
 * decidable records in order, naming each depositor's view and keeping the principal,
 * and where the cursor stops at a record bound for credit, which waits on its
 * depositor, move it to that depositor's claim and go on. Resolves to the depositors
 * whose records went to a claim, in order.
 */
async function creditDuty(): Promise<PublicKey[]> {
  const claimed: PublicKey[] = [];
  for (let round = 0; round < DUTY_ROUNDS; round += 1) {
    const { records, creditAck } = await inboxInTheRollup();
    const { nextSeq } = await cursorOnChain();
    if (nextSeq > creditAck) return claimed;
    const batch = records
      .filter((record) => record.seq >= nextSeq && record.seq <= creditAck)
      .slice(0, MAX_CREDITS_PER_CALL);
    await send(
      rollup,
      inbox.inboxCredit(
        batch.map((record) => record.depositor),
        batch.map((record) => record.state === RECORD_STATE.refundable),
        true,
      ),
      stranger,
    );
    const stopped = (await cursorOnChain()).nextSeq;
    if (stopped > creditAck) return claimed;
    if (stopped === nextSeq + BigInt(batch.length)) continue;
    const waiting = batch.find((record) => record.seq === stopped);
    if (waiting === undefined) throw new Error(`no record ${stopped}`);
    await send(rollup, inbox.inboxClaim(waiting.depositor), stranger);
    claimed.push(waiting.depositor);
  }
  throw new Error(`the duty did not end in ${DUTY_ROUNDS} rounds`);
}

describe("deposits from the base chain credited as a duty, with claims for keys that hold no seat", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    const cursor = await cursorOnChain();
    const shown = await inboxInTheRollup();
    expect(cursor.mode, "the cursor reads the inbox").to.equal(
      INBOX_MODE.readsInbox,
    );
    expect(cursor.nextSeq, "every earlier record decided").to.equal(
      shown.nextSeq,
    );
    const { booked, cap } = decodeMeter(await throughThePort(meters.meter));
    expect(
      booked + SEATED + 4n * DEPOSIT + B_SEAT_DEPOSIT <= cap,
      "room under the custody cap for every deposit here",
    ).to.equal(true);
    await featuring(story.gates | INBOX_CREDIT);
    story.a = await seatedWith(SEATED);
    story.b = Keypair.generate();
    story.c = Keypair.generate();
    story.first = shown.nextSeq;
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("records four deposits on the base chain, two of a seated wallet around one each of two keys with no view, and marks them all bound for credit", async () => {
    const order = [story.a.owner, story.b, story.c, story.a.owner];
    for (const owner of order) await depositedOnSolana(owner, DEPOSIT);
    story.last = story.first + BigInt(order.length) - 1n;
    await send(
      solana,
      inbox.ackInbox(
        admin.publicKey,
        story.last,
        packedMarks(order.map(() => RECORD_STATE.credited)),
      ),
      admin,
    );
    await decidableInTheRollup(story.last);
    expect(
      (await inboxInTheRollup()).records
        .filter((record) => record.seq >= story.first)
        .map((record) => [String(record.depositor), record.amount]),
    ).to.deep.equal(order.map((owner) => [String(owner.publicKey), DEPOSIT]));
  });

  it("credits the seated wallet's records and moves each of the others to its depositor's claim, paid by the exchange and booked once", async () => {
    story.booked = await meterBooked();
    story.custody = await custodyHeld();
    const collateral = await collateralOfSeat(story.a.seat);
    const principal = await principalOfSeat(story.a.seat);
    const credited = (await cursorOnChain()).creditedTotal;
    const lamports = await exchangeBalance();

    const claimed = await creditDuty();
    expect(claimed.map(String)).to.deep.equal(
      [story.b.publicKey, story.c.publicKey].map(String),
    );

    const cursor = await cursorOnChain();
    expect(cursor.nextSeq).to.equal(story.last + 1n);
    const decided = [];
    for (let seq = story.first; seq <= story.last; seq += 1n) {
      decided.push(dispositionOf(cursor, seq));
    }
    expect(decided).to.deep.equal(decided.map(() => DISPOSITION.credited));
    expect(cursor.creditedTotal).to.equal(credited + 4n * DEPOSIT);
    expect(await collateralOfSeat(story.a.seat)).to.equal(
      collateral + 2n * DEPOSIT,
    );
    expect(await principalOfSeat(story.a.seat)).to.equal(
      principal + 2n * DEPOSIT,
    );
    expect(await meterBooked(), "booked as each leaves the queue").to.equal(
      story.booked + 4n * DEPOSIT,
    );
    expect(await custodyHeld(), "custody in the rollup is not moved").to.equal(
      story.custody,
    );
    for (const owner of [story.b, story.c]) {
      const claim = await claimOf(owner.publicKey);
      expect(
        [String(claim?.depositor), claim?.amount, claim?.records],
        `${owner.publicKey}'s claim`,
      ).to.deep.equal([String(owner.publicKey), DEPOSIT, 1n]);
    }
    const rent = (await claimOf(story.b.publicKey))?.lamports ?? 0;
    expect((await claimOf(story.c.publicKey))?.lamports).to.equal(rent);
    expect(
      lamports - (await exchangeBalance()),
      "the exchange paid both claims",
    ).to.equal(2 * rent);
    story.rent = BigInt(rent);
  });

  it("lets the key that had no view credit its claim once it holds a seat, keeping the principal and booking nothing again, and closes the claim with its rent back to the exchange", async () => {
    const { b } = story;
    const keys = OrderKeyManager.fresh(orderKeySeed());
    await send(
      rollup,
      next.openTrader(gate.publicKey, b.publicKey, keys.publicKeys),
      gate,
      [b],
    );
    const from = await funded(b, mints.nUSD, B_SEAT_DEPOSIT);
    await send(
      rollup,
      next.deposit(
        b.publicKey,
        from,
        custodyOf(mints.nUSD),
        b.publicKey,
        COLLATERAL,
        B_SEAT_DEPOSIT,
        true,
      ),
      b,
    );
    const seat = (await viewThroughThePort(b.publicKey)).seat;
    expect(seat, "B's deposit takes a seat").to.not.equal(NO_SEAT);
    expect(await collateralOfSeat(seat)).to.equal(B_SEAT_DEPOSIT);
    expect(await principalOfSeat(seat)).to.equal(B_SEAT_DEPOSIT);

    const booked = await meterBooked();
    const lamports = await exchangeBalance();
    await refuses(
      send(rollup, inbox.creditClaim(b.publicKey, false), b),
      "PrincipalUnnamed",
      "a credit that keeps no principal while the pool is on",
    );
    await send(rollup, inbox.creditClaim(b.publicKey, true), b);
    expect(await collateralOfSeat(seat)).to.equal(B_SEAT_DEPOSIT + DEPOSIT);
    expect(await principalOfSeat(seat)).to.equal(B_SEAT_DEPOSIT + DEPOSIT);
    expect(await meterBooked(), "booked once, as it left the queue").to.equal(
      booked,
    );
    expect(await claimOf(b.publicKey), "the claim is closed").to.equal(null);
    expect(
      BigInt(await exchangeBalance()) - BigInt(lamports),
      "its rent back to the exchange",
    ).to.equal(story.rent);
    await refuses(
      send(rollup, inbox.creditClaim(b.publicKey, true), b),
      "WrongOwner",
      "a closed claim credits nothing again",
    );
  });

  it("pays the other claim back to a token account its depositor holds, booked out once, and closes it with its rent back to the exchange", async () => {
    const { c } = story;
    const to = await funded(c, mints.nUSD, 1n);
    const booked = await meterBooked();
    const custody = await custodyHeld();
    const lamports = await exchangeBalance();
    const refunding = () =>
      send(
        rollup,
        inbox.refundClaim(c.publicKey, to, custodyOf(mints.nUSD)),
        c,
      );
    await refunding();
    expect(await balanceOf(to)).to.equal(1n + DEPOSIT);
    expect(await meterBooked()).to.equal(booked - DEPOSIT);
    expect(await custodyHeld()).to.equal(custody - DEPOSIT);
    expect(await claimOf(c.publicKey), "the claim is closed").to.equal(null);
    expect(
      BigInt(await exchangeBalance()) - BigInt(lamports),
      "its rent back to the exchange",
    ).to.equal(story.rent);
    await refuses(
      refunding(),
      "WrongOwner",
      "a closed claim pays nothing again",
    );

    expect(
      await meterBooked(),
      "the meter books the two credits, B's seat and nothing of C's",
    ).to.equal(story.booked + 3n * DEPOSIT + B_SEAT_DEPOSIT);
    expect(
      await custodyHeld(),
      "custody holds B's seat deposit and paid C",
    ).to.equal(story.custody + B_SEAT_DEPOSIT - DEPOSIT);
  });
});
