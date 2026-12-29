/**
 * Moves the exchange from the current layout to the next one, under a pause:
 * freezes it, creates and sizes every account the next layout reads, drops
 * every take profit and stop loss of the current layout, counts every seat,
 * writes the custody meter from the count, then switches. Before it asks for
 * the pause or sends the freeze, and again before the meter step, it reads
 * every address the move still creates, on Solana and in the rollup, the
 * permission of each sealed account included, and stops, naming each, while
 * any already holds lamports or data: the rollup would refuse to create there.
 *
 *   [APPLY=yes] [ACTIVATE=yes | ABORT=yes | CLOSE=yes] [CAP=<atoms>]
 *   [COUNT_SEATS=<seats a census call, 1024>]
 *
 * `freeze_v4` needs the exchange paused (`make mainnet-pause APPLY=yes`) and
 * stamps the frozen layout: from there no trader, keeper or admin call changes
 * anything until the switch or an abort. Every step after it is the admin's
 * alone and safe to send again, and the program keeps a record of what is done,
 * so a run that stops half way resumes where the record stands. The meter step
 * needs CAP, the most the meter books, at least what the census found; no
 * Makefile target changes it after the switch.
 *
 * The command shows where the move stands and the instruction it would send
 * next, and without APPLY=yes it loads no key and sends nothing. With it, it
 * runs every step up to the switch and stops. A census call that is refused is
 * sent again one seat at a time until the seat it stops on is named, with the
 * program's error. The run that builds stops at the decide step with the
 * custody balance read then, and the switch needs a later run with
 * ACTIVATE=yes as well, which is refused unless that run starts frozen with
 * every step done: it is the point of no return, after which there is no
 * abort. A switch refused because the cursor is not the one the meter step
 * writes sends the meter step again (it needs CAP) and then the switch. No
 * sweep or refund of the deposit inbox stops the move; the run shows where the
 * cursor starts before the freeze, the meter step and the switch. On the
 * current layout the run checks what the freeze checks, as the preflight
 * (`make next-layout-preflight`) does, and asks for the pause only when the
 * pause is all the freeze waits for. ABORT=yes with
 * APPLY=yes gives back the current layout, still paused, at any point before
 * the switch, and without APPLY=yes shows the abort it would send. After it,
 * CLOSE=yes lists every account the move created that the rollup still holds,
 * and with APPLY=yes closes each, its rent back to the exchange; a later
 * freeze creates them again.
 * docs/LAUNCH.md is the runbook.
 *
 * The Makefile is the way in (`make rehearsal-next-layout`,
 * `make mainnet-next-layout`).
 */
import {
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  InboxInstructionsV4,
  LAYOUT_FROZEN,
  MigrationInstructionsV4,
  decodeInbox,
  decodeMigration,
  perpMarketIdsOf,
  type CustodyToken,
  type Exchange,
  type MigrationState,
  type MovedKind,
} from "../sdk/dist/index.js";
import type {
  Connection,
  Keypair,
  TransactionInstruction,
} from "@solana/web3.js";
import { rollupIsRunBy, run, sendingAs } from "./deployment";
import { DRY_RUN_LINE, adminSigner } from "./administering";
import { shown } from "./leaving";
import { exchangeInRollup } from "./market";
import {
  activateRefusal,
  censusCallSize,
  cursorStartText,
  freezeFacts,
  freezeRefusals,
  instructionLines,
  moveText,
  movedAccounts,
  movedName,
  nextLayoutRequest,
  nextMove,
  squatted,
  toCreate,
  type NextLayoutRequest,
} from "./next-layouting";
import {
  built,
  progressText,
  stepsToSwitch,
  type StepsContext,
  type StepsIo,
} from "./next-layout-steps";
import { deployedAsBuilt } from "./program";
import { send, until, withFullBudget } from "./sending";
import type { Target } from "./deployment";

async function recordNow(
  on: Target,
  moves: MigrationInstructionsV4,
): Promise<MigrationState | null> {
  const account = await on.rollup.getAccountInfo(moves.migration);
  return account ? decodeMigration(account.data) : null;
}

const collateralOf = (exchange: Exchange): CustodyToken => {
  const token = exchange.tokens[exchange.collateralToken];
  return { mint: token.mint, custodyNonce: token.custodyNonce };
};

/** The market ids below 8 that hold a market account. */
async function createdMarkets(on: Target): Promise<number[]> {
  const ids = Array.from({ length: 8 }, (_, id) => id);
  const accounts = await Promise.all(
    ids.map((id) =>
      on.rollup.getAccountInfo(on.instructions.addresses.market(id)),
    ),
  );
  return ids.filter((_, nth) => accounts[nth] !== null);
}

/**
 * The collateral custody balance as the rollup serves it now, for the decide
 * step: the figure from before the window is stale. A rollup that does not
 * serve the custody account says so, and the meter step's own check, which
 * refused a balance below what it books, is the comparison.
 */
