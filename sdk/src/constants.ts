import { PublicKey } from "@solana/web3.js";

export const PROGRAM_ID = new PublicKey(
  "9YiFamFrLbCiNYQczPwKfSwnnaTjDNWm9guokUGxB1z8",
);

export const TOKEN_PROGRAM_ID = new PublicKey(
  "TokenkegQfeZyiNwAJbNbGKPFXCWuBvf9Ss623VQ5DA",
);
export const ASSOCIATED_TOKEN_PROGRAM_ID = new PublicKey(
  "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL",
);
export const UPGRADEABLE_LOADER_ID = new PublicKey(
  "BPFLoaderUpgradeab1e11111111111111111111111",
);
/** RULES 9: MagicBlock's price oracle program, owner of every price account a market reads inside the rollup. */
export const MAGICBLOCK_ORACLE_ID = new PublicKey(
  "PriCems5tHihc6UDXDjzjeawomAwBduWMGAi8ZUjppd",
);

export const SEEDS = {
  exchange: "exchange",
  custody: "custody",
  ledger: "ledger-v2",
  stats: "stats",
  book: "book",
  market: "market",
  tape: "tape",
  price: "price",
  view: "view",
  layoutScan: "layout-scan",
} as const;

/** Capacities the program is built with. `MIN_SEATS` is the trader seats a ledger is created with. */
export const MIN_SEATS = 2048;
/** The most trader seats a ledger can hold, and what `extend_ledger` grows it to at the most. */
export const MAX_SEATS = 34_492;
/** The seats the keeper has one `reconcile_shortfall` call read: a batch measured to fit one transaction's compute. */
export const RECONCILE_SEATS_PER_CALL = 8192;
/** The seats one `extend_ledger` call adds. */
export const EXTEND_SEATS_PER_CALL = 33;
/** The seats one `release_empty_seats` call looks at, at the most. */
export const RELEASE_SEATS_PER_CALL = 2048;
export const ORDERS_PER_SIDE = 1024;
export const MAX_MARKETS = 8;
export const TOKENS = 4;
export const MAX_OPEN_ORDERS = 32;
export const MAX_FILLS = 32;
/**
 * The most steps one call takes on the next layout, whatever the exchange's `max_steps`
 * allows. Every order gives up two of them, and one more on a market with an extension,
 * and a fill takes a step and a half, so an order fills at most eight makers.
 */
export const NEXT_LAYOUT_MAX_STEPS = 15;
/**
 * Under a stop, the most resting orders one order walks past without filling,
 * because a fill would grow their maker. These skips are not steps.
 */
export const MAX_SKIPS = 96;
/**
 * On the next layout, the steps an order a fired exit places may take, below an
 * order's own limit, so the costliest single fire fits one transaction. A fill
 * takes a step and a half, so such an order fills at most six. Under a stop, of
 * the resting orders whose maker a fill could only grow, it removes at most ten,
 * a quarter of a step each, and skips the rest as an ordinary order does. A fire
 * that stops on this budget is a partial fill, and its exit is tried again.
 */
export const FIRED_ORDER_STEPS = 10;
export const TAPE_FILLS = 512;
export const RESULTS = 16;
export const ORDER_KEYS = 4;
export const GROWTH_STEP = 10_240;
/** RULES 3.0: the furthest ahead an order-key instruction may expire, in seconds. */
export const MAX_EXPIRY_AHEAD = 60;

export const FEE_SEAT = 0;
export const INSURANCE_SEAT = 1;

export const HEADER_LEN = 16;
/** The markets one seat holds positions or orders on at once. */
export const SEAT_SLOTS = 4;
export const SEAT_LEN = 304;
/** What comes before the first seat of a ledger: the account header and the ledger header. */
export const LEDGER_PREFIX = 48;
/** `Seat.nextFree` and `View.seat` use these: no seat. */
export const NO_SEAT = 4_294_967_295;
/**
 * The bytes after the seat in a snapshot, which hold the trigger status block
 * after a `sync_view` and are zero after any other write.
 */
export const SNAPSHOT_SEAT_RESERVE = 144;
/** The first byte of the trigger status block: zero means the status is unknown. */
export const TRIGGER_STATUS_TAG = 1;
/**
 * The status bytes of the trigger status block. `blockedByRestingOrders` is a
 * record whose last attempt to close was refused for margin the seat's own
 * resting orders hold; the orders are never cancelled for it, and the retry
 * time says when the next attempt comes.
 */
