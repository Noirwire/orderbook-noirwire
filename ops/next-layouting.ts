/**
 * What the next-layout command decides, apart from the network so it can be
 * checked without one: what the operator asked for, which step of the move
 * comes next from the record the program keeps, and what a refusal means.
 */
import {
  Keypair,
  PublicKey,
  type BlockhashWithExpiryBlockHeight,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  COUNT_SEATS_PER_CALL,
  MIGRATION_STEP,
  POOL_PAGE_NUMBERS,
  wireTransaction,
  type Instructions,
  type MigrationState,
} from "../sdk/dist/index.js";
import { applyRequested } from "./administering";
import { positiveInteger } from "./upkeep";

/** The risk pages the move creates after the root step, which creates page 0. */
const RISK_PAGES_AFTER_ROOT = [1, 2, 3, 4, 5, 6];
/** The market ids a seat of the current layout can hold. */
const MARKET_IDS_BELOW = 8;
const MOST_U64 = (1n << 64n) - 1n;

export type NextLayoutRequest = {
  /** `APPLY=yes`: freeze, then run every step up to the switch. */
  apply: boolean;
  /** `ACTIVATE=yes` as well: the switch, the point of no return. */
  activate: boolean;
  /** `ABORT=yes` as well: back to the current layout, still paused. */
  abort: boolean;
  /** `CAP`, in collateral atoms: the most the meter books. Only the meter step needs it. */
  cap: bigint | null;
  /** `COUNT_SEATS`: the seats one census call reads. */
  countPerCall: number;
};

const yesOrNothing = (name: string, value: string | undefined): boolean => {
  if (value !== undefined && value !== "" && value !== "yes") {
    throw new Error(
      `${name} is ${value}: use ${name}=yes with APPLY=yes, or leave it out. Nothing was sent.`,
    );
  }
  return value === "yes";
};

function capOf(value: string | undefined): bigint | null {
  if (value === undefined || value === "") return null;
  if (!/^[1-9]\d*$/.test(value) || BigInt(value) > MOST_U64) {
    throw new Error(
      `CAP is ${value}, not a whole number of atoms from 1 to 2^64 - 1. Nothing was sent.`,
    );
  }
  return BigInt(value);
}

/**
 * `APPLY=yes` runs the move up to the switch, `ACTIVATE=yes` with it switches,
 * `ABORT=yes` with it aborts and without it shows the abort it would send.
 * Anything else that is set is refused rather than read as a dry run, and so is
 * `POOL_SLOTS`: the move takes each pool page to the seats homed on it, and the
 * pages grow after the switch.
 */
export function nextLayoutRequest(settings: {
  APPLY?: string;
  ACTIVATE?: string;
  ABORT?: string;
  CAP?: string;
  POOL_SLOTS?: string;
  COUNT_SEATS?: string;
}): NextLayoutRequest {
  const apply = applyRequested(settings);
  const activate = yesOrNothing("ACTIVATE", settings.ACTIVATE);
  const abort = yesOrNothing("ABORT", settings.ABORT);
  if (activate && !apply) {
    throw new Error(
      "ACTIVATE=yes sends: run it with APPLY=yes too. Nothing was sent.",
    );
  }
  if (activate && abort) {
    throw new Error("ACTIVATE=yes and ABORT=yes together. Nothing was sent.");
  }
  if (settings.POOL_SLOTS !== undefined && settings.POOL_SLOTS !== "") {
    throw new Error(
      "POOL_SLOTS is not read: the move takes each pool page to a slot for each seat homed on it, and the pages grow after the switch (make mainnet-pool-pages). Nothing was sent.",
    );
  }
  return {
    apply,
    activate,
    abort,
    cap: capOf(settings.CAP),
    countPerCall: positiveInteger(
      "COUNT_SEATS",
      settings.COUNT_SEATS,
      COUNT_SEATS_PER_CALL,
      COUNT_SEATS_PER_CALL,
    ),
  };
}

