/**
 * What the probes share: a transaction sent with no preflight whose verdict is
 * kept whatever it is, a plain lamport transfer sent that way, and what a
 * connection serves at an address.
 */
import {
  Keypair,
  SystemProgram,
  Transaction,
  type Connection,
  type PublicKey,
  type TransactionInstruction,
} from "@solana/web3.js";
import { sleep } from "../../ops/sending";

/** Above the base chain's rent-exempt minimum for an account with no data (890 880), so the transfer itself is not refused for rent. */
export const SENT_LAMPORTS = 1_000_000;
const CONFIRM_MS = 30_000;

export type Sent = {
  signature: string | null;
  landed: boolean;
  error: string | null;
  logs: string[];
};

export type Seen = {
  owner: string;
  dataLength: number;
  lamports: number;
} | null;

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : JSON.stringify(error);

/** Sends `steps` with no preflight and waits for a verdict, keeping whatever the network says. */
export async function attempted(
  connection: Connection,
  steps: TransactionInstruction[],
  feePayer: Keypair,
  signers: Keypair[] = [],
): Promise<Sent> {
  const transaction = new Transaction({
    feePayer: feePayer.publicKey,
    ...(await connection.getLatestBlockhash("confirmed")),
  }).add(...steps);
  transaction.sign(feePayer, ...signers);
  let signature: string;
  try {
    signature = await connection.sendRawTransaction(transaction.serialize(), {
      skipPreflight: true,
    });
  } catch (error) {
    const logs = (error as { logs?: string[] }).logs ?? [];
    return { signature: null, landed: false, error: errorText(error), logs };
  }
  const deadline = Date.now() + CONFIRM_MS;
  while (Date.now() < deadline) {
    const { value } = await connection.getSignatureStatus(signature);
    if (value && value.confirmationStatus !== "processed") {
      const shown = await connection
        .getTransaction(signature, {
          commitment: "confirmed",
          maxSupportedTransactionVersion: 0,
        })
        .catch(() => null);
      return {
        signature,
        landed: !value.err,
        error: value.err ? JSON.stringify(value.err) : null,
        logs: shown?.meta?.logMessages ?? [],
      };
    }
    await sleep(100);
  }
  return {
    signature,
    landed: false,
    error: `no verdict within ${CONFIRM_MS} ms`,
    logs: [],
  };
}

/** `SENT_LAMPORTS` from `from` to `to` on `connection`. */
export const transferred = (
  connection: Connection,
  from: Keypair,
  to: PublicKey,
) =>
  attempted(
    connection,
    [
      SystemProgram.transfer({
        fromPubkey: from.publicKey,
        toPubkey: to,
        lamports: SENT_LAMPORTS,
      }),
    ],
    from,
  );

export async function seenOn(
  connection: Connection,
  address: PublicKey,
): Promise<Seen> {
  const account = await connection.getAccountInfo(address).catch(() => null);
  return account
    ? {
        owner: account.owner.toBase58(),
        dataLength: account.data.length,
        lamports: account.lamports,
      }
    : null;
}