async function custodyNow(on: Target, token: CustodyToken): Promise<string> {
  const balance = await on.rollup
    .getTokenAccountBalance(on.instructions.addresses.custody(token))
    .catch(() => null);
  return balance === null
    ? "not readable here: the meter step read it and refused a balance below what it books"
    : `${balance.value.amount} atoms, read now`;
}

/**
 * Shows where the deposit cursor starts for the inbox on Solana as it stands
 * (`cursorStartText`). No sweep or refund stops the move; records bound for
 * credit that left the ring are named, for the skip after the switch.
 */
async function showInbox(on: Target): Promise<void> {
  const account = await on.solana.getAccountInfo(
    new InboxInstructionsV4(on.instructions.programId).inbox,
  );
  shown(
    "inbox",
    cursorStartText(account === null ? null : decodeInbox(account.data)),
  );
}

/**
 * Refuses unless `freeze_v4` would pass for the exchange and its ledger as the
 * rollup serves them (`freezeRefusals`). A freeze that only waits for the pause
 * asks for it; one that would be refused for anything else says why and asks
 * for no pause.
 */
async function freezeWouldPass(on: Target, exchange: Exchange): Promise<void> {
  const ledger = await on.rollup.getAccountInfo(
    on.instructions.addresses.ledger,
  );
  const refusals = freezeRefusals(freezeFacts(exchange, ledger?.data ?? null));
  if (refusals.length === 0) return;
  if (refusals.length === 1 && !exchange.paused) {
    throw new Error(`${refusals[0]}. Nothing was sent.`);
  }
  throw new Error(
    `The freeze would be refused: ${refusals.join("; ")}. Do not pause for the move until it would pass. Nothing was sent.`,
  );
}

/**
 * Refuses while an address the move creates already holds lamports or data on Solana or
 * in the rollup (`squatted`): the step that creates there would be refused after the
 * freeze, with the exchange paused until an abort. Read on the current layout, before
 * the pause is asked for and before the freeze is sent.
 */
async function nothingHeld(
  on: Target,
  moves: MigrationInstructionsV4,
  exchange: Exchange,
): Promise<void> {
  const created = toCreate(moves, perpMarketIdsOf(exchange), null);
  const held = await squatted(created, on.solana, on.rollup);
  if (held.length > 0) {
    throw new Error(
      `${held.join("; ")}: the step that creates there would be refused after the freeze, since the rollup creates no account where anything is held and nothing in it clears one. Do not pause for the move, and unpause if it was paused for it. Nothing was sent.`,
    );
  }
  shown(
    "addresses",
    `the ${created.length} the move creates, read on Solana and in the rollup: none holds anything but the move's own account`,
  );
}

/**
 * After an abort, on the current layout: lists every account the move created that the
 * rollup still holds, and with `apply` closes each, its rent back to the exchange.
 */
async function closeMoved(
  on: Target,
  moves: MigrationInstructionsV4,
  exchange: Exchange,
  apply: boolean,
): Promise<void> {
  const held: [MovedKind, number][] = [];
  for (const [kind, id] of movedAccounts(perpMarketIdsOf(exchange))) {
    if (await on.rollup.getAccountInfo(moves.movedAccount(kind, id))) {
      held.push([kind, id]);
    }
  }
  shown(
    "moved accounts",
    held.length === 0
      ? "none: nothing to close"
      : held.map(movedName).join(", "),
  );
  if (held.length === 0) return;
  if (!apply) {
    wouldSend(moves.closeMovedAccount(exchange.admin, ...held[0]));
    return;
  }
  const admin = adminSigner(on, exchange.admin);
  const connection = await sendingAs(on, admin);
  for (const account of held) {
    shown(
      `close ${movedName(account)}`,
      await send(
        connection,
        moves.closeMovedAccount(admin.publicKey, ...account),
        admin,
      ),
    );
  }
}

/** A dry run's last lines: the instruction it would send, as the exchange's admin, and nothing sent. */
function wouldSend(instruction: TransactionInstruction) {
  for (const line of instructionLines(instruction)) shown("would send", line);
  console.log(DRY_RUN_LINE);
}

/** What one run sends with: the admin, its connection and the move's builders, with the request and what the move reads. */
type Sending = {
  on: Target;
  admin: Keypair;
  connection: Connection;
  moves: MigrationInstructionsV4;
  request: NextLayoutRequest;
  context: StepsContext;
};

/** The step loop's way to the rollup: every call sent as the admin with the full compute budget. */
const sendingIo = ({
  on,
  admin,
  connection,
  moves,
  context,
}: Sending): StepsIo => ({
  send: (_, instruction) =>
    send(connection, withFullBudget(instruction), admin),
  record: () => recordNow(on, moves),
  switched: async () =>
    (await exchangeInRollup(on)).layout === EXCHANGE_LAYOUT_NEXT,
  showInbox: () => showInbox(on),
  custodyNow: () => custodyNow(on, context.token),
  chains: { solana: on.solana, rollup: on.rollup },
});

