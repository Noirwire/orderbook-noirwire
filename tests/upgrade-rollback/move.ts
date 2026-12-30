/**
 * The move to the next layout as the runbook runs it: the freeze, then the move
 * tool's own step loop (`stepsToSwitch`, the one `make mainnet-next-layout`
 * runs) up to its decide step, or through the switch; the abort; and, after it,
 * every account the move created closed with its rent back (`CLOSE=yes`).
 */
import { expect } from "chai";
import {
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT_NEXT,
  MigrationInstructionsV4,
  decodeExchange,
  decodeMigration,
  type MigrationState,
} from "../../sdk/dist/index.js";
import { stepsToSwitch, type StepsIo } from "../../ops/next-layout-steps";
import { movedAccounts } from "../../ops/next-layouting";
import {
  PROGRAM_ID,
  addresses,
  admin,
  balanceOf,
  rollup,
  send,
  solana,
  throughThePort,
} from "../support";
import { PERP, custodyOf, mints } from "../orderbook/world";

/** The most the meter books on the local network. */
const CAP = 1n << 60n;
/** Seats a census call reads: half the most, so the census leaves compute to spare on a test build. */
const COUNT = COUNT_SEATS_PER_CALL / 2;
/** The one market the exchange has. */
const MARKETS = [PERP];

export const moves = new MigrationInstructionsV4(PROGRAM_ID);

const token = () => custodyOf(mints.nUSD);

export const record = async (): Promise<MigrationState> =>
  decodeMigration(await throughThePort(moves.migration));

export const layout = async (): Promise<number> =>
  decodeExchange(await throughThePort(addresses.exchange)).layout;

/** Runs the move from its record as the admin: to the decide step, or with `activate` through the switch. */
export async function moved(activate: boolean): Promise<void> {
  const io: StepsIo = {
    send: (_move, built) => send(rollup, built, admin),
    record,
    switched: async () => (await layout()) === EXCHANGE_LAYOUT_NEXT,
    showInbox: async () => {},
    custodyNow: async () =>
      `${await balanceOf(addresses.custody(token()))} atoms, read now`,
    chains: { solana, rollup },
  };
  await stepsToSwitch(
    {
      admin: admin.publicKey,
      moves,
      request: { activate, cap: CAP, countPerCall: COUNT },
      context: { created: MARKETS, token: token() },
      io,
    },
    await record(),
  );
}

/** How many of the accounts the move can create the rollup holds now. */
export async function movedAccountsHeld(): Promise<number> {
  const held = await Promise.all(
    movedAccounts(MARKETS).map(([kind, id]) =>
      rollup.getAccountInfo(moves.movedAccount(kind, id)),
    ),
  );
  return held.filter((account) => account !== null).length;
}

/**
 * Closes, as the admin, every account the move created, the way `CLOSE=yes`
 * does after an abort, and checks the exchange got at least their rent back.
 */
export async function movedAccountsClosed(): Promise<void> {
  const float = () => rollup.getBalance(addresses.exchange);
  const before = await float();
  let rent = 0;
  for (const [kind, id] of movedAccounts(MARKETS)) {
    const held = await rollup.getAccountInfo(moves.movedAccount(kind, id));
    if (held === null) continue;
    rent += held.lamports;
    await send(
      rollup,
      moves.closeMovedAccount(admin.publicKey, kind, id),
      admin,
    );
  }
  expect(rent, "the move had created accounts to close").to.be.greaterThan(0);
  expect((await float()) - before, "their rent came back").to.be.at.least(rent);
}
