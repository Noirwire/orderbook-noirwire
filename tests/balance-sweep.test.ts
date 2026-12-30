import { expect } from "chai";
import {
  Keypair,
  PublicKey,
  Transaction,
  type AccountInfo,
} from "@solana/web3.js";
import { getAssociatedTokenAddressSync } from "@solana/spl-token";
import {
  DELEGATION_PROGRAM_ID,
  delegationRecordPdaFromDelegatedAccount,
  deriveEphemeralAta,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  ACCOUNT_TAG,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  LEDGER_PREFIX,
  SEAT_LEN,
  ledgerLen,
  rollupBalanceTransaction,
} from "../sdk/dist/index.js";
import {
  OWNERS_PER_SEND,
  balanceReads,
  ownersInFile,
  ownersToSweep,
  payerShortfall,
  sealedSweepRefusal,
  seatOwnersOf,
  standingOf,
  sweepLines,
  sweepPlan,
  sweepRequest,
  type BalanceRead,
  type SweepRents,
} from "../ops/balance-sweeping";

const key = (fill: number) => new PublicKey(new Uint8Array(32).fill(fill));
/** Where a seat keeps its status, the same on the current and the next layout. */
const SEAT_STATUS_AT = 296;
const VALIDATOR = key(200);
const ELSEWHERE = key(201);
const MINT = key(202);

/** A ledger of `seats`, each its owner and whether it is held, every other byte zero. */
function ledgerBytes(seats: { owner: PublicKey; open: boolean }[]): Uint8Array {
  const data = new Uint8Array(ledgerLen(seats.length));
  data.set(new TextEncoder().encode(ACCOUNT_TAG.ledger));
  data[8] = 1;
  seats.forEach(({ owner, open }, at) => {
    const offset = LEDGER_PREFIX + at * SEAT_LEN;
    data.set(owner.toBytes(), offset);
    data[offset + SEAT_STATUS_AT] = open ? 1 : 0;
  });
  return data;
}

/** The rent of an account of `bytes` at the rate the soak measured on devnet. */
const rentOf = (bytes: number) => BigInt(bytes + 128) * 6_960n;
const RENTS: SweepRents = {
  balance: rentOf(72),
  record: rentOf(96),
  metadata: rentOf(125),
  tokenAccount: rentOf(165),
};

const read = (
  owner: PublicKey,
  fields: Partial<Omit<BalanceRead, "owner">> = {},
): BalanceRead => ({
  owner,
  balanceExists: false,
  delegatedTo: null,
  tokenAccountExists: true,
  ...fields,
});

const OURS = (owner: PublicKey) =>
  read(owner, { balanceExists: true, delegatedTo: VALIDATOR });
const ABSENT = (owner: PublicKey) => read(owner);
const UNDELEGATED = (owner: PublicKey) => read(owner, { balanceExists: true });
const CLAIMED = (owner: PublicKey) =>
  read(owner, { balanceExists: true, delegatedTo: ELSEWHERE });

