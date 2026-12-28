/**
 * Pauses or unpauses the exchange with `set_paused`:
 *
 *   PAUSED=yes|no [APPLY=yes]
 *
 * While the exchange is paused no order is placed and no funding advances;
 * cancels and withdrawals stay open. On the current layout no liquidation runs
 * either; on the next layout liquidations go on while deposits are refused, so
 * keep a pause there short. It shows the change and sends nothing unless
 * APPLY=yes. Unpausing runs the mark check first, the one `make
 * mainnet-markcheck` prints, and refuses with the reason when it says a resume
 * is not safe, in a dry run as well. On the next layout it also refuses while no
 * house seat has a shared budget, since no maker would quote when trading opens
 * (`make mainnet-next-admin ACTION=shared-budget`). On the next layout a resume names the
 * root record and every market extension, and the program refuses it with
 * `PauseNotSettled` until every running funding clock has settled since the pause,
 * which the crank's funding update does each minute. That list grows past one
 * base-chain packet, so the unpause is sent as the rollup's larger transaction,
 * and a pause is refused, in a dry run as well, when the unpause it calls for
 * could not be built.
 *
 * `RUNNING_BUILD=<the program file mainnet runs>` (pausing only) checks the
 * deployed program against that file instead of this checkout's build, for the
 * pause before an upgrade: `set_paused` is the same in both builds. Unpausing
 * is refused with it.
 *
 * The Makefile is the way in (`make rehearsal-pause`, `make mainnet-pause`).
 */
import { AddressesV4, decodeRoot4 } from "../sdk/dist/index.js";
import type {
  Connection,
  Keypair,
  TransactionInstruction,
} from "@solana/web3.js";
import { extendedMarkets } from "./crank-funding";
import { rollupIsRunBy, run, sendingAs, type Target } from "./deployment";
import {
  DRY_RUN_LINE,
  adminSigner,
  pauseRefusal,
  pauseRequest,
  resumeNamed,
} from "./administering";
import { shown } from "./leaving";
import { resumeRefusal } from "./markchecking";
import { exchangeInRollup } from "./market";
import { houseRefusal } from "./next-admin-request";
import { rollupTransaction, unpauseRefusal } from "./next-layouting";
import { deployedAsBuilt } from "./program";
import { send, until } from "./sending";

/** Sends `setPaused` as the rollup's larger transaction and waits for its status. */
async function sentToRollup(
  connection: Connection,
  setPaused: TransactionInstruction,
  admin: Keypair,
): Promise<string> {
  const raw = rollupTransaction(
    setPaused,
    admin,
    await connection.getLatestBlockhash("confirmed"),
  );
  const signature = await connection.sendRawTransaction(raw, {
    skipPreflight: true,
  });
  const status = await until(async () => {
    const { value } = await connection.getSignatureStatus(signature);
    return value && value.confirmationStatus !== "processed" ? value : null;
  }, `transaction ${signature} to confirm`);
  if (status.err) {
    throw new Error(
      `The program refused set_paused: ${JSON.stringify(status.err)}. Nothing changed.`,
    );
  }
  return signature;
}

/** The root record's data as the rollup holds it, or null where there is none. */
async function root4InRollup(on: Target): Promise<Uint8Array | null> {
  const account = await on.rollup.getAccountInfo(
    new AddressesV4(on.instructions.programId).root4,
  );
  return account?.data ?? null;
}

run(async (on) => {
  if (on.profile !== "mainnet") {
    throw new Error(
      "Only the mainnet profile's exchange is paused from here. Nothing was sent.",
    );
  }
  const request = pauseRequest(process.env);
  await deployedAsBuilt(on, request.runningBuild ?? undefined);
  await rollupIsRunBy(on);
  const exchange = await exchangeInRollup(on);
  const refusal = pauseRefusal(exchange.paused, request.paused);
  if (refusal) throw new Error(refusal);

  shown("network", `${on.network}, program ${on.instructions.programId}`);
  if (request.runningBuild) {
    shown("program", `mainnet runs ${request.runningBuild}, not this build`);
  }
  shown(
    "exchange",
    `${exchange.paused ? "paused" : "not paused"} -> ${request.paused ? "paused" : "not paused"}`,
  );
  const unpauseNames = resumeNamed(
    on.instructions.programId,
    exchange.layout,
    extendedMarkets(exchange.layout, await root4InRollup(on)),
  );
  const unbuildable = unpauseRefusal(on.instructions, unpauseNames);
  if (unbuildable) {
    throw new Error(
      `The exchange is not ${request.paused ? "paused" : "unpaused"}: ${unbuildable}`,
    );
  }
  if (!request.paused) {
    const root4 = await root4InRollup(on);
    const noHouse = houseRefusal(
      exchange.layout,
      root4 === null ? null : decodeRoot4(root4),
    );
    if (noHouse) {
      throw new Error(
        `The exchange is not unpaused: ${noHouse} Nothing was sent.`,
      );
    }
    const why = await resumeRefusal(on);
    if (why) {
      throw new Error(
        `The exchange is not unpaused: ${why}. Nothing was sent.`,
      );
    }
    shown("mark check", "a resume is safe by these checks");
  }
  if (!request.apply) {
    console.log(DRY_RUN_LINE);
    return;
  }

  const admin = adminSigner(on, exchange.admin);
  const connection = await sendingAs(on, admin);
  shown(
    "signature",
    request.paused
      ? await send(
          connection,
          on.instructions.setPaused(admin.publicKey, true),
          admin,
        )
      : await sentToRollup(
          connection,
          on.instructions.setPaused(admin.publicKey, false, unpauseNames),
          admin,
        ),
  );
  await until(
    async () => (await exchangeInRollup(on)).paused === request.paused,
    `the exchange to read back ${request.paused ? "paused" : "not paused"}`,
  );
  shown("exchange", request.paused ? "paused" : "not paused");
});
