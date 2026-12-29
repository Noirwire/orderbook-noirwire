/**
 * The deposit inbox (docs/next-layout/03-deposits.md): a ring of deposit records on
 * Solana that a depositor pays into from its own token account, which the inbox admin
 * marks bound for credit or refundable, and the rollup cursor that credits each record
 * bound for credit to the depositor's seat once and passes each refundable one.
 */
import {
  PublicKey,
  SystemProgram,
  TransactionInstruction,
} from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  Addresses,
  associatedTokenAddress,
  type CustodyToken,
} from "../addresses.js";
import { instructionData, Reader } from "../bytes.js";
import { PROGRAM_ID, TOKEN_PROGRAM_ID } from "../constants.js";
import { AddressesV4 } from "./accounts.js";
import { MeterInstructionsV4 } from "./meter.js";

/** Bit 8 of the root record's `gates`, `inbox_credit`: the cursor may credit seats. Set only beside `CORE4`. */
export const INBOX_CREDIT = 1 << 8;

export const INBOX_SEED = "inbox";
export const INBOX_TAG = "nwinbox_";
export const INBOX_LEN = 6_368;
/** Records the ring holds before the oldest must be resolved. */
export const INBOX_CAPACITY = 128;
/** Seconds a record must have aged on the rollup clock before it is credited. */
export const FINAL_SECONDS = 60;
/** Views, and so records, one `inbox_credit_v4` decides at most. */
export const MAX_CREDITS_PER_CALL = 8;
export const DEPOSIT_AUTHORITY_SEED = "deposit-authority";

export const CURSOR_SEED = "inbox-cursor";
export const CURSOR_TAG = "nwcursor";
export const CURSOR_LEN = 88;

export const DEPOSIT_CLAIM_SEED = "deposit-claim";
export const DEPOSIT_CLAIM_TAG = "nwdclaim";
export const DEPOSIT_CLAIM_LEN = 64;

export const CLAIM_BOOK_SEED = "claim-book";
export const CLAIM_BOOK_TAG = "nwclaimb";
/** The most entries a claim book holds. */
export const CLAIM_BOOK_MAX_ENTRIES = 8_192;
/** Entries the book is created with. */
export const CLAIM_BOOK_CREATE_ENTRIES = 212;
/** The most entries one growth step adds. */
export const CLAIM_BOOK_GROW_ENTRIES = 213;
/**
 * The claim book's refusals, as `TransactionFailed.code` reports them (6000 plus
 * the number in the program's error list): `full`, a depositor with no entry when
 * every entry is taken; `corrupt`, a book whose bytes contradict each other;
 * `inUse`, a close while the book or the deposit route is still live.
 */
export const CLAIM_BOOK_ERROR = {
  full: 6380,
  corrupt: 6381,
  inUse: 6382,
} as const;

/** The cursor's mode: closed, or reading the inbox. */
export const INBOX_MODE = { closed: 0, readsInbox: 1 } as const;
/** A record's state on the inbox. `credited` is bound for credit: the admin's mark, made before the rollup sees the record. */
export const RECORD_STATE = {
  pending: 0,
  credited: 1,
  refundable: 2,
  refunded: 3,
} as const;
/** What the cursor did with a record: credited a seat or its depositor's claim, or passed a refundable record (`parked`). */
export const DISPOSITION = {
  none: 0,
  credited: 1,
  parked: 2,
} as const;

const HEADER_LEN = 16;
const STATES_AT = 192;
const RECORDS_AT = 224;
const RECORD_LEN = 48;
const CURSOR_DISP_AT = 56;
const CLAIM_ENTRIES_AT = 24;
const CLAIM_ENTRY_LEN = 48;

export type InboxRecord = {
  seq: bigint;
  depositor: PublicKey;
  amount: bigint;
  /** The base chain's unix time when it was written. */
  time: bigint;
  /** `RECORD_STATE`. */
  state: number;
};

/** The inbox as the program lays it out. */
export type InboxState = {
  ready: boolean;
  nextSeq: bigint;
  sweptSeq: bigint;
  creditAck: bigint;
  released: bigint;
  depositedTotal: bigint;
  creditedTotal: bigint;
  refundedTotal: bigint;
  sweptTotal: bigint;
  minDeposit: bigint;
  capacity: number;
  open: boolean;
  admin: PublicKey;
  /** The owner whose token accounts of `mint` alone a sweep pays. */
  sweepOwner: PublicKey;
  mint: PublicKey;
  /** Every record still in the ring, by rising sequence number. */
  records: InboxRecord[];
};

