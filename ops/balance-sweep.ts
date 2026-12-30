/**
 * Claims every seat owner's token balance for this rollup before a stranger
 * can:
 *
 *   [OWNERS=<a file of owners' public keys, one a line>]
 *   [APPLY=yes KEYFILE=<the paying wallet's key file>]
 *
 * The program pays a withdrawal only into the owner's token account inside the
 * rollup, which shows there only while the owner's balance is delegated to
 * this rollup. Anyone can make an owner's balance and delegate it to a
 * validator nobody runs, with no signature of the owner, and then that seat
 * can never be paid out. An owner whose balance was never made, because its
 * deposits came through a deposit key and it has not withdrawn yet, is open to
 * that. This makes and delegates each such balance to this rollup, paid by
 * the operator's wallet, as an exit would on the owner's first withdrawal.
 *
 * The owners are the seat owners the ledger holds, where this endpoint serves
 * the ledger, and the ones OWNERS lists, the union of both when both are
 * there. The ledger is sealed and the hosted rollup serves it to nobody, so on
 * mainnet OWNERS is the list. Each owner's balance is read on Solana and
 * printed as one line: ours (delegated to this rollup), absent (never made),
 * undelegated (made, and back on Solana), or delegated elsewhere. Then what
 * the sweep would send and its whole cost in SOL: the rent of the balance and
 * of the delegation program's record and metadata for each absent owner, the
 * owner's token account where it has none, the record and metadata for each
 * undelegated one, and a fee a transaction. An owner delegated elsewhere is
 * listed as needing rescue, and nothing is sent for it: only the rollup that
 * holds a delegation can undo it.
 *
 * Without APPLY=yes it loads no key and sends nothing. With it, the wallet in
 * KEYFILE pays, refused first when it holds less than the cost or when the
 * exchange's custody is sealed (an owner's balance is then made sealed by the
 * owner's own first deposit). It sends the absent and undelegated owners three
 * a transaction, each simulated first, and reads every owner of a transaction
 * back as delegated to this rollup before the next. Running it again is safe:
 * every run reads every owner afresh and sends only for those still not
 * delegated here.
 *
 * The Makefile is the way in (`make rehearsal-balance-sweep`,
 * `make mainnet-balance-sweep`).
 */
import { existsSync, readFileSync } from "fs";
import { rollupBalanceTransaction } from "../sdk/dist/index.js";
import { DRY_RUN_LINE } from "./administering";
import {
  balanceReads,
  ownersInFile,
  ownersToSweep,
  payerShortfall,
  sealedSweepRefusal,
  seatOwnersOf,
  standingOf,
  sweepLines,
  sweepPlan,
  sweepRents,
  sweepRequest,
} from "./balance-sweeping";
import { rollupIsRunBy, run } from "./deployment";
import { ownerAt, shown } from "./leaving";
import { collateralTokenOf, exchangeInRollup } from "./market";
import { retried, sendOnSolana, until } from "./sending";

/** How long Solana is given to show a transaction's balances as delegated here once it landed. */
const READ_BACK_WITHIN_MS = 60_000;

function ownersFileText(file: string): string {
  if (!existsSync(file)) {
    throw new Error(`There is no owners file at ${file}. Nothing was sent.`);
  }
  return readFileSync(file, "utf8");
}

run(async (on) => {
  const request = sweepRequest(process.env);
  await rollupIsRunBy(on);
  const exchange = await exchangeInRollup(on);
  const token = collateralTokenOf(exchange);
  shown("network", `${on.network}, program ${on.instructions.programId}`);
  shown("validator", on.validator.toBase58());
  shown("token", token.mint.toBase58());
  const ledger = await retried(() =>
    on.rollup.getAccountInfo(on.instructions.addresses.ledger),
  );
  const { owners, source } = ownersToSweep(
    ledger === null ? null : seatOwnersOf(ledger.data, exchange.layout),
    request.ownersFile === null
      ? null
      : {
          file: request.ownersFile,
          owners: ownersInFile(
            ownersFileText(request.ownersFile),
            request.ownersFile,
          ),
        },
  );
  shown("owners", source);
  const plan = sweepPlan(
    await balanceReads(on.solana, owners, token.mint),
    on.validator,
    await sweepRents(on.solana),
  );
  for (const [label, value] of sweepLines(plan)) shown(label, value);
  if (!request.apply) {
    console.log(DRY_RUN_LINE);
    return;
  }
  if (plan.batches.length === 0) return;
  const sealed = sealedSweepRefusal(token.custodyVisibility);
  if (sealed) throw new Error(sealed);
  const payer = ownerAt(request.keyFile);
  const short = payerShortfall(
    payer.publicKey,
    BigInt(await retried(() => on.solana.getBalance(payer.publicKey))),
    plan.lamports,
  );
  if (short) throw new Error(short);
  shown("payer", payer.publicKey.toBase58());
  for (const [index, batch] of plan.batches.entries()) {
    const named = batch.map(({ owner }) => owner.toBase58()).join(", ");
    const instructions = batch.flatMap(
      ({ owner, standing }) =>
        rollupBalanceTransaction(
          standing === "absent" ? "create" : "delegate",
          {
            payer: payer.publicKey,
            owner,
            mint: token.mint,
            validator: on.validator,
          },
        ).instructions,
    );
    const signature = await sendOnSolana(on.solana, instructions, payer).catch(
      (error: Error) => {
        throw new Error(
          `The transaction for ${named} did not go through: ${error.message.split("\n")[0]} ` +
            "Running this again is safe: it reads every owner afresh and sends only for those still not delegated to this rollup.",
        );
      },
    );
    shown("sent", `${index + 1} of ${plan.batches.length}: ${signature}`);
    await until(
      async () =>
        (
          await balanceReads(
            on.solana,
            batch.map(({ owner }) => owner),
            token.mint,
          )
        ).every((read) => standingOf(read, on.validator) === "ours"),
      `${named} to read as delegated to this rollup`,
      READ_BACK_WITHIN_MS,
      2_000,
    ).catch(() => {
      throw new Error(
        `${signature} landed, but within ${READ_BACK_WITHIN_MS / 1000} s Solana did not show every balance of ${named} as delegated to this rollup. ` +
          "Running this again reads every owner afresh and says where each stands.",
      );
    });
    shown("read back", `${named}: delegated to this rollup`);
  }
  shown(
    "swept",
    `${plan.batches.flat().length} delegated to this rollup` +
      (plan.rescue.length > 0
        ? `; ${plan.rescue.length} need rescue, listed above`
        : ""),
  );
});
