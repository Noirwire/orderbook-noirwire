import { PublicKey } from "@solana/web3.js";
import { decodeHeader, type Stats } from "../accounts.js";
import { Reader } from "../bytes.js";
import {
  ORDER_KEYS,
  ORDER_RESULT_LEN,
  PROGRAM_ID,
  RESULTS,
  SEAT_LEN,
} from "../constants.js";

/** The root record's address seed and its length. */
export const ROOT4_SEED = "root4";
export const ROOT4_LEN = 256;
export const ROOT4_TAG = "nwroot4_";
/** Bit 0 of the root record's `gates`, the core switch: while it is clear nothing that opens risk runs. */
export const CORE4 = 1;

/** The next layout's market ids run from 0 to `MARKET_IDS - 1`: one row of a risk page each. */
export const MARKET_IDS = 56;

/** The address seed of the next layout's statistics, which have a column for every market id. */
export const STATS4_SEED = "stats4";
export const STATS4_TAG = "nwstats4";
/** The header, the order and fill counts, then a volume and an open interest column per id. */
export const STATS4_LEN = 16 + 2 * 8 + 2 * 8 * MARKET_IDS;

/** A risk page's address seed (followed by the page number), its length and its geometry. */
export const RISK_SEED = "risk";
export const RISK_PAGE_LEN = 800;
export const RISK_PAGE_TAG = "nwrisk__";
export const RISK_ROWS_PER_PAGE = 8;
export const RISK_PAGES = MARKET_IDS / RISK_ROWS_PER_PAGE;
export const RISK_ROW_LEN = 96;
const RISK_ROWS_AT = 32;
const HEADER_LEN = 16;

/**
 * The pool, where a seat keeps a position beyond its four slots: the sidecar, one row per
 * seat after a prefix, and pool pages 1 to `POOL_PAGES`. Seat `s` keeps its positions on
 * page `1 + s % POOL_PAGES`, at most `MAX_POSITIONS` positions in all.
 */
export const SIDECAR_SEED = "sidecar";
export const SIDECAR_TAG = "nwside__";
export const SIDECAR_PREFIX_LEN = 96;
export const SIDECAR_ROW_LEN = 128;
export const POOL_SEED = "pool";
export const POOL_PAGE_TAG = "nwpool__";
export const POOL_PAGES = 8;
export const POOL_PAGE_NUMBERS = Array.from(
  { length: POOL_PAGES },
  (_, at) => at + 1,
);
export const POOL_PAGE_PREFIX_LEN = 64;
export const POOL_SLOT_LEN = 128;
export const POOL_TAIL_LEN = 64;
/** The most slots `addPoolPage` creates a page with, and the most one `growPoolPage` adds. */
export const POOL_CREATE_SLOTS = 79;
export const POOL_GROW_SLOTS = 80;
export const MAX_POSITIONS = 12;
/** `Root4.homePages` once the pool is on. */
export const HOME_PAGES_ON = POOL_PAGES;
const ROOT4_HOME_PAGES_AT = 36;
const ROW_HEAD_AT = 96;
const ROW_COUNT_AT = 120;
const SLOT_BODY_AT = 16;
const SLOT_FROM_RESERVE = 1;
const BODY_NEXT_AT = 48;
const BODY_GENERATION_AT = 64;
const BODY_ORDERS_AT = 73;
const BODY_MARKET_AT = 74;

/** A pool page's length with `slots` slots. */
export const poolPageLen = (slots: number) =>
  POOL_PAGE_PREFIX_LEN + slots * POOL_SLOT_LEN + POOL_TAIL_LEN;

/** The sidecar's length for a ledger of `seats` seats. */
export const sidecarLen = (seats: number) =>
  SIDECAR_PREFIX_LEN + seats * SIDECAR_ROW_LEN;

/** The pool page seat `seat` keeps its positions beyond the four slots on. */
export const homePageOf = (seat: number) => 1 + (seat % POOL_PAGES);

const encoder = new TextEncoder();

/** The addresses of the next layout's accounts, for one program id. */
export class AddressesV4 {
  constructor(readonly programId: PublicKey = PROGRAM_ID) {}

