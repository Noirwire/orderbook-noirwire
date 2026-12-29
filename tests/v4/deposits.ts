/**
 * The custody meter, the shortfall sweep, the gate on slot claims and the deposit inbox
 * on the next layout (docs/next-layout/02-money-margin-and-liquidation.md, 7.1, 7.2,
 * 10.7 and 11; docs/next-layout/03-deposits.md; docs/next-layout/06-cutover-gates-and-instruction-index.md,
 * 3.2). The meter books every collateral flow into or out of custody, so it holds what
 * custody holds, and the exchange admin sets its cap a stage at a time. Anyone scans the
 * seats in calls of at most 4,096 and applies the sweep a risk page at a time, and no scan
 * runs over a sweep still pending. An order that would claim a market slot is refused
 * while `new_claims` is clear, and a seat that already holds the slot is not. On Solana a
 * depositor pays into the inbox from its own token account and the inbox admin marks
 * each record bound for credit or refundable before the rollup decides it; in the rollup,
 * once `inbox_credit` is open and the cursor reads the inbox, anyone credits each record
 * bound for credit to the depositor's seat once and passes each refundable one, which is
 * refunded on Solana to a token account its depositor holds. The exchange admin skips a
 * record bound for credit that no credit can pass while the route is closed; while it is
 * open anyone moves one that waits on its depositor to that depositor's entry of the claim
 * book, which the depositor alone takes back. The admin makes the book before the route
 * opens. Runs after the funding story.
 */
import { expect } from "chai";
import {
  Keypair,
  PublicKey,
  SystemProgram,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  ACCOUNT_SIZE,
  TOKEN_PROGRAM_ID,
  createAssociatedTokenAccountIdempotentInstruction,
  createInitializeAccount3Instruction,
  createTransferInstruction,
} from "@solana/spl-token";
import {
  CLAIM_BOOK_CREATE_ENTRIES,
  CLAIM_BOOK_GROW_ENTRIES,
  DISPOSITION,
  FINAL_SECONDS,
  INBOX_CREDIT,
  INBOX_MODE,
  InboxInstructionsV4,
  MeterInstructionsV4,
  NEW_CLAIMS,
  POOL_PAGE_NUMBERS,
  RECORD_STATE,
  RESULT_STATUS,
  SCAN_SEATS_PER_CALL,
  associatedTokenAddress,
  decodeCursor,
  decodeInbox,
  decodeMeter,
  dispositionOf,
  nextSweepPage,
  packedMarks,
  perpMarketsOfPage,
  rollupRent,
  transactionBytes,
  type OrderInput,
} from "../../sdk/dist/index.js";
import { riskPagesOf } from "../../ops/keeper-layout";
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
import {
  custodyOf,
  exchangeBalance,
  funded,
  fundedWith,
  mints,
  perpMarket,
  refuses,
  stranger,
  tokenAccount,
  type Trader,
} from "../orderbook/world";
import { claimBookOnChain, claimedBy } from "./claim-book";
import { reportedUnits, writableWithPayer } from "./markets";
import { perpsOnChain, restingBid } from "./protection-support";
import { creating, grownAndFinalised } from "./risk-pages";
import { seatedWith } from "./seats";
import {
  gatesOnChain,
  keyedCall,
  next,
  resultOf,
  riskRowOnChain,
  seatOf,
} from "./tracer";

const C = 54;
const FIVE_DECIMALS = 5;
const PRICE = 150_000n;
const LOTS = 10n;
const MIN_DEPOSIT = 1_000n;
const DEPOSIT = 250_000n;

const meters = new MeterInstructionsV4(PROGRAM_ID);
const inbox = new InboxInstructionsV4(PROGRAM_ID);

const story = {} as {
  gates: number;
  pages: number[];
  perps: number[];
  holder: Trader;
  newcomer: Trader;
  depositor: Trader;
  sweepTo: PublicKey;
};

const featuring = (gates: number) =>
  send(rollup, next.setFeatures(admin.publicKey, gates), admin);

const meterOnChain = async () =>
  decodeMeter(await throughThePort(meters.meter));
const cursorOnChain = async () =>
  decodeCursor(await throughThePort(inbox.cursor));
