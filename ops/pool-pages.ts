/**
 * Shows the next layout's eight pool pages, and grows one:
 *
 *   [PAGE=<1 to 8> [SLOTS=<1 to 80>] [APPLY=yes]]
 *
 * Without PAGE it prints each page's free slots above its reserve and sends
 * nothing; a page whose supply is under 30 percent of its slots says to grow
 * it. A page is sealed, so only a network whose port serves it (the local
 * one) shows its supply from the page; elsewhere it shows what the root record
 * holds as last published (`publish_pool_supply_v4`, which the keeper sends),
 * and a page with neither reads as not readable here.
 *
 * With PAGE it grows that page by SLOTS slots (80 unless given) with
 * `grow_pool_page_v4`, paid by the exchange, as the admin. The call is
 * simulated first and a refusal stops the run with the program's error, in a
 * dry run as well; it sends only with APPLY=yes, then reads the page again
 * where it can.
 *
 * The Makefile is the way in (`make local-pool-pages`,
 * `make rehearsal-pool-pages`, `make mainnet-pool-pages`).
 */
import {
  AddressesV4,
  InstructionsV4,
  POOL_PAGE_NUMBERS,
  decodeRoot4,
} from "../sdk/dist/index.js";
import { rollupIsRunBy, run, sendingAs, type Target } from "./deployment";
import { DRY_RUN_LINE, adminSigner } from "./administering";
import { shown } from "./leaving";
import { exchangeInRollup } from "./market";
import {
  growRequest,
  pageLine,
  pageSupply,
  publishedSupply,
} from "./pool-supply";
import { deployedAsBuilt } from "./program";
import { send, simulatedError } from "./sending";

/** Page `page`'s supply from the page where the network serves it, else as the root record last published it. */
async function supplyOf(on: Target, page: number) {
  const next = new AddressesV4(on.instructions.programId);
  const account = await on.rollup.getAccountInfo(next.poolPage(page));
  const read = pageSupply(page, account?.data ?? null);
  if (read !== null) return read;
  const root = await on.rollup.getAccountInfo(next.root4);
  return publishedSupply(page, root ? decodeRoot4(root.data) : null);
}

run(async (on) => {
  const request = growRequest(process.env);
  if (on.profile === "mainnet") await deployedAsBuilt(on);
  await rollupIsRunBy(on);

  shown("network", `${on.network}, program ${on.instructions.programId}`);
  for (const page of POOL_PAGE_NUMBERS) {
    shown("pool", pageLine(page, await supplyOf(on, page)));
  }
  if (request.page === null) return;

  const admin = adminSigner(on, (await exchangeInRollup(on)).admin);
  const connection = await sendingAs(on, admin);
  const growing = new InstructionsV4(on.instructions.programId).growPoolPage(
    admin.publicKey,
    request.page,
    request.slots,
  );
  const refusal = await simulatedError(connection, [growing], admin);
  if (refusal) {
    throw new Error(
      `The program refuses to grow page ${request.page} by ${request.slots} slots: ${refusal}. Nothing was sent.`,
    );
  }
  shown(
    "grow",
    `page ${request.page} by ${request.slots} slots, paid by the exchange`,
  );
  if (!request.apply) {
    console.log(DRY_RUN_LINE);
    return;
  }
  shown("signature", await send(connection, growing, admin));
  shown("pool", pageLine(request.page, await supplyOf(on, request.page)));
});