/** The rollup cursor as the program lays it out. */
export type CursorState = {
  ready: boolean;
  /** The next sequence number to decide; every one below it has a disposition. */
  nextSeq: bigint;
  creditedTotal: bigint;
  sweptAckedTotal: bigint;
  ackSeen: bigint;
  /** `INBOX_MODE`. */
  mode: number;
  disp: Uint8Array;
};

function tagged(data: Uint8Array, tag: string, length: number): Reader {
  if (data.length !== length) {
    throw new Error(`expected ${length} bytes, got ${data.length}`);
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}

/** The slot of `seq` in the ring and in the cursor's dispositions. */
const slotOf = (seq: bigint) => Number((seq - 1n) % BigInt(INBOX_CAPACITY));

const pairAt = (bytes: Uint8Array, base: number, slot: number) =>
  (bytes[base + Math.floor(slot / 4)] >> ((slot % 4) * 2)) & 3;

export function decodeInbox(data: Uint8Array): InboxState {
  const reader = tagged(data, INBOX_TAG, INBOX_LEN);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const nextSeq = reader.u64();
  const sweptSeq = reader.u64();
  const creditAck = reader.u64();
  const released = reader.u64();
  const depositedTotal = reader.u64();
  const creditedTotal = reader.u64();
  const refundedTotal = reader.u64();
  const sweptTotal = reader.u64();
  const minDeposit = reader.u64();
  const capacity = reader.u32();
  const open = (reader.u32() & 1) === 1;
  const admin = reader.pubkey();
  const sweepOwner = reader.pubkey();
  const mint = reader.pubkey();
  const first =
    nextSeq > BigInt(INBOX_CAPACITY) ? nextSeq - BigInt(INBOX_CAPACITY) : 1n;
  const records: InboxRecord[] = [];
  for (let seq = first; seq < nextSeq; seq += 1n) {
    const slot = slotOf(seq);
    reader.seek(RECORDS_AT + slot * RECORD_LEN);
    records.push({
      seq,
      depositor: reader.pubkey(),
      amount: reader.u64(),
      time: reader.i64(),
      state: pairAt(data, STATES_AT, slot),
    });
  }
  return {
    ready,
    nextSeq,
    sweptSeq,
    creditAck,
    released,
    depositedTotal,
    creditedTotal,
    refundedTotal,
    sweptTotal,
    minDeposit,
    capacity,
    open,
    admin,
    sweepOwner,
    mint,
    records,
  };
}

export function decodeCursor(data: Uint8Array): CursorState {
  const reader = tagged(data, CURSOR_TAG, CURSOR_LEN);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  return {
    ready,
    nextSeq: reader.u64(),
    creditedTotal: reader.u64(),
    sweptAckedTotal: reader.u64(),
    ackSeen: reader.u64(),
    mode: reader.u8(),
    disp: data.slice(CURSOR_DISP_AT, CURSOR_LEN),
  };
}

/** What custody owes one depositor from records that left the inbox queue for the claim book. */
export type ClaimEntry = {
  depositor: PublicKey;
  amount: bigint;
  /** The records the entry has taken, wrapping. */
  records: bigint;
};

/** The claim book as the program lays it out: one account for every depositor's claim. */
export type ClaimBookState = {
  ready: boolean;
  /** Live entries. */
  count: number;
  /** Entries the account has room for. */
  capacity: number;
  entries: ClaimEntry[];
};

export function decodeClaimBook(data: Uint8Array): ClaimBookState {
  const capacity = (data.length - CLAIM_ENTRIES_AT) / CLAIM_ENTRY_LEN;
  if (!Number.isInteger(capacity) || capacity < 0) {
    throw new Error(`a claim book is not ${data.length} bytes`);
  }
  const reader = tagged(data, CLAIM_BOOK_TAG, data.length);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const count = reader.u32();
  const reserved = reader.u32();
  if (capacity > CLAIM_BOOK_MAX_ENTRIES || reserved !== 0 || count > capacity) {
    throw new Error(
      `the claim book contradicts itself: capacity ${capacity}, count ${count}, reserved ${reserved}`,
    );
  }
  const entries = Array.from({ length: count }, (_, at) => {
    reader.seek(CLAIM_ENTRIES_AT + at * CLAIM_ENTRY_LEN);
    return {
      depositor: reader.pubkey(),
      amount: reader.u64(),
      records: reader.u64(),
    };
  });
  return { ready, count, capacity, entries };
}

/** `depositor`'s entry in the book, or null where it has no claim. */
export const claimOf = (
  book: ClaimBookState,
  depositor: PublicKey,
): ClaimEntry | null =>
  book.entries.find((entry) => entry.depositor.equals(depositor)) ?? null;

/** A claim account of the layout before the claim book: what custody owes one depositor. */
export type DepositClaimState = {
  ready: boolean;
  depositor: PublicKey;
  amount: bigint;
  /** The records the claim has taken, wrapping. */
  records: bigint;
};

export function decodeDepositClaim(data: Uint8Array): DepositClaimState {
  const reader = tagged(data, DEPOSIT_CLAIM_TAG, DEPOSIT_CLAIM_LEN);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  return {
    ready,
    depositor: reader.pubkey(),
    amount: reader.u64(),
    records: reader.u64(),
  };
}

/** The latest disposition the cursor wrote for `seq`'s slot: `DISPOSITION`. */
export function dispositionOf(cursor: CursorState, seq: bigint): number {
  return pairAt(cursor.disp, 0, slotOf(seq));
}

/**
 * The marks of the records after the last acknowledgment, in order, packed two bits
 * each, low bits first, as `ack_inbox` takes them: `RECORD_STATE.credited` binds a
 * record for credit, `RECORD_STATE.refundable` sends it to a refund
 * (docs/next-layout/03-deposits.md, 4.4).
 */
export function packedMarks(marks: number[]): Uint8Array {
  const packed = new Uint8Array(Math.ceil(marks.length / 4));
  marks.forEach((mark, at) => {
    packed[Math.floor(at / 4)] |= mark << ((at % 4) * 2);
  });
  return packed;
}

type Meta = { pubkey: PublicKey; isSigner: boolean; isWritable: boolean };

const signer = (pubkey: PublicKey, isWritable = false): Meta => ({
  pubkey,
  isSigner: true,
  isWritable,
});
const writable = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: true,
});
const readonly = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: false,
});

