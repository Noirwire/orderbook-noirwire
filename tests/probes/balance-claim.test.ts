/**
 * What a stranger can do to a trader's own balance at the ephemeral token
 * program, on the local network, after the book's set-up. The token program
 * lets any payer create any owner's balance and delegate it to any validator
 * named in the instruction, with no signature of the owner; once delegated, a
 * second delegation elsewhere is refused, and only the rollup that holds the
 * balance can undelegate it. The program pays a withdrawal only into a token
 * account of the owner that this rollup can write, which for a wallet is the
 * token account its balance shows here.
 *
 * 1. A wallet opens a view and a deposit key pays its seat, as the terminal
 *    deposits, so the wallet's own balance does not exist yet.
 * 2. A stranger creates that balance and delegates it to a validator nobody
 *    runs, paying for it alone.
 * 3. The SDK refuses the balance, and the chain refuses its delegation to
 *    this rollup.
 * 4. Neither the owner's withdrawal nor an order key's pays the seat out, and
 *    the seat keeps its collateral. Two more destinations are recorded: a
 *    plain token account of the wallet, and the token account the token
 *    program offers to make inside the rollup.
 * 5. An owner's balance delegated to this rollup is refused to the stranger,
 *    is undelegated by its owner as the token program's older two-step exit
 *    does, and is delegated by the stranger once it is back on Solana; the
 *    owner's withdrawal there then fails and the balance stays where the
 *    stranger sent it.
 *
 * The outcomes, the stranger's cost in lamports among them, are written to
 * target/probes/balance-claim.json and printed.
 */
import "../orderbook/exchange-on-solana";
import "../orderbook/set-up";
import { mkdirSync, writeFileSync } from "fs";
import { join } from "path";
import { expect } from "chai";
import {
  ComputeBudgetProgram,
  Keypair,
  PublicKey,
  SystemProgram,
  type Connection,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  ACCOUNT_SIZE,
  TOKEN_PROGRAM_ID,
  createInitializeAccount3Instruction,
} from "@solana/spl-token";
import {
  DELEGATION_PROGRAM_ID,
  DelegationStatus,
  decodeEphemeralAta,
  delegateEphemeralAtaIx,
  deriveEphemeralAta,
  ensureMagicAtaDestinationIx,
  getDelegationRecord,
  initEphemeralAtaIx,
  undelegateIx,
  withdrawSpl,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  clockOf,
  rollupBalanceStep,
  rollupBalanceTransaction,
} from "../../sdk/dist/index.js";
import { minted, movedIntoRollup, tokenBalance } from "../../ops/tokens";
import { airdropped } from "../../ops/sending";
import {
  VALIDATOR,
  admin,
  instructions,
  ledgerThroughThePort,
  rollup,
  send,
  solana,
  until,
  viewThroughThePort,
} from "../support";
import {
  COLLATERAL,
  PERP,
  USD,
  custodyOf,
  funded,
  mints,
  openedTrader,
  type Trader,
} from "../orderbook/world";
import { attempted, seenOn, type Sent } from "./attempted";

const OUTPUT = join(process.cwd(), "target/probes/balance-claim.json");
const SEAT_COLLATERAL = 2n * USD;
const WITHDRAWN = 1n * USD;
const HELD = 1n * USD;
/** As long as the older exit waits for a balance to be handed back to Solana (`ops/leaving.ts`). */
const HANDED_BACK_WITHIN_MS = 180_000;
const MAX_COMPUTE_UNITS = 1_400_000;

const stranger = Keypair.generate();
const nobodysValidator = Keypair.generate().publicKey;
const records: Record<string, unknown> = {};
let attempts = 0;

const asText = (_: string, value: unknown) =>
  typeof value === "bigint" ? value.toString() : value;

function recorded(name: string, what: unknown): void {
  records[name] = what;
  console.log(`      PROBE | ${name} | ${JSON.stringify(what, asText, 2)}`);
}

/** `attempted`, each with a compute unit limit no other carries, so no two sends share their bytes. */
const tried = (
  connection: Connection,
  steps: TransactionInstruction[],
  feePayer: Keypair,
  signers: Keypair[] = [],
): Promise<Sent> => {
  attempts += 1;
  return attempted(
    connection,
    [
      ComputeBudgetProgram.setComputeUnitLimit({
        units: MAX_COMPUTE_UNITS - attempts,
      }),
      ...steps,
    ],
    feePayer,
    signers,
  );
};

async function delegatedTo(balance: PublicKey): Promise<PublicKey | null> {
  const record = await getDelegationRecord(solana, balance);
  return record.status === DelegationStatus.Delegated ? record.validator : null;
}

async function balanceOnSolana(balance: PublicKey) {
  const info = await solana.getAccountInfo(balance);
  return info
    ? {
        delegated: info.owner.equals(DELEGATION_PROGRAM_ID),
        amount: decodeEphemeralAta(info).amount,
      }
    : null;
}

