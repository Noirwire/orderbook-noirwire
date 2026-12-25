/**
 * Moves the exchange from the current layout to the next one, under a pause:
 * freezes it, drops every take profit and stop loss of the current layout,
 * creates and sizes every account the next layout reads, counts every seat,
 * writes the custody meter from the count, then switches.
 *
 *   [APPLY=yes] [ACTIVATE=yes | ABORT=yes] [CAP=<atoms>]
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
 * writes sends the meter step again (it needs CAP) and then the switch. An
 * inbox that released a record refuses the meter step and the switch with
 * `MigrationInboxReleased`, and the way on is the abort, so the run that
 * would freeze reads the inbox on Solana first and refuses, with nothing
 * sent, when it has released a record. ABORT=yes with
 * APPLY=yes gives back the current layout, still paused, at any point before
 * the switch, and without APPLY=yes shows the abort it would send.
 * docs/LAUNCH.md is the runbook.
 *
 * The Makefile is the way in (`make rehearsal-next-layout`,
 * `make mainnet-next-layout`).
 */
import {
  ASSET_CLASS,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  InboxInstructionsV4,
  LAYOUT_FROZEN,
  MigrationInstructionsV4,
  decodeInbox,
  decodeMigration,
  launchExtSettings,
  migrationCalls,
  type CustodyToken,
  type Exchange,
  type MigrationState,
} from "../sdk/dist/index.js";
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import { rollupIsRunBy, run, sendingAs } from "./deployment";
import { DRY_RUN_LINE, adminSigner } from "./administering";
import { shown } from "./leaving";
import { exchangeInRollup } from "./market";
import {
  activateRefusal,
  censusCallSize,
  idsOf,
  instructionLines,
  moveText,
  nextLayoutRequest,
  nextMove,
  recordShows,
  refusalText,
  type Move,
  type NextLayoutRequest,
} from "./next-layouting";
import { deployedAsBuilt } from "./program";
import { send, until, withFullBudget } from "./sending";
import { errorCode } from "./upkeep";
import type { Target } from "./deployment";

/** Calls past the move's own count before the run stops as stuck. */
const SPARE_CALLS = 16;
/** `MigrationInboxMoved`: the switch found a cursor other than the one the meter step writes. */
const INBOX_MOVED = 6293;

async function recordNow(
  on: Target,
  moves: MigrationInstructionsV4,
): Promise<MigrationState | null> {
  const account = await on.rollup.getAccountInfo(moves.migration);
  return account ? decodeMigration(account.data) : null;
}

const progressText = (state: MigrationState) =>
  `freeze ${state.freezes}; triggers cleared on ${idsOf(state.cleared).length} of ${idsOf(state.perps).length} perp markets; census at seat ${state.counted} of ${state.seats}${state.finished ? ", ended" : ""}; booked ${state.booked}`;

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

type Context = { created: number[]; token: CustodyToken };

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
 * Refuses the freeze when the deposit inbox on Solana has released a record: the
 * meter step and the switch would then refuse with `MigrationInboxReleased`, and
 * the move could only be aborted. An inbox not yet created has released nothing.
 */
async function inboxUnreleased(on: Target): Promise<void> {
  const account = await on.solana.getAccountInfo(
    new InboxInstructionsV4(on.instructions.programId).inbox,
  );
  if (account === null) return;
  const { released } = decodeInbox(account.data);
  if (released !== 0n) {
    throw new Error(
      `The deposit inbox has released ${released} records (a sweep or a refund ran), so the meter step and the switch would refuse with MigrationInboxReleased and the move could only be aborted. Do not freeze. Nothing was sent.`,
    );
  }
  shown("inbox", "no record released");
}

/** Says what the meter step needs, and refuses it without CAP. */
function capFor(request: NextLayoutRequest, state: MigrationState): bigint {
  shown(
    "cap",
    `the census found ${state.booked} atoms booked. CAP is the most the meter books after the switch, and no Makefile target changes it then: leave room for the deposits to come.`,
  );
  if (request.cap === null) {
    throw new Error(
      `Set CAP, at least ${state.booked}, for the meter step. Nothing more was sent.`,
    );
  }
  return request.cap;
}

function built(
  move: Move,
  admin: PublicKey,
  moves: MigrationInstructionsV4,
  request: NextLayoutRequest,
  state: MigrationState,
  context: Context,
  census: number,
): TransactionInstruction {
  switch (move.step) {
    case "clear_triggers_v4":
      return moves.clearTriggers(admin, move.marketId);
    case "migrate_root_v4":
      return moves.migrateRoot(admin, context.created);
    case "migrate_risk_page_v4":
      return moves.migrateRiskPage(admin, move.page);
    case "migrate_pool_page_v4":
      return moves.migratePoolPage(admin, move.page);
    case "migrate_sidecar_v4":
      return moves.migrateSidecar(admin);
    case "migrate_heap_v4":
      return moves.migrateHeap(admin, move.marketId);
    case "migrate_market_ext_v4":
      return moves.migrateMarketExt(
        admin,
        move.marketId,
        launchExtSettings(ASSET_CLASS.crypto),
      );
    case "count_seats_v4":
      return moves.countSeats(admin, census, idsOf(state.perps));
    case "migrate_meter_v4":
      return moves.migrateMeter(admin, capFor(request, state), context.token);
    case "activate_layout_v4":
      return moves.activate(admin, context.token);
  }
}

