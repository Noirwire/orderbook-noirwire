/**
 * Grows the ledger the order book's set-up leaves, 2,048 seats, in place to 8,192, the
 * size the live exchange holds, so the move that runs next (`./migration`) freezes,
 * builds, counts and switches a ledger of that size (`make test-migration-8192`).
 */
import { expect } from "chai";
import { extendLedgerTo } from "../../sdk/dist/index.js";
import { PROGRAM_ID, admin, ledgerThroughThePort, rollup } from "../support";

export const LIVE_SEATS = 8_192;

describe("the ledger at the live exchange's size", () => {
  it(`grows in place from 2,048 to ${LIVE_SEATS} seats before the move`, async () => {
    expect(
      await extendLedgerTo(rollup, admin, LIVE_SEATS, PROGRAM_ID),
    ).to.equal(LIVE_SEATS);
    expect((await ledgerThroughThePort()).seats).to.have.length(LIVE_SEATS);
  });
});