const inboxOnSolana = async () => {
  const account = await solana.getAccountInfo(inbox.inbox);
  if (!account) throw new Error("the inbox is not on Solana");
  return decodeInbox(account.data);
};
const inboxInTheRollup = async () =>
  decodeInbox(await throughThePort(inbox.inbox));
const collateralCustody = () => addresses.custody(custodyOf(mints.nUSD));
const custodyHeld = () => balanceOf(collateralCustody());

/** Sends `built` as `stranger` and reports its compute as `what`. */
async function measuredSend(
  built: TransactionInstruction,
  what: string,
): Promise<string> {
  const signature = await send(rollup, built, stranger);
  const writable = writableWithPayer([built], stranger.publicKey);
  await reportedUnits(
    `${what}, ${built.keys.length} accounts, ${writable} writable, ${transactionBytes([built], stranger.publicKey)} bytes`,
    signature,
  );
  return signature;
}

const scanning = async (count: number) =>
  measuredSend(
    meters.reconcileScan(count, story.pages, POOL_PAGE_NUMBERS),
    `reconcile_scan_v4 of up to ${count} seats over a ledger of ${(await ledgerThroughThePort()).seats.length}`,
  );

const applying = (page: number) =>
  measuredSend(
    meters.reconcileApply(page, perpMarketsOfPage(story.perps, page)),
    `reconcile_apply_v4 of page ${page}`,
  );

const capping = (signer: Keypair, cap: bigint, stage: number) =>
  send(
    rollup,
    meters.setCustodyCap(signer.publicKey, custodyOf(mints.nUSD), cap, stage),
    signer,
  );

/** An order on C, valued against every perp market's page, naming the pool. */
const orderedOnC = (trader: Trader, sample: OrderInput) =>
  resultOf(trader, (use, clientOrderId, expiresAt) =>
    next.placeOrder(
      {
        ...keyedCall(trader, use, C, clientOrderId, expiresAt),
        riskPages: story.pages,
        poolPages: POOL_PAGE_NUMBERS,
      },
      sample,
    ),
  );

/** `deposit_v4` of `amount` nUSD into the trader's own seat, from its balance in the rollup, raising its principal, the pool being on. */
async function depositingInTheRollup(trader: Trader, amount: bigint) {
  await fundedWith(trader, mints.nUSD, amount);
  return send(
    rollup,
    next.deposit(
      trader.owner.publicKey,
      tokenAccount(trader, mints.nUSD),
      custodyOf(mints.nUSD),
      trader.owner.publicKey,
      { collateral: true },
      amount,
      true,
    ),
    trader.owner,
  );
}

/** `base_deposit` of `amount` nUSD by `owner`, whose token account on Solana holds it. */
const depositing = (owner: Keypair, amount: bigint) =>
  send(solana, inbox.baseDeposit(owner.publicKey, mints.nUSD, amount), admin, [
    owner,
  ]);

/** `inbox_credit_v4` of the next records, raising each credited seat's principal, the pool being on. */
const crediting = (depositors: PublicKey[], refundable: boolean[] = []) =>
  measuredSend(
    inbox.inboxCredit(depositors, refundable, true),
    `inbox_credit_v4 of ${depositors.length} records`,
  );

/** A token account of nUSD on Solana that `owner` holds and that is not its associated one. */
async function anotherAccountOf(owner: PublicKey): Promise<PublicKey> {
  const account = Keypair.generate();
  await send(
    solana,
    [
      SystemProgram.createAccount({
        fromPubkey: admin.publicKey,
        newAccountPubkey: account.publicKey,
        lamports: await solana.getMinimumBalanceForRentExemption(ACCOUNT_SIZE),
        space: ACCOUNT_SIZE,
        programId: TOKEN_PROGRAM_ID,
      }),
      createInitializeAccount3Instruction(account.publicKey, mints.nUSD, owner),
    ],
    admin,
    [account],
  );
  return account.publicKey;
}

/**
 * The claim book as the admin makes it before the route opens: created ready with the
 * entries one creation takes, then grown by one step, the exchange paying each step's
 * rent. A step of no entry or of more than one step is refused.
 */
