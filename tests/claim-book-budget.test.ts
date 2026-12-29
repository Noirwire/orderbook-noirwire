import { readFileSync } from "node:fs";
import { expect } from "chai";
import { PublicKey, type AccountInfo } from "@solana/web3.js";
import {
  CLAIM_BOOK_CREATE_ENTRIES,
  CLAIM_BOOK_GROW_ENTRIES,
  CLAIM_BOOK_MAX_ENTRIES,
  CLAIM_BOOK_SEED,
  CLAIM_BOOK_TAG,
  CURSOR_LEN,
  CURSOR_TAG,
  DEPOSIT_CLAIM_LEN,
  DEPOSIT_CLAIM_TAG,
  INBOX_MODE,
  InboxInstructionsV4,
  RECORD_STATE,
  claimOf,
  decodeClaimBook,
  type CursorState,
  type InboxRecord,
  type InboxState,
} from "../sdk/dist/index.js";
import {
  claimBookCloseRefusal,
  claimBookReader,
  claimBookSteps,
  claimSlots,
  legacyClaims,
  readClaimBook,
} from "../ops/claim-book";
import {
  claimBookRefusal,
  markLines,
  marksOf,
  nextAdminRequest,
  type CreditRead,
  type PendingRecord,
} from "../ops/next-admin-request";

const ENTRIES_AT = 24;
const ENTRY_LEN = 48;

type Held = { depositor: PublicKey; amount: bigint; records: bigint };

function bookBytes(capacity: number, held: Held[] = []): Buffer {
  const data = Buffer.alloc(ENTRIES_AT + capacity * ENTRY_LEN);
  data.write(CLAIM_BOOK_TAG, 0);
  data.writeUInt8(1, 8);
  data.writeUInt32LE(held.length, 16);
  held.forEach(({ depositor, amount, records }, at) => {
    const offset = ENTRIES_AT + at * ENTRY_LEN;
    depositor.toBuffer().copy(data, offset);
    data.writeBigUInt64LE(amount, offset + 32);
    data.writeBigUInt64LE(records, offset + 40);
  });
  return data;
}

function cursorBytes(nextSeq: bigint, mode = 0): Buffer {
  const data = Buffer.alloc(CURSOR_LEN);
  data.write(CURSOR_TAG, 0);
  data.writeUInt8(1, 8);
  data.writeBigUInt64LE(nextSeq, 16);
  data.writeUInt8(mode, 48);
  return data;
}

const account = (data: Buffer) =>
  ({ data, owner: PublicKey.default }) as AccountInfo<Buffer>;

const entry = (depositor: PublicKey, amount: bigint): Held => ({
  depositor,
  amount,
  records: 1n,
});

const record = (
  seq: number,
  state: number = RECORD_STATE.credited,
  depositor = PublicKey.unique(),
): InboxRecord => ({
  seq: BigInt(seq),
  depositor,
  amount: 1_000n,
  time: 0n,
  state,
});