export type Move =
  | { step: "clear_triggers_v4"; marketId: number }
  | { step: "migrate_root_v4" }
  | { step: "migrate_risk_page_v4"; page: number }
  | { step: "migrate_pool_page_v4"; page: number }
  | { step: "migrate_sidecar_v4" }
  | { step: "migrate_heap_v4"; marketId: number }
  | { step: "migrate_market_ext_v4"; marketId: number }
  | { step: "count_seats_v4" }
  | { step: "migrate_meter_v4" }
  | { step: "activate_layout_v4" };

/** The ids whose bit `mask` sets, rising. */
export const idsOf = (mask: number): number[] =>
  Array.from({ length: MARKET_IDS_BELOW }, (_, id) => id).filter(
    (id) => (mask & (1 << id)) !== 0,
  );

const missing = (mask: number, ids: number[]) =>
  ids.find((id) => (mask & (1 << id)) === 0);

/**
 * The step the record says comes next, in the program's order: every perp's
 * take profits and stop losses dropped, the root record, the risk pages, the
 * pool pages, the sidecar (whose last call needs every page), each perp's heap
 * and extension, the census, the meter, then the switch.
 */
export function nextMove(state: MigrationState): Move {
  const perps = idsOf(state.perps);
  const uncleared = missing(state.cleared, perps);
  if (uncleared !== undefined) {
    return { step: "clear_triggers_v4", marketId: uncleared };
  }
  if ((state.steps & MIGRATION_STEP.root4) === 0) {
    return { step: "migrate_root_v4" };
  }
  const riskPage = missing(state.riskPages, RISK_PAGES_AFTER_ROOT);
  if (riskPage !== undefined) {
    return { step: "migrate_risk_page_v4", page: riskPage };
  }
  const poolPage = missing(state.poolPages, POOL_PAGE_NUMBERS);
  if (poolPage !== undefined) {
    return { step: "migrate_pool_page_v4", page: poolPage };
  }
  if ((state.steps & MIGRATION_STEP.sidecar) === 0) {
    return { step: "migrate_sidecar_v4" };
  }
  const heap = missing(state.heaps, perps);
  if (heap !== undefined) return { step: "migrate_heap_v4", marketId: heap };
  const ext = missing(state.exts, perps);
  if (ext !== undefined) {
    return { step: "migrate_market_ext_v4", marketId: ext };
  }
  if (!state.finished) return { step: "count_seats_v4" };
  if ((state.steps & MIGRATION_STEP.meter) === 0) {
    return { step: "migrate_meter_v4" };
  }
  return { step: "activate_layout_v4" };
}

/**
 * Why `ACTIVATE=yes` is refused, or null. The switch is sent only by a run that
 * starts `frozen` with every step done (`next` the switch), so a run that
 * freezes or builds always stops at the decide step before the point of no
 * return, whatever is on its line.
 */
export function activateRefusal(
  frozen: boolean,
  next: Move | null,
): string | null {
  if (frozen && next?.step === "activate_layout_v4") return null;
  return "ACTIVATE=yes switches only a move whose every step is done, once the decide step is behind you: run with APPLY=yes alone first, then decide, then switch. Nothing was sent.";
}

/** The move as one line of the command's output. */
export function moveText(move: Move): string {
  switch (move.step) {
    case "migrate_risk_page_v4":
    case "migrate_pool_page_v4":
      return `${move.step} page ${move.page}`;
    case "clear_triggers_v4":
    case "migrate_heap_v4":
    case "migrate_market_ext_v4":
      return `${move.step} market ${move.marketId}`;
    default:
      return move.step;
  }
}

/** An instruction as the lines a dry run prints: its program, each account and its data. */
export function instructionLines(
  instruction: TransactionInstruction,
): string[] {
  return [
    `program ${instruction.programId.toBase58()}`,
    ...instruction.keys.map(
      (key, nth) =>
        `account ${nth} ${key.pubkey.toBase58()}${key.isSigner ? " signer" : ""}${key.isWritable ? " writable" : ""}`,
    ),
    `data ${instruction.data.toString("hex")}`,
  ];
}