async function makingTheClaimBook(): Promise<void> {
  const growing = (entries: number) =>
    send(rollup, inbox.growClaimBook(admin.publicKey, entries), admin);
  await refuses(
    send(rollup, inbox.addClaimBook(stranger.publicKey), stranger),
    "NotAdmin",
  );
  const lamports = await exchangeBalance();
  await send(rollup, inbox.addClaimBook(admin.publicKey), admin);
  const created = await claimBookOnChain();
  expect(
    [created.ready, created.count, created.capacity],
    "ready and empty from the first call",
  ).to.deep.equal([true, 0, CLAIM_BOOK_CREATE_ENTRIES]);
  await refuses(growing(0), "InvalidGrowth");
  await refuses(growing(CLAIM_BOOK_GROW_ENTRIES + 1), "InvalidGrowth");
  await growing(CLAIM_BOOK_GROW_ENTRIES);
  expect((await claimBookOnChain()).capacity).to.equal(
    CLAIM_BOOK_CREATE_ENTRIES + CLAIM_BOOK_GROW_ENTRIES,
  );
  expect(lamports - (await exchangeBalance())).to.equal(
    rollupRent((await throughThePort(inbox.claimBook)).length),
  );
}

/** Waits until the rollup sees `records` records and the last of them is final on its clock. */
async function finalInTheRollup(records: bigint): Promise<void> {
  const seen = await until(async () => {
    const shown = await inboxInTheRollup();
    return shown.nextSeq === records + 1n && shown;
  }, `the rollup to see ${records} inbox records`);
  const last = seen.records[seen.records.length - 1];
  await until(
    async () => BigInt(await rollupNow()) >= last.time + BigInt(FINAL_SECONDS),
    "the last record to be final",
    3 * FINAL_SECONDS * 1_000,
  );
}

/** Waits until the rollup sees the base chain's marks up to `seq`. */
const markedInTheRollup = (seq: bigint) =>
  until(
    async () => (await inboxInTheRollup()).creditAck === seq,
    `the rollup to see the marks up to record ${seq}`,
  );

