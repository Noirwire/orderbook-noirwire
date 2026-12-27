/**
 * Reads, and only reads, whether the move to the next layout can start on the
 * exchange of `PROGRAM_ID` behind `RPC`, the rollup endpoint: its layout word,
 * pause, seat capacity, the seats in use, its perp markets and the heap each
 * needs, and the ledger's header where the endpoint serves the sealed ledger.
 * With `SOLANA_RPC` it reads the deposit inbox on Solana too and says where
 * the deposit cursor will start. It loads no key and sends nothing. It ends
 * with the verdict, and fails when the freeze would be refused.
 *
 * The Makefile is the way in (`make next-layout-preflight`).
 */
import { Connection, PublicKey } from "@solana/web3.js";
import {
  HEAP_ENTRIES_PER_SEAT,
  InboxInstructionsV4,
  Instructions,
  decodeExchange,
  decodeInbox,
  migrationCalls,
} from "../sdk/dist/index.js";
import { shown } from "./leaving";
import {
  cursorStartText,
  freezeFacts,
  freezeRefusals,
  idsOf,
} from "./next-layouting";

const layoutText = (word: number) =>
  `${word.toString(16)} (${Buffer.from(new Uint32Array([word]).buffer).toString("latin1")})`;

async function preflight(): Promise<boolean> {
  const rpc = process.env.RPC;
  if (!rpc || !process.env.PROGRAM_ID) {
    throw new Error("Set RPC, the rollup endpoint, and PROGRAM_ID.");
  }
  const instructions = new Instructions(new PublicKey(process.env.PROGRAM_ID));
  const rollup = new Connection(rpc, "confirmed");
  const account = await rollup.getAccountInfo(instructions.addresses.exchange);
  if (account === null) throw new Error("No exchange at that program here.");
  const exchange = decodeExchange(account.data);
  const ledgerAccount = await rollup.getAccountInfo(
    instructions.addresses.ledger,
  );
  const facts = freezeFacts(exchange, ledgerAccount?.data ?? null);
  const { ledger } = facts;
  const perps = idsOf(exchange.perpMarkets);
  shown("program", instructions.programId.toBase58());
  shown("layout", layoutText(exchange.layout));
  shown("paused", exchange.paused ? "yes" : "no");
  shown("seat capacity", String(exchange.seatCapacity));
  shown(
    "seats in use",
    ledger === null
      ? "not readable here: the ledger is sealed, and this endpoint does not serve it"
      : `${ledger.openSeats - 2} of ${ledger.seats}`,
  );
  shown(
    "sweep",
    ledger === null
      ? "not readable here"
      : ledger.reconcileCursor === 0
        ? "none under way"
        : `under way at seat ${ledger.reconcileCursor}`,
  );
  shown("perp markets", perps.length === 0 ? "none" : perps.join(", "));
  if (exchange.seatCapacity !== null && perps.length > 0) {
    const seats = exchange.seatCapacity;
    shown(
      "heaps",
      `${seats * HEAP_ENTRIES_PER_SEAT} entries each, two a seat, in ${migrationCalls(seats).heap} heap steps a market`,
    );
  }
  if (process.env.SOLANA_RPC) {
    const solana = new Connection(process.env.SOLANA_RPC, "confirmed");
    const inbox = await solana.getAccountInfo(
      new InboxInstructionsV4(instructions.programId).inbox,
    );
    shown(
      "inbox",
      cursorStartText(inbox === null ? null : decodeInbox(inbox.data)),
    );
  }
  const refusals = freezeRefusals(facts);
  for (const refusal of refusals) shown("refused", refusal);
  shown(
    "verdict",
    refusals.length === 0
      ? "the move can start: nothing read here stops the freeze"
      : "the move cannot start yet",
  );
  shown("sent", "nothing");
  return refusals.length === 0;
}

preflight()
  .then((canStart) => process.exit(canStart ? 0 : 1))
  .catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  });
