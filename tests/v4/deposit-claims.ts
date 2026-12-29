/**
 * The crediting duty over deposits that arrive on the base chain
 * (docs/next-layout/03-deposits.md, 5.8): four deposits of 250,000 nUSD are recorded on
 * Solana, two by a wallet with a seat, A, around one each by B and C, keys that hold no
 * view. Once the admin marks them bound for credit and they are final, the duty credits
 * in order, and where the cursor stops at a record that waits on its depositor it moves
 * that record to the depositor's entry of the claim book, booked in the custody meter,
 * and goes on: A is credited both, B and C each get an entry. No call on that route
 * creates an account, so lamports sent on Solana to the address a claim account of B's
 * or C's would have had hold nothing up. B then opens a view and a seat and credits its
 * claim to it; C takes its claim back to a token account it holds; each entry is removed
 * as it is taken and pays once. A also pays into B's seat from its own token account.
 * The same duty is run by the admin's skip with the route closed; the book is closed
 * once nothing is owed and every marked record is decided, then made again and filled,
 * where a record that needs a new entry waits and one that adds to an entry still
 * passes. The pool is on, so every credit names the sidecar and keeps the principal.
 * Runs after the bots, through `make test-deposit-claims`.
 */
import { expect } from "chai";
import { Keypair, SystemProgram, type PublicKey } from "@solana/web3.js";
import {
  CLAIM_BOOK_CREATE_ENTRIES,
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
  decodeInbox,
  decodeMeter,
  dispositionOf,
  packedMarks,
  principalOf,
  rollupRent,
} from "../../sdk/dist/index.js";
import { minted } from "../../ops/tokens";
import { SENT_LAMPORTS } from "../probes/attempted";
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
import { claimBookAddress, claimBookOnChain, claimedBy } from "./claim-book";
import { featuring } from "./pool-on";
import { seatedWith } from "./seats";
import { gatesOnChain, next, nextAddresses } from "./tracer";

const DEPOSIT = 250_000n;
const SEATED = 1_000_000n;
const B_SEAT_DEPOSIT = 1_000_000n;
/** What one key pays into another key's seat. */
const PAID_FOR_ANOTHER = 100_000n;
/** The most rounds the duty takes here: a credit and a claim for each record, and one more. */
const DUTY_ROUNDS = 9;

const meters = new MeterInstructionsV4(PROGRAM_ID);
const inbox = new InboxInstructionsV4(PROGRAM_ID);

