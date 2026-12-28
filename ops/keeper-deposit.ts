/**
 * Tops up the liquidation keeper's seat:
 *
 *   KEYFILE=<the funded wallet's key file> AMOUNT=<whole USDC> [KEEPER=<the keeper's public key>]
 *     [KEEPER_KEYFILE=<a further keeper's key file>] [GATE_KEYFILE=<the gate's key file>]
 *
 * On the next layout it deposits with `deposit_v4`, raising the seat's
 * principal once the pool is on, and reads the meter back for the
 * deposit. A further keeper's seat is named by its own key file,
 * KEEPER_KEYFILE: the make targets set the keys folder themselves, so it
 * never chooses the keeper. Such a keeper has no view at first: with
 * GATE_KEYFILE the command opens it through the gate before the deposit
 * (`open_trader_v4`, signed by the gate and by that keeper's key), and
 * without it the command stops and says so.
 *
 * The wallet that owns KEYFILE moves that much USDC from its token account on
 * Solana into the rollup and deposits it as collateral to the keeper's seat.
 * It is any funded wallet with a little SOL for the move: not the exchange's
 * admin, whose key may be on a hardware wallet by now, and not the keeper,
 * which holds nothing of its own to move. Anyone can deposit to a seat, and
 * nothing here can take anything out of it. The keeper's address is the one of
 * the key in KEEPER_KEYFILE, or else of the key kept for it
 * (`<network>-keeper.json`), or KEEPER, which must then be the same when both
 * are there. It prints the address and the file it was read from. A seat that does not exist is refused by the
 * program, with the USDC left in the wallet's balance in the rollup.
 *
 * A takeover the keeper's margin cannot carry makes the keeper print an ALERT
 * that names this command. The keeper's view shows a deposit only after its
 * next sweep.
 * Where this machine's deployment description records the keeper's deposit,
 * the amount is added to it, so the checks that size insurance from public
 * custody beyond the keeper's deposit stay honest.
 *
 * The Makefile is the way in (`make rehearsal-keeper-deposit`,
 * `make mainnet-keeper-deposit`).
 */
import { writeFileSync } from "fs";
import { getMint } from "@solana/spl-token";
import type { Connection, Keypair, PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  InstructionsV4,
  MeterInstructionsV4,
  OrderKeyManager,
  decodeMeter,
  decodeRoot4,
  type TokenInfo,
} from "../sdk/dist/index.js";
import {
  depositingAs,
  keyPath,
  readDeployment,
  rollupIsRunBy,
  run,
  sendingAs,
  type Target,
} from "./deployment";
import { fundingAtoms } from "./funding";
import { heldKey, keyAt } from "./keys";
import {
  keeperDepositFailure,
  keeperDepositInstruction,
  keeperTopUpRequest,
  keeperViewRefusal,
  toppedUpKeeper,
  withKeeperTopUp,
} from "./launch";
import { ownerAt, shown } from "./leaving";
import { collateralTokenOf, exchangeInRollup } from "./market";
import { deployedAsBuilt } from "./program";
import { quoteRefusal } from "./seating";
import { send, until } from "./sending";
import { depositedAsCollateral, heldInRollup } from "./tokens";

/**
 * The top-up on the next layout: a further keeper with no view gets one through
 * the gate first (`open_trader_v4`, signed by the gate and the keeper's own
 * key), then `deposit_v4`, raising the seat's principal once the pool is on,
 * and the meter is read back for the deposit's inflow.
 */
