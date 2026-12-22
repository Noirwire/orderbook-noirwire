import { expect } from "chai";
import nacl from "tweetnacl";
import {
  Keypair,
  PACKET_DATA_SIZE,
  PublicKey,
  Transaction,
  TransactionInstruction,
  VersionedTransaction,
  type Connection,
} from "@solana/web3.js";
import {
  Instructions,
  MAX_FIRES_PER_PASS,
  MAX_PERP_MARKETS,
  MAX_ROLLUP_TRANSACTION_BYTES,
  compactU16,
  signed,
} from "../sdk/dist/index.js";
import { BlockhashCache } from "../sdk/dist/internal/blockhashes.js";
import { KeyedTransaction } from "../sdk/dist/internal/keyedTransaction.js";

const blockhash = {
  blockhash: PublicKey.default.toBase58(),
  lastValidBlockHeight: 1,
};

const fakeConnection = () => {
  const sent: Buffer[] = [];
  const connection = {
    getLatestBlockhash: async () => blockhash,
    sendRawTransaction: async (raw: Buffer) => {
      sent.push(raw);
      return "sig";
    },
  } as unknown as Connection;
  return { connection, sent };
};

const key = () => Keypair.generate().publicKey;

const bigInstruction = (accounts: number, dataBytes: number) =>
  new TransactionInstruction({
    programId: key(),
    keys: Array.from({ length: accounts }, () => ({
      pubkey: key(),
      isSigner: false,
      isWritable: true,
    })),
    data: Buffer.alloc(dataBytes, 7),
  });

const withCosigner = (cosigner: Keypair) =>
  new TransactionInstruction({
    programId: key(),
    keys: [{ pubkey: cosigner.publicKey, isSigner: true, isWritable: false }],
    data: Buffer.from([1]),
  });

const verifies = (raw: Buffer) => {
  const transaction = VersionedTransaction.deserialize(raw);
  const required = transaction.message.header.numRequiredSignatures;
  const message = raw.subarray(1 + required * 64);
  expect(transaction.signatures).to.have.length(required);
  transaction.signatures.forEach((signature, index) => {
    const signer = transaction.message.staticAccountKeys[index];
    expect(
      nacl.sign.detached.verify(message, signature, signer.toBytes()),
      `signature ${index}`,
    ).to.equal(true);
  });
  return transaction;
};