  get root4(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(ROOT4_SEED))],
      this.programId,
    )[0];
  }

  /** The next layout's statistics, which its orders and liquidations count in. */
  get stats4(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(STATS4_SEED))],
      this.programId,
    )[0];
  }

  /** The risk page that holds market ids `8 * page` to `8 * page + 7`. */
  riskPage(page: number): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(RISK_SEED)), Buffer.from([page])],
      this.programId,
    )[0];
  }

  /** The page that holds `marketId`'s risk row. */
  riskPageOf(marketId: number): PublicKey {
    return this.riskPage(Math.floor(marketId / RISK_ROWS_PER_PAGE));
  }

  /** The sidecar, which holds one row for every seat of the ledger. */
  get sidecar(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(SIDECAR_SEED))],
      this.programId,
    )[0];
  }

  /** Pool page `page`, 1 to `POOL_PAGES`. */
  poolPage(page: number): PublicKey {
    const number = Buffer.alloc(4);
    number.writeUInt32LE(page);
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(POOL_SEED)), number],
      this.programId,
    )[0];
  }
}

export type Root4 = {
  ready: boolean;
  createdMask: bigint;
  perpMask: bigint;
  gates: number;
  /**
   * Zero while the pool is off; `HOME_PAGES_ON` once it is on, from when every call that
   * may touch another seat names the sidecar and all eight pool pages.
   */
  homePages: number;
};