async function collateralOf(owner: PublicKey): Promise<bigint> {
  const { seat } = await viewThroughThePort(owner);
  return (await ledgerThroughThePort()).seats[seat].collateral;
}

const withdrawal = (wallet: Trader, to: PublicKey) =>
  instructions.withdraw(
    wallet.owner.publicKey,
    to,
    custodyOf(mints.nUSD),
    COLLATERAL,
    WITHDRAWN,
    [PERP],
  );

describe("a trader's own token balance, claimed by a stranger", () => {
  let wallet: Trader;
  let balance: PublicKey;
  let walletAccount: PublicKey;

  before(async () => {
    await airdropped(solana, stranger.publicKey, 1);
  });

  after(() => {
    mkdirSync(join(OUTPUT, ".."), { recursive: true });
    writeFileSync(OUTPUT, `${JSON.stringify(records, asText, 2)}\n`);
    console.log(`      PROBE | written to ${OUTPUT}`);
  });

  it("seats a wallet through a deposit key, which leaves the wallet with no balance of its own", async () => {
    wallet = await openedTrader();
    const owner = wallet.owner.publicKey;
    balance = deriveEphemeralAta(owner, mints.nUSD)[0];
    walletAccount = await minted(solana, admin, mints.nUSD, owner, USD);
    const depositKey = Keypair.generate();
    const from = await funded(depositKey, mints.nUSD, SEAT_COLLATERAL);
    await send(
      rollup,
      instructions.deposit(
        depositKey.publicKey,
        from,
        custodyOf(mints.nUSD),
        owner,
        COLLATERAL,
        SEAT_COLLATERAL,
      ),
      depositKey,
    );
    const balanceOnSolana = await seenOn(solana, balance);
    const collateral = await collateralOf(owner);
    recorded("the wallet before the stranger", {
      owner: owner.toBase58(),
      balance: balance.toBase58(),
      tokenAccount: walletAccount.toBase58(),
      balanceOnSolana,
      collateral,
    });
    expect(balanceOnSolana).to.equal(null);
    expect(collateral).to.equal(SEAT_COLLATERAL);
  });

  it("lets a stranger create the wallet's balance and delegate it to a validator nobody runs, paying for it alone", async () => {
    const before = await solana.getBalance(stranger.publicKey);
    const claim = await tried(
      solana,
      [
        initEphemeralAtaIx(
          balance,
          wallet.owner.publicKey,
          mints.nUSD,
          stranger.publicKey,
        ),
        delegateEphemeralAtaIx(stranger.publicKey, balance, nobodysValidator),
      ],
      stranger,
    );
    const spent = before - (await solana.getBalance(stranger.publicKey));
    const validator = await delegatedTo(balance);
    recorded("the stranger's claim", {
      claim,
      strangerSpentLamports: spent,
      delegatedTo: validator?.toBase58() ?? null,
      balanceOnSolana: await seenOn(solana, balance),
    });
    expect(claim.landed, claim.error ?? "").to.equal(true);
    expect(validator?.equals(nobodysValidator)).to.equal(true);
  });

  it("refuses that balance in the SDK, and refuses its delegation to this rollup on chain", async () => {
    const existsOnSolana = (await solana.getAccountInfo(balance)) !== null;
    const validator = await delegatedTo(balance);
    expect(() =>
      rollupBalanceStep(existsOnSolana, validator, VALIDATOR),
    ).to.throw(`is delegated to ${nobodysValidator.toBase58()}`);

    const { instructions: delegation } = rollupBalanceTransaction("delegate", {
      payer: admin.publicKey,
      owner: wallet.owner.publicKey,
      mint: mints.nUSD,
      validator: VALIDATOR,
    });
    const toThisRollup = await tried(solana, delegation, admin);
    const undelegatedHere = await tried(
      rollup,
      [undelegateIx(wallet.owner.publicKey, mints.nUSD)],
      wallet.owner,
    );
    recorded("the wallet's balance taken back", {
      toThisRollup,
      undelegatedHere,
      delegatedTo: (await delegatedTo(balance))?.toBase58() ?? null,
    });
    expect(toThisRollup.landed).to.equal(false);
    expect((await delegatedTo(balance))?.equals(nobodysValidator)).to.equal(
      true,
    );
  });

  it("pays the wallet's seat out through neither the owner's withdrawal nor an order key's", async () => {
    const owner = wallet.owner.publicKey;
    const byOwner = await tried(
      rollup,
      [withdrawal(wallet, walletAccount)],
      wallet.owner,
    );
    const use = wallet.keys.take();
    const byKey = await tried(
      rollup,
      [
        instructions.withdrawByKey(
          use.keypair.publicKey,
          owner,
          use.replacement.publicKey,
          BigInt((await clockOf(rollup)) + 60),
          walletAccount,
          custodyOf(mints.nUSD),
          COLLATERAL,
          WITHDRAWN,
          [PERP],
        ),
      ],
      use.keypair,
    );
    const collateral = await collateralOf(owner);
    recorded("withdrawals into the wallet's token account", {
      byOwner,
      byKey,
      tokenAccountInRollup: await seenOn(rollup, walletAccount),
      collateral,
    });
    expect(byOwner.landed).to.equal(false);
    expect(byKey.landed).to.equal(false);
    expect(collateral).to.equal(SEAT_COLLATERAL);
  });

  it("records the other destinations a withdrawal of that seat could name", async () => {
    const owner = wallet.owner.publicKey;
    const plain = Keypair.generate();
    await send(
      solana,
      [
        SystemProgram.createAccount({
          fromPubkey: admin.publicKey,
          newAccountPubkey: plain.publicKey,
          lamports:
            await solana.getMinimumBalanceForRentExemption(ACCOUNT_SIZE),
          space: ACCOUNT_SIZE,
          programId: TOKEN_PROGRAM_ID,
        }),
        createInitializeAccount3Instruction(plain.publicKey, mints.nUSD, owner),
      ],
      admin,
      [plain],
    );
    const toPlainAccount = await tried(
      rollup,
      [withdrawal(wallet, plain.publicKey)],
      wallet.owner,
    );
    const collateralAfterPlain = await collateralOf(owner);

    const madeInRollup = await tried(
      rollup,
      [ensureMagicAtaDestinationIx(owner, owner, mints.nUSD)],
      wallet.owner,
    );
    const tokenAccountInRollup = await seenOn(rollup, walletAccount);
    const toMadeAccount = await tried(
      rollup,
      [withdrawal(wallet, walletAccount)],
      wallet.owner,
    );
    recorded("other destinations", {
      plainAccount: plain.publicKey.toBase58(),
      toPlainAccount,
      collateralAfterPlain,
      madeInRollup,
      tokenAccountInRollup,
      toMadeAccount,
      collateral: await collateralOf(owner),
    });
  });

  it("keeps a balance delegated to this rollup from the stranger, and loses it to the stranger between its undelegation and its withdrawal on Solana", async () => {
    const owner = Keypair.generate();
    await minted(solana, admin, mints.nUSD, owner.publicKey, HELD);
    const account = await movedIntoRollup(
      solana,
      rollup,
      admin,
      owner,
      mints.nUSD,
      HELD,
      VALIDATOR,
      "public",
    );
    const ownBalance = deriveEphemeralAta(owner.publicKey, mints.nUSD)[0];

    const whileDelegated = await tried(
      solana,
      [
        delegateEphemeralAtaIx(
          stranger.publicKey,
          ownBalance,
          nobodysValidator,
        ),
      ],
      stranger,
    );
    expect(whileDelegated.landed).to.equal(false);
    expect((await delegatedTo(ownBalance))?.equals(VALIDATOR)).to.equal(true);

    const undelegated = await tried(
      rollup,
      [undelegateIx(owner.publicKey, mints.nUSD)],
      owner,
    );
    expect(undelegated.landed, undelegated.error ?? "").to.equal(true);
    const handedBack = await until(
      async () => {
        const back = await balanceOnSolana(ownBalance);
        return back !== null && !back.delegated ? back : null;
      },
      "the balance to be handed back on Solana",
      HANDED_BACK_WITHIN_MS,
      500,
    );

    const reclaim = await tried(
      solana,
      [
        delegateEphemeralAtaIx(
          stranger.publicKey,
          ownBalance,
          nobodysValidator,
        ),
      ],
      stranger,
    );
    const before = await tokenBalance(solana, account);
    const withdrawnOnSolana = await tried(
      solana,
      await withdrawSpl(owner.publicKey, mints.nUSD, handedBack.amount, {
        idempotent: false,
        payer: admin.publicKey,
        initAtasIfMissing: true,
      }),
      admin,
      [owner],
    );
    const { instructions: delegation } = rollupBalanceTransaction("delegate", {
      payer: admin.publicKey,
      owner: owner.publicKey,
      mint: mints.nUSD,
      validator: VALIDATOR,
    });
    const backToThisRollup = await tried(solana, delegation, admin);
    const after = await tokenBalance(solana, account);
    recorded("the undelegated balance", {
      whileDelegated,
      undelegated,
      handedBack,
      reclaim,
      withdrawnOnSolana,
      backToThisRollup,
      tokenAccountOnSolana: { before, after },
      balanceOnSolana: await balanceOnSolana(ownBalance),
      delegatedTo: (await delegatedTo(ownBalance))?.toBase58() ?? null,
    });
    expect(handedBack.amount > 0n).to.equal(true);
    expect(reclaim.landed, reclaim.error ?? "").to.equal(true);
    expect(withdrawnOnSolana.landed).to.equal(false);
    expect(after).to.equal(before);
    expect((await delegatedTo(ownBalance))?.equals(nobodysValidator)).to.equal(
      true,
    );
  });
});