describe("the sweep of seat owners' balances, without a network", () => {
  it("lists the owners of the ledger's held seats on the current and the next layout, leaving out the fee and insurance seats and released seats", () => {
    const data = ledgerBytes([
      { owner: key(1), open: true },
      { owner: key(2), open: true },
      { owner: key(3), open: true },
      { owner: key(4), open: false },
      { owner: key(5), open: true },
    ]);
    for (const layout of [EXCHANGE_LAYOUT, EXCHANGE_LAYOUT_NEXT]) {
      expect(
        seatOwnersOf(data, layout).map((owner) => owner.toBase58()),
        layout.toString(16),
      ).to.deep.equal([key(3).toBase58(), key(5).toBase58()]);
    }
  });

  it("reads an owners file of one public key a line, blank lines and spaces ignored, and refuses a line that is not a key", () => {
    const text = `${key(3).toBase58()}\n\n  ${key(5).toBase58()}  \r\n${key(3).toBase58()}\n`;
    expect(
      ownersInFile(text, "owners.txt").map((owner) => owner.toBase58()),
    ).to.deep.equal([key(3).toBase58(), key(5).toBase58()]);
    expect(() =>
      ownersInFile(`${key(3).toBase58()}\n\nnot-a-key\n`, "owners.txt"),
    ).to.throw(
      "Line 3 of owners.txt is not a public key: not-a-key. Nothing was sent.",
    );
    expect(() => ownersInFile("\n \n", "owners.txt")).to.throw(
      "owners.txt names no owner. Nothing was sent.",
    );
  });

  it("takes the ledger's owners where it is readable, the file's where it is sealed, their union where both are given, and refuses when it has neither", () => {
    const ledger = [key(3), key(5)];
    const file = { file: "owners.txt", owners: [key(5), key(6)] };
    const names = (owners: PublicKey[]) => owners.map((o) => o.toBase58());

    const fromLedger = ownersToSweep(ledger, null);
    expect(names(fromLedger.owners)).to.deep.equal(names(ledger));
    expect(fromLedger.source).to.equal("2 from the ledger");

    const fromFile = ownersToSweep(null, file);
    expect(names(fromFile.owners)).to.deep.equal(names(file.owners));
    expect(fromFile.source).to.equal(
      "2 from OWNERS (owners.txt): the ledger is sealed from this endpoint",
    );

    const both = ownersToSweep(ledger, file);
    expect(names(both.owners)).to.deep.equal(names([key(3), key(5), key(6)]));
    expect(both.source).to.equal(
      "3 in all, the union of 2 from the ledger and 2 from OWNERS (owners.txt)",
    );

    expect(() => ownersToSweep(null, null)).to.throw(
      /ledger is sealed from this endpoint.*Give OWNERS=.*Nothing was sent/,
    );
  });

  it("tells an owner's balance that is ours, absent, undelegated or held by another rollup", () => {
    expect(standingOf(OURS(key(3)), VALIDATOR)).to.equal("ours");
    expect(standingOf(ABSENT(key(3)), VALIDATOR)).to.equal("absent");
    expect(standingOf(UNDELEGATED(key(3)), VALIDATOR)).to.equal("undelegated");
    expect(standingOf(CLAIMED(key(3)), VALIDATOR)).to.equal("elsewhere");
  });

  it("reads each owner's balance, the delegation of it and its token account from Solana, a hundred accounts at the most a read", async () => {
    const owners = Array.from({ length: 40 }, (_, at) => key(at + 10));
    const held = new Map<string, AccountInfo<Buffer>>();
    const account = (
      owner: PublicKey,
      data: Buffer = Buffer.alloc(0),
    ): AccountInfo<Buffer> => ({
      owner,
      data,
      lamports: 1,
      executable: false,
    });
    const recordOf = (validator: PublicKey) =>
      account(
        DELEGATION_PROGRAM_ID,
        Buffer.concat([
          Buffer.alloc(8),
          validator.toBuffer(),
          Buffer.alloc(56),
        ]),
      );
    owners.forEach((owner, at) => {
      const balance = deriveEphemeralAta(owner, MINT)[0];
      if (at % 4 !== 0) held.set(balance.toBase58(), account(key(250)));
      if (at % 4 === 1) {
        held.set(
          delegationRecordPdaFromDelegatedAccount(balance).toBase58(),
          recordOf(VALIDATOR),
        );
      }
      if (at % 4 === 3) {
        held.set(
          delegationRecordPdaFromDelegatedAccount(balance).toBase58(),
          recordOf(ELSEWHERE),
        );
      }
      if (at % 5 !== 0) {
        held.set(
          getAssociatedTokenAddressSync(MINT, owner, true).toBase58(),
          account(key(251)),
        );
      }
    });
    const asked: number[] = [];
    const solana = {
      getMultipleAccountsInfo: async (addresses: PublicKey[]) => {
        asked.push(addresses.length);
        return addresses.map((address) => held.get(address.toBase58()) ?? null);
      },
    };

    const reads = await balanceReads(solana, owners, MINT);

    expect(asked.every((count) => count <= 100)).to.equal(true);
    expect(asked.reduce((sum, count) => sum + count, 0)).to.equal(120);
    expect(reads.map((each) => standingOf(each, VALIDATOR))).to.deep.equal(
      owners.map((_, at) =>
        at % 4 === 0
          ? "absent"
          : at % 4 === 1
            ? "ours"
            : at % 4 === 2
              ? "undelegated"
              : "elsewhere",
      ),
    );
    expect(reads.map((each) => each.tokenAccountExists)).to.deep.equal(
      owners.map((_, at) => at % 5 !== 0),
    );
    expect(reads.map((each) => each.owner.toBase58())).to.deep.equal(
      owners.map((owner) => owner.toBase58()),
    );
  });

  it("sends for the absent and the undelegated only, three a transaction, and lists those another rollup holds as needing rescue", () => {
    const reads = [
      OURS(key(10)),
      ABSENT(key(11)),
      CLAIMED(key(12)),
      UNDELEGATED(key(13)),
      ABSENT(key(14)),
      read(key(15), { tokenAccountExists: false }),
      OURS(key(16)),
      UNDELEGATED(key(17)),
    ];
    const plan = sweepPlan(reads, VALIDATOR, RENTS);
    const names = (each: BalanceRead[]) =>
      each.map(({ owner }) => owner.toBase58());
    expect(plan.batches.map(names)).to.deep.equal([
      names([key(11), key(13), key(14)].map(ABSENT)),
      names([key(15), key(17)].map(ABSENT)),
    ]);
    expect(plan.batches.every((batch) => batch.length <= OWNERS_PER_SEND)).to.be
      .true;
    expect(names(plan.rescue)).to.deep.equal(names([CLAIMED(key(12))]));
  });

  it("costs the rent of each account it makes and one fee a transaction", () => {
    const created = rentOf(72) + rentOf(96) + rentOf(125);
    expect(created).to.equal(4_711_920n);
    const delegated = rentOf(96) + rentOf(125);
    const plan = sweepPlan(
      [
        OURS(key(10)),
        ABSENT(key(11)),
        read(key(12), { tokenAccountExists: false }),
        UNDELEGATED(key(13)),
        CLAIMED(key(14)),
        ABSENT(key(15)),
      ],
      VALIDATOR,
      RENTS,
    );
    expect(plan.reads.map(({ lamports }) => lamports)).to.deep.equal([
      0n,
      created,
      created + rentOf(165),
      delegated,
      0n,
      created,
    ]);
    expect(plan.lamports).to.equal(
      3n * created + rentOf(165) + delegated + 2n * 5_000n,
    );
    expect(sweepPlan([OURS(key(10))], VALIDATOR, RENTS).lamports).to.equal(0n);
  });

  it("prints one line an owner, what it sends and what the whole costs", () => {
    const plan = sweepPlan(
      [OURS(key(10)), ABSENT(key(11)), CLAIMED(key(12)), UNDELEGATED(key(13))],
      VALIDATOR,
      RENTS,
    );
    expect(sweepLines(plan)).to.deep.equal([
      ["owner", `${key(10).toBase58()} ours: delegated to this rollup`],
      [
        "owner",
        `${key(11).toBase58()} absent: made and delegated to this rollup, 0.004711920 SOL`,
      ],
      [
        "owner",
        `${key(12).toBase58()} delegated elsewhere, to ${ELSEWHERE.toBase58()}: needs rescue, nothing is sent for it`,
      ],
      [
        "owner",
        `${key(13).toBase58()} undelegated on Solana: delegated to this rollup, 0.003319920 SOL`,
      ],
      ["to send", "2 owners in 1 transaction"],
      [
        "cost",
        "0.008036840 SOL (8036840 lamports): the rent of what is made and 5000 lamports of fees",
      ],
      [
        "needs rescue",
        `1 owner, whose balance another rollup holds: ${key(12).toBase58()}`,
      ],
    ]);
    expect(
      sweepLines(sweepPlan([OURS(key(10))], VALIDATOR, RENTS)),
    ).to.deep.equal([
      ["owner", `${key(10).toBase58()} ours: delegated to this rollup`],
      ["to send", "nothing: every balance is delegated to this rollup"],
      ["cost", "0.000000000 SOL (0 lamports)"],
    ]);
  });

  it("fits three owners' balances made from nothing into one transaction, and not four", () => {
    const payer = Keypair.generate();
    const size = (owners: number) => {
      const transaction = new Transaction({
        feePayer: payer.publicKey,
        blockhash: Keypair.generate().publicKey.toBase58(),
        lastValidBlockHeight: 1,
      }).add(
        ...Array.from(
          { length: owners },
          () =>
            rollupBalanceTransaction("create", {
              payer: payer.publicKey,
              owner: Keypair.generate().publicKey,
              mint: MINT,
              validator: VALIDATOR,
            }).instructions,
        ).flat(),
      );
      transaction.sign(payer);
      return transaction.serialize({ verifySignatures: false }).length;
    };
    expect(OWNERS_PER_SEND).to.equal(3);
    expect(size(OWNERS_PER_SEND)).to.be.at.most(1_232);
    expect(() => size(OWNERS_PER_SEND + 1)).to.throw(/Transaction too large/);
  });

  it("loads no key on a dry run, and sends only with APPLY=yes and the paying wallet's key", () => {
    expect(sweepRequest({})).to.deep.equal({
      apply: false,
      keyFile: null,
      ownersFile: null,
    });
    expect(
      sweepRequest({ OWNERS: "owners.txt", KEYFILE: "payer.json" }),
    ).to.deep.equal({ apply: false, keyFile: null, ownersFile: "owners.txt" });
    expect(sweepRequest({ APPLY: "yes", KEYFILE: "payer.json" })).to.deep.equal(
      { apply: true, keyFile: "payer.json", ownersFile: null },
    );
    expect(() => sweepRequest({ APPLY: "yes" })).to.throw(
      /Set KEYFILE.*Nothing was sent/,
    );
    expect(() => sweepRequest({ APPLY: "no" })).to.throw(/APPLY is no/);
  });

  it("makes no balance on an exchange whose custody is sealed, where the owner's own first deposit makes it sealed", () => {
    expect(sealedSweepRefusal("public")).to.equal(null);
    expect(sealedSweepRefusal("sealed")).to.match(
      /custody is sealed.*would make it public.*Nothing was sent/,
    );
  });

  it("refuses a payer that holds less than the sweep costs", () => {
    const payer = key(30);
    expect(payerShortfall(payer, 10_000n, 10_000n)).to.equal(null);
    expect(payerShortfall(payer, 9_999n, 10_000n)).to.equal(
      `${payer.toBase58()} holds 9999 lamports on Solana, short of the 10000 the sweep costs. Send it the difference and run this again. Nothing was sent.`,
    );
  });
});