export const TRIGGER_STATUS = {
  gone: 0,
  armed: 1,
  unfillable: 2,
  blockedByRestingOrders: 3,
} as const;
/** `SeatSnapshot.layout` of a snapshot written with tagged slots and 64-bit access masks; 0 in one written before. */
export const SNAPSHOT_LAYOUT_SLOTS = 1;
/**
 * `SeatSnapshot.layout` of a snapshot whose seat carries the seat epoch and the
 * 24-bit slot generations, with the access lists in one byte each.
 */
export const SNAPSHOT_LAYOUT_IDENTITY = 2;
/** The largest position generation of a slot: 24 bits. */
export const GENERATION_MAX = 0x00ff_ffff;
export const ORDER_VIEW_LEN = 64;
export const SEAT_SNAPSHOT_LEN =
  SEAT_LEN + SNAPSHOT_SEAT_RESERVE + 16 + MAX_OPEN_ORDERS * ORDER_VIEW_LEN;

/** The seat a view snapshot held before tagged slots: a slot for each of the eight markets. */
export const LEGACY_SEAT_LEN = 448;

/** The length of a ledger account that holds `seats` trader seats. */
export function ledgerLen(seats: number): number {
  return LEDGER_PREFIX + seats * SEAT_LEN;
}

/** The seats a ledger account of `length` bytes holds, or null when the length is not a whole number of them. */
export function ledgerSeats(length: number): number | null {
  const body = length - LEDGER_PREFIX;
  if (body < 0 || body % SEAT_LEN !== 0) return null;
  return body / SEAT_LEN;
}
export const TAPE_FILL_LEN = 56;
export const ORDER_RESULT_LEN = 64;
export const MARKET_PARAMS_LEN = 120;

/** Full sizes of the accounts the program creates inside the rollup. */
export const ACCOUNT_LEN = {
  ledger: LEDGER_PREFIX + MIN_SEATS * SEAT_LEN,
  book: HEADER_LEN + 72 + 2 * ORDERS_PER_SIDE * 64,
  market: HEADER_LEN + MARKET_PARAMS_LEN + 24,
  tape: HEADER_LEN + 24 + TAPE_FILLS * TAPE_FILL_LEN,
  priceFeed: HEADER_LEN + 24 + 40 + 72 + 24,
  stats: HEADER_LEN + 16 + 2 * 8 * MAX_MARKETS,
  layoutScan: HEADER_LEN + 16,
  view:
    HEADER_LEN +
    32 +
    128 +
    16 +
    RESULTS * ORDER_RESULT_LEN +
    SEAT_SNAPSHOT_LEN +
    8,
} as const;

export const ACCOUNT_TAG = {
  ledger: "nwledger",
  book: "nwbook\0\0",
  market: "nwmarket",
  tape: "nwtape\0\0",
  priceFeed: "nwprice\0",
  stats: "nwstats\0",
  view: "nwview\0\0",
  layoutScan: "nwscan\0\0",
} as const;

/**
 * Where a market account keeps the 8 reserved bytes of its parameters. The
 * earlier build kept its liquidation age there; they are zero in a market made
 * since, and only `set_price_source_v2` clears them in one made before.
 */
export const MARKET_RESERVED_AT = HEADER_LEN + 56;
export const MARKET_RESERVED_LEN = 8;

/** The format of the layout scan account that `scan_seat_layout` writes. */
export const LAYOUT_SCAN_VERSION = 1;

export const GROW_KIND = { ledger: 0, book: 1, tape: 2, triggers: 3 } as const;

/** The seed of a market's trigger book, followed by the market id. */
export const TRIGGER_SEED = "trigger";
/** The tag of a trigger book account. */
export const TRIGGER_TAG = "nwtrig\0\0";
/** The format of a trigger book that this client reads; a book of another version is refused by the program. */
export const TRIGGER_BOOK_VERSION = 2;
/** What the engine's book keeps before its first slot: the version, the market, the seat capacity, the heap lengths and the cursors. */
export const TRIGGER_BOOK_HEADER_LEN = 40;
/** One seat's slot: its owner and its two records. */
export const TRIGGER_SLOT_LEN = 192;
/** One record, ending in the 16-byte secret the trader drew when setting it. */
export const TRIGGER_RECORD_LEN = 80;
/** The bytes a trigger book holds for each seat: its slot and its share of the three heaps. */
export const TRIGGER_SEAT_LEN = 208;
/**
 * The most perp markets an exchange may finalise, so the accounts one
 * liquidation or withdrawal names stay within a transaction's limits. The
 * program refuses a further one with `TooManyPerpMarkets`.
 */
