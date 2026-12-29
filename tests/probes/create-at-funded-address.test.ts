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
import { Keypair, type Connection } from "@solana/web3.js";
import { OrderKeyManager } from "../../sdk/dist/index.js";
import { ensureExchange } from "../../ops/exchange";
import { airdropped } from "../../ops/sending";
import {
  VALIDATOR,
  addresses,
  admin,
  instructions,
  rollup,
  solana,
} from "../support";
import {
  attempted,
  seenOn,
  transferred,
  type Seen,
  type Sent,
} from "./attempted";

const OUTPUT = join(
  process.cwd(),
  "target/probes/create-at-funded-address.json",
);
const FLOAT_LAMPORTS = 50_000_000;

const gate = Keypair.generate();
const oracle = Keypair.generate();
const funder = Keypair.generate();

type Case = {
  name: string;
  owner: string;
  view: string;
  transfer: Sent | null;
  open: Sent;
  baseChain: Seen;
  rollup: Seen;
};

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

async function probed(
  name: string,
  transferOn: Connection | null,
): Promise<Case> {
  const owner = Keypair.generate();
  const view = addresses.view(owner.publicKey);
  expect(await seenOn(solana, view), `${name}: never opened`).to.equal(null);
  const transfer = transferOn
    ? await transferred(transferOn, funder, view)
    : null;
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