describe("the custody meter, slot claims and the deposit inbox on the next layout", () => {
  before(async () => {
    story.gates = await gatesOnChain();
    expect(story.gates & NEW_CLAIMS, "new claims are open").to.equal(
      NEW_CLAIMS,
    );
    expect(story.gates & INBOX_CREDIT, "the inbox credit is off").to.equal(0);
    await creating(C, perpMarket(), FIVE_DECIMALS);
    await grownAndFinalised(C);
    story.perps = await perpsOnChain();
    story.pages = riskPagesOf(story.perps);
    const now = BigInt(await rollupNow());
    await send(
      rollup,
      [
        next.resetPrice(admin.publicKey, C, PRICE, now),
        next.resumeMarket(admin.publicKey, C, story.pages),
      ],
      admin,
    );
    story.holder = await seatedWith(2_000_000n);
    story.newcomer = await seatedWith(2_000_000n);
    story.depositor = await seatedWith(1_000_000n);
  });

  after(async () => {
    if ((await gatesOnChain()) !== story.gates) await featuring(story.gates);
  });

  it("books every collateral flow since activation, so the meter holds what custody holds, and is not created twice; the cursor starts closed at record 1", async () => {
    const meter = await meterOnChain();
    expect(meter.ready).to.equal(true);
    expect(meter.booked, "booked equals custody").to.equal(await custodyHeld());
    expect(nextSweepPage(meter), "no sweep is pending").to.equal(undefined);
    const cursor = await cursorOnChain();
    expect(cursor.mode).to.equal(INBOX_MODE.closed);
    expect(cursor.nextSeq).to.equal(1n);
    await refuses(
      send(
        rollup,
        meters.devMeter(admin.publicKey, meter.cap, custodyOf(mints.nUSD)),
        admin,
      ),
      "AccountExists",
    );
    await refuses(
      send(rollup, inbox.devCursor(admin.publicKey), admin),
      "AccountExists",
      "the cursor the activation created",
    );
  });

  it("sets the custody cap only as the exchange admin, never below what it books and a stage at a time, and refuses a deposit past it", async () => {
    const { booked, cap, stage } = await meterOnChain();
    await refuses(capping(stranger, cap, stage), "NotAdmin");
    await refuses(capping(admin, booked - 1n, stage), "CustodyCapBelowBooked");
    await refuses(capping(admin, cap, stage + 2), "CustodyCapInvalid");
    await capping(admin, booked, stage);
    await refuses(
      depositingInTheRollup(story.depositor, 1n),
      "CustodyCapReached",
    );
    await capping(admin, cap, stage);
    const collateral = (await seatOf(story.depositor)).collateral;
    await depositingInTheRollup(story.depositor, 1n);
    expect((await seatOf(story.depositor)).collateral).to.equal(
      collateral + 1n,
    );
    const meter = await meterOnChain();
    expect(meter.booked).to.equal(booked + 1n);
    expect(meter.booked, "booked equals custody").to.equal(await custodyHeld());
  });

  it("refuses a scan of no seat or of more than 4,096, and an apply with no sweep pending", async () => {
    await refuses(scanning(0), "ScanRange");
    await refuses(scanning(SCAN_SEATS_PER_CALL + 1), "ScanRange");
    await refuses(applying(story.pages[0]), "ApplyOutOfOrder");
  });

  it("scans every seat in calls of at most 4,096, and applies a pending sweep page by page, never past what the records hold", async () => {
    const seats = (await ledgerThroughThePort()).seats.length;
    const recordedBefore = await Promise.all(
      story.perps.map(
        async (id) => (await riskRowOnChain(id)).uncoveredShortfall,
      ),
    );
    const calls = 2 * Math.ceil(seats / SCAN_SEATS_PER_CALL) + 1;
    for (let call = 0; call < calls; call += 1) {
      if (nextSweepPage(await meterOnChain()) !== undefined) break;
      await scanning(SCAN_SEATS_PER_CALL);
    }
    const meter = await meterOnChain();
    const page = nextSweepPage(meter);
    if (page === undefined) {
      expect(meter.sweepSurplus, "nothing beyond what seats owe").to.equal(0n);
      return;
    }
    await refuses(scanning(1), "SweepPending");
    const wrong = story.pages.find((other) => other !== page);
    if (wrong !== undefined) await refuses(applying(wrong), "ApplyOutOfOrder");
    let pending: number | undefined = page;
    while (pending !== undefined) {
      await applying(pending);
      pending = nextSweepPage(await meterOnChain());
    }
    const recordedAfter = await Promise.all(
      story.perps.map(
        async (id) => (await riskRowOnChain(id)).uncoveredShortfall,
      ),
    );
    const taken = recordedBefore.reduce(
      (sum, before, at) => sum + (before - recordedAfter[at]),
      0n,
    );
    recordedAfter.forEach((after, at) =>
      expect(after <= recordedBefore[at], `market ${story.perps[at]}`).to.equal(
        true,
      ),
    );
    expect(taken <= meter.sweepSurplus, "never more than the surplus").to.equal(
      true,
    );
    expect((await meterOnChain()).sweepSurplus).to.equal(0n);
  });

  it("refuses an order that would claim a slot while new_claims is clear, never one from a seat that holds the slot, and places it once the bit is open", async () => {
    const { holder, newcomer } = story;
    expect((await orderedOnC(holder, restingBid(PRICE, LOTS))).status).to.equal(
      RESULT_STATUS.rested,
    );
    await featuring(story.gates & ~NEW_CLAIMS);
    const seatBefore = await seatOf(newcomer);
    await refuses(
      orderedOnC(newcomer, restingBid(PRICE, LOTS)),
      "FeatureGateClosed",
    );
    expect(await seatOf(newcomer), "the refusal changed nothing").to.deep.equal(
      seatBefore,
    );
    expect(
      (await orderedOnC(holder, restingBid(PRICE, LOTS))).status,
      "the holder's slot is its own",
    ).to.equal(RESULT_STATUS.rested);
    await featuring(story.gates);
    expect(
      (await orderedOnC(newcomer, restingBid(PRICE, LOTS))).status,
    ).to.equal(RESULT_STATUS.rested);
  });

  it("creates the inbox closed on Solana, signed by the upgrade authority alone, with the owner of its sweep account as the sweep owner", async () => {
    const mint = mints.nUSD;
    const vault = inbox.depositVault(mint);
    story.sweepTo = associatedTokenAddress(admin.publicKey, mint);
    await send(
      solana,
      [
        createAssociatedTokenAccountIdempotentInstruction(
          admin.publicKey,
          vault,
          inbox.depositAuthority,
          mint,
        ),
        createAssociatedTokenAccountIdempotentInstruction(
          admin.publicKey,
          story.sweepTo,
          admin.publicKey,
          mint,
        ),
      ],
      admin,
    );
    const impostor = Keypair.generate();
    await refuses(
      send(
        solana,
        inbox.initInbox(impostor.publicKey, mint, story.sweepTo, MIN_DEPOSIT),
        admin,
        [impostor],
      ),
      "NotUpgradeAuthority",
    );
    await refuses(
      send(
        solana,
        inbox.initInbox(admin.publicKey, mint, vault, MIN_DEPOSIT),
        admin,
      ),
      "InboxWrongAccount",
    );
    await send(
      solana,
      inbox.initInbox(admin.publicKey, mint, story.sweepTo, MIN_DEPOSIT),
      admin,
    );
    const shown = await inboxOnSolana();
    expect(shown.open).to.equal(false);
    expect(shown.nextSeq).to.equal(1n);
    expect(shown.admin.toBase58()).to.equal(admin.publicKey.toBase58());
    expect(shown.sweepOwner.toBase58()).to.equal(admin.publicKey.toBase58());
    expect(shown.mint.toBase58()).to.equal(mint.toBase58());
    await refuses(
      send(
        solana,
        inbox.initInbox(admin.publicKey, mint, story.sweepTo, MIN_DEPOSIT),
        admin,
      ),
      "AccountExists",
    );
  });

  it("records a deposit only while the inbox is open, from the depositor's own account, of at least the smallest", async () => {
    const { depositor } = story;
    await minted(
      solana,
      admin,
      mints.nUSD,
      depositor.owner.publicKey,
      4n * DEPOSIT,
    );
    await minted(solana, admin, mints.nUSD, stranger.publicKey, DEPOSIT);
    await refuses(depositing(depositor.owner, DEPOSIT), "InboxClosed");
    await refuses(
      send(
        solana,
        inbox.configureInbox(stranger.publicKey, true, MIN_DEPOSIT),
        admin,
        [stranger],
      ),
      "NotAdmin",
    );
    await send(
      solana,
      inbox.configureInbox(admin.publicKey, true, MIN_DEPOSIT),
      admin,
    );
    await refuses(
      depositing(depositor.owner, MIN_DEPOSIT - 1n),
      "DepositTooSmall",
    );
    const fromAnother = inbox.baseDeposit(
      stranger.publicKey,
      mints.nUSD,
      DEPOSIT,
    );
    fromAnother.keys[3].pubkey = associatedTokenAddress(
      depositor.owner.publicKey,
      mints.nUSD,
    );
    await refuses(
      send(solana, fromAnother, admin, [stranger]),
      "InboxWrongAccount",
    );
    const vaultBefore = await tokenBalance(
      solana,
      inbox.depositVault(mints.nUSD),
    );
    await depositing(depositor.owner, DEPOSIT);
    await depositing(stranger, DEPOSIT);
    await depositing(depositor.owner, DEPOSIT);
    expect(await tokenBalance(solana, inbox.depositVault(mints.nUSD))).to.equal(
      vaultBefore + 3n * DEPOSIT,
    );
    const shown = await inboxOnSolana();
    expect(
      shown.records.map((record) => record.depositor.toBase58()),
    ).to.deep.equal(
      [
        depositor.owner.publicKey,
        stranger.publicKey,
        depositor.owner.publicKey,
      ].map((key) => key.toBase58()),
    );
    expect(shown.depositedTotal).to.equal(3n * DEPOSIT);
  });

  it("credits nothing until inbox_credit is open, the cursor reads the inbox and the base chain has marked the record", async () => {
    await finalInTheRollup(3n);
    const views = [story.depositor.owner.publicKey];
    await refuses(crediting(views), "FeatureGateClosed");
    await featuring(story.gates | INBOX_CREDIT);
    await refuses(crediting(views), "InboxModeInvalid");
    await refuses(
      send(
        rollup,
        inbox.setInboxMode(stranger.publicKey, INBOX_MODE.readsInbox),
        stranger,
      ),
      "NotAdmin",
    );
    const opening = () =>
      send(
        rollup,
        inbox.setInboxMode(admin.publicKey, INBOX_MODE.readsInbox),
        admin,
      );
    expect(await rollup.getAccountInfo(inbox.claimBook)).to.equal(null);
    await refuses(
      opening(),
      "WrongOwner",
      "the route does not open before its claim book exists",
    );
    await makingTheClaimBook();
    await opening();
    expect((await cursorOnChain()).mode).to.equal(INBOX_MODE.readsInbox);
    await crediting(views);
    expect(
      (await cursorOnChain()).nextSeq,
      "an unmarked record is never decided",
    ).to.equal(1n);
  });

  it("marks each record on Solana before the rollup decides it, as the inbox admin alone, and never changes a mark", async () => {
    const marks = packedMarks([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
    ]);
    await refuses(
      send(solana, inbox.ackInbox(stranger.publicKey, 3n, marks), admin, [
        stranger,
      ]),
      "NotAdmin",
    );
    await send(solana, inbox.ackInbox(admin.publicKey, 3n, marks), admin);
    const marked = await inboxOnSolana();
    expect(marked.creditAck).to.equal(3n);
    expect(marked.creditedTotal).to.equal(2n * DEPOSIT);
    expect(marked.records.map((record) => record.state)).to.deep.equal([
      RECORD_STATE.credited,
      RECORD_STATE.refundable,
      RECORD_STATE.credited,
    ]);
    await refuses(
      send(solana, inbox.ackInbox(admin.publicKey, 3n, marks), admin),
      "AckRange",
    );
  });

  it("credits each record bound for credit once to its depositor's seat, passes the refundable one unread, and fails a call that names another owner's view until it is sent right", async () => {
    const { depositor } = story;
    await markedInTheRollup(3n);
    const collateralBefore = (await seatOf(depositor)).collateral;
    const bookedBefore = (await meterOnChain()).booked;
    await refuses(
      crediting([stranger.publicKey, stranger.publicKey]),
      "InboxViewMismatch",
    );
    expect(
      (await cursorOnChain()).nextSeq,
      "the failed call moved nothing",
    ).to.equal(1n);
    await crediting(
      [
        depositor.owner.publicKey,
        stranger.publicKey,
        depositor.owner.publicKey,
      ],
      [false, true, false],
    );
    const cursor = await cursorOnChain();
    expect(cursor.nextSeq).to.equal(4n);
    expect([1n, 2n, 3n].map((seq) => dispositionOf(cursor, seq))).to.deep.equal(
      [DISPOSITION.credited, DISPOSITION.parked, DISPOSITION.credited],
    );
    expect(cursor.creditedTotal).to.equal(2n * DEPOSIT);
    expect((await seatOf(depositor)).collateral).to.equal(
      collateralBefore + 2n * DEPOSIT,
    );
    expect((await meterOnChain()).booked).to.equal(bookedBefore + 2n * DEPOSIT);
    await crediting([depositor.owner.publicKey]);
    expect(
      (await cursorOnChain()).nextSeq,
      "nothing is left to decide",
    ).to.equal(4n);
    expect((await seatOf(depositor)).collateral, "credited once").to.equal(
      collateralBefore + 2n * DEPOSIT,
    );
  });

  it("refunds the refundable record once, to any token account its depositor holds, and sweeps only the records bound for credit to an account of the sweep owner", async () => {
    await refuses(
      send(
        solana,
        inbox.refundDeposit(mints.nUSD, story.depositor.owner.publicKey, 2n),
        admin,
      ),
      "InboxWrongAccount",
    );
    await refuses(
      send(
        solana,
        inbox.refundDeposit(mints.nUSD, stranger.publicKey, 1n),
        admin,
      ),
      "RefundNotDue",
    );
    const refundTo = await anotherAccountOf(stranger.publicKey);
    await send(
      solana,
      inbox.refundDeposit(mints.nUSD, stranger.publicKey, 2n, refundTo),
      admin,
    );
    expect(await tokenBalance(solana, refundTo)).to.equal(DEPOSIT);
    await refuses(
      send(
        solana,
        inbox.refundDeposit(mints.nUSD, stranger.publicKey, 2n),
        admin,
      ),
      "RefundNotDue",
    );
    const elsewhere = associatedTokenAddress(stranger.publicKey, mints.nUSD);
    await refuses(
      send(
        solana,
        inbox.sweepInbox(admin.publicKey, mints.nUSD, elsewhere, 3n),
        admin,
      ),
      "InboxWrongAccount",
    );
    const sweptBefore = await tokenBalance(solana, story.sweepTo);
    await send(
      solana,
      inbox.sweepInbox(admin.publicKey, mints.nUSD, story.sweepTo, 3n),
      admin,
    );
    expect(await tokenBalance(solana, story.sweepTo)).to.equal(
      sweptBefore + 2n * DEPOSIT,
    );
    expect((await inboxOnSolana()).sweptTotal).to.equal(2n * DEPOSIT);
  });

  it("acknowledges a sweep in the rollup only as the inbox shows it, once custody holds the swept tokens, signed by the exchange admin", async () => {
    const token = custodyOf(mints.nUSD);
    await until(
      async () => (await inboxInTheRollup()).sweptTotal === 2n * DEPOSIT,
      "the rollup to see the sweep",
    );
    await refuses(
      send(
        rollup,
        inbox.acknowledgeSweep(admin.publicKey, token, 2n * DEPOSIT),
        admin,
      ),
      "SweepMismatch",
    );
    const carried = await movedIntoRollup(
      solana,
      rollup,
      admin,
      admin,
      mints.nUSD,
      2n * DEPOSIT,
      VALIDATOR,
    );
    await send(
      rollup,
      createTransferInstruction(
        carried,
        collateralCustody(),
        admin.publicKey,
        2n * DEPOSIT,
      ),
      admin,
    );
    await refuses(
      send(
        rollup,
        inbox.acknowledgeSweep(admin.publicKey, token, 2n * DEPOSIT + 1n),
        admin,
      ),
      "SweepMismatch",
    );
    await refuses(
      send(
        rollup,
        inbox.acknowledgeSweep(stranger.publicKey, token, 2n * DEPOSIT),
        stranger,
      ),
      "NotAdmin",
    );
    await send(
      rollup,
      inbox.acknowledgeSweep(admin.publicKey, token, 2n * DEPOSIT),
      admin,
    );
    expect((await cursorOnChain()).sweptAckedTotal).to.equal(2n * DEPOSIT);
    expect((await meterOnChain()).booked, "booked equals custody").to.equal(
      await custodyHeld(),
    );
  });

  it("skips to its depositor's entry of the claim book, with the cursor closed and signed by the exchange admin, a record bound for credit that no credit can pass, so the deposit is never forfeit", async () => {
    const viewless = Keypair.generate();
    await minted(solana, admin, mints.nUSD, viewless.publicKey, DEPOSIT);
    await depositing(viewless, DEPOSIT);
    await send(
      solana,
      inbox.ackInbox(admin.publicKey, 4n, packedMarks([RECORD_STATE.credited])),
      admin,
    );
    await finalInTheRollup(4n);
    await markedInTheRollup(4n);
    const skipping = (signer: Keypair) =>
      send(
        rollup,
        inbox.inboxSkip(signer.publicKey, viewless.publicKey),
        signer,
      );
    await refuses(skipping(admin), "InboxModeInvalid");
    await send(
      rollup,
      inbox.setInboxMode(admin.publicKey, INBOX_MODE.closed),
      admin,
    );
    await refuses(skipping(stranger), "NotAdmin");
    const booked = (await meterOnChain()).booked;
    await skipping(admin);
    const cursor = await cursorOnChain();
    expect(cursor.nextSeq).to.equal(5n);
    expect(dispositionOf(cursor, 4n)).to.equal(DISPOSITION.credited);
    expect(cursor.creditedTotal).to.equal(3n * DEPOSIT);
    expect(
      (await meterOnChain()).booked,
      "booked as the claim's, as a credit is",
    ).to.equal(booked + DEPOSIT);
    expect(
      await claimedBy(viewless.publicKey),
      "the deposit waits in its depositor's entry",
    ).to.deep.equal([String(viewless.publicKey), DEPOSIT, 1n]);
    await refuses(skipping(admin), "InboxNotStuck");
    await send(
      rollup,
      inbox.setInboxMode(admin.publicKey, INBOX_MODE.readsInbox),
      admin,
    );

    const payee = await funded(viewless, mints.nUSD, 1n);
    await send(
      rollup,
      inbox.refundClaim(viewless.publicKey, payee, custodyOf(mints.nUSD)),
      viewless,
    );
    expect(await balanceOf(payee)).to.equal(1n + DEPOSIT);
    expect(await claimedBy(viewless.publicKey)).to.equal(null);
    expect((await meterOnChain()).booked, "booked out once").to.equal(booked);
  });

  it("moves to its depositor's entry of the claim book, by anyone and with the route open, a record bound for credit whose depositor holds no view, and pays it out only to that depositor, booked once into the meter and once out", async () => {
    const viewless = Keypair.generate();
    await minted(solana, admin, mints.nUSD, viewless.publicKey, DEPOSIT);
    await depositing(viewless, DEPOSIT);
    await send(
      solana,
      inbox.ackInbox(admin.publicKey, 5n, packedMarks([RECORD_STATE.credited])),
      admin,
    );
    await finalInTheRollup(5n);
    await markedInTheRollup(5n);
    const claiming = (depositor: PublicKey) =>
      send(rollup, inbox.inboxClaim(depositor), stranger);
    await refuses(
      claiming(stranger.publicKey),
      "InboxViewMismatch",
      "a claim names the record's own depositor",
    );
    const booked = (await meterOnChain()).booked;
    const creditedTotal = (await cursorOnChain()).creditedTotal;
    const lamports = await exchangeBalance();
    await claiming(viewless.publicKey);
    expect(await exchangeBalance(), "a claim creates nothing").to.equal(
      lamports,
    );
    const cursor = await cursorOnChain();
    expect(cursor.nextSeq).to.equal(6n);
    expect(dispositionOf(cursor, 5n)).to.equal(DISPOSITION.credited);
    expect(cursor.creditedTotal).to.equal(creditedTotal + DEPOSIT);
    expect(
      (await meterOnChain()).booked,
      "booked as it leaves the queue",
    ).to.equal(booked + DEPOSIT);
    expect(await claimedBy(viewless.publicKey)).to.deep.equal([
      String(viewless.publicKey),
      DEPOSIT,
      1n,
    ]);
    await refuses(claiming(viewless.publicKey), "InboxNotStuck");

    const payee = await funded(viewless, mints.nUSD, 1n);
    const strangers = await funded(stranger, mints.nUSD, 1n);
    const refunding = (owner: Keypair, to: PublicKey) =>
      send(
        rollup,
        inbox.refundClaim(owner.publicKey, to, custodyOf(mints.nUSD)),
        owner,
      );
    await refuses(
      refunding(stranger, strangers),
      "DepositClaimEmpty",
      "an entry is its depositor's alone to take",
    );
    await refuses(
      refunding(viewless, strangers),
      "WrongTokenAccountOwner",
      "the claim goes to an account its depositor holds",
    );
    await refunding(viewless, payee);
    expect(await balanceOf(payee)).to.equal(1n + DEPOSIT);
    expect((await meterOnChain()).booked, "booked out once").to.equal(booked);
    expect(await claimedBy(viewless.publicKey), "the entry is gone").to.equal(
      null,
    );
    expect((await claimBookOnChain()).count).to.equal(0);
    await refuses(
      refunding(viewless, payee),
      "DepositClaimEmpty",
      "a taken claim pays nothing again",
    );
  });
});
