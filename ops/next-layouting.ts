/**
 * What the next-layout command decides, apart from the network so it can be
 * checked without one: what the operator asked for, which step of the move
 * comes next from the record the program keeps, which addresses its steps
 * still create and whether anything already holds one, and what a refusal
 * means.
 */
import {
  Keypair,
  PublicKey,
  type AccountInfo,
  type BlockhashWithExpiryBlockHeight,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  PERMISSION_PROGRAM_ID,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  ACCOUNT_TAG,
  ASSET_CLASS,
  COUNT_SEATS_PER_CALL,
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  INBOX_CAPACITY,
  LAYOUT_FROZEN,
  MIGRATION_STEP,
  MOVED_KIND,
  POOL_PAGE_NUMBERS,
  RECORD_STATE,
  launchExtSettings,
  ledgerSeats,
  wireTransaction,
  type CustodyToken,
  type Exchange,
  type InboxState,
  type Instructions,
  type MigrationInstructionsV4,
  type MigrationState,
  type MovedKind,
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
  /** `CLOSE=yes`: on the current layout, after an abort, close every account the move created. */
  close: boolean;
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
  CLOSE?: string;
  CAP?: string;
  POOL_SLOTS?: string;
  COUNT_SEATS?: string;
}): NextLayoutRequest {
  const apply = applyRequested(settings);
  const activate = yesOrNothing("ACTIVATE", settings.ACTIVATE);
  const abort = yesOrNothing("ABORT", settings.ABORT);
  const close = yesOrNothing("CLOSE", settings.CLOSE);
  if (activate && !apply) {
    throw new Error(
      "ACTIVATE=yes sends: run it with APPLY=yes too. Nothing was sent.",
    );
  }
  if (activate && abort) {
    throw new Error("ACTIVATE=yes and ABORT=yes together. Nothing was sent.");
  }
  if (close && (activate || abort)) {
    throw new Error(
      `CLOSE=yes and ${activate ? "ACTIVATE" : "ABORT"}=yes together: close after the abort, in a run of its own. Nothing was sent.`,
    );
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
    close,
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

/** What the move's instructions need beside the step: the exchange's markets, its collateral, the census's call size, the cap. */
export type MoveContext = {
  created: number[];
  perps: number[];
  token: CustodyToken;
  census: number;
  cap: bigint;
};

/** The instruction the move's tool sends for `move`, signed by `admin`. */
export function moveInstruction(
  move: Move,
  moves: MigrationInstructionsV4,
  admin: PublicKey,
  context: MoveContext,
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
      return moves.countSeats(admin, context.census, context.perps);
    case "migrate_meter_v4":
      return moves.migrateMeter(admin, context.cap, context.token);
    case "activate_layout_v4":
      return moves.activate(admin, context.token);
  }
}

/**
 * Every account the move's steps can have created on an exchange whose perp markets are
 * `perps`, by its kind and page or market id: what `close_moved_account_v4` closes.
 */
export const movedAccounts = (perps: number[]): [MovedKind, number][] => [
  [MOVED_KIND.record, 0],
  [MOVED_KIND.census, 0],
  [MOVED_KIND.root4, 0],
  [MOVED_KIND.stats4, 0],
  [MOVED_KIND.riskPage, 0],
  ...RISK_PAGES_AFTER_ROOT.map((page): [MovedKind, number] => [
    MOVED_KIND.riskPage,
    page,
  ]),
  [MOVED_KIND.meter, 0],
  [MOVED_KIND.cursor, 0],
  [MOVED_KIND.sidecar, 0],
  ...POOL_PAGE_NUMBERS.map((page): [MovedKind, number] => [
    MOVED_KIND.poolPage,
    page,
  ]),
  ...perps.flatMap((id): [MovedKind, number][] => [
    [MOVED_KIND.heap, id],
    [MOVED_KIND.marketExt, id],
  ]),
];

/** The kinds the move creates sealed: the permission program creates each one's permission in the same call. */
const SEALED_KINDS: MovedKind[] = [
  MOVED_KIND.census,
  MOVED_KIND.sidecar,
  MOVED_KIND.poolPage,
  MOVED_KIND.heap,
];

/** An account the move's steps create, as the command names it: its kind, then its page or market id. */
export const movedName = ([kind, id]: [MovedKind, number]) =>
  `${Object.keys(MOVED_KIND)[kind]} ${id}`;

/** What an address holds as a read returns it, as far as the reads before a create look at it. */
export type Holding = Pick<AccountInfo<Buffer>, "owner" | "lamports" | "data">;

/** One chain's account reads, as a `Connection` serves them: null where there is no account. */
export type AccountReads = {
  getAccountInfo(address: PublicKey): Promise<Holding | null>;
};

/** An address a step of the move creates an account at, and the program that owns that account. */
export type Created = { name: string; address: PublicKey; owner: PublicKey };

/** Whether `state`, the move's record, shows the step that creates `kind` `id` done. */
function stepDone(state: MigrationState, kind: MovedKind, id: number): boolean {
  const has = (mask: number) => (mask & (1 << id)) !== 0;
  switch (kind) {
    case MOVED_KIND.record:
    case MOVED_KIND.census:
      return true;
    case MOVED_KIND.root4:
    case MOVED_KIND.stats4:
      return (state.steps & MIGRATION_STEP.root4) !== 0;
    case MOVED_KIND.riskPage:
      return has(state.riskPages);
    case MOVED_KIND.meter:
    case MOVED_KIND.cursor:
      return (state.steps & MIGRATION_STEP.meter) !== 0;
    case MOVED_KIND.sidecar:
      return (state.steps & MIGRATION_STEP.sidecar) !== 0;
    case MOVED_KIND.poolPage:
      return has(state.poolPages);
    case MOVED_KIND.heap:
      return has(state.heaps);
    case MOVED_KIND.marketExt:
      return has(state.exts);
  }
}

/**
 * Every address the move's remaining steps create an account at, on an exchange whose
 * perp markets are `perps`: each account `movedAccounts` lists whose step `state` does
 * not show done, or all of them before the freeze (`state` null), and beside each sealed
 * one its permission.
 */
export function toCreate(
  moves: MigrationInstructionsV4,
  perps: number[],
  state: MigrationState | null,
): Created[] {
  return movedAccounts(perps)
    .filter(([kind, id]) => state === null || !stepDone(state, kind, id))
    .flatMap((moved): Created[] => {
      const address = moves.movedAccount(...moved);
      const account = {
        name: movedName(moved),
        address,
        owner: moves.programId,
      };
      if (!SEALED_KINDS.includes(moved[0])) return [account];
      return [
        account,
        {
          name: `${account.name}'s permission`,
          address: permissionPdaFromAccount(address),
          owner: PERMISSION_PROGRAM_ID,
        },
      ];
    });
}

/**
 * Each address of `created` that already holds lamports or data on Solana or in the
 * rollup, as a line naming it, what it holds and its owner. The rollup refuses to create
 * an account at an address anything was sent to on Solana, and nothing in the rollup
 * clears it, so the step that creates there would fail. An address where the rollup
 * holds the step's own account, owned by `created`'s owner, is not created again and
 * passes.
 */
export async function squatted(
  created: Created[],
  solana: AccountReads,
  rollup: AccountReads,
): Promise<string[]> {
  const held: string[] = [];
  for (const { name, address, owner } of created) {
    const [onSolana, inRollup] = await Promise.all([
      solana.getAccountInfo(address),
      rollup.getAccountInfo(address),
    ]);
    if (inRollup?.owner.equals(owner) && inRollup.data.length > 0) continue;
    for (const [where, account] of [
      ["on Solana", onSolana],
      ["in the rollup", inRollup],
    ] as const) {
      if (
        account !== null &&
        (account.lamports > 0 || account.data.length > 0)
      ) {
        held.push(
          `${name} at ${address.toBase58()} holds ${account.lamports} lamports and ${account.data.length} bytes ${where}, owned by ${account.owner.toBase58()}`,
        );
      }
    }
  }
  return held;
}

/** The ids whose bit `mask` sets, rising. */
export const idsOf = (mask: number): number[] =>
  Array.from({ length: MARKET_IDS_BELOW }, (_, id) => id).filter(
    (id) => (mask & (1 << id)) !== 0,
  );

const missing = (mask: number, ids: number[]) =>
  ids.find((id) => (mask & (1 << id)) === 0);

/**
 * The step the record says comes next: the root record, the risk pages, the
 * pool pages, the sidecar (whose last call needs every page), each perp's heap
 * and extension, then every perp's take profits and stop losses dropped, the
 * census (which the program refuses until every perp is cleared), the meter,
 * then the switch. Every step that creates an account but the meter's comes
 * before the first take profit or stop loss is dropped, so a create step the
 * rollup refuses is aborted with every one of them still in place. No create
 * step reads a trigger book or the clearing's progress.
 */
export function nextMove(state: MigrationState): Move {
  const perps = idsOf(state.perps);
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
  const uncleared = missing(state.cleared, perps);
  if (uncleared !== undefined) {
    return { step: "clear_triggers_v4", marketId: uncleared };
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

/** The ledger's header as `freeze_v4` reads it: the seats its length holds and its sweep cursor. */
export type LedgerFacts = {
  seats: number;
  /** Counts the two reserved seats too. */
  openSeats: number;
  /** The next seat a shortfall sweep reads; zero when none is under way. */
  reconcileCursor: number;
};

const LEDGER_OPEN_SEATS_AT = 16;
const LEDGER_RECONCILE_CURSOR_AT = 28;

/**
 * The ledger's header from the account's bytes, or null where the endpoint does
 * not serve it: the ledger is sealed, and only the rollup's own port gives its
 * bytes.
 */
export function ledgerFacts(data: Uint8Array | null): LedgerFacts | null {
  const seats = data === null ? null : ledgerSeats(data.length);
  if (data === null || seats === null) return null;
  if (new TextDecoder().decode(data.subarray(0, 8)) !== ACCOUNT_TAG.ledger) {
    return null;
  }
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  return {
    seats,
    openSeats: view.getUint32(LEDGER_OPEN_SEATS_AT, true),
    reconcileCursor: view.getUint32(LEDGER_RECONCILE_CURSOR_AT, true),
  };
}

/** What `freeze_v4` reads: the exchange, and its ledger where it is readable here. */
export type FreezeFacts = {
  layout: number;
  paused: boolean;
  seatCapacity: number | null;
  ledger: LedgerFacts | null;
};

/** The facts `freeze_v4` reads, from the decoded exchange and the ledger's bytes where served. */
export const freezeFacts = (
  exchange: Pick<Exchange, "layout" | "paused" | "seatCapacity">,
  ledger: Uint8Array | null,
): FreezeFacts => ({
  layout: exchange.layout,
  paused: exchange.paused,
  seatCapacity: exchange.seatCapacity,
  ledger: ledgerFacts(ledger),
});

const NOT_PAUSED =
  "the exchange is not paused: pause it first (make mainnet-pause APPLY=yes)";

/**
 * Why `freeze_v4` would refuse, as the program checks it, or none. A ledger not
 * readable here is not a refusal: the freeze reads it and refuses then. The
 * size of the ledger is never a refusal: a heap grows to two entries for every
 * seat of the largest ledger.
 */
export function freezeRefusals(facts: FreezeFacts): string[] {
  if (facts.layout === LAYOUT_FROZEN) {
    return [
      "the exchange is frozen: the move is under way; run it again to resume or abort",
    ];
  }
  if (facts.layout === EXCHANGE_LAYOUT_NEXT) {
    return ["the next layout is active: there is nothing to move"];
  }
  if (facts.layout !== EXCHANGE_LAYOUT) {
    return [
      `the exchange's layout is ${facts.layout.toString(16)}, which the move does not start from`,
    ];
  }
  const refusals: string[] = [];
  const { ledger } = facts;
  if (ledger !== null && ledger.reconcileCursor !== 0) {
    refusals.push(
      `a shortfall sweep is under way at seat ${ledger.reconcileCursor} (MigrationLedgerBusy): let the keeper end it`,
    );
  }
  if (ledger !== null && ledger.seats !== facts.seatCapacity) {
    refusals.push(
      `the ledger holds ${ledger.seats} seats, not the exchange's capacity of ${facts.seatCapacity} (MigrationMarketMismatch): finish growing it`,
    );
  }
  if (!facts.paused) refusals.push(NOT_PAUSED);
  return refusals;
}

/**
 * Where the deposit cursor starts for `inbox`, as `Cursor::starting_at` decides
 * it: record 1, or the oldest record the ring holds once every record that left
 * it was refunded. `owedBeforeWindow` is what records bound for credit that left
 * the ring were bound for: then the cursor starts at record 1, behind the ring,
 * and the deposit route waits after the switch until the skip
 * (`inbox_skip_v4`) moves it past them and counts them.
 */
export function cursorStart(inbox: InboxState | null): {
  nextSeq: bigint;
  owedBeforeWindow: bigint;
} {
  if (inbox === null || inbox.nextSeq <= BigInt(INBOX_CAPACITY) + 1n) {
    return { nextSeq: 1n, owedBeforeWindow: 0n };
  }
  const windowStart = inbox.nextSeq - BigInt(INBOX_CAPACITY);
  const inWindow = inbox.records
    .filter(
      (record) =>
        record.seq <= inbox.creditAck && record.state === RECORD_STATE.credited,
    )
    .reduce((sum, record) => sum + record.amount, 0n);
  const owedBeforeWindow = inbox.creditedTotal - inWindow;
  return owedBeforeWindow === 0n
    ? { nextSeq: windowStart, owedBeforeWindow }
    : { nextSeq: 1n, owedBeforeWindow };
}

/** The deposit cursor's start for `inbox` as one line of output. */
export function cursorStartText(inbox: InboxState | null): string {
  const { nextSeq, owedBeforeWindow } = cursorStart(inbox);
  if (inbox === null) return "no inbox: the cursor starts at record 1";
  if (owedBeforeWindow === 0n) {
    return `the cursor starts at record ${nextSeq}; ${inbox.released} records released, none of them owed to a seat`;
  }
  return `ALERT: ${owedBeforeWindow} atoms bound for credit left the ring before any cursor existed. The move is not stopped by it: the cursor starts at record 1, behind the ring, and after the switch the deposit route waits until make mainnet-next-admin ACTION=inbox-skip DEPOSITOR=<any key> moves it past them. Those deposits then sit in custody credited to no seat: make their depositors whole outside the program (docs/next-layout/03-deposits.md 5.5)`;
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

/** The move's error `code` by name and number, as docs/LAUNCH.md lists what to do for each. */
export function refusalText(code: number | null): string {
  if (code === null) return "an error with no program number";
  const name = MIGRATION_ERRORS[code - FIRST_MIGRATION_ERROR];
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
