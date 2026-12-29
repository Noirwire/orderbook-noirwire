/**
 * The move's step loop, from a frozen exchange up to the switch, apart from
 * how its calls reach the rollup: `make mainnet-next-layout` sends them as the
 * admin, the rehearsal (`make rehearse-migration`) through the local network,
 * and both decide every call here.
 */
import {
  migrationCalls,
  type CustodyToken,
  type MigrationInstructionsV4,
  type MigrationState,
} from "../sdk/dist/index.js";
import type { PublicKey, TransactionInstruction } from "@solana/web3.js";
import { shown } from "./leaving";
import {
  censusCallSize,
  idsOf,
  moveInstruction,
  moveText,
  nextMove,
  recordShows,
  refusalText,
  squatted,
  toCreate,
  type AccountReads,
  type Move,
  type NextLayoutRequest,
} from "./next-layouting";
import { until } from "./sending";
import { errorCode } from "./upkeep";

/** Calls past the move's own count before the run stops as stuck. */
const SPARE_CALLS = 16;
/** `MigrationInboxMoved`: the switch found a cursor other than the one the meter step writes. */
const INBOX_MOVED = 6293;

/** What the move's calls read beside the record: the markets created and the collateral's custody. */
export type StepsContext = { created: number[]; token: CustodyToken };

/** How a run reaches the rollup. */
export type StepsIo = {
  /** Sends `instruction`, the call for `move`, as the admin; resolves to its signature. */
  send(move: Move, instruction: TransactionInstruction): Promise<string>;
  /** The move's record as the rollup serves it now, or null. */
  record(): Promise<MigrationState | null>;
  /** Whether the exchange reads back the next layout. */
  switched(): Promise<boolean>;
  /** Shows where the deposit cursor starts. */
  showInbox(): Promise<void>;
  /** The collateral custody balance as the rollup serves it now, for the decide step. */
  custodyNow(): Promise<string>;
  /** Solana and the rollup, read before the meter step at every address it creates. */
  chains: { solana: AccountReads; rollup: AccountReads };
};

/** One run of the loop: the admin, the move's builders, the request, what the move reads, and how it sends. */
export type StepsRun = {
  admin: PublicKey;
  moves: MigrationInstructionsV4;
  request: Pick<NextLayoutRequest, "activate" | "cap" | "countPerCall">;
  context: StepsContext;
  io: StepsIo;
};

export const progressText = (state: MigrationState) =>
  `freeze ${state.freezes}; triggers cleared on ${idsOf(state.cleared).length} of ${idsOf(state.perps).length} perp markets; census at seat ${state.counted} of ${state.seats}${state.finished ? ", ended" : ""}; booked ${state.booked}`;

/** Says what the meter step needs, and refuses it without CAP. */
function capFor(request: StepsRun["request"], state: MigrationState): bigint {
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

/** The instruction for `move`; CAP is read, and refused when unset, by the meter step alone. */
export function built(
  move: Move,
  { admin, moves, request, context }: Omit<StepsRun, "io">,
  state: MigrationState,
  census: number,
): TransactionInstruction {
  return moveInstruction(move, moves, admin, {
    ...context,
    perps: idsOf(state.perps),
    census,
    get cap() {
      return capFor(request, state);
    },
  });
}

/**
 * Refuses the meter step, before it is sent, while an address it creates already
 * holds lamports or data on Solana or in the rollup (`squatted`). It is the one
 * step that creates accounts after the take profits and stop losses are dropped.
 */
async function meterCanCreate(
  { moves, io }: StepsRun,
  state: MigrationState,
): Promise<void> {
  const held = await squatted(
    toCreate(moves, idsOf(state.perps), state),
    io.chains.solana,
    io.chains.rollup,
  );
  if (held.length === 0) return;
  throw new Error(
    `${held.join("; ")}: the meter step would be refused, since the rollup creates no account where anything is held and nothing in it clears one. Nothing more was sent. The move cannot end while it stands; the abort (ABORT=yes) gives back the current layout, still paused, and the take profits and stop losses already dropped stay dropped.`,
  );
}

/**
 * Sends every step the record says is next, up to the switch: it stops at the
 * decide step without ACTIVATE=yes, and with it sends the switch. A census call
 * that is refused is narrowed to one seat to name it; a switch refused for a
 * moved cursor sends the meter step again and then the switch. Before the meter
 * step it reads every address that step creates (`meterCanCreate`).
 */
export async function stepsToSwitch(
  run: StepsRun,
  first: MigrationState,
): Promise<void> {
  const { admin, moves, request, context, io } = run;
  let state = first;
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
    if (
      move.step === "migrate_meter_v4" ||
      move.step === "activate_layout_v4"
    ) {
      await io.showInbox();
    }
    if (move.step === "activate_layout_v4" && !request.activate) {
      shown("custody", await io.custodyNow());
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
    if (move.step === "migrate_meter_v4") await meterCanCreate(run, state);
    const census = censusCallSize(
      state.counted,
      request.countPerCall,
      narrowedUntil,
    );
    const instruction = built(move, run, state, census);
    let signature: string;
    try {
      signature = await io.send(move, instruction);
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
          await io.send(
            { step: "migrate_meter_v4" },
            moves.migrateMeter(admin, capFor(request, state), context.token),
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
        async () => io.switched(),
        "the exchange to read back the next layout",
      );
      shown(
        "layout",
        "the next layout is active, paused, every feature bit off. There is no abort from here: start the bots next (docs/LAUNCH.md, step 14).",
      );
      return;
    }
    const before = state;
    state = await until(async () => {
      const now = await io.record();
      return now !== null && recordShows(move, before, now) ? now : null;
    }, "the record to read back the step");
    shown("record", progressText(state));
  }
  throw new Error(
    `The move did not reach the switch in ${most} calls; run again to resume from the record.`,
  );
}
