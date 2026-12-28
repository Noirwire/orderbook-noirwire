/**
 * Shows the next layout's eight pool pages, and grows one:
 *
 *   [PAGE=<1 to 8> [SLOTS=<1 to 80> | TO_SLOTS=<capacity>] [APPLY=yes]]
 *
 * Without PAGE it prints each page's free slots above its reserve and sends
 * nothing; a page whose supply is under 30 percent of its slots says to grow
 * it. A page is sealed, so only a network whose port serves it (the local
 * one) shows its supply from the page; elsewhere it shows what the root record
 * holds as last published (`publish_pool_supply_v4`, which the keeper sends):
 * the page's capacity and whether it runs low, which it says until the page
 * grows, and no count of free slots. A page with neither reads as not readable
 * here.
 *
 * With PAGE it grows that page by SLOTS slots (80 unless given), or up to
 * TO_SLOTS slots 80 a call, with `grow_pool_page_v4`, paid by the exchange, as
 * the admin. Without APPLY=yes it says what it would grow, loads no key and
 * sends nothing. With it, before each call it publishes the pages' supply
 * (`publish_pool_supply_v4`) and reads the page's capacity, so TO_SLOTS grows
 * only what is left and a run stopped half way is sent again safely; each call
 * is simulated first, a refusal stops the run with the program's error, and
 * the capacity is read back after it.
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
  growthSteps,
  pageLine,
  pageSupply,
  publishedSupply,
} from "./pool-supply";
import { deployedAsBuilt } from "./program";
import { send, simulatedError, until } from "./sending";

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
  const page = request.page;
  const next = new InstructionsV4(on.instructions.programId);
  shown(
    "grow",
    request.toSlots === undefined
      ? `page ${page} by ${request.slots} slots, paid by the exchange`
      : `page ${page} up to ${request.toSlots} slots, ${request.slots} a call, paid by the exchange; the page's capacity is read before each call, so a run stopped half way is sent again`,
  );
  if (!request.apply) {
    console.log(DRY_RUN_LINE);
    return;
  }

  const admin = adminSigner(on, (await exchangeInRollup(on)).admin);
  const connection = await sendingAs(on, admin);
  const capacityNow = async () => {
    await send(connection, next.publishPoolSupply(), admin);
    return (await supplyOf(on, page))?.capacity ?? 0;
  };
  const steps =
    request.toSlots === undefined
      ? [request.slots]
      : growthSteps(await capacityNow(), request.toSlots);
  if (steps.length === 0) {
    shown("pool", `page ${page} holds ${request.toSlots} slots already`);
  }
  for (const slots of steps) {
    const before = await capacityNow();
    const growing = next.growPoolPage(admin.publicKey, page, slots);
    const refusal = await simulatedError(connection, [growing], admin);
    if (refusal) {
      throw new Error(
        `The program refuses to grow page ${page} by ${slots} slots: ${refusal}. Nothing more was sent.`,
      );
    }
    shown("signature", await send(connection, growing, admin));
    const grown = await until(
      async () => {
        const capacity = await capacityNow();
        return capacity >= before + slots ? capacity : null;
      },
      `page ${page} to read back ${before + slots} slots`,
    );
    shown("read back", `page ${page}: ${grown} slots`);
  }
  shown("pool", pageLine(page, await supplyOf(on, page)));
});