export const MAX_PERP_MARKETS = 6;
/** The most triggers one `fire_triggers` call places. */
export const MAX_FIRES_PER_PASS = 4;
/** The trigger slots one `sweep_triggers` call reads, at the most. */
export const SWEEP_TRIGGER_SLOTS_PER_CALL = 2048;
/** Seconds before a trigger whose order filled part or none of its size is tried again. */
export const TRIGGER_RETRY_SECONDS = 10;

/** The length of a trigger book account that holds `seats` seats; a spot market's holds none. */
export function triggerAccountLen(seats: number): number {
  return HEADER_LEN + TRIGGER_BOOK_HEADER_LEN + seats * TRIGGER_SEAT_LEN;
}

/**
 * The length of every perp market's trigger book: it is sized for the most
 * seats a ledger can hold whatever the ledger's capacity is today, and the
 * program checks both the header's capacity and the exact length against it.
 */
export const PERP_TRIGGER_BOOK_LEN = triggerAccountLen(MAX_SEATS);

/** `OrderResult.kind` of the trigger instructions. */
export const TRIGGER_RESULT_KIND = {
  setTrigger: 10,
  cancelTrigger: 11,
} as const;

/** `set_trigger`'s `kind` and `cancel_trigger`'s. */
export const TRIGGER_KIND = { takeProfit: 0, stopLoss: 1 } as const;

/** `TriggerRecord.flags`. */
export const TRIGGER_FLAG = {
  active: 1,
  firesBelow: 2,
  wholePosition: 4,
  long: 8,
  unfillable: 16,
  blockedByRestingOrders: 32,
} as const;

/**
 * The refusals of the trigger instructions by number, as `OrderbookError`
 * lists them, and as `OrderResult.code` reports them when `set_trigger` or
 * `cancel_trigger` refuses: those refusals depend on the seat's position, so
 * they are outcomes in the view and never failed transactions. The program
 * also reports a few errors of earlier numbers there: `SeatNotOpen`,
 * `NotSeatOwner`, `NotPerpMarket`, `MarketMismatch`, `NoPosition` and
 * `StalePrice`. `triggerKindInvalid` and a malformed book fail the
 * transaction. Number 165 was a retired-slot refusal; it is never reused.
 */
export const TRIGGER_ERROR = {
  bookInvalid: 163,
  bookTooSmall: 164,
  sizeBelowMinimum: 166,
  priceInvalid: 167,
  wouldFireImmediately: 168,
  worstPriceInvalid: 169,
  sizeInvalid: 170,
  expiryInvalid: 171,
  pairCrossed: 172,
  kindInvalid: 173,
  bookCorrupt: 174,
} as const;

/** The same errors as a failed transaction reports them, which is 6000 plus the number. */
export const TRIGGER_TRANSACTION_ERROR = {
  bookInvalid: 6163,
  bookTooSmall: 6164,
  sizeBelowMinimum: 6166,
  priceInvalid: 6167,
  wouldFireImmediately: 6168,
  worstPriceInvalid: 6169,
  sizeInvalid: 6170,
  expiryInvalid: 6171,
  pairCrossed: 6172,
  kindInvalid: 6173,
  bookCorrupt: 6174,
} as const;

/**
 * The refusals of the layout phases and of an exhausted seat epoch, as
 * `TransactionFailed.code` reports them (6000 plus the number in the
 * program's error list), with the program's message for each.
 */
export const LAYOUT_ERROR = {
  seatEpochExhausted: 6094,
  layoutNotActive: 6175,
  layoutAlreadyActive: 6176,
  seatLayoutUnexpected: 6177,
  layoutScanIncomplete: 6178,
  exchangeNotPaused: 6179,
  tooManyPerpMarkets: 6180,
  marketNotRebound: 6181,
} as const;

/** The program's message for each of `LAYOUT_ERROR`, by transaction code. */
export const LAYOUT_ERROR_MESSAGE: Record<number, string> = {
  [LAYOUT_ERROR.seatEpochExhausted]: "The seat's epoch cannot rise any further",
  [LAYOUT_ERROR.layoutNotActive]:
    "The exchange's layout is not active yet: only the migration instructions run",
  [LAYOUT_ERROR.layoutAlreadyActive]:
    "The exchange's layout is already active: the migration instructions are closed",
  [LAYOUT_ERROR.seatLayoutUnexpected]:
    "A seat holds bytes the new layout reuses and they are not zero",
  [LAYOUT_ERROR.layoutScanIncomplete]:
    "The seat scan has not covered the whole ledger",
  [LAYOUT_ERROR.exchangeNotPaused]: "The exchange must be paused",
  [LAYOUT_ERROR.tooManyPerpMarkets]:
    "The exchange already has the most perpetual markets it can hold",
  [LAYOUT_ERROR.marketNotRebound]:
    "The market's price source has not been rebound since the earlier build",
};

