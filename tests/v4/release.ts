/**
 * `release_empty_seats_v4` on the next layout (docs/next-layout/07-orders-seats-and-trader-calls.md,
 * 10.4). A seat the admin took for an owner by blocking it holds nothing, and while
 * blocked it is pinned, so a release passes it over; once unblocked anyone may give it
 * back. A count of 0 or past 2,048 is refused. One call over the whole table is measured,
 * and it keeps the vault's two seats and the house seat whatever they hold. Runs last, so
 * no later story's seat is given back under it.
 */
import { expect } from "chai";
import {
  RELEASE_SEATS_PER_CALL,
  VaultInstructionsV4,
  decodeRoot4,
  decodeVault,
} from "../../sdk/dist/index.js";
import {
  PROGRAM_ID,
  admin,
  computeUnits,
  ledgerThroughThePort,
  reportUnits,
  rollup,
  send,
  throughThePort,
} from "../support";
import { refuses, stranger } from "../orderbook/world";
import { openedOnNext } from "./seats";
import { next, nextAddresses } from "./tracer";

/** The seat state of an open seat. */
const OPEN = 1;

const releasing = (start: number, count: number) =>
  send(
    rollup,
    next.releaseEmptySeats(stranger.publicKey, start, count),
    stranger,
  );

const seatAt = async (index: number) =>
  (await ledgerThroughThePort()).seats[index];

describe("giving empty seats back on the next layout", () => {
  it("passes over a blocked empty seat, gives it back once unblocked, and keeps the vault's and the house's seats through a call over the whole table", async () => {
    const { trader } = await openedOnNext();
    const owner = trader.owner.publicKey;
    await send(
      rollup,
      next.setSeatAccess(admin.publicKey, owner, 0n, true),
      admin,
    );
    const { seats } = await ledgerThroughThePort();
    const index = seats.findIndex(
      (seat) => seat.status === OPEN && seat.owner.equals(owner),
    );
    expect(index, "the block took a seat").to.be.greaterThan(1);
    expect([seats[index].collateral, seats[index].blocked]).to.deep.equal([
      0n,
      true,
    ]);

    await releasing(index, 1);
    expect((await seatAt(index)).status, "a blocked seat is pinned").to.equal(
      OPEN,
    );
    await refuses(releasing(index, 0), "InvalidSettings", "a count of 0");
    await refuses(
      releasing(index, RELEASE_SEATS_PER_CALL + 1),
      "InvalidSettings",
      "a count past the most a call looks at",
    );

    await send(
      rollup,
      next.setSeatAccess(admin.publicKey, owner, 0n, false),
      admin,
    );
    const vault = decodeVault(
      await throughThePort(new VaultInstructionsV4(PROGRAM_ID).vault),
    );
    const { houseSeat } = decodeRoot4(
      await throughThePort(nextAddresses.root4),
    );
    const kept = [vault.seat, vault.escrowSeat, houseSeat].filter(
      (seat): seat is number => seat !== null,
    );
    const before = await ledgerThroughThePort();
    for (const seat of kept) {
      expect(before.seats[seat].status, `seat ${seat} open before`).to.equal(
        OPEN,
      );
    }

    const signature = await releasing(0, RELEASE_SEATS_PER_CALL);
    const units = await computeUnits(signature);
    reportUnits("release_empty_seats_v4", RELEASE_SEATS_PER_CALL, units);
    const after = await ledgerThroughThePort();
    expect(
      after.seats[index].status,
      "the unblocked seat is given back",
    ).to.not.equal(OPEN);
    for (const seat of kept) {
      expect(
        after.seats[seat].status,
        `seat ${seat} holding ${before.seats[seat].collateral}`,
      ).to.equal(OPEN);
    }
    expect(units, "within the 700,000 the contract allows").to.be.at.most(
      700_000,
    );
  });
});