/** The program's number for the first error of the move, `MigrationNotPaused`. */
const FIRST_MIGRATION_ERROR = 6280;
const MIGRATION_ERRORS = [
  "MigrationNotPaused",
  "MigrationStepOrder",
  "MigrationIncomplete",
  "MigrationSeatUnconvertible",
  "MigrationTriggersLive",
  "MigrationSumMismatch",
  "MigrationCustodyShort",
  "MigrationHeapShort",
  "MigrationReserveShort",
  "MigrationLedgerBusy",
  "MigrationMarketMismatch",
  "MigrationCapBelowBooked",
  "MigrationCountRange",
  "MigrationInboxMoved",
];

/** The move's errors numbered apart from the others. */
const OTHER_MIGRATION_ERRORS: Record<number, string> = {
  6332: "MigrationInboxReleased",
};

/** The move's error `code` by name and number, as docs/LAUNCH.md lists what to do for each. */
export function refusalText(code: number | null): string {
  if (code === null) return "an error with no program number";
  const name =
    MIGRATION_ERRORS[code - FIRST_MIGRATION_ERROR] ??
    OTHER_MIGRATION_ERRORS[code];
  return name === undefined ? `error ${code}` : `${name} (${code})`;
}

/**
 * The `set_paused` instruction as the rollup takes it, signed by `admin`. On the
 * next layout an unpause names the root record and every market extension, up
 * to 56, past what one base-chain packet holds, so it is written for the
 * rollup's larger transaction. Throws when even that cannot hold it.
 */
export function rollupTransaction(
  setPaused: TransactionInstruction,
  admin: Keypair,
  latest: BlockhashWithExpiryBlockHeight,
): Buffer {
  return wireTransaction([setPaused], admin, [], latest, "rollup", "legacy");
}

/** A blockhash for a transaction that is built only to be measured, never sent. */
const MEASURED_ONLY = {
  blockhash: PublicKey.default.toBase58(),
  lastValidBlockHeight: 0,
};

/**
 * Why the unpause that names `named` cannot be built, or null. A pause is
 * refused while the unpause it calls for could not be sent from here, so the
 * exchange is never paused past what this tooling can undo. The unpause is
 * built and signed as it will be, by a key made only for the measure.
 */
export function unpauseRefusal(
  instructions: Instructions,
  named: PublicKey[],
): string | null {
  const measured = Keypair.generate();
  try {
    rollupTransaction(
      instructions.setPaused(measured.publicKey, false, named),
      measured,
      MEASURED_ONLY,
    );
    return null;
  } catch (error) {
    return `the unpause this pause calls for names ${named.length} accounts after the exchange and cannot be built (${error instanceof Error ? error.message : String(error)}), so a pause now could not be undone from here. Nothing was sent.`;
  }
}

const progressOf = (state: MigrationState) =>
  [
    state.freezes,
    state.steps,
    state.riskPages,
    state.poolPages,
    state.heaps,
    state.exts,
    state.counted,
    state.finished,
    state.cleared,
    ...state.clearedTo,
  ].join(",");

/**
 * Whether the record read after `move` was sent shows it. A clearing, root,
 * risk page, extension, census or meter call always moves the record on, so a
 * read that has not is stale and is read again before anything is sent; a
 * growth call moves it on only with its last call. Sending a step again is
 * safe either way: the program goes on from what it holds.
 */
export function recordShows(
  move: Move,
  before: MigrationState,
  now: MigrationState,
): boolean {
  switch (move.step) {
    case "migrate_pool_page_v4":
    case "migrate_sidecar_v4":
    case "migrate_heap_v4":
      return true;
    default:
      return progressOf(now) !== progressOf(before);
  }
}

/**
 * The seats the next census call reads: `perCall`, or one while the census is
 * below `narrowedUntil`, the end of a call that was refused, so the call that
 * is refused next names its seat.
 */
export const censusCallSize = (
  counted: number,
  perCall: number,
  narrowedUntil: number,
): number => (counted < narrowedUntil ? 1 : perCall);