describe("the claim book in the client", () => {
  const inboxes = new InboxInstructionsV4(PublicKey.unique());

  it("lives at its own seed and decodes its entries, finding a depositor's", () => {
    expect(CLAIM_BOOK_SEED).to.equal("claim-book");
    expect(CLAIM_BOOK_TAG).to.equal("nwclaimb");
    expect([
      CLAIM_BOOK_CREATE_ENTRIES,
      CLAIM_BOOK_GROW_ENTRIES,
      CLAIM_BOOK_MAX_ENTRIES,
    ]).to.deep.equal([212, 213, 8_192]);
    expect(
      inboxes.claimBook.equals(
        PublicKey.findProgramAddressSync(
          [Buffer.from("claim-book")],
          inboxes.programId,
        )[0],
      ),
    ).to.equal(true);
    const first = PublicKey.unique();
    const second = PublicKey.unique();
    const book = decodeClaimBook(
      bookBytes(5, [entry(first, 7n), entry(second, 9n)]),
    );
    expect(book).to.deep.include({ ready: true, count: 2, capacity: 5 });
    expect(book.entries).to.have.length(2);
    expect(claimOf(book, second)).to.deep.include({ amount: 9n, records: 1n });
    expect(claimOf(book, PublicKey.unique())).to.equal(null);
  });

  it("refuses a book whose length, count or reserved bytes contradict it", () => {
    const good = bookBytes(2);
    const reserved = bookBytes(2);
    reserved.writeUInt32LE(1, 20);
    const count = bookBytes(2);
    count.writeUInt32LE(3, 16);
    const tag = bookBytes(2);
    tag.write("nwdclaim", 0);
    expect(() => decodeClaimBook(good)).to.not.throw();
    for (const bad of [
      good.subarray(0, good.length - 1),
      bookBytes(CLAIM_BOOK_MAX_ENTRIES + 1),
      reserved,
      count,
      tag,
    ]) {
      expect(() => decodeClaimBook(bad)).to.throw();
    }
  });

  it("names the book, and no per depositor account or rent vault, on every call of the deposit route", () => {
    const admin = PublicKey.unique();
    const owner = PublicKey.unique();
    const token = { mint: PublicKey.unique(), custodyNonce: 0n };
    const book = inboxes.claimBook.toBase58();
    const perOwner = inboxes.depositClaim(owner).toBase58();
    const keys = (keys: { pubkey: PublicKey; isWritable: boolean }[]) =>
      keys.map(({ pubkey }) => pubkey.toBase58());
    for (const [instruction, length] of [
      [inboxes.inboxClaim(owner), 8],
      [inboxes.inboxSkip(admin, owner), 9],
      [inboxes.creditClaim(owner), 6],
      [inboxes.creditClaim(owner, true), 7],
      [inboxes.refundClaim(owner, owner, token), 10],
    ] as const) {
      expect(instruction.keys).to.have.length(length);
      expect(keys(instruction.keys)).to.include(book);
      expect(keys(instruction.keys)).to.not.include(perOwner);
      expect(
        instruction.keys.find(({ pubkey }) => pubkey.toBase58() === book)
          ?.isWritable,
      ).to.equal(true);
    }
    const mode = inboxes.setInboxMode(admin, INBOX_MODE.readsInbox).keys;
    expect(mode).to.have.length(5);
    expect(mode[4]).to.deep.include({ isWritable: false });
    expect(mode[4].pubkey.equals(inboxes.claimBook)).to.equal(true);
  });
});

describe("the claim book's budget of slots", () => {
  it("is the capacity less the entries held and the records bound for credit the cursor has not decided", () => {
    const records = [
      record(1),
      record(2),
      record(3, RECORD_STATE.refundable),
      record(4),
      record(5, RECORD_STATE.pending),
    ];
    expect(claimSlots({ count: 3, capacity: 10 }, records, 2n)).to.equal(5);
    expect(claimSlots({ count: 0, capacity: 10 }, records, 1n)).to.equal(7);
    expect(claimSlots({ count: 9, capacity: 10 }, records, 1n)).to.equal(0);
    expect(claimSlots(null, records, 1n)).to.equal(0);
  });

  const pending = (at: number): PendingRecord => ({
    seq: BigInt(at),
    depositor: PublicKey.unique(),
    amount: 1_000n,
    time: 0n,
    view: { usable: true, found: "a ready view", seat: null },
  });
  const credit: CreditRead = {
    booked: 0n,
    cap: 10n ** 15n,
    minSeatDeposit: 0n,
    seats: null,
    free: null,
  };

  it("marks refundable, with the claim book as the reason, every record past the slots left", () => {
    const records = [pending(1), pending(2), pending(3)];
    const { credited, refundable } = RECORD_STATE;
    expect(marksOf(records, credit)).to.deep.equal([
      credited,
      credited,
      credited,
    ]);
    expect(marksOf(records, { ...credit, claimSlots: 1 })).to.deep.equal([
      credited,
      refundable,
      refundable,
    ]);
    expect(marksOf(records, { ...credit, claimSlots: 0 })).to.deep.equal([
      refundable,
      refundable,
      refundable,
    ]);
    expect(markLines(records, { ...credit, claimSlots: 1 })[1][1]).to.match(
      /2, refundable.*the claim book/,
    );
  });

  it("spends no slot on a record it marks refundable for another reason", () => {
    const unusable = {
      ...pending(1),
      view: { usable: false, found: "no view", seat: null },
    };
    expect(
      marksOf([unusable, pending(2)], { ...credit, claimSlots: 1 }),
    ).to.deep.equal([RECORD_STATE.refundable, RECORD_STATE.credited]);
  });

  it("never lets the entries held and the records still to decide pass the capacity, over marks, decisions and redemptions", () => {
    let seed = 1;
    const below = (bound: number) => {
      seed = (seed * 48_271) % 2_147_483_647;
      return seed % bound;
    };
    for (let run = 0; run < 200; run += 1) {
      const capacity = 1 + below(6);
      const records: InboxRecord[] = [];
      const book = new Set<string>();
      let cursorNextSeq = 1n;
      for (let step = 0; step < 100; step += 1) {
        const open = records.filter(({ seq }) => seq >= cursorNextSeq);
        const what = below(3);
        if (what === 0) {
          const slots = claimSlots(
            { count: book.size, capacity },
            records,
            cursorNextSeq,
          );
          const added = Array.from({ length: 1 + below(4) }, (_, at) =>
            pending(records.length + at + 1),
          );
          marksOf(added, { ...credit, claimSlots: slots }).forEach(
            (mark, at) => {
              records.push({ ...record(records.length + 1, mark), ...{} });
              records[records.length - 1].depositor = added[at].depositor;
            },
          );
        } else if (what === 1 && open.length > 0) {
          const next = open[0];
          if (next.state === RECORD_STATE.credited && below(2) === 0) {
            book.add(next.depositor.toBase58());
          }
          cursorNextSeq += 1n;
        } else if (book.size > 0) {
          book.delete([...book][below(book.size)]);
        }
        const undecided = records.filter(
          ({ seq, state }) =>
            seq >= cursorNextSeq && state === RECORD_STATE.credited,
        ).length;
        expect(book.size + undecided).to.be.at.most(capacity);
      }
    }
  });

  it("is read with the cursor in one call, and a missing book gives none", async () => {
    const inboxes = new InboxInstructionsV4(PublicKey.unique());
    const asked: PublicKey[][] = [];
    const rollup = (book: Buffer | null) => ({
      getMultipleAccountsInfo: async (keys: PublicKey[]) => {
        asked.push(keys);
        return [book && account(book), account(cursorBytes(4n))];
      },
    });
    const read = await readClaimBook(rollup(bookBytes(3)), inboxes);
    expect(read.cursor.nextSeq).to.equal(4n);
    expect(read.book).to.deep.include({ count: 0, capacity: 3 });
    expect(asked).to.deep.equal([[inboxes.claimBook, inboxes.cursor]]);
    expect((await readClaimBook(rollup(null), inboxes)).book).to.equal(null);
    let failed: unknown = null;
    await readClaimBook(rollup(Buffer.alloc(30)), inboxes).catch((error) => {
      failed = error;
    });
    expect(failed, "an unreadable book stops the mark").to.be.instanceOf(Error);
  });

  it("is passed by every mark step", () => {
    const steps = readFileSync("ops/next-admin-steps.ts", "utf8").replace(
      /\s+/g,
      " ",
    );
    const read = steps.slice(
      steps.indexOf("async function creditRead("),
      steps.indexOf("const inboxSweep: AdminStep"),
    );
    expect(read).to.include("claimSlots: await claimSlotsNow(ctx, found),");
  });
});