describe("a transaction as wire bytes", () => {
  const instructions = new Instructions();
  const payer = Keypair.generate();
  const cosigner = Keypair.generate();
  const smallSets: Record<
    string,
    { list: TransactionInstruction[]; signers: Keypair[] }
  > = {
    "one signer": {
      list: [instructions.syncQuote(key())],
      signers: [],
    },
    "one signer, a price sync": {
      list: [instructions.syncPrice(7, key())],
      signers: [],
    },
    "one signer, a fire of every market": {
      list: [
        instructions.fireTriggers(
          0,
          MAX_FIRES_PER_PASS,
          Array.from({ length: MAX_PERP_MARKETS }, (_, id) => id),
        ),
      ],
      signers: [],
    },
    "several signers": {
      list: [instructions.syncQuote(key()), withCosigner(cosigner)],
      signers: [cosigner],
    },
  };

  it("encodes lengths in a compact-u16", () => {
    expect([...compactU16(0)]).to.deep.equal([0]);
    expect([...compactU16(127)]).to.deep.equal([127]);
    expect([...compactU16(128)]).to.deep.equal([0x80, 1]);
    expect([...compactU16(16_384)]).to.deep.equal([0x80, 0x80, 1]);
    expect([...compactU16(65_535)]).to.deep.equal([0xff, 0xff, 3]);
    expect(() => compactU16(65_536)).to.throw(/compact-u16/);
  });

  for (const [name, { list, signers }] of Object.entries(smallSets)) {
    it(`gives web3.js's exact bytes for a legacy transaction of ${name}`, async () => {
      const { connection } = fakeConnection();
      const base = await signed(connection, list, payer, signers, blockhash);
      const rollup = await signed(connection, list, payer, signers, blockhash, {
        reach: "rollup",
      });
      expect(rollup.raw.length).to.be.at.most(PACKET_DATA_SIZE);
      expect(rollup.raw.equals(base.raw)).to.equal(true);
      expect(rollup.signature).to.equal(base.signature);
      const parsed = Transaction.from(rollup.raw);
      expect(parsed.verifySignatures()).to.equal(true);
      verifies(rollup.raw);
    });

    it(`signs a v0 transaction of ${name} that parses and verifies`, async () => {
      const { connection } = fakeConnection();
      const v0 = await signed(connection, list, payer, signers, blockhash, {
        reach: "rollup",
        format: "v0",
      });
      const parsed = verifies(v0.raw);
      expect(parsed.version).to.equal(0);
      expect(parsed.message.compiledInstructions).to.have.length(list.length);
    });
  }

  describe("above one packet", () => {
    const instruction = bigInstruction(60, 20_000);

    for (const format of ["legacy", "v0"] as const) {
      it(`signs and verifies a ${format} transaction of 60 writable accounts and 20 KB of data`, async () => {
        const { connection } = fakeConnection();
        const { raw, signature } = await signed(
          connection,
          [instruction],
          payer,
          [],
          blockhash,
          { reach: "rollup", format },
        );
        expect(raw.length).to.be.greaterThan(20_000 + 60 * 32);
        const parsed = verifies(raw);
        expect(parsed.message.staticAccountKeys).to.have.length(62);
        expect(Buffer.from(parsed.signatures[0]).toString("base64")).to.equal(
          signature,
        );
        const roundTrip = parsed.message.compiledInstructions[0];
        expect(roundTrip.data.length).to.equal(20_000);
        expect(roundTrip.accountKeyIndexes).to.have.length(60);
      });
    }

    it("is refused on the base chain, as web3.js refuses it", async () => {
      const { connection } = fakeConnection();
      const failure = await signed(
        connection,
        [instruction],
        payer,
        [],
        blockhash,
      ).catch((error: unknown) => error);
      expect(failure).to.be.instanceOf(Error);
      const v0Failure = await signed(
        connection,
        [instruction],
        payer,
        [],
        blockhash,
        { format: "v0" },
      ).catch((error: unknown) => error);
      expect(String(v0Failure)).to.match(/too large: \d+ > 1232/);
    });

    it("is refused on the base chain with web3.js's own message just over one packet, and sent on the rollup", async () => {
      const { connection } = fakeConnection();
      const program = key();
      const ofSize = (data: number) =>
        new TransactionInstruction({
          programId: program,
          keys: [],
          data: Buffer.alloc(data, 7),
        });
      const probe = await signed(
        connection,
        [ofSize(1_000)],
        payer,
        [],
        blockhash,
        {
          reach: "rollup",
        },
      );
      const instruction = ofSize(1_000 + 1_250 - probe.raw.length);
      const failure = await signed(
        connection,
        [instruction],
        payer,
        [],
        blockhash,
      ).catch((error: unknown) => error);
      expect(String(failure)).to.match(/too large: 1250 > 1232/);
      const onRollup = await signed(
        connection,
        [instruction],
        payer,
        [],
        blockhash,
        {
          reach: "rollup",
        },
      );
      expect(onRollup.raw.length).to.equal(1_250);
      verifies(onRollup.raw);
    });

    it("is sent to the rollup as the same bytes, by the order key's transaction", async () => {
      const { connection, sent } = fakeConnection();
      const orderKey = Keypair.generate();
      const keyed = await KeyedTransaction.signedWith(
        connection,
        new BlockhashCache(connection),
        [instruction],
        orderKey,
      );
      expect(await keyed.send()).to.equal("sig");
      expect(sent).to.have.length(1);
      expect(sent[0].length).to.be.greaterThan(PACKET_DATA_SIZE);
      verifies(sent[0]);
      const direct = await signed(
        connection,
        [instruction],
        orderKey,
        [],
        blockhash,
        { reach: "rollup" },
      );
      expect(sent[0].equals(direct.raw)).to.equal(true);
    });

    it("is refused above the rollup's limit", async () => {
      const { connection } = fakeConnection();
      const failure = await signed(
        connection,
        [bigInstruction(1, MAX_ROLLUP_TRANSACTION_BYTES)],
        payer,
        [],
        blockhash,
        { reach: "rollup" },
      ).catch((error: unknown) => error);
      expect(String(failure)).to.match(/too large: \d+ > 65535/);
    });

    it("is refused when it names more accounts than a one byte index reaches", async () => {
      const { connection } = fakeConnection();
      const failure = await signed(
        connection,
        [bigInstruction(256, 1)],
        payer,
        [],
        blockhash,
        { reach: "rollup" },
      ).catch((error: unknown) => error);
      expect(String(failure)).to.match(/too many accounts: 258 > 256/);
    });
  });

  it("refuses a message whose signer was not given", async () => {
    const { connection } = fakeConnection();
    const failure = await signed(
      connection,
      [withCosigner(cosigner)],
      payer,
      [],
      blockhash,
      { reach: "rollup" },
    ).catch((error: unknown) => error);
    expect(String(failure)).to.match(/no signer for/);
  });
});
