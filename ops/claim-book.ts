/**
 * What the tools read of the claim book and decide from it, apart from the
 * network so it can be checked without one (docs/next-layout/03-deposits.md):
 * the slots a mark may still spend, the calls that make the book, when it may
 * close, and the claim accounts of the layout before it.
 */
import type { Commitment, Connection, PublicKey } from "@solana/web3.js";
import {
  CLAIM_BOOK_CREATE_ENTRIES,
  CLAIM_BOOK_GROW_ENTRIES,
  CLAIM_BOOK_MAX_ENTRIES,
  DEPOSIT_CLAIM_LEN,
  INBOX_MODE,
  RECORD_STATE,
  decodeClaimBook,
  decodeCursor,
  decodeDepositClaim,
  type ClaimBookState,
  type CursorState,
  type DepositClaimState,
  type InboxInstructionsV4,
  type InboxRecord,
  type InboxState,
} from "../sdk/dist/index.js";
import { sweepUpTo } from "./next-admin-request";

/** What the book holds and what it has room for. */
export type ClaimBookRoom = Pick<ClaimBookState, "count" | "capacity">;

/**
 * The records that may still be marked bound for credit: the book's capacity
 * less its entries and the records bound for credit the cursor has not decided,
 * each of which may need a new entry. A missing book has no slot.
 */
export function claimSlots(
  book: ClaimBookRoom | null,
  records: Pick<InboxRecord, "seq" | "state">[],
  cursorNextSeq: bigint,
): number {
  if (book === null) return 0;
  const undecided = records.filter(
    ({ seq, state }) => seq >= cursorNextSeq && state === RECORD_STATE.credited,
  ).length;
  return Math.max(0, book.capacity - book.count - undecided);
}

/** The book and the cursor as one call reads them, so both are of one slot. */
export async function readClaimBook(
  rollup: Pick<Connection, "getMultipleAccountsInfo">,
  inboxes: InboxInstructionsV4,
  commitment?: Commitment,
): Promise<{ book: ClaimBookState | null; cursor: CursorState }> {
  const [book, cursor] = await rollup.getMultipleAccountsInfo(
    [inboxes.claimBook, inboxes.cursor],
    commitment,
  );
  if (!cursor) {
    throw new Error("The inbox cursor is not readable here. Nothing was sent.");
  }
  return {
    book: book ? decodeClaimBook(book.data) : null,
    cursor: decodeCursor(cursor.data),
  };
}

export type ClaimBookStep = { kind: "add" } | { kind: "grow"; entries: number };

/** The calls that take a book of `capacity` entries, null for none, to its most. */
export function claimBookSteps(capacity: number | null): ClaimBookStep[] {
  const steps: ClaimBookStep[] = capacity === null ? [{ kind: "add" }] : [];
  let held = capacity ?? CLAIM_BOOK_CREATE_ENTRIES;
  while (held < CLAIM_BOOK_MAX_ENTRIES) {
    const entries = Math.min(
      CLAIM_BOOK_GROW_ENTRIES,
      CLAIM_BOOK_MAX_ENTRIES - held,
    );
    steps.push({ kind: "grow", entries });
    held += entries;
  }
  return steps;
}

/**
 * Why the book is not closed, or null: it closes only empty, with the route and
 * the intake closed and every deposit marked, decided, swept and acknowledged.
 */
export function claimBookCloseRefusal(
  book: ClaimBookRoom | null,
  cursor: Pick<CursorState, "mode" | "nextSeq" | "sweptAckedTotal">,
  inbox: Pick<
    InboxState,
    "open" | "nextSeq" | "creditAck" | "sweptSeq" | "sweptTotal"
  >,
): string | null {
  if (book === null) return "There is no claim book here to close.";
  if (book.count > 0) {
    return `The claim book holds ${book.count} claim(s): each owner credits or takes back its claim first.`;
  }
  if (cursor.mode !== INBOX_MODE.closed) {
    return `The deposit route is open (mode ${cursor.mode}): ACTION=inbox-mode MODE=0 first.`;
  }
  if (inbox.open) {
    return "The inbox's intake is open: ACTION=inbox OPEN=no first.";
  }
  if (inbox.nextSeq - 1n > inbox.creditAck) {
    return `Records after ${inbox.creditAck} are not marked: ACTION=inbox-mark first.`;
  }
  if (cursor.nextSeq <= inbox.creditAck) {
    return `The cursor has not decided records ${cursor.nextSeq} to ${inbox.creditAck}.`;
  }
  if (sweepUpTo(inbox, cursor.nextSeq) !== null) {
    return `Records after ${inbox.sweptSeq} are not swept: ACTION=inbox-sweep first.`;
  }
  if (cursor.sweptAckedTotal !== inbox.sweptTotal) {
    return `${inbox.sweptTotal - cursor.sweptAckedTotal} swept atoms are not acknowledged: ACTION=inbox-sweep-seen first.`;
  }
  return null;
}