function checked(
  data: Uint8Array,
  tag: string,
  length: number,
  what: string,
): Reader {
  if (data.length !== length) {
    throw new Error(
      `expected ${length} bytes of ${what} data, got ${data.length}`,
    );
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}

/**
 * The next layout's statistics, in the shape of the current layout's (`decodeStats`)
 * with a column for each of the `MARKET_IDS` ids.
 */
export function decodeStats4(data: Uint8Array): Stats {
  const reader = checked(data, STATS4_TAG, STATS4_LEN, "statistics");
  reader.seek(HEADER_LEN);
  const orders = reader.u64();
  const fills = reader.u64();
  const volume = Array.from({ length: MARKET_IDS }, () => reader.u64());
  const openInterest = Array.from({ length: MARKET_IDS }, () => reader.u64());
  return { header: decodeHeader(data), orders, fills, volume, openInterest };
}

export function decodeRoot4(data: Uint8Array): Root4 {
  const reader = checked(data, ROOT4_TAG, ROOT4_LEN, "root record");
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const createdMask = reader.u64();
  const perpMask = reader.u64();
  const gates = reader.u32();
  return {
    ready,
    createdMask,
    perpMask,
    gates,
    homePages: reader.seek(ROOT4_HOME_PAGES_AT).u8(),
  };
}

/** One market's risk fields, as a page row holds them. */
export type RiskRow = {
  mark: bigint;
  publishTime: bigint;
  uncoveredShortfall: bigint;
  fundingIndex: bigint;
  reopenUntil: bigint;
  sessionChangedAt: bigint;
  maxPriceAge: number;
  imBps: number;
  mmBps: number;
  closeGuardBps: number;
  kind: number;
  status: number;
  oracleHealth: number;
  session: number;
  incidentOpen: number;
  assetClass: number;
};

export type RiskPage = {
  ready: boolean;
  page: number;
  /** Bit `r` is set when row `r` holds a created market. */
  present: number;
  writtenAt: bigint;
  /** Row `r` is market id `8 * page + r`; null where its present bit is clear. */
  rows: (RiskRow | null)[];
};

function riskRow(reader: Reader): RiskRow {
  const row = {
    mark: reader.u64(),
    publishTime: reader.i64(),
    uncoveredShortfall: reader.u64(),
    fundingIndex: reader.i64(),
    reopenUntil: reader.i64(),
    sessionChangedAt: reader.i64(),
    maxPriceAge: reader.u32(),
    imBps: reader.u16(),
    mmBps: reader.u16(),
    closeGuardBps: reader.u16(),
    kind: reader.u8(),
    status: reader.u8(),
    oracleHealth: reader.u8(),
    session: reader.u8(),
    incidentOpen: reader.u8(),
    assetClass: reader.u8(),
  };
  return row;
}

export function decodeRiskPage(data: Uint8Array): RiskPage {
  const reader = checked(data, RISK_PAGE_TAG, RISK_PAGE_LEN, "risk page");
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const page = reader.u8();
  const present = reader.u8();
  reader.seek(24);
  const writtenAt = reader.i64();
  const rows = Array.from({ length: RISK_ROWS_PER_PAGE }, (_, at) => {
    reader.seek(RISK_ROWS_AT + at * RISK_ROW_LEN);
    return (present >> at) & 1 ? riskRow(reader) : null;
  });
  return { ready, page, present, writtenAt, rows };
}

/** The row of `marketId` in `page`; throws when the page does not hold it. */
export function riskRowOf(page: RiskPage, marketId: number): RiskRow {
  const row = page.rows[marketId % RISK_ROWS_PER_PAGE];
  if (
    page.page !== Math.floor(marketId / RISK_ROWS_PER_PAGE) ||
    row === null ||
    row === undefined
  ) {
    throw new Error(
      `risk page ${page.page} holds no row of market ${marketId}`,
    );
  }
  return row;
}

/** A claimed pool slot: its index from 0 on the seat's home page and the generation it was claimed at. */
export type PoolHandle = { slot: number; generation: number };

export type Sidecar = {
  ready: boolean;
  /** Seats it holds a row for: every seat of the ledger. */
  capacity: number;
  rowsReady: number;
};

/** One seat's row of the sidecar, as far as its overflow positions go. */
export type SidecarRow = {
  /** The first overflow position of the chain, or null when the seat holds none. */
  overflowHead: PoolHandle | null;
  /** How many overflow positions the seat holds. */
  overflowCount: number;
};

/** A stored handle: the slot index plus one, then the generation; all zero is none. */
function handleAt(data: Uint8Array, at: number): PoolHandle | null {
  const reader = new Reader(data).seek(at);
  const slot = reader.u32();
  const generation = reader.u32();
  return slot === 0 ? null : { slot: slot - 1, generation };
}

function taggedVariable(
  data: Uint8Array,
  tag: string,
  prefix: number,
  what: string,
): Reader {
  if (data.length < prefix) {
    throw new Error(`expected at least ${prefix} bytes of ${what} data`);
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}

export function decodeSidecar(data: Uint8Array): Sidecar {
  const reader = taggedVariable(
    data,
    SIDECAR_TAG,
    SIDECAR_PREFIX_LEN,
    "sidecar",
  );
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  return { ready, capacity: reader.u32(), rowsReady: reader.u32() };
}

/** Seat `seat`'s row of the sidecar bytes `data`. */
export function sidecarRow(data: Uint8Array, seat: number): SidecarRow {
  const row = SIDECAR_PREFIX_LEN + seat * SIDECAR_ROW_LEN;
  if (data.length < row + SIDECAR_ROW_LEN) {
    throw new Error(`the sidecar holds no row for seat ${seat}`);
  }
  return {
    overflowHead: handleAt(data, row + ROW_HEAD_AT),
    overflowCount: data[row + ROW_COUNT_AT],
  };
}

/** A position a seat keeps in a pool slot. */
export type PoolPosition = {
  marketId: number;
  openOrders: number;
  base: bigint;
  quote: bigint;
  fundingCheckpoint: bigint;
  openBidLots: bigint;
  openAskLots: bigint;
  /** The seat's next overflow position, or null at the end of its chain. */
  next: PoolHandle | null;
  /** Rises by one whenever a nonzero position ends or flips, as an inline slot's does. */
  generation: number;
};

export type PoolSlot = {
  index: number;
  /** 1 free, 2 live. */
  tag: number;
  /** 1 a position. */
  kind: number;
  /**
   * A liquidation takeover took the slot from the page's reserve. One seat
   * holds at most one such slot; the release that frees the slot clears it.
   */
  fromReserve: boolean;
  /** Rises by one each time the slot is released. */
  generation: number;
  ownerSeat: number;
  position: PoolPosition;
  /** The slot's 128 bytes as stored. */
  bytes: Uint8Array;
};

export type PoolPage = {
  ready: boolean;
  page: number;
  capacity: number;
  /** Slots ever handed out; slots from `bump` to `capacity` are zero. */
  bump: number;
  freeLen: number;
  livePositions: number;
  /** Free slots that only a liquidation takeover's claim may take. */
  reserve: number;
  /** Slots a claim may still take: the free list and the slots never handed out. */
  free: number;
  /** Every slot ever handed out, by index. */
  slots: PoolSlot[];
};

function poolSlot(data: Uint8Array, index: number): PoolSlot {
  const at = POOL_PAGE_PREFIX_LEN + index * POOL_SLOT_LEN;
  const reader = new Reader(data).seek(at);
  const tag = reader.u8();
  const kind = reader.u8();
  const fromReserve = (reader.u8() & SLOT_FROM_RESERVE) !== 0;
  reader.seek(at + 4);
  const generation = reader.u32();
  reader.u32();
  const ownerSeat = reader.u32();
  const body = at + SLOT_BODY_AT;
  reader.seek(body);
  const base = reader.i64();
  const quote = reader.i64();
  const fundingCheckpoint = reader.i64();
  const openBidLots = reader.u64();
  const openAskLots = reader.u64();
  return {
    index,
    tag,
    kind,
    fromReserve,
    generation,
    ownerSeat,
    position: {
      marketId: data[body + BODY_MARKET_AT],
      openOrders: data[body + BODY_ORDERS_AT],
      base,
      quote,
      fundingCheckpoint,
      openBidLots,
      openAskLots,
      next: handleAt(data, body + BODY_NEXT_AT),
      generation: new Reader(data).seek(body + BODY_GENERATION_AT).u32(),
    },
    bytes: data.slice(at, at + POOL_SLOT_LEN),
  };
}

/** Byte 122 of a seat: how many positions it keeps in the pool, zero on the current layout. */
const SEAT_OVERFLOW_COUNT_AT = 122;
/** Where a view's snapshot starts: the header, the owner, the order keys, the seat index, the nonce, the results written, then the results. */
const VIEW_SNAPSHOT_AT =
  HEADER_LEN + 32 + ORDER_KEYS * 32 + 4 + 4 + 8 + RESULTS * ORDER_RESULT_LEN;
/** The tag of the block a sync lays at the start of the snapshot's reserve for a position kept in the pool. */
export const OVERFLOW_POSITION_TAG = 2;

/** How many positions the seat `SEAT_LEN` bytes at `offset` keeps in the pool. */
export const overflowCountOf = (data: Uint8Array, offset = 0) =>
  data[offset + SEAT_OVERFLOW_COUNT_AT];

/** The position a view's last sync copied from the pool, or null when the market it synced keeps none there. */
export type ViewOverflowPosition = {
  marketId: number;
  openOrders: number;
  base: bigint;
  quote: bigint;
  fundingCheckpoint: bigint;
  openBidLots: bigint;
  openAskLots: bigint;
};

/** The view bytes `data`: its seat's count of pool positions, and the pool position its last sync copied, if any. */
export function viewOverflow(data: Uint8Array): {
  overflowCount: number;
  position: ViewOverflowPosition | null;
} {
  const overflowCount = overflowCountOf(data, VIEW_SNAPSHOT_AT);
  const reader = new Reader(data).seek(VIEW_SNAPSHOT_AT + SEAT_LEN);
  if (reader.u8() !== OVERFLOW_POSITION_TAG) {
    return { overflowCount, position: null };
  }
  const marketId = reader.u8();
  const openOrders = reader.u8();
  reader.skip(5);
  return {
    overflowCount,
    position: {
      marketId,
      openOrders,
      base: reader.i64(),
      quote: reader.i64(),
      fundingCheckpoint: reader.i64(),
      openBidLots: reader.u64(),
      openAskLots: reader.u64(),
    },
  };
}

export function decodePoolPage(data: Uint8Array): PoolPage {
  const reader = taggedVariable(
    data,
    POOL_PAGE_TAG,
    POOL_PAGE_PREFIX_LEN,
    "pool page",
  );
  const ready = reader.bool();
  const page = reader.seek(12).u32();
  reader.seek(HEADER_LEN);
  const capacity = reader.u32();
  const bump = reader.u32();
  reader.u32();
  const freeLen = reader.u32();
  const livePositions = reader.u32();
  const reserve = reader.skip(12).u32();
  return {
    ready,
    page,
    capacity,
    bump,
    freeLen,
    livePositions,
    reserve,
    free: capacity - bump + freeLen,
    slots: Array.from({ length: bump }, (_, index) => poolSlot(data, index)),
  };
}
