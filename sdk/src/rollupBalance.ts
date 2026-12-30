import { PublicKey, type TransactionInstruction } from "@solana/web3.js";
import {
  delegateEphemeralAtaIx,
  deriveEphemeralAta,
  initEphemeralAtaIx,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { createAssociatedTokenAccountIdempotentInstruction } from "@solana/spl-token";
import { associatedTokenAddress } from "./addresses.js";

/** What to do on Solana for the owner's token account to show in the rollup. */
export type RollupBalanceStep = "create" | "delegate" | "wait";

/**
 * What to do about the owner's token account, which the program's withdrawal
 * pays into and the rollup must already show, when it does not: `create` the
 * owner's ephemeral balance on Solana and delegate it, `delegate` one that
 * exists on Solana but was handed back to it, or `wait` for the rollup to show
 * one that is delegated to this rollup already. A balance delegated to
 * another rollup is refused, since only the rollup that holds the delegation
 * can undo it: not its owner, and not this rollup.
 */
export function rollupBalanceStep(
  existsOnSolana: boolean,
  delegatedTo: PublicKey | null,
  validator: PublicKey,
): RollupBalanceStep {
  if (delegatedTo && !delegatedTo.equals(validator)) {
    throw new Error(
      `The owner's balance is delegated to ${delegatedTo.toBase58()}, not to this rollup (${validator.toBase58()}). Nothing was sent.`,
    );
  }
  if (delegatedTo) return "wait";
  return existsOnSolana ? "delegate" : "create";
}

export type RollupBalanceAccounts = {
  /** Pays the fee and the rent of every account the steps make. */
  payer: PublicKey;
  owner: PublicKey;
  mint: PublicKey;
  /** The validator of the rollup the balance is delegated to. */
  validator: PublicKey;
};

/**
 * The transaction that makes the owner's token account show in the rollup, for
 * a `create` or `delegate` step: the owner's associated token account and
 * ephemeral balance with their rent paid by `payer`, then the delegation to
 * `validator`. `signers` lists who signs it on Solana: the payer alone, the
 * one account its instructions require to sign. The token program lets any
 * payer create and delegate any owner's balance, so no step needs the
 * owner's signature, and web3.js refuses one that no instruction asks for.
 */
export function rollupBalanceTransaction(
  step: Exclude<RollupBalanceStep, "wait">,
  { payer, owner, mint, validator }: RollupBalanceAccounts,
): { instructions: TransactionInstruction[]; signers: PublicKey[] } {
  const balance = deriveEphemeralAta(owner, mint)[0];
  const delegation = delegateEphemeralAtaIx(payer, balance, validator);
  return {
    instructions:
      step === "create"
        ? [
            createAssociatedTokenAccountIdempotentInstruction(
              payer,
              associatedTokenAddress(owner, mint),
              owner,
              mint,
            ),
            initEphemeralAtaIx(balance, owner, mint, payer),
            delegation,
          ]
        : [delegation],
    signers: [payer],
  };
}