/** Builds the inbox's instructions on Solana and the cursor's in the rollup, with the accounts in the program's order. */
export class InboxInstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;
  private readonly meters: MeterInstructionsV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
    this.meters = new MeterInstructionsV4(programId);
  }

  /** The inbox, at `["inbox"]` on Solana. */
  get inbox(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(INBOX_SEED)],
      this.programId,
    )[0];
  }

  /** The program address that owns the deposit vault and alone signs its transfers. */
  get depositAuthority(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(DEPOSIT_AUTHORITY_SEED)],
      this.programId,
    )[0];
  }

  /** The deposit vault: the deposit authority's associated token account of `mint`. */
  depositVault(mint: PublicKey): PublicKey {
    return associatedTokenAddress(this.depositAuthority, mint);
  }

  /** The rollup cursor, at `["inbox-cursor"]`. */
  get cursor(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(CURSOR_SEED)],
      this.programId,
    )[0];
  }

  /** The claim book, at `["claim-book"]`. */
  get claimBook(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(CLAIM_BOOK_SEED)],
      this.programId,
    )[0];
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }

  /**
   * The program's upgrade authority only, on Solana: creates the inbox closed, with the
   * authority as its admin, for deposits of `mint` of at least `minDeposit` atoms. The
   * owner of `sweepTo`, a token account of `mint`, becomes the sweep owner, whose token
   * accounts alone a sweep pays; the deposit authority may not be it. The vault
   * (`depositVault`) is created beforehand in the same transaction.
   */
  initInbox(
    authority: PublicKey,
    mint: PublicKey,
    sweepTo: PublicKey,
    minDeposit: bigint,
  ) {
    return this.instruction(
      [
        signer(authority, true),
        readonly(this.programId),
        readonly(this.addresses.programData),
        writable(this.inbox),
        readonly(mint),
        readonly(this.depositAuthority),
        readonly(this.depositVault(mint)),
        readonly(sweepTo),
        readonly(SystemProgram.programId),
      ],
      instructionData("init_inbox").pubkey(sweepTo).u64(minDeposit).build(),
    );
  }

  /** The inbox admin only: opens or closes the inbox to new deposits and sets the smallest, at least 1. */
  configureInbox(admin: PublicKey, open: boolean, minDeposit: bigint) {
    return this.instruction(
      [signer(admin), writable(this.inbox)],
      instructionData("configure_inbox").bool(open).u64(minDeposit).build(),
    );
  }

  /**
   * The depositor, on Solana: pays `amount` of `mint` from its own associated token
   * account into the vault, for its own seat. It needs a view in the rollup first; the
   * admin marks a deposit with none refundable.
   */
  baseDeposit(depositor: PublicKey, mint: PublicKey, amount: bigint) {
    return this.instruction(
      [
        signer(depositor),
        writable(this.inbox),
        writable(this.depositVault(mint)),
        writable(associatedTokenAddress(depositor, mint)),
        readonly(TOKEN_PROGRAM_ID),
      ],
      instructionData("base_deposit").u64(amount).build(),
    );
  }

  /**
   * The inbox admin only: marks every pending record after the last acknowledgment up to
   * `toSeq` bound for credit or refundable (`packedMarks`), before the rollup decides any
   * of them. A mark is never changed.
   */
  ackInbox(admin: PublicKey, toSeq: bigint, dispositions: Uint8Array) {
    return this.instruction(
      [signer(admin), writable(this.inbox)],
      instructionData("ack_inbox")
        .u64(toSeq)
        .u32(dispositions.length)
        .bytes(dispositions)
        .build(),
    );
  }

  private payMetas(mint: PublicKey, destination: PublicKey): Meta[] {
    return [
      writable(this.inbox),
      writable(this.depositVault(mint)),
      readonly(this.depositAuthority),
      writable(destination),
      readonly(TOKEN_PROGRAM_ID),
    ];
  }

  /**
   * The inbox admin only: pays the tokens of the records bound for credit up to
   * `uptoSeq` to `destination`, a token account of `mint` that the inbox's sweep owner
   * holds with no delegate.
   */
  sweepInbox(
    admin: PublicKey,
    mint: PublicKey,
    destination: PublicKey,
    uptoSeq: bigint,
  ) {
    return this.instruction(
      [signer(admin), ...this.payMetas(mint, destination)],
      instructionData("sweep_inbox").u64(uptoSeq).build(),
    );
  }

  /**
   * Anyone: refunds refundable record `seq`, once, to `destination`, a token account of
   * `mint` that the record's depositor owns with no delegate; by default the depositor's
   * associated token account.
   */
  refundDeposit(
    mint: PublicKey,
    depositor: PublicKey,
    seq: bigint,
    destination: PublicKey = associatedTokenAddress(depositor, mint),
  ) {
    return this.instruction(
      this.payMetas(mint, destination),
      instructionData("refund_deposit").u64(seq).build(),
    );
  }

  /**
   * Anyone, in the rollup, with gate bit 8 open: decides the next final records in
   * order, one account per record, up to `MAX_CREDITS_PER_CALL`: the view at
   * `["view", depositor]` of each record bound for credit, which is credited, and for
   * each refundable record (`refundable[i]` true) an account that is not read, named
   * read-only. It stops at the first record bound for credit it cannot credit now,
   * which waits. With `principal`, which an exchange whose pool is on needs, the sidecar
   * comes first, writable, and each credit raises its seat's principal.
   */
  inboxCredit(
    depositors: PublicKey[],
    refundable: boolean[] = [],
    principal = false,
  ) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.meters.meter),
        writable(this.cursor),
        readonly(this.inbox),
        writable(this.addresses.ledger),
        ...(principal ? [writable(this.next.sidecar)] : []),
        ...depositors.map((depositor, at) =>
          refundable[at]
            ? readonly(this.addresses.view(depositor))
            : writable(this.addresses.view(depositor)),
        ),
      ],
      instructionData("inbox_credit_v4").build(),
    );
  }

  /**
   * The exchange admin only: records that `sweptTotal` of the inbox's sweeps reached
   * custody. In mode 1 the inbox is named and must show the same total; in mode 0 it is
   * left out (`withInbox` false) and custody must still cover what the meter books.
   */
  acknowledgeSweep(
    admin: PublicKey,
    token: CustodyToken,
    sweptTotal: bigint,
    withInbox = true,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.meters.meter),
        writable(this.cursor),
        readonly(this.addresses.custody(token)),
        ...(withInbox ? [readonly(this.inbox)] : []),
      ],
      instructionData("acknowledge_sweep_v4").u64(sweptTotal).build(),
    );
  }

  /** The exchange admin only, behind no gate: sets the cursor's `INBOX_MODE`. */
  setInboxMode(admin: PublicKey, mode: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.cursor),
        readonly(this.claimBook),
      ],
      instructionData("set_inbox_mode_v4").u8(mode).build(),
    );
  }

  /**
   * The exchange admin only, with the cursor closed: moves a cursor behind the ring
   * window to its start, or moves the next record, bound for credit and final, that no
   * credit can pass for a reason of its depositor's into `depositor`'s entry of the claim
   * book, booked in the meter, as `inboxClaim` does; no seat is credited and nothing is
   * forfeit. `depositor` is that record's depositor, whose view is named whether or not
   * it exists.
   */
  inboxSkip(admin: PublicKey, depositor: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.meters.meter),
        writable(this.cursor),
        readonly(this.inbox),
        readonly(this.addresses.ledger),
        readonly(this.addresses.view(depositor)),
        writable(this.claimBook),
      ],
      instructionData("inbox_skip_v4").build(),
    );
  }

  /**
   * The address of a claim account of the layout before the claim book, at
   * `["deposit-claim", depositor]`, for reading what such an account still holds.
   */
  depositClaim(depositor: PublicKey): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(DEPOSIT_CLAIM_SEED), depositor.toBuffer()],
      this.programId,
    )[0];
  }

  /**
   * Anyone, behind `INBOX_CREDIT` and refused while paused: the next record, bound for
   * credit and final, that waits on its depositor or on a seat (no usable view, below
   * the seat minimum with no seat, or no seat free) leaves the queue for `depositor`'s
   * entry of the claim book, and is booked in the meter. A record that waits on the cap
   * stays. `depositor` is that record's depositor.
   */
  inboxClaim(depositor: PublicKey) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.meters.meter),
        writable(this.cursor),
        readonly(this.inbox),
        readonly(this.addresses.ledger),
        readonly(this.addresses.view(depositor)),
        writable(this.claimBook),
      ],
      instructionData("inbox_claim_v4").build(),
    );
  }

  /**
   * The depositor only, behind `INBOX_CREDIT` and refused while paused: credits its
   * whole claim to its seat, taking one first when its view has none, and removes its
   * entry from the claim book. With `principal`, which an exchange whose pool is on
   * needs, the sidecar follows, writable, and the credit raises the seat's principal.
   */
  creditClaim(owner: PublicKey, principal = false) {
    return this.instruction(
      [
        signer(owner),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        writable(this.claimBook),
        ...(principal ? [writable(this.next.sidecar)] : []),
      ],
      instructionData("credit_claim_v4").build(),
    );
  }

  /**
   * The depositor only, behind no gate bit and run while paused: pays its whole claim
   * out of collateral custody to `to`, a token account of the collateral mint it holds,
   * and removes its entry from the claim book.
   */
  refundClaim(owner: PublicKey, to: PublicKey, token: CustodyToken) {
    return this.instruction(
      [
        signer(owner),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.claimBook),
        readonly(this.addresses.custodyAuthority(token.custodyNonce)),
        writable(this.addresses.custody(token)),
        writable(to),
        readonly(TOKEN_PROGRAM_ID),
        writable(this.meters.meter),
        readonly(this.cursor),
      ],
      instructionData("refund_claim_v4").build(),
    );
  }

  /** The accounts of the two calls that make the claim book, paid by the exchange. */
  private claimBookPaidBy(admin: PublicKey): Meta[] {
    return [
      signer(admin),
      writable(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.claimBook),
      writable(EPHEMERAL_VAULT_ID),
      readonly(MAGIC_PROGRAM_ID),
    ];
  }

  /** The exchange admin only: creates the claim book with `CLAIM_BOOK_CREATE_ENTRIES` entries. */
  addClaimBook(admin: PublicKey) {
    return this.instruction(
      this.claimBookPaidBy(admin),
      instructionData("add_claim_book_v4").build(),
    );
  }

  /** The exchange admin only: adds `entries` entries, 1 to `CLAIM_BOOK_GROW_ENTRIES`, never past `CLAIM_BOOK_MAX_ENTRIES`. */
  growClaimBook(admin: PublicKey, entries: number) {
    return this.instruction(
      this.claimBookPaidBy(admin),
      instructionData("grow_claim_book_v4").u16(entries).build(),
    );
  }

  /**
   * The exchange admin only, a decommissioning step: closes an empty book once the route
   * is closed, the inbox takes no deposit and every marked record is decided, its rent
   * back to the exchange.
   */
  closeClaimBook(admin: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.cursor),
        readonly(this.inbox),
        writable(this.claimBook),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("close_claim_book_v4").build(),
    );
  }

  /**
   * A test network's admin only: appends `entries` entries of one atom under made up
   * depositors to the claim book and books their sum in the meter, to fill it.
   */
  devClaimBook(admin: PublicKey, entries: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.meters.meter),
        writable(this.claimBook),
      ],
      instructionData("dev_claim_book_v4").u16(entries).build(),
    );
  }

  /** A test network's admin only: creates the cursor closed, deciding from record 1, paid by the exchange. */
  devCursor(admin: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.cursor),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("dev_cursor_v4").build(),
    );
  }
}