async function depositedOnNextLayout(
  on: Target,
  deposits: Connection,
  wallet: Keypair,
  { owner: keeper, keyFile }: { owner: PublicKey; keyFile: string },
  token: TokenInfo,
  atoms: bigint,
): Promise<string> {
  const next = new InstructionsV4(on.instructions.programId);
  const viewExists =
    (await on.rollup.getAccountInfo(on.instructions.addresses.view(keeper))) !==
    null;
  const gateKeyFile = process.env.GATE_KEYFILE;
  const refusal = keeperViewRefusal(
    EXCHANGE_LAYOUT_NEXT,
    viewExists,
    gateKeyFile,
  );
  if (refusal) throw new Error(refusal);
  if (!viewExists && gateKeyFile) {
    const gate = keyAt(gateKeyFile);
    const keeperKey = heldKey(keyFile);
    const keys = OrderKeyManager.fresh(keeperKey.secretKey.subarray(0, 32));
    shown(
      "keeper's view",
      `opened through the gate ${gate.publicKey.toBase58()}`,
    );
    shown(
      "signature",
      await send(
        await sendingAs(on, gate),
        next.openTrader(gate.publicKey, keeper, keys.publicKeys),
        gate,
        [keeperKey],
      ),
    );
  }
  const root = await on.rollup.getAccountInfo(next.next.root4);
  const principal = root !== null && decodeRoot4(root.data).homePages !== 0;
  const meter = new MeterInstructionsV4(on.instructions.programId).meter;
  const inflowBefore = async () => {
    const account = await on.rollup.getAccountInfo(meter);
    return account === null ? null : decodeMeter(account.data).inflowTotal;
  };
  const before = await inflowBefore();
  const from = await heldInRollup(
    on.solana,
    deposits,
    wallet,
    token.mint,
    atoms,
    on.validator,
    token.custodyVisibility,
  );
  const signature = await send(
    deposits,
    keeperDepositInstruction(on, EXCHANGE_LAYOUT_NEXT, {
      wallet: wallet.publicKey,
      from,
      token,
      keeper,
      atoms,
      principal,
    }),
    wallet,
  ).catch((error: Error) => {
    throw keeperDepositFailure(error.message, keeper);
  });
  if (before !== null) {
    const booked = await until(async () => {
      const after = await inflowBefore();
      return after !== null && after - before >= atoms ? after - before : null;
    }, "the meter to read back the deposit");
    shown("read back", `the meter booked ${booked} atoms in`);
  }
  return signature;
}

run(async (on) => {
  if (on.profile !== "mainnet") {
    throw new Error(
      "The keeper's seat is set up for the mainnet profile only. Nothing was sent.",
    );
  }
  const request = keeperTopUpRequest(process.env);
  const wallet = ownerAt(request.keyFile);
  const funded = toppedUpKeeper(request, keyPath(on, "keeper"));
  const keeper = funded.owner;
  await deployedAsBuilt(on);
  await rollupIsRunBy(on);
  const exchange = await exchangeInRollup(on);
  const token = collateralTokenOf(exchange);
  const wrongQuote = quoteRefusal(on, token.mint, "the keeper's seat");
  if (wrongQuote) throw new Error(wrongQuote);

  const { decimals } = await getMint(on.solana, token.mint);
  const atoms = fundingAtoms(request.tokens, decimals);
  shown("network", `${on.network}, program ${on.instructions.programId}`);
  shown("keeper", `${keeper.toBase58()}, the key in ${funded.keyFile}`);
  shown("from", wallet.publicKey.toBase58());
  const deposits = await depositingAs(on, wallet);
  const signature =
    exchange.layout === EXCHANGE_LAYOUT_NEXT
      ? await depositedOnNextLayout(on, deposits, wallet, funded, token, atoms)
      : await depositedAsCollateral(
          on,
          deposits,
          wallet,
          keeper,
          token,
          atoms,
          (message) => keeperDepositFailure(message, keeper),
        );
  shown("deposited", `${request.tokens} USDC (${atoms} atoms) as collateral`);
  shown("signature", signature);

  const topped = withKeeperTopUp(
    readDeployment(on.deploymentPath),
    on.instructions.programId.toBase58(),
    atoms,
  );
  if (topped) {
    writeFileSync(on.deploymentPath, `${JSON.stringify(topped, null, 2)}\n`);
    shown(
      "recorded",
      `${topped.keeperDeposited} atoms deposited to the keeper in ${on.deploymentPath}`,
    );
  } else {
    shown(
      "recorded",
      `nothing: ${on.deploymentPath} records no keeper deposit for this program, so give INSURANCE_HELD (whole USDC, taken as "Checking the mark before a resume" in docs/LAUNCH.md says) to the mark check`,
    );
  }
  shown(
    "keeper's view",
    "the keeper shows the deposit after its next sweep: run the mark check (make mainnet-markcheck or make rehearsal-markcheck) to see its funding",
  );
});