export const MARKET_KIND = { spot: 1, perp: 2 } as const;
export const MARKET_STATUS = { active: 0, paused: 1, reduceOnly: 2 } as const;
/** RULES 9: `MarketParams.oracleHealth`. */
export const ORACLE_HEALTH = {
  healthy: 0,
  dislocated: 1,
  settling: 2,
} as const;
/** RULES 9: `PriceFeed.incident.reason`. */
export const INCIDENT_REASON = { moveBeyondLimit: 1, settledGap: 2 } as const;
/** RULES 9a: `Exchange.quote.state`. */
export const QUOTE_STATE = { healthy: 0, depegged: 1, unbound: 2 } as const;
/** RULES 3a: the bits of `MarketParams.access`, a perp market's public switches. */
export const MARKET_ACCESS = { makersListed: 1, takersListed: 2 } as const;
/**
 * RULES 3a: the refusals of the access lists, as `TransactionFailed.code`
 * reports them. Each depends only on the market's public switches, the
 * order's type and flag and the sender's own seat, never on the book.
 */
export const ACCESS_ERROR = {
  seatBlocked: 6090,
  makerNotListed: 6091,
  takerNotListed: 6092,
} as const;

export const SIDE = { bid: 0, ask: 1 } as const;
export const ORDER_TYPE = {
  limit: 0,
  postOnly: 1,
  immediateOrCancel: 2,
  market: 3,
} as const;

export const RESULT_KIND = {
  place: 1,
  cancel: 2,
  cancelAll: 3,
  sync: 4,
  liquidate: 5,
  transfer: 6,
  liquidateRange: 9,
  liquidateAccounts: 12,
} as const;

/** `OrderResult.status`: the engine's `PlaceStatus` codes, plus done and refused. */
export const RESULT_STATUS = {
  done: 0,
  filled: 1,
  rested: 2,
  remainderCancelled: 3,
  remainderCancelledStepLimit: 4,
  remainderCancelledBookFull: 5,
  refusedPostOnlyWouldMatch: 6,
  remainderCancelledFillCheck: 7,
  /** Under a stop: the order walked past `MAX_SKIPS` orders it could not fill and met one more. A fired exit's order removes them instead. */
  remainderCancelledWalkLimit: 9,
  refused: 100,
} as const;

/**
 * `OrderResult.status` of a liquidation. The program writes `liquidated`,
 * `stalePrice`, `liquidatorMarginInsufficient` and `nothingToLiquidate`.
 * `nothingToLiquidate` stands for every outcome that depends on the target and
 * changed nothing: no such seat, no position, not below maintenance margin, or
 * a liquidation price beyond the worst price, which is only compared once the
 * target is below maintenance. A liquidator cannot tell them apart.
 * `liquidatorSlotsFull` is the liquidator's own state: it has no slot to take
 * this market into. Its four slots hold other markets and, with the pool, it
 * already holds the most markets a seat may, or its home page has no free slot,
 * or the page is down to its reserve while the liquidator already holds one
 * reserve slot (one per seat at a time).
 */
export const LIQUIDATION_STATUS = {
  liquidated: 1,
  stalePrice: 5,
  liquidatorMarginInsufficient: 7,
  nothingToLiquidate: 8,
  liquidatorSlotsFull: 9,
} as const;

/**
 * The refusals of the seat table and the slots, as `TransactionFailed.code`
 * reports them (6000 plus the number in the program's error list).
 */
export const SEAT_ERROR = {
  seatTableFull: 6013,
  slotsFull: 6093,
  notSeated: 6155,
  seatDepositTooSmall: 6156,
  ledgerTooLarge: 6159,
} as const;

/** What `initializeExchange` sets when `maxSeatsPerDay` is left out. */
export const DEFAULT_MAX_SEATS_PER_DAY = 100;

export const ROLE = { maker: 0, taker: 1 } as const;

/** The rollup charges this much rent per byte, plus 60 bytes per account. */
export const RENT_PER_BYTE = 32;
export const RENT_OVERHEAD_BYTES = 60;
export const rollupRent = (dataLen: number) =>
  (dataLen + RENT_OVERHEAD_BYTES) * RENT_PER_BYTE;