describe("the admin's claim book steps", () => {
  it("creates and grows the book to full in 39 calls, and resumes from the length read back", () => {
    const steps = claimBookSteps(null);
    expect(steps).to.have.length(39);
    expect(steps[0]).to.deep.equal({ kind: "add" });
    const grown = steps
      .slice(1)
      .map((step) => (step.kind === "grow" ? step.entries : 0));
    expect(Math.max(...grown)).to.equal(CLAIM_BOOK_GROW_ENTRIES);
    expect(grown[grown.length - 1]).to.equal(99);
    expect(
      grown.reduce((sum, entries) => sum + entries, CLAIM_BOOK_CREATE_ENTRIES),
    ).to.equal(CLAIM_BOOK_MAX_ENTRIES);
    expect(claimBookSteps(8_093)).to.deep.equal([
      { kind: "grow", entries: 99 },
    ]);
    expect(claimBookSteps(CLAIM_BOOK_MAX_ENTRIES)).to.deep.equal([]);
  });

  it("opens the route and the intake only with a book there", () => {
    const book = decodeClaimBook(bookBytes(2));
    expect(claimBookRefusal(INBOX_MODE.readsInbox, null)).to.match(
      /no claim book.*ACTION=claim-book/,
    );
    expect(claimBookRefusal(INBOX_MODE.readsInbox, book)).to.equal(null);
    expect(claimBookRefusal(INBOX_MODE.closed, null)).to.equal(null);
  });

  it("closes the book only once it is empty, the route closed, the intake closed and everything reconciled", () => {
    const book = { count: 0, capacity: 212 };
    const cursor = {
      mode: INBOX_MODE.closed,
      nextSeq: 5n,
      sweptAckedTotal: 40n,
    } as CursorState;
    const inbox = {
      open: false,
      nextSeq: 5n,
      creditAck: 4n,
      sweptSeq: 4n,
      sweptTotal: 40n,
      records: [],
    } as unknown as InboxState;
    expect(claimBookCloseRefusal(book, cursor, inbox)).to.equal(null);
    for (const [found, at, on, why] of [
      [null, cursor, inbox, /no claim book/],
      [{ count: 1, capacity: 212 }, cursor, inbox, /1 claim/],
      [book, { ...cursor, mode: INBOX_MODE.readsInbox }, inbox, /mode 1/],
      [book, cursor, { ...inbox, open: true }, /intake is open/],
      [book, cursor, { ...inbox, nextSeq: 6n }, /not marked/],
      [book, { ...cursor, nextSeq: 4n }, inbox, /not decided/],
      [book, cursor, { ...inbox, sweptSeq: 3n }, /not swept/],
      [book, { ...cursor, sweptAckedTotal: 39n }, inbox, /not acknowledged/],
    ] as const) {
      expect(claimBookCloseRefusal(found, at, on)).to.match(why);
    }
  });

  it("reads each claim book step's figures", () => {
    expect(nextAdminRequest({ ACTION: "claim-book" })).to.deep.equal({
      action: "claim-book",
      apply: false,
      close: false,
    });
    expect(
      nextAdminRequest({ ACTION: "claim-book", CLOSE: "yes", APPLY: "yes" }),
    ).to.deep.equal({ action: "claim-book", apply: true, close: true });
    expect(() =>
      nextAdminRequest({ ACTION: "claim-book", CLOSE: "maybe" }),
    ).to.throw(/CLOSE/);
    expect(nextAdminRequest({ ACTION: "legacy-claims" })).to.deep.equal({
      action: "legacy-claims",
      apply: false,
    });
  });

  const programId = PublicKey.unique();
  const owner = PublicKey.unique();
  const claimData = (amount: bigint) => {
    const data = Buffer.alloc(DEPOSIT_CLAIM_LEN);
    data.write(DEPOSIT_CLAIM_TAG, 0);
    data.writeUInt8(1, 8);
    owner.toBuffer().copy(data, 16);
    data.writeBigUInt64LE(amount, 48);
    return data;
  };
  const address = PublicKey.unique();
  const found = {
    address,
    claim: { ready: true, depositor: owner, amount: 12n, records: 0n },
  };

  it("finds legacy claims by a scan of the program's accounts of their tag and length", async () => {
    const asked: unknown[] = [];
    const rollup = {
      getProgramAccounts: async (id: PublicKey, config: unknown) => {
        asked.push([id, config]);
        return [{ pubkey: address, account: account(claimData(12n)) }];
      },
    };
    const read = await legacyClaims(rollup as never, programId, address);
    expect(read).to.deep.equal({ by: "scan", claims: [found] });
    expect(JSON.stringify(asked)).to.include(`"dataSize":${DEPOSIT_CLAIM_LEN}`);
  });

  it("reads the cursor's transactions when the rollup serves no scan, checking each account they named", async () => {
    const cursor = PublicKey.unique();
    const rollup = {
      getProgramAccounts: async () => {
        throw new Error("method not found");
      },
      getSignaturesForAddress: async (
        _: PublicKey,
        { before }: { before?: string },
      ) => (before === undefined ? [{ signature: "one" }] : []),
      getTransaction: async () => ({
        transaction: {
          message: {
            getAccountKeys: () => ({
              staticAccountKeys: [cursor, address],
            }),
          },
        },
      }),
      getMultipleAccountsInfo: async (keys: PublicKey[]) =>
        keys.map((key) =>
          key.equals(address) ? account(claimData(12n)) : null,
        ),
    };
    const read = await legacyClaims(rollup as never, programId, cursor);
    expect(read).to.deep.equal({ by: "history", claims: [found] });
  });

  it("reads the book's count every time and its capacity only now and then", async () => {
    let capacity = 100;
    let count = 3;
    const reads: string[] = [];
    let nowMs = 0;
    const rollup = {
      getAccountInfo: async (
        _: PublicKey,
        config?: { dataSlice?: { offset: number; length: number } },
      ) => {
        const data = bookBytes(capacity);
        data.writeUInt32LE(count, 16);
        const slice = config?.dataSlice;
        reads.push(slice ? "slice" : "whole");
        return account(
          slice
            ? data.subarray(slice.offset, slice.offset + slice.length)
            : data,
        );
      },
    };
    const read = claimBookReader(
      rollup,
      PublicKey.unique(),
      1_000,
      () => nowMs,
    );
    expect(await read()).to.deep.equal({ count: 3, capacity: 100 });
    count = 4;
    capacity = 200;
    nowMs = 999;
    expect(await read()).to.deep.equal({ count: 4, capacity: 100 });
    nowMs = 1_000;
    expect(await read()).to.deep.equal({ count: 4, capacity: 200 });
    expect(reads).to.deep.equal(["whole", "slice", "whole"]);
  });
});
