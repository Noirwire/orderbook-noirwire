/**
 * What the rollup does when a trader's view is opened at an address that
 * already holds lamports. Three fresh wallets, each with a view address that
 * was never opened: the first view address is sent lamports on the local base
 * chain, the third is sent lamports inside the rollup, and the second is sent
 * nothing, as the control. Each is then opened in the rollup. Only the control
 * is asserted; what the other two did is written to
 * target/probes/create-at-funded-address.json and printed. The exchange is set
 * up only as far as opening a trader needs: initialised, given a float and
 * delegated to the rollup.
 */
import { mkdirSync, writeFileSync } from "fs";
import { join } from "path";
import { expect } from "chai";
import {
  Keypair,
  SystemProgram,
  Transaction,
  type Connection,
  type PublicKey,
  type TransactionInstruction,
} from "@solana/web3.js";
import { OrderKeyManager } from "../../sdk/dist/index.js";
import { ensureExchange } from "../../ops/exchange";
import { airdropped, sleep } from "../../ops/sending";
import {
  VALIDATOR,
  addresses,
  admin,
  instructions,
  rollup,
  solana,
} from "../support";

const OUTPUT = join(
  process.cwd(),
  "target/probes/create-at-funded-address.json",
);
const FLOAT_LAMPORTS = 50_000_000;
/** Above the base chain's rent-exempt minimum for an account with no data (890 880), so the transfer itself is not refused for rent. */
const SENT_LAMPORTS = 1_000_000;
const CONFIRM_MS = 30_000;

const gate = Keypair.generate();
const oracle = Keypair.generate();
const funder = Keypair.generate();

type Sent = {
  signature: string | null;
  landed: boolean;
  error: string | null;
  logs: string[];
};

type Seen = { owner: string; dataLength: number; lamports: number } | null;

type Case = {
  name: string;
  owner: string;
  view: string;
  transfer: Sent | null;
  open: Sent;
  baseChain: Seen;
  rollup: Seen;
};

const errorText = (error: unknown) =>
  error instanceof Error ? error.message : JSON.stringify(error);

/** Sends `steps` with no preflight and waits for a verdict, keeping whatever the network says. */
async function attempted(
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

async function seenOn(connection: Connection, address: PublicKey) {
  const account = await connection.getAccountInfo(address).catch(() => null);
  return account
    ? {
        owner: account.owner.toBase58(),
        dataLength: account.data.length,
        lamports: account.lamports,
      }
    : null;
}

const opening = (owner: Keypair) =>
  attempted(
    rollup,
    [
      instructions.openTrader(
        gate.publicKey,
        owner.publicKey,
        OrderKeyManager.fresh(
          globalThis.crypto.getRandomValues(new Uint8Array(32)),
        ).publicKeys,
      ),
    ],
    gate,
    [owner],
  );

const sendingTo = (connection: Connection, to: PublicKey) =>
  attempted(
    connection,
    [
      SystemProgram.transfer({
        fromPubkey: funder.publicKey,
        toPubkey: to,
        lamports: SENT_LAMPORTS,
      }),
    ],
    funder,
  );

async function probed(
  name: string,
  transferOn: Connection | null,
): Promise<Case> {
  const owner = Keypair.generate();
  const view = addresses.view(owner.publicKey);
  expect(await seenOn(solana, view), `${name}: never opened`).to.equal(null);
  const transfer = transferOn ? await sendingTo(transferOn, view) : null;
  const open = await opening(owner);
  const probe = {
    name,
    owner: owner.publicKey.toBase58(),
    view: view.toBase58(),
    transfer,
    open,
    baseChain: await seenOn(solana, view),
    rollup: await seenOn(rollup, view),
  };
  console.log(`      PROBE | ${JSON.stringify(probe, null, 2)}`);
  return probe;
}

describe("opening a trader at an address that already holds lamports", () => {
  const cases: Case[] = [];

  before(async () => {
    await Promise.all([
      airdropped(solana, admin.publicKey, 10),
      airdropped(solana, funder.publicKey, 1),
    ]);
    await ensureExchange({
      solana,
      rollup,
      admin,
      gate: gate.publicKey,
      oracle: oracle.publicKey,
      validator: VALIDATOR,
      floatLamports: FLOAT_LAMPORTS,
    });
  });

  after(() => {
    mkdirSync(join(OUTPUT, ".."), { recursive: true });
    writeFileSync(OUTPUT, `${JSON.stringify(cases, null, 2)}\n`);
    console.log(`      PROBE | written to ${OUTPUT}`);
  });

  it("records the opening of a view sent lamports on the base chain first", async () => {
    cases.push(await probed("sent lamports on the base chain", solana));
  });

  it("opens the view of a wallet whose view address was sent nothing", async () => {
    const control = await probed("control: sent nothing", null);
    cases.push(control);
    expect(control.open.landed, control.open.error ?? "").to.equal(true);
  });

  it("records the opening of a view sent lamports inside the rollup first", async () => {
    cases.push(await probed("sent lamports inside the rollup", rollup));
  });
});
