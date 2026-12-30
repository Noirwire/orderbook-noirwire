import { expect } from "chai";
import {
  Keypair,
  Transaction,
  type TransactionInstruction,
} from "@solana/web3.js";
import { rollupBalanceTransaction } from "../sdk/dist/index.js";
import { rollupBalanceSend, type Leaving } from "../ops/leaving";

const STEPS = ["create", "delegate"] as const;

/** Signs `instructions` with `keys`, the first paying, as web3.js does before a send, and keeps what it warned. */
function signedBy(
  instructions: TransactionInstruction[],
  keys: Keypair[],
): { transaction: Transaction; warnings: string[] } {
  const warnings: string[] = [];
  const warn = console.warn;
  console.warn = (...said: unknown[]) => {
    warnings.push(said.join(" "));
  };
  try {
    const transaction = new Transaction({
      feePayer: keys[0].publicKey,
      blockhash: Keypair.generate().publicKey.toBase58(),
      lastValidBlockHeight: 1,
    }).add(...instructions);
    transaction.sign(...keys);
    return { transaction, warnings };
  } finally {
    console.warn = warn;
  }
}

const markedSigners = (instructions: TransactionInstruction[]) =>
  new Set(
    instructions.flatMap(({ keys }) =>
      keys
        .filter(({ isSigner }) => isSigner)
        .map(({ pubkey }) => pubkey.toBase58()),
    ),
  );

describe("the transaction that makes an owner's token account show in the rollup", () => {
  const owner = Keypair.generate();
  const faucet = Keypair.generate();
  const mint = Keypair.generate().publicKey;
  const validator = Keypair.generate().publicKey;
  const payers = [
    ["another key pays", faucet],
    ["the owner pays", owner],
  ] as const;
  const built = (
    step: (typeof STEPS)[number],
    payer: Keypair,
  ): ReturnType<typeof rollupBalanceTransaction> =>
    rollupBalanceTransaction(step, {
      payer: payer.publicKey,
      owner: owner.publicKey,
      mint,
      validator,
    });

  for (const step of STEPS) {
    for (const [who, payer] of payers) {
      it(`${step}, ${who}: lists as signers exactly the accounts its instructions require to sign`, () => {
        const { instructions, signers } = built(step, payer);
        expect(new Set(signers.map((key) => key.toBase58()))).to.deep.equal(
          markedSigners(instructions),
        );
      });

      it(`${step}, ${who}: signs with the keys it lists, as its callers do, with none unknown or unneeded`, () => {
        const { instructions, signers } = built(step, payer);
        const held = [payer, owner];
        const keys = signers.map((listed) =>
          held.find((key) => key.publicKey.equals(listed))!,
        );
        const { transaction, warnings } = signedBy(instructions, keys);
        expect(warnings).to.deep.equal([]);
        expect(transaction.verifySignatures()).to.equal(true);
      });

      it(`${step}, ${who}: the exit signs it with the payer and the keys it adds, with none unknown or unneeded`, () => {
        const leaving = {
          on: { validator },
          owner,
          payer,
          token: { mint },
        } as unknown as Leaving;
        const { instructions, signers } = rollupBalanceSend(leaving, step);
        const { transaction, warnings } = signedBy(instructions, [
          payer,
          ...signers,
        ]);
        expect(warnings).to.deep.equal([]);
        expect(transaction.verifySignatures()).to.equal(true);
      });
    }
  }
});