const COUNT_AT = 16;

/**
 * Reads the book's count with a slice each time and the whole account, for its
 * capacity, at most every `everyMs`; null while there is no book.
 */
export function claimBookReader(
  rollup: Pick<Connection, "getAccountInfo">,
  address: PublicKey,
  everyMs: number,
  now: () => number = Date.now,
): () => Promise<ClaimBookRoom | null> {
  let whole: { capacity: number; atMs: number } | null = null;
  return async () => {
    if (whole !== null && now() - whole.atMs < everyMs) {
      const count = await rollup.getAccountInfo(address, {
        dataSlice: { offset: COUNT_AT, length: 4 },
      });
      if (count) {
        return {
          count: count.data.readUInt32LE(0),
          capacity: whole.capacity,
        };
      }
    }
    const account = await rollup.getAccountInfo(address);
    if (!account) {
      whole = null;
      return null;
    }
    const { count, capacity } = decodeClaimBook(account.data);
    whole = { capacity, atMs: now() };
    return { count, capacity };
  };
}

export type LegacyClaim = { address: PublicKey; claim: DepositClaimState };

type ScannedAccount = { address: PublicKey; data: Buffer | null };

function legacyClaimsAmong(accounts: ScannedAccount[]): LegacyClaim[] {
  return accounts.flatMap(({ address, data }) => {
    if (data?.length !== DEPOSIT_CLAIM_LEN) return [];
    try {
      return [{ address, claim: decodeDepositClaim(data) }];
    } catch {
      return [];
    }
  });
}

type HistoryReads = Pick<
  Connection,
  "getSignaturesForAddress" | "getTransaction" | "getMultipleAccountsInfo"
>;

const ACCOUNTS_PER_READ = 100;

/** Every account a transaction that wrote the cursor named, as it reads now. */
async function namedByCursorHistory(
  rollup: HistoryReads,
  cursor: PublicKey,
): Promise<ScannedAccount[]> {
  const named = new Map<string, PublicKey>();
  let before: string | undefined;
  for (;;) {
    const signatures = await rollup.getSignaturesForAddress(cursor, { before });
    if (signatures.length === 0) break;
    for (const { signature } of signatures) {
      const found = await rollup.getTransaction(signature, {
        maxSupportedTransactionVersion: 0,
      });
      if (!found) {
        throw new Error(
          `The rollup does not serve transaction ${signature}, so the history cannot show that no claim is left.`,
        );
      }
      for (const key of found.transaction.message.getAccountKeys()
        .staticAccountKeys) {
        named.set(key.toBase58(), key);
      }
    }
    before = signatures[signatures.length - 1].signature;
  }
  const keys = [...named.values()];
  const accounts: ScannedAccount[] = [];
  for (let at = 0; at < keys.length; at += ACCOUNTS_PER_READ) {
    const some = keys.slice(at, at + ACCOUNTS_PER_READ);
    const read = await rollup.getMultipleAccountsInfo(some);
    some.forEach((address, index) =>
      accounts.push({ address, data: read[index]?.data ?? null }),
    );
  }
  return accounts;
}

/**
 * Every claim account of the layout before the claim book: by a scan of the
 * program's accounts, or, where the rollup serves none, among the accounts the
 * cursor's transactions named, since every claim and skip wrote the cursor.
 */
export async function legacyClaims(
  rollup: Pick<Connection, "getProgramAccounts"> & HistoryReads,
  programId: PublicKey,
  cursor: PublicKey,
): Promise<{ by: "scan" | "history"; claims: LegacyClaim[] }> {
  try {
    const scanned = await rollup.getProgramAccounts(programId, {
      filters: [{ dataSize: DEPOSIT_CLAIM_LEN }],
    });
    return {
      by: "scan",
      claims: legacyClaimsAmong(
        scanned.map(({ pubkey, account }) => ({
          address: pubkey,
          data: account.data,
        })),
      ),
    };
  } catch {
    return {
      by: "history",
      claims: legacyClaimsAmong(await namedByCursorHistory(rollup, cursor)),
    };
  }
}