/**
 * The run on the current layout: CLOSE=yes, or the check of what the freeze
 * checks and the freeze it would send. Resolves to whether the run ends here,
 * which it does unless the freeze is to be sent.
 */
async function onCurrentLayout(
  on: Target,
  moves: MigrationInstructionsV4,
  exchange: Exchange,
  request: NextLayoutRequest,
): Promise<boolean> {
  if (request.close) {
    await closeMoved(on, moves, exchange, request.apply);
    return true;
  }
  if (request.abort) {
    throw new Error(
      "The exchange is not frozen: there is nothing to abort. Nothing was sent.",
    );
  }
  if (request.activate) throw new Error(activateRefusal(false, null) ?? "");
  await nothingHeld(on, moves, exchange);
  await freezeWouldPass(on, exchange);
  shown("layout", "current, paused");
  await showInbox(on);
  shown("next", "freeze, then every step of the move up to the switch");
  if (request.apply) return false;
  wouldSend(moves.freeze(exchange.admin));
  return true;
}

/** The dry run of a frozen exchange: where the record stands and the call it would send next. */
async function showFrozen(
  on: Target,
  moves: MigrationInstructionsV4,
  exchange: Exchange,
  request: NextLayoutRequest,
  context: StepsContext,
): Promise<void> {
  const state = await until(() => recordNow(on, moves), "the move's record");
  shown("layout", "frozen");
  shown("record", progressText(state));
  if (request.abort) {
    shown(
      "next",
      "abort_migration_v4: back to the current layout, still paused",
    );
    wouldSend(moves.abort(exchange.admin));
    return;
  }
  const move = nextMove(state);
  shown("next", moveText(move));
  const census = censusCallSize(state.counted, request.countPerCall, 0);
  wouldSend(
    built(
      move,
      { admin: exchange.admin, moves, request, context },
      state,
      census,
    ),
  );
}

/** Sends `freeze_v4` and waits for the exchange to read back the frozen layout. */
async function frozen({ on, admin, connection, moves }: Sending) {
  shown(
    "freeze_v4",
    await send(connection, moves.freeze(admin.publicKey), admin),
  );
  return until(async () => {
    const now = await exchangeInRollup(on);
    return now.layout === LAYOUT_FROZEN ? now : null;
  }, "the exchange to read back the frozen layout");
}

/** Sends `abort_migration_v4` and waits for the exchange to read back the current layout. */
async function aborted({ on, admin, connection, moves }: Sending) {
  shown(
    "abort_migration_v4",
    await send(connection, moves.abort(admin.publicKey), admin),
  );
  await until(
    async () => (await exchangeInRollup(on)).layout === EXCHANGE_LAYOUT,
    "the exchange to read back the current layout",
  );
  shown(
    "layout",
    "current, still paused. Every account the steps created is kept; the take profits and stop losses dropped stay dropped.",
  );
}

run(async (on) => {
  if (on.profile !== "mainnet") {
    throw new Error(
      "Only the mainnet profile's exchange is moved from here. Nothing was sent.",
    );
  }
  const request = nextLayoutRequest(process.env);
  await deployedAsBuilt(on);
  await rollupIsRunBy(on);
  const moves = new MigrationInstructionsV4(on.instructions.programId);
  const exchange = await exchangeInRollup(on);
  shown("network", `${on.network}, program ${on.instructions.programId}`);

  if (request.close && exchange.layout !== EXCHANGE_LAYOUT) {
    throw new Error(
      "CLOSE=yes runs only on the current layout, after an abort: the move or the next layout uses these accounts. Nothing was sent.",
    );
  }
  if (exchange.layout === EXCHANGE_LAYOUT_NEXT) {
    shown("layout", "the next layout is active. Nothing to do.");
    return;
  }
  if (exchange.layout === EXCHANGE_LAYOUT) {
    if (await onCurrentLayout(on, moves, exchange, request)) return;
  } else if (exchange.layout !== LAYOUT_FROZEN) {
    throw new Error(
      `The exchange's layout is ${exchange.layout.toString(16)}, which this command does not move. Nothing was sent.`,
    );
  }

  const context: StepsContext = {
    created: await createdMarkets(on),
    token: collateralOf(exchange),
  };
  if (exchange.layout === LAYOUT_FROZEN && !request.apply) {
    await showFrozen(on, moves, exchange, request, context);
    return;
  }

  const admin = adminSigner(on, exchange.admin);
  const connection = await sendingAs(on, admin);
  const sending: Sending = { on, admin, connection, moves, request, context };
  if (exchange.layout === EXCHANGE_LAYOUT) await frozen(sending);

  const state = await until(() => recordNow(on, moves), "the move's record");
  shown("layout", "frozen");
  shown("record", progressText(state));
  if (request.activate) {
    const refusal = activateRefusal(true, nextMove(state));
    if (refusal) throw new Error(refusal);
  }
  if (request.abort) {
    await aborted(sending);
    return;
  }
  await stepsToSwitch(
    {
      admin: admin.publicKey,
      moves,
      request,
      context,
      io: sendingIo(sending),
    },
    state,
  );
});
