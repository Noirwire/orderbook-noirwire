/**
 * What else a transfer of lamports does to addresses the program creates
 * accounts at, on the local network, after the book's set-up. Four cases:
 *
 * 1. the permission address of a view that was never opened is sent lamports
 *    on the base chain, and the view is then opened in the rollup;
 * 2. the address of an open view is sent lamports on the base chain, and the
 *    view is then read and its order keys replaced in the rollup;
 * 3. an unopened view address is sent lamports on the base chain, opening it
 *    is tried, more is sent, and the rollup's copy is read after each;
 * 4. a wallet delegated to the rollup sends lamports to an unopened view
 *    address inside the rollup, and the view is then opened.
 *
 * Only the second is asserted: the open view keeps its owner, its data and
 * its lamports are recorded, and it still takes a write. A failure there
 * means an account that already exists can be broken from the base chain.
 * The other outcomes are recorded in target/probes/squat-paths.json and
 * printed.
 */
import "../orderbook/exchange-on-solana";
import "../orderbook/set-up";
import { mkdirSync, writeFileSync } from "fs";
import { join } from "path";
import { expect } from "chai";
import { Keypair, SystemProgram, type PublicKey } from "@solana/web3.js";
import {
  DELEGATION_PROGRAM_ID,
  createDelegateInstruction,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { OrderKeyManager, decodeView } from "../../sdk/dist/index.js";
import { airdropped, sleep } from "../../ops/sending";
import {
  PROGRAM_ID,
  VALIDATOR,
  addresses,
  admin,
  instructions,
  rollup,
  solana,
  throughThePort,
} from "../support";
import { gate, newOrderKeys, openedTrader } from "../orderbook/world";
import { attempted, seenOn, transferred } from "./attempted";

const OUTPUT = join(process.cwd(), "target/probes/squat-paths.json");
/** How long the rollup is given to take up a change on the base chain before it is read again. */
const SETTLE_MS = 15_000;

const funder = Keypair.generate();
const records: Record<string, unknown> = {};

function recorded(name: string, what: unknown): void {
  records[name] = what;
  console.log(`      PROBE | ${name} | ${JSON.stringify(what, null, 2)}`);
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

const both = async (address: PublicKey) => ({
  baseChain: await seenOn(solana, address),
  rollup: await seenOn(rollup, address),
});

describe("addresses that are sent lamports from outside the program", () => {
  before(async () => {
    await airdropped(solana, funder.publicKey, 1);
  });

  after(() => {
    mkdirSync(join(OUTPUT, ".."), { recursive: true });
    writeFileSync(OUTPUT, `${JSON.stringify(records, null, 2)}\n`);
    console.log(`      PROBE | written to ${OUTPUT}`);
  });

  it("records the opening of a view whose permission address was sent lamports on the base chain", async () => {
    const owner = Keypair.generate();
    const view = addresses.view(owner.publicKey);
    const permission = permissionPdaFromAccount(view);
    const transfer = await transferred(solana, funder, permission);
    const open = await opening(owner);
    recorded("permission address sent lamports on the base chain", {
      transfer,
      open,
      view: await both(view),
      permission: await both(permission),
    });
  });

  it("keeps an open view as it was, and writable, when its address is sent lamports on the base chain", async () => {
    const trader = await openedTrader();
    const view = addresses.view(trader.owner.publicKey);
    const before = await throughThePort(view);
    const lamportsBefore = (await seenOn(rollup, view))?.lamports;

    const transfer = await transferred(solana, funder, view);
    await sleep(SETTLE_MS);
    const afterTransfer = await both(view);
    recorded("open view sent lamports on the base chain", {
      transfer,
      lamportsBefore,
      afterTransfer,
    });
    expect(transfer.landed, transfer.error ?? "").to.equal(true);
    expect(afterTransfer.rollup?.owner).to.equal(PROGRAM_ID.toBase58());
    expect((await throughThePort(view)).equals(before)).to.equal(true);

    const keys = newOrderKeys();
    const replaced = await attempted(
      rollup,
      [instructions.setOrderKeys(trader.owner.publicKey, keys)],
      trader.owner,
    );
    const data = await throughThePort(view);
    recorded("open view written after the transfer", {
      replaced,
      after: await both(view),
    });
    expect(replaced.landed, replaced.error ?? "").to.equal(true);
    expect(data.length).to.equal(before.length);
    expect(decodeView(data).orderKeys.map(String)).to.deep.equal(
      keys.map(String),
    );
  });

  it("records whether the rollup's copy of an unopened address follows later transfers on the base chain", async () => {
    const owner = Keypair.generate();
    const view = addresses.view(owner.publicKey);
    const first = await transferred(solana, funder, view);
    const open = await opening(owner);
    await sleep(SETTLE_MS);
    const afterFirst = await both(view);
    const second = await transferred(solana, funder, view);
    await sleep(SETTLE_MS);
    const openAgain = await opening(owner);
    recorded("a second transfer on the base chain", {
      first,
      open,
      afterFirst,
      second,
      openAgain,
      afterSecond: await both(view),
    });
  });

  it("records the opening of a view sent lamports inside the rollup by a wallet delegated to it", async () => {
    const wallet = Keypair.generate();
    await airdropped(solana, wallet.publicKey, 1);
    const delegated = await attempted(
      solana,
      [
        SystemProgram.assign({
          accountPubkey: wallet.publicKey,
          programId: DELEGATION_PROGRAM_ID,
        }),
        createDelegateInstruction(
          {
            payer: admin.publicKey,
            delegatedAccount: wallet.publicKey,
            ownerProgram: SystemProgram.programId,
          },
          { validator: VALIDATOR },
        ),
      ],
      admin,
      [wallet],
    );
    await sleep(SETTLE_MS);
    const owner = Keypair.generate();
    const view = addresses.view(owner.publicKey);
    const transfer = await transferred(rollup, wallet, view);
    const open = await opening(owner);
    recorded("lamports sent inside the rollup by a delegated wallet", {
      delegated,
      wallet: await both(wallet.publicKey),
      transfer,
      open,
      view: await both(view),
    });
  });
});