/** A dry run's last lines: the instruction it would send, as the exchange's admin, and nothing sent. */
function wouldSend(instruction: TransactionInstruction) {
  for (const line of instructionLines(instruction)) shown("would send", line);
  console.log(DRY_RUN_LINE);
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
  let exchange = await exchangeInRollup(on);
  shown("network", `${on.network}, program ${on.instructions.programId}`);

  if (exchange.layout === EXCHANGE_LAYOUT_NEXT) {
    shown("layout", "the next layout is active. Nothing to do.");
    return;
  }
  if (exchange.layout === EXCHANGE_LAYOUT) {
    if (request.abort) {
      throw new Error(
        "The exchange is not frozen: there is nothing to abort. Nothing was sent.",
      );
    }
    if (request.activate) throw new Error(activateRefusal(false, null) ?? "");
    if (!exchange.paused) {
      throw new Error(
        "The exchange is not paused: pause it first (make mainnet-pause APPLY=yes). Nothing was sent.",
      );
    }
    shown("layout", "current, paused");
    await inboxUnreleased(on);
    shown("next", "freeze, then every step of the move up to the switch");
    if (!request.apply) {
      wouldSend(moves.freeze(exchange.admin));
      return;
    }
  } else if (exchange.layout !== LAYOUT_FROZEN) {
    throw new Error(
      `The exchange's layout is ${exchange.layout.toString(16)}, which this command does not move. Nothing was sent.`,
    );
  }

  const context: Context = {
    created: await createdMarkets(on),
    token: collateralOf(exchange),
  };
  if (exchange.layout === LAYOUT_FROZEN && !request.apply) {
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
      built(move, exchange.admin, moves, request, state, context, census),
    );
    return;
  }

  const admin = adminSigner(on, exchange.admin);
  const connection = await sendingAs(on, admin);
  if (exchange.layout === EXCHANGE_LAYOUT) {
    shown(
      "freeze_v4",
      await send(connection, moves.freeze(admin.publicKey), admin),
    );
    exchange = await until(async () => {
      const now = await exchangeInRollup(on);
      return now.layout === LAYOUT_FROZEN ? now : null;
    }, "the exchange to read back the frozen layout");
  }

  let state = await until(() => recordNow(on, moves), "the move's record");
  shown("layout", "frozen");
  shown("record", progressText(state));
  if (request.activate) {
    const refusal = activateRefusal(true, nextMove(state));
    if (refusal) throw new Error(refusal);
  }

  if (request.abort) {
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
    return;
  }

  const calls = migrationCalls(state.seats);
  const perps = idsOf(state.perps).length;
  const most =
    11 +
    perps * calls.clear +
    8 * calls.poolPage +
    calls.sidecar +
    perps * (calls.heap + 1) +
    Math.ceil(state.seats / request.countPerCall) +
    request.countPerCall +
    SPARE_CALLS;
  let narrowedUntil = 0;
  for (let call = 0; call < most; call += 1) {
    const move = nextMove(state);
    if (move.step === "activate_layout_v4" && !request.activate) {
      shown("custody", await custodyNow(on, context.token));
      shown(
        "decide",
        `the meter books ${state.booked} atoms. Compare it with the custody balance above, read now; if anything is not as expected, abort (ABORT=yes).`,
      );
      shown(
        "switch",
        "every step is done. Switch with APPLY=yes ACTIVATE=yes: it is the point of no return.",
      );
      return;
    }
    const census = censusCallSize(
      state.counted,
      request.countPerCall,
      narrowedUntil,
    );
    const instruction = built(
      move,
      admin.publicKey,
      moves,
      request,
      state,
      context,
      census,
    );
    let signature: string;
    try {
      signature = await send(connection, withFullBudget(instruction), admin);
    } catch (error) {
      const code = errorCode(
        error instanceof Error ? error.message : String(error),
      );
      if (move.step === "activate_layout_v4" && code === INBOX_MOVED) {
        shown(
          "inbox",
          "the cursor is not the one the meter step writes: writing it again",
        );
        shown(
          "migrate_meter_v4",
          await send(
            connection,
            withFullBudget(
              moves.migrateMeter(
                admin.publicKey,
                capFor(request, state),
                context.token,
              ),
            ),
            admin,
          ),
        );
        continue;
      }
      if (move.step !== "count_seats_v4") throw error;
      const refusal = refusalText(code);
      if (census === 1) {
        throw new Error(
          `The census stops on seat ${state.counted}: ${refusal}. docs/LAUNCH.md says what to do for it. Nothing more was sent.`,
        );
      }
      narrowedUntil = state.counted + census;
      shown(
        "census",
        `the ${census} seats from seat ${state.counted} were refused with ${refusal}: reading them one at a time to name the seat`,
      );
      continue;
    }
    shown(moveText(move), signature);
    if (move.step === "activate_layout_v4") {
      await until(
        async () =>
          (await exchangeInRollup(on)).layout === EXCHANGE_LAYOUT_NEXT,
        "the exchange to read back the next layout",
      );
      shown(
        "layout",
        "the next layout is active, paused, every feature bit off. There is no abort from here: grow the pool pages next (make mainnet-pool-pages).",
      );
      return;
    }
    const before = state;
    state = await until(async () => {
      const now = await recordNow(on, moves);
      return now !== null && recordShows(move, before, now) ? now : null;
    }, "the record to read back the step");
    shown("record", progressText(state));
  }
  throw new Error(
    `The move did not reach the switch in ${most} calls; run again to resume from the record.`,
  );
});
