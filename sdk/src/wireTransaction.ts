import { ed25519 } from "@noble/curves/ed25519";
import {
  PACKET_DATA_SIZE,
  PublicKey,
  Transaction,
  TransactionInstruction,
  TransactionMessage,
  type Keypair,
  type MessageHeader,
} from "@solana/web3.js";
import type { Blockhash } from "./internal/blockhashes.js";

/** What a Solana base-chain node accepts: one network packet. */
export const MAX_BASE_CHAIN_TRANSACTION_BYTES = PACKET_DATA_SIZE;

/** What the rollup is held to: the largest length a compact-u16 can carry. */
export const MAX_ROLLUP_TRANSACTION_BYTES = 65_535;

/** A message names its accounts by a one byte index, in both formats. */
export const MAX_MESSAGE_ACCOUNT_KEYS = 256;

/** The base chain refuses what is over one packet; the rollup takes up to 64 KB. */
export type Reach = "baseChain" | "rollup";

/** `v0` is the versioned format, here always without address lookup tables. */
export type MessageFormat = "legacy" | "v0";

const LIMITS: Record<Reach, number> = {
  baseChain: MAX_BASE_CHAIN_TRANSACTION_BYTES,
  rollup: MAX_ROLLUP_TRANSACTION_BYTES,
};

/** A length in the wire's compact-u16: seven bits a byte, low bits first. */
export function compactU16(value: number): Buffer {
  if (!Number.isInteger(value) || value < 0 || value > 0xffff) {
    throw new Error(`${value} does not fit a compact-u16`);
  }
  const bytes: number[] = [];
  let rest = value;
  while (rest >= 0x80) {
    bytes.push((rest & 0x7f) | 0x80);
    rest >>= 7;
  }
  bytes.push(rest);
  return Buffer.from(bytes);
}

/** The outer bytes of a transaction: signature count, signatures, message. */
export function assembleTransaction(
  message: Uint8Array,
  signatures: Uint8Array[],
): Buffer {
  return Buffer.concat([compactU16(signatures.length), ...signatures, message]);
}

type CompiledMessage = {
  bytes: Buffer;
  accountKeys: PublicKey[];
  requiredSignatures: number;
};

type MessageParts = {
  header: MessageHeader;
  accountKeys: PublicKey[];
  recentBlockhash: string;
  instructions: {
    programIdIndex: number;
    accountIndexes: number[];
    data: Uint8Array;
  }[];
};

const VERSIONED_PREFIX = 0x80;

/**
 * The message's bytes, written here because web3.js serializes a message
 * into a buffer of one packet and throws above it. A message has the header,
 * the account keys, the blockhash and the instructions, each list led by its
 * compact-u16 length; a v0 message adds a version byte first and a list of
 * address lookups, left empty, at the end.
 */
function messageBytes(parts: MessageParts, format: MessageFormat): Buffer {
  const { header } = parts;
  return Buffer.concat([
    format === "v0" ? Buffer.from([VERSIONED_PREFIX]) : Buffer.alloc(0),
    Buffer.from([
      header.numRequiredSignatures,
      header.numReadonlySignedAccounts,
      header.numReadonlyUnsignedAccounts,
    ]),
    compactU16(parts.accountKeys.length),
    ...parts.accountKeys.map((key) => key.toBuffer()),
    new PublicKey(parts.recentBlockhash).toBuffer(),
    compactU16(parts.instructions.length),
    ...parts.instructions.flatMap((instruction) => [
      Buffer.from([instruction.programIdIndex]),
      compactU16(instruction.accountIndexes.length),
      Buffer.from(instruction.accountIndexes),
      compactU16(instruction.data.length),
      instruction.data,
    ]),
    format === "v0" ? compactU16(0) : Buffer.alloc(0),
  ]);
}

/** Compiled without the data, which does not decide the order of the keys and which web3.js would encode in base 58, slowly. */
function legacyParts(
  instructions: TransactionInstruction[],
  feePayer: PublicKey,
  latest: Blockhash,
): MessageParts {
  const withoutData = instructions.map(
    ({ programId, keys }) =>
      new TransactionInstruction({ programId, keys, data: Buffer.alloc(0) }),
  );
  const message = new Transaction({ feePayer, ...latest })
    .add(...withoutData)
    .compileMessage();
  return {
    header: message.header,
    accountKeys: message.accountKeys,
    recentBlockhash: message.recentBlockhash,
    instructions: message.instructions.map((compiled, index) => ({
      programIdIndex: compiled.programIdIndex,
      accountIndexes: compiled.accounts,
      data: instructions[index].data,
    })),
  };
}

function v0Parts(
  instructions: TransactionInstruction[],
  feePayer: PublicKey,
  latest: Blockhash,
): MessageParts {
  const message = new TransactionMessage({
    payerKey: feePayer,
    recentBlockhash: latest.blockhash,
    instructions,
  }).compileToV0Message();
  return {
    header: message.header,
    accountKeys: message.staticAccountKeys,
    recentBlockhash: message.recentBlockhash,
    instructions: message.compiledInstructions.map((compiled) => ({
      programIdIndex: compiled.programIdIndex,
      accountIndexes: compiled.accountKeyIndexes,
      data: compiled.data,
    })),
  };
}

function compiledMessage(
  format: MessageFormat,
  instructions: TransactionInstruction[],
  feePayer: PublicKey,
  latest: Blockhash,
): CompiledMessage {
  const parts = (format === "legacy" ? legacyParts : v0Parts)(
    instructions,
    feePayer,
    latest,
  );
  return {
    bytes: messageBytes(parts, format),
    accountKeys: parts.accountKeys,
    requiredSignatures: parts.header.numRequiredSignatures,
  };
}

/**
 * A signed transaction as bytes, without the base chain's one-packet check
 * unless `reach` is `baseChain`: web3.js compiles the message, and it is
 * written and signed here, so nothing in the library measures the result. The signers are
 * keypairs, because an adapter that signs a transaction object would
 * serialize it first and refuse above one packet.
 */
export function wireTransaction(
  instructions: TransactionInstruction[],
  feePayer: Keypair,
  signers: Keypair[],
  latest: Blockhash,
  reach: Reach,
  format: MessageFormat = "legacy",
): Buffer {
  const { bytes, accountKeys, requiredSignatures } = compiledMessage(
    format,
    instructions,
    feePayer.publicKey,
    latest,
  );
  if (accountKeys.length > MAX_MESSAGE_ACCOUNT_KEYS) {
    throw new Error(
      `Transaction names too many accounts: ${accountKeys.length} > ${MAX_MESSAGE_ACCOUNT_KEYS}`,
    );
  }
  const keypairs = [feePayer, ...signers];
  const signatures = accountKeys.slice(0, requiredSignatures).map((key) => {
    const keypair = keypairs.find((candidate) =>
      candidate.publicKey.equals(key),
    );
    if (!keypair) throw new Error(`no signer for ${key.toBase58()}`);
    return ed25519.sign(bytes, keypair.secretKey.subarray(0, 32));
  });
  const raw = assembleTransaction(bytes, signatures);
  if (raw.length > LIMITS[reach]) {
    throw new Error(`Transaction too large: ${raw.length} > ${LIMITS[reach]}`);
  }
  return raw;
}