const story = {} as {
  gates: number;
  a: Trader;
  b: Keypair;
  c: Keypair;
  /** Skipped to its entry with the route closed. */
  d: Keypair;
  first: bigint;
  last: bigint;
  booked: bigint;
  custody: bigint;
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

/** Lamports sent on Solana to the address `depositor`'s own claim account would have. */
async function squatted(depositor: PublicKey): Promise<void> {
  await send(
    solana,
    SystemProgram.transfer({
      fromPubkey: admin.publicKey,
      toPubkey: inbox.depositClaim(depositor),
      lamports: SENT_LAMPORTS,
    }),
    admin,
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
 * A record of `DEPOSIT` for each of `owners` in turn, all marked bound for credit and
 * final. Resolves to the first and the last sequence number.
 */
async function boundForCredit(
  owners: Keypair[],
  beforeFinal: () => Promise<void> = async () => {},
): Promise<{ first: bigint; last: bigint }> {
  const { nextSeq: first } = await inboxInTheRollup();
  for (const owner of owners) await depositedOnSolana(owner, DEPOSIT);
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
  await beforeFinal();
  await decidableInTheRollup(last);
  return { first, last };
}

const modeSet = (mode: number) =>
  send(rollup, inbox.setInboxMode(admin.publicKey, mode), admin);

/** Opens or closes the inbox on Solana to new deposits, and waits until the rollup sees it. */
async function intake(open: boolean): Promise<void> {
  const { minDeposit } = await inboxInTheRollup();
  await send(
    solana,
    inbox.configureInbox(admin.publicKey, open, minDeposit),
    admin,
  );
  await until(
    async () => (await inboxInTheRollup()).open === open,
    `the rollup to see the inbox ${open ? "open" : "closed"}`,
  );
}

const claiming = (depositor: PublicKey) =>
  send(rollup, inbox.inboxClaim(depositor), stranger);

/** A view for `owner`, which holds none. */
const opened = (owner: Keypair) =>
  send(
    rollup,
    next.openTrader(
      gate.publicKey,
      owner.publicKey,
      OrderKeyManager.fresh(orderKeySeed()).publicKeys,
    ),
    gate,
    [owner],
  );

/** `deposit_v4` of `amount` nUSD, signed and paid by `payer`, into `owner`'s seat, keeping the principal. */
async function depositedFor(payer: Keypair, owner: PublicKey, amount: bigint) {
  const from = await funded(payer, mints.nUSD, amount);
  await send(
    rollup,
    next.deposit(
      payer.publicKey,
      from,
      custodyOf(mints.nUSD),
      owner,
      COLLATERAL,
      amount,
      true,
    ),
    payer,
  );
  return from;
}

/** `owner`'s claim refunded to `to`, signed by `owner`. */
const refunding = (owner: Keypair, to: PublicKey) =>
  send(
    rollup,
    inbox.refundClaim(owner.publicKey, to, custodyOf(mints.nUSD)),
    owner,
  );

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
    await claiming(waiting.depositor);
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
    expect((await claimBookOnChain()).count, "nothing is owed yet").to.equal(0);
    const { booked, cap } = decodeMeter(await throughThePort(meters.meter));
    expect(
      booked +
        SEATED +
        10n * DEPOSIT +
        2n * B_SEAT_DEPOSIT +
        PAID_FOR_ANOTHER +
        BigInt(CLAIM_BOOK_CREATE_ENTRIES) <=
        cap,
      "room under the custody cap for every deposit here",
    ).to.equal(true);
    await featuring(story.gates | INBOX_CREDIT);
    story.a = await seatedWith(SEATED);
    story.b = Keypair.generate();
    story.c = Keypair.generate();
  });

  after(async () => {
    await featuring(story.gates);
  });

  it("records four deposits on the base chain, two of a seated wallet around one each of two keys with no view, whose claim addresses are then sent lamports", async () => {
    const order = [story.a.owner, story.b, story.c, story.a.owner];
    const { first, last } = await boundForCredit(order, async () => {
      await squatted(story.b.publicKey);
      await squatted(story.c.publicKey);
    });
    story.first = first;
    story.last = last;
    expect(
      (await inboxInTheRollup()).records
        .filter((record) => record.seq >= story.first)
        .map((record) => [String(record.depositor), record.amount]),
    ).to.deep.equal(order.map((owner) => [String(owner.publicKey), DEPOSIT]));
  });

  it("credits the seated wallet's records and moves each of the others to its depositor's entry, booked once and creating nothing", async () => {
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
    expect((await claimBookOnChain()).count).to.equal(2);
    for (const owner of [story.b, story.c]) {
      expect(await claimedBy(owner.publicKey)).to.deep.equal([
        String(owner.publicKey),
        DEPOSIT,
        1n,
      ]);
      expect(
        await solana.getBalance(inbox.depositClaim(owner.publicKey)),
        "the lamports sent to the address stay where they are",
      ).to.equal(SENT_LAMPORTS);
    }
    expect(
      await exchangeBalance(),
      "no claim costs the exchange rent",
    ).to.equal(lamports);
  });

  it("lets the key that had no view credit its claim once it holds a seat, keeping the principal and booking nothing again, and removes its entry alone", async () => {
    const { b } = story;
    await opened(b);
    await depositedFor(b, b.publicKey, B_SEAT_DEPOSIT);
    const seat = (await viewThroughThePort(b.publicKey)).seat;
    expect(seat, "B's deposit takes a seat").to.not.equal(NO_SEAT);
    expect(await collateralOfSeat(seat)).to.equal(B_SEAT_DEPOSIT);
    expect(await principalOfSeat(seat)).to.equal(B_SEAT_DEPOSIT);

    const booked = await meterBooked();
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
    expect(await claimedBy(b.publicKey), "B's entry is gone").to.equal(null);
    expect(await claimedBy(story.c.publicKey), "C's stays").to.deep.equal([
      String(story.c.publicKey),
      DEPOSIT,
      1n,
    ]);
    await refuses(
      send(rollup, inbox.creditClaim(b.publicKey, true), b),
      "DepositClaimEmpty",
      "a taken claim credits nothing again",
    );
  });

  it("pays the other claim back to a token account its depositor holds, once, booked out once, and closes its entry", async () => {
    const { c } = story;
    const to = await funded(c, mints.nUSD, 1n);
    const booked = await meterBooked();
    const custody = await custodyHeld();
    await refunding(c, to);
    expect(await balanceOf(to)).to.equal(1n + DEPOSIT);
    expect(await meterBooked()).to.equal(booked - DEPOSIT);
    expect(await custodyHeld()).to.equal(custody - DEPOSIT);
    expect(await claimedBy(c.publicKey), "C's entry is gone").to.equal(null);
    expect((await claimBookOnChain()).count).to.equal(0);

    await refuses(
      refunding(c, to),
      "DepositClaimEmpty",
      "a taken claim pays nothing again",
    );
    expect(await balanceOf(to), "paid once").to.equal(1n + DEPOSIT);
    expect(await meterBooked()).to.equal(booked - DEPOSIT);
    expect(await custodyHeld()).to.equal(custody - DEPOSIT);

    expect(
      await meterBooked(),
      "the meter books the two credits, B's seat and nothing of C's",
    ).to.equal(story.booked + 3n * DEPOSIT + B_SEAT_DEPOSIT);
    expect(
      await custodyHeld(),
      "custody holds B's seat deposit and paid C",
    ).to.equal(story.custody + B_SEAT_DEPOSIT - DEPOSIT);
  });

  it("credits a deposit one key pays into another key's view to that view's seat, never to the signer's", async () => {
    const payer = story.a;
    const seat = (await viewThroughThePort(story.b.publicKey)).seat;
    const before = {
      theirs: await collateralOfSeat(seat),
      theirPrincipal: await principalOfSeat(seat),
      own: await collateralOfSeat(payer.seat),
      ownPrincipal: await principalOfSeat(payer.seat),
      booked: await meterBooked(),
    };

    const from = await depositedFor(
      payer.owner,
      story.b.publicKey,
      PAID_FOR_ANOTHER,
    );

    expect(await collateralOfSeat(seat)).to.equal(
      before.theirs + PAID_FOR_ANOTHER,
    );
    expect(await principalOfSeat(seat)).to.equal(
      before.theirPrincipal + PAID_FOR_ANOTHER,
    );
    expect(await collateralOfSeat(payer.seat)).to.equal(before.own);
    expect(await principalOfSeat(payer.seat)).to.equal(before.ownPrincipal);
    expect(await balanceOf(from), "the signer paid").to.equal(0n);
    expect(await meterBooked()).to.equal(before.booked + PAID_FOR_ANOTHER);
  });

  it("skips past a squatted claim address with the route closed, and credits the next record once it is open", async () => {
    const d = Keypair.generate();
    const collateral = await collateralOfSeat(story.a.seat);
    const { last } = await boundForCredit([d, story.a.owner], () =>
      squatted(d.publicKey),
    );
    await modeSet(INBOX_MODE.closed);
    await send(rollup, inbox.inboxSkip(admin.publicKey, d.publicKey), admin);
    expect((await cursorOnChain()).nextSeq).to.equal(last);
    expect(await claimedBy(d.publicKey)).to.deep.equal([
      String(d.publicKey),
      DEPOSIT,
      1n,
    ]);
    await modeSet(INBOX_MODE.readsInbox);
    await creditDuty();
    expect((await cursorOnChain()).nextSeq).to.equal(last + 1n);
    expect(await collateralOfSeat(story.a.seat)).to.equal(collateral + DEPOSIT);
    story.d = d;
  });

  it("closes the book only when it owes nothing, the route is closed and every marked record is decided, its rent back to the exchange", async () => {
    const { d } = story;
    const closing = () =>
      send(rollup, inbox.closeClaimBook(admin.publicKey), admin);

    await modeSet(INBOX_MODE.closed);
    await intake(false);
    await refuses(closing(), "ClaimBookInUse", "an entry is live");
    await refunding(d, await funded(d, mints.nUSD, 1n));
    expect((await claimBookOnChain()).count).to.equal(0);

    await modeSet(INBOX_MODE.readsInbox);
    await refuses(closing(), "ClaimBookInUse", "the route is open");

    await intake(true);
    const { last } = await boundForCredit([story.a.owner]);
    await modeSet(INBOX_MODE.closed);
    await intake(false);
    await refuses(closing(), "ClaimBookInUse", "a marked record is undecided");
    await modeSet(INBOX_MODE.readsInbox);
    await creditDuty();
    expect((await cursorOnChain()).nextSeq).to.equal(last + 1n);
    await modeSet(INBOX_MODE.closed);

    const rent = rollupRent((await throughThePort(claimBookAddress)).length);
    const lamports = await exchangeBalance();
    await closing();
    expect(await rollup.getAccountInfo(claimBookAddress)).to.equal(null);
    expect((await exchangeBalance()) - lamports).to.equal(rent);

    await send(rollup, inbox.addClaimBook(admin.publicKey), admin);
    await modeSet(INBOX_MODE.readsInbox);
    await intake(true);
  });

  it("leaves a record that needs a new entry waiting while the book is full, still adds to an entry it holds, and takes the record once one is redeemed", async () => {
    const holder = Keypair.generate();
    const waiting = Keypair.generate();
    const { first } = await boundForCredit([holder, holder, waiting]);
    await claiming(holder.publicKey);
    await send(
      rollup,
      inbox.devClaimBook(admin.publicKey, CLAIM_BOOK_CREATE_ENTRIES - 1),
      admin,
    );
    const full = await claimBookOnChain();
    expect([full.count, full.capacity]).to.deep.equal([
      CLAIM_BOOK_CREATE_ENTRIES,
      CLAIM_BOOK_CREATE_ENTRIES,
    ]);

    await claiming(holder.publicKey);
    expect(await claimedBy(holder.publicKey)).to.deep.equal([
      String(holder.publicKey),
      2n * DEPOSIT,
      2n,
    ]);

    const booked = await meterBooked();
    await refuses(claiming(waiting.publicKey), "ClaimBookFull");
    expect((await cursorOnChain()).nextSeq, "the record waits").to.equal(
      first + 2n,
    );
    expect(await meterBooked()).to.equal(booked);
    expect(await claimedBy(waiting.publicKey)).to.equal(null);

    await opened(holder);
    await depositedFor(holder, holder.publicKey, B_SEAT_DEPOSIT);
    await send(rollup, inbox.creditClaim(holder.publicKey, true), holder);
    await claiming(waiting.publicKey);
    expect((await cursorOnChain()).nextSeq).to.equal(first + 3n);
    expect(await claimedBy(waiting.publicKey)).to.deep.equal([
      String(waiting.publicKey),
      DEPOSIT,
      1n,
    ]);
  });
});
