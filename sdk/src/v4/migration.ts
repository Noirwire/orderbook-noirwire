/**
 * The move of an exchange from the current layout to the next
 * (docs/next-layout/06-cutover-gates-and-instruction-index.md, 9.6): the admin's steps,
 * the record they keep, and the launch markets the admin creates once the move is done.
 *
 * `freeze` stamps the frozen layout on a paused exchange and from then on only the move's
 * steps run; `clearTriggers` drops every take profit and stop loss of the current layout
 * before the census. Each step may be sent again; the ones that create an account large enough to
 * need more than one transaction take it one growth step a call, and are sent until the
 * record shows the account done. `activate` is the point of no return; until it runs,
 * `abort` gives the exchange back to the current layout, still paused.
 */
import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
  PERMISSION_PROGRAM_ID,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { Addresses, type CustodyToken } from "../addresses.js";
import { decodeHeader, type Header } from "../accounts.js";
import { instructionData, Reader } from "../bytes.js";
import {
  GROWTH_STEP,
  MARKET_KIND,
  MAX_MARKETS,
  PROGRAM_ID,
} from "../constants.js";
import type { MarketLimits, MarketSettings } from "../instructions.js";
import {
  AddressesV4,
  HEAP_CREATE_ENTRIES,
  HEAP_GROW_ENTRIES,
  POOL_CREATE_SLOTS,
  POOL_GROW_SLOTS,
  POOL_PAGE_NUMBERS,
  POOL_PAGES,
  RISK_PAGES,
  RISK_ROWS_PER_PAGE,
  SIDECAR_PREFIX_LEN,
  SIDECAR_ROW_LEN,
} from "./accounts.js";
import {
  ASSET_CLASS,
  marketExtAddress,
  type MarketExtSettings,
} from "./funding.js";
import { CURSOR_SEED, INBOX_SEED } from "./inbox.js";
import { METER_SEED } from "./meter.js";

export const MIGRATION_SEED = "migration";
export const MIGRATION_TAG = "nwmigrat";
export const MIGRATION_LEN = 16 + 168;
/** The census's seed; only the program reads it. */
export const CENSUS_SEED = "census";
/** The exchange's layout while the move runs: `"NWM4"` read as a little-endian u32. */
export const LAYOUT_FROZEN = 0x344d574e;
/** The most seats one `countSeats` reads. */
export const COUNT_SEATS_PER_CALL = 1_024;
/** The seats one `clearTriggers` reads on one perp market. */
export const CLEAR_SEATS_PER_CALL = 32;
/** The take profit and stop loss entries a perp market's heap holds for each seat. */
export const HEAP_ENTRIES_PER_SEAT = 2;

/** The steps the record counts in `steps`, one bit each. */
export const MIGRATION_STEP = {
  root4: 1,
  stats4: 2,
  cursor: 4,
  sidecar: 8,
  meter: 16,
} as const;
export const MIGRATION_STEPS_ALL = 31;
/** Every risk page, 0 to 6, in `riskPages`. */
export const MIGRATION_RISK_PAGES_ALL = (1 << RISK_PAGES) - 1;
/** Every pool page, 1 to 8, in `poolPages`. */
export const MIGRATION_POOL_PAGES_ALL = 0x01fe;

/** Each kind of account the move's steps create, as `close_moved_account_v4` names it. */
export const MOVED_KIND = {
  record: 0,
  census: 1,
  root4: 2,
  stats4: 3,
  riskPage: 4,
  meter: 5,
  cursor: 6,
  sidecar: 7,
  poolPage: 8,
  heap: 9,
  marketExt: 10,
} as const;
export type MovedKind = (typeof MOVED_KIND)[keyof typeof MOVED_KIND];
/** The kinds only the program reads, each with a permission its close closes too. */
const SEALED_KINDS: MovedKind[] = [
  MOVED_KIND.census,
  MOVED_KIND.sidecar,
  MOVED_KIND.poolPage,
  MOVED_KIND.heap,
];

type Meta = { pubkey: PublicKey; isSigner: boolean; isWritable: boolean };

const signer = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: true,
  isWritable: false,
});
const writable = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: true,
});
const readonly = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: false,
});
const sealed = (account: PublicKey): Meta[] => [
  writable(account),
  writable(permissionPdaFromAccount(account)),
  readonly(PERMISSION_PROGRAM_ID),
];
const rentPrograms: Meta[] = [
  writable(EPHEMERAL_VAULT_ID),
  readonly(MAGIC_PROGRAM_ID),
];

/**
 * The move's record as the program lays it out. It shows how far the census has read and
 * whether it ended, never what it summed, which stays sealed like the ledger.
 */
export type MigrationState = {
  header: Header;
  freezes: number;
  seats: number;
  perps: number;
  steps: number;
  riskPages: number;
  heaps: number;
  exts: number;
  markets: number;
  poolPages: number;
  sidecarRows: number;
  /** The next seat the census reads. */
  counted: number;
  /** What custody owes the seats, as the census found it. */
  booked: bigint;
  heapCapacity: number[];
  /** Pool page `p`'s capacity at index `p - 1`. */
  pageCapacity: number[];
  pageReserve: number[];
  /** The next seat whose take profit and stop loss the clearing step drops, by market id. */
  clearedTo: number[];
  /** Bit `m` set: perp market `m`'s trigger book holds no record. */
  cleared: number;
  /** The census has read every seat and its lots agree with every book. */
  finished: boolean;
};

export function decodeMigration(data: Uint8Array): MigrationState {
  if (data.length !== MIGRATION_LEN) {
    throw new Error(`expected ${MIGRATION_LEN} bytes, got ${data.length}`);
  }
  const header = decodeHeader(data);
  if (header.tag !== MIGRATION_TAG) {
    throw new Error(`expected a ${JSON.stringify(MIGRATION_TAG)} account`);
  }
  const reader = new Reader(data, 16);
  const freezes = reader.u32();
  const seats = reader.u32();
  const perps = reader.u8();
  const steps = reader.u8();
  const riskPages = reader.u8();
  const heaps = reader.u8();
  const exts = reader.u8();
  const markets = reader.u8();
  const poolPages = reader.u16();
  const sidecarRows = reader.u32();
  const counted = reader.u32();
  const booked = reader.u64();
  const words = (count: number) =>
    Array.from({ length: count }, () => reader.u32());
  const heapCapacity = words(MAX_MARKETS);
  const pageCapacity = words(POOL_PAGES);
  const pageReserve = words(POOL_PAGES);
  const clearedTo = words(MAX_MARKETS);
  const cleared = reader.u8();
  const finished = reader.u8() === 1;
  return {
    header,
    freezes,
    seats,
    perps,
    steps,
    riskPages,
    heaps,
    exts,
    markets,
    poolPages,
    sidecarRows,
    counted,
    booked,
    heapCapacity,
    pageCapacity,
    pageReserve,
    clearedTo,
    cleared,
    finished,
  };
}

/** The seats of a ledger of `seats` whose home is pool page `page`, 1 to 8: the page's reserve. */
export function homedSeats(page: number, seats: number): number {
  if (page < 1 || page > POOL_PAGES) throw new Error(`no pool page ${page}`);
  const below = page - 1;
  return Math.floor(seats / POOL_PAGES) + (below < seats % POOL_PAGES ? 1 : 0);
}

/**
 * The calls each repeated step takes for a ledger of `seats`, every account created from
 * nothing: a pool page grows to the seats homed on it, page 1 holding the most.
 */
export function migrationCalls(seats: number) {
  const calls = (target: number, created: number, grown: number) =>
    1 + Math.ceil(Math.max(0, target - created) / grown);
  return {
    poolPage: calls(
      Math.max(1, homedSeats(1, seats)),
      POOL_CREATE_SLOTS,
      POOL_GROW_SLOTS,
    ),
    clear: Math.ceil(seats / CLEAR_SEATS_PER_CALL),
    sidecar: calls(
      SIDECAR_PREFIX_LEN + SIDECAR_ROW_LEN * seats,
      GROWTH_STEP,
      GROWTH_STEP,
    ),
    heap: calls(
      seats * HEAP_ENTRIES_PER_SEAT,
      HEAP_CREATE_ENTRIES,
      HEAP_GROW_ENTRIES,
    ),
    count: Math.ceil(seats / COUNT_SEATS_PER_CALL),
  };
}

/** Builds the move's instructions, with the accounts in the program's order. Every one is the admin's alone. */
export class MigrationInstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
  }

  private pda(...seeds: Uint8Array[]): PublicKey {
    return PublicKey.findProgramAddressSync(seeds, this.programId)[0];
  }

  /** The move's record, at `["migration"]`. */
  get migration(): PublicKey {
    return this.pda(Buffer.from(MIGRATION_SEED));
  }

  get meter(): PublicKey {
    return this.pda(Buffer.from(METER_SEED));
  }

  get cursor(): PublicKey {
    return this.pda(Buffer.from(CURSOR_SEED));
  }

  /** The sealed census, at `["census"]`. */
  get census(): PublicKey {
    return this.pda(Buffer.from(CENSUS_SEED));
  }

  /** The deposit inbox on Solana, which the rollup reads; it may hold no account yet. */
  get inbox(): PublicKey {
    return this.pda(Buffer.from(INBOX_SEED));
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }

  private frozen(admin: PublicKey): Meta[] {
    return [
      signer(admin),
      writable(this.addresses.exchange),
      writable(this.migration),
    ];
  }

  /**
   * On the current layout, while the exchange is paused and no shortfall sweep is under
   * way, for a ledger of any size: creates the record and the sealed census on the first
   * freeze, clears what the steps found before and stamps the frozen layout.
   */
  freeze(admin: PublicKey) {
    return this.instruction(
      [
        ...this.frozen(admin),
        readonly(this.addresses.ledger),
        ...sealed(this.census),
        ...rentPrograms,
      ],
      instructionData("freeze_v4").build(),
    );
  }

  /** While frozen: gives the exchange back to the current layout, still paused. It reads no record. */
  abort(admin: PublicKey) {
    return this.instruction(
      [signer(admin), writable(this.addresses.exchange)],
      instructionData("abort_migration_v4").build(),
    );
  }

  /** The address of the account the move's steps create as `kind`, with its page or market `id`. */
  movedAccount(kind: MovedKind, id = 0): PublicKey {
    switch (kind) {
      case MOVED_KIND.record:
        return this.migration;
      case MOVED_KIND.census:
        return this.census;
      case MOVED_KIND.root4:
        return this.next.root4;
      case MOVED_KIND.stats4:
        return this.next.stats4;
      case MOVED_KIND.riskPage:
        return this.next.riskPage(id);
      case MOVED_KIND.meter:
        return this.meter;
      case MOVED_KIND.cursor:
        return this.cursor;
      case MOVED_KIND.sidecar:
        return this.next.sidecar;
      case MOVED_KIND.poolPage:
        return this.next.poolPage(id);
      case MOVED_KIND.heap:
        return this.next.heap(id);
      case MOVED_KIND.marketExt:
        return marketExtAddress(this.programId, id);
    }
  }

  /**
   * On the current layout, so after an abort: closes the account the move's steps created
   * as `kind` with its page or market `id`, its permission with it when it is sealed, and
   * gives its rent back to the exchange. A later freeze creates it again.
   */
  closeMovedAccount(admin: PublicKey, kind: MovedKind, id = 0) {
    const account = this.movedAccount(kind, id);
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        ...(SEALED_KINDS.includes(kind)
          ? sealed(account)
          : [
              writable(account),
              readonly(permissionPdaFromAccount(account)),
              readonly(PERMISSION_PROGRAM_ID),
            ]),
        ...rentPrograms,
      ],
      instructionData("close_moved_account_v4").u8(kind).u8(id).build(),
    );
  }

  /**
   * While frozen: drops the take profits and stop losses of the next
   * `CLEAR_SEATS_PER_CALL` seats on perp market `marketId`, as their owners cancelling
   * them would. Sent until the record marks the market cleared; a call after that changes
   * nothing.
   */
  clearTriggers(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.migration),
        writable(this.addresses.triggers(marketId)),
      ],
      instructionData("clear_triggers_v4").u8(marketId).build(),
    );
  }

  /**
   * While frozen: the root record, the next layout's statistics and risk page 0, written
   * from the current layout's markets. `createdMarketIds` are the ids below 8 that hold a
   * market; each is named by its market, book and price feed, every other id by its
   * market's address alone.
   */
  migrateRoot(admin: PublicKey, createdMarketIds: number[]) {
    const markets = Array.from({ length: MAX_MARKETS }, (_, id) =>
      createdMarketIds.includes(id)
        ? [
            readonly(this.addresses.market(id)),
            readonly(this.addresses.book(id)),
            readonly(this.addresses.priceFeed(id)),
          ]
        : [readonly(this.addresses.market(id))],
    ).flat();
    return this.instruction(
      [
        ...this.frozen(admin),
        readonly(this.addresses.stats),
        writable(this.next.root4),
        writable(this.next.stats4),
        writable(this.next.riskPage(0)),
        ...rentPrograms,
        ...markets,
      ],
      instructionData("migrate_root_v4").build(),
    );
  }

  /** While frozen: creates risk page `page`, 1 to 6, with no row. */
  migrateRiskPage(admin: PublicKey, page: number) {
    return this.instruction(
      [
        ...this.frozen(admin),
        writable(this.next.riskPage(page)),
        ...rentPrograms,
      ],
      instructionData("migrate_risk_page_v4").u8(page).build(),
    );
  }

  /**
   * While frozen: takes pool page `page`, 1 to 8, one growth step towards a slot for each
   * seat homed on it; the call that finds it there sets its reserve to those slots. The
   * slots ordinary claims use are grown after the switch with `growPoolPage`.
   */
  migratePoolPage(admin: PublicKey, page: number) {
    return this.instruction(
      [
        ...this.frozen(admin),
        ...sealed(this.next.poolPage(page)),
        ...rentPrograms,
      ],
      instructionData("migrate_pool_page_v4").u32(page).build(),
    );
  }

  /**
   * While frozen, once every pool page holds its reserve: takes the sidecar one growth
   * step towards a row for every seat. The call that completes it reads the eight pool
   * pages, `poolPages`, and turns the pool on; the calls before it pass them over.
   */
  migrateSidecar(admin: PublicKey, poolPages: number[] = POOL_PAGE_NUMBERS) {
    return this.instruction(
      [
        ...this.frozen(admin),
        writable(this.next.root4),
        readonly(this.addresses.ledger),
        ...sealed(this.next.sidecar),
        ...rentPrograms,
        ...poolPages.map((page) => readonly(this.next.poolPage(page))),
      ],
      instructionData("migrate_sidecar_v4").build(),
    );
  }

  /** While frozen: takes perp market `marketId`'s heap one growth step towards two entries a seat. */
  migrateHeap(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        ...this.frozen(admin),
        writable(this.next.root4),
        ...sealed(this.next.heap(marketId)),
        ...rentPrograms,
      ],
      instructionData("migrate_heap_v4").u8(marketId).build(),
    );
  }

  /** While frozen: gives perp market `marketId` its extension, its clock idle. */
  migrateMarketExt(
    admin: PublicKey,
    marketId: number,
    settings: MarketExtSettings,
  ) {
    return this.instruction(
      [
        ...this.frozen(admin),
        writable(this.next.root4),
        readonly(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        writable(marketExtAddress(this.programId, marketId)),
        writable(this.next.riskPage(Math.floor(marketId / RISK_ROWS_PER_PAGE))),
        ...rentPrograms,
      ],
      instructionData("migrate_market_ext_v4")
        .u8(marketId)
        .u8(settings.assetClass)
        .u32(settings.baseMicroBp)
        .u32(settings.skewMaxMicroBp)
        .u64(settings.scaleAtoms)
        .u32(settings.multPpm)
        .build(),
    );
  }

  /**
   * While frozen, once every perp market is cleared: the census reads the next `count`
   * seats, 1 to `COUNT_SEATS_PER_CALL`, and writes each one's principal, its collateral
   * or zero when it owes, into the sidecar. `perpMarketIds` are the perp markets of the
   * freeze, by rising id; each is named by its book and its trigger book, which the
   * program's loader opens for writing and the census leaves as it is.
   */
  countSeats(admin: PublicKey, count: number, perpMarketIds: number[]) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.migration),
        writable(this.census),
        readonly(this.addresses.ledger),
        writable(this.next.sidecar),
        ...perpMarketIds.flatMap((id) => [
          readonly(this.addresses.book(id)),
          writable(this.addresses.triggers(id)),
        ]),
      ],
      instructionData("count_seats_v4").u16(count).build(),
    );
  }

  /**
   * While frozen, once the census has ended: the meter at what it found, under `cap`, and
   * the deposit cursor where the inbox stands, or at record 1 when there is no inbox yet.
   */
  migrateMeter(admin: PublicKey, cap: bigint, token: CustodyToken) {
    return this.instruction(
      [
        ...this.frozen(admin),
        writable(this.meter),
        writable(this.cursor),
        readonly(this.inbox),
        readonly(this.addresses.custody(token)),
        ...rentPrograms,
      ],
      instructionData("migrate_meter_v4").u64(cap).build(),
    );
  }

  /** While frozen, the point of no return: stamps the next layout once every check passes. */
  activate(admin: PublicKey, token: CustodyToken) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        readonly(this.migration),
        readonly(this.next.root4),
        readonly(this.meter),
        readonly(this.addresses.stats),
        readonly(this.next.stats4),
        readonly(this.addresses.custody(token)),
        readonly(this.cursor),
        readonly(this.inbox),
      ],
      instructionData("activate_layout_v4").build(),
    );
  }
}

/** One of the eleven launch markets (docs/next-layout/05-markets-risk-funding-and-sessions.md, 3.3). */
export type LaunchMarket = {
  id: number;
  symbol: string;
  assetClass: number;
  /** MagicBlock's feed number; its account is `feedAccount`. */
  feed: number;
  feedAccount: string;
  /** The decimals the feed stores the price with. */
  decimals: number;
  baseDecimals: number;
  baseLot: bigint;
  tick: bigint;
  /** Quote atoms per lot at the planning price, for sizing the open interest cap. */
  planningMark: bigint;
};

const crypto = ASSET_CLASS.crypto;
const stock = ASSET_CLASS.stock;

export const LAUNCH_MARKETS: LaunchMarket[] = [
  {
    id: 0,
    symbol: "SOL",
    assetClass: crypto,
    feed: 6,
    feedAccount: "ENYwebBThHzmzwPLAQvCucUTsjyfBSZdD9ViXksS4jPu",
    decimals: 8,
    baseDecimals: 9,
    baseLot: 1_000_000n,
    tick: 10n,
    planningMark: 57_561n,
  },
  {
    id: 1,
    symbol: "BTC",
    assetClass: crypto,
    feed: 1,
    feedAccount: "71wtTRDY8Gxgw56bXFt2oc6qeAbTxzStdNiC425Z51sr",
    decimals: 8,
    baseDecimals: 9,
    baseLot: 10_000n,
    tick: 100n,
    planningMark: 449_959n,
  },
  {
    id: 2,
    symbol: "ETH",
    assetClass: crypto,
    feed: 2,
    feedAccount: "5vaYr1hpv8yrSpu8w3K95x22byYxUJCCNCSYJtqVWPvG",
    decimals: 8,
    baseDecimals: 9,
    baseLot: 500_000n,
    tick: 100n,
    planningMark: 739_150n,
  },
  {
    id: 3,
    symbol: "HYPE",
    assetClass: crypto,
    feed: 110,
    feedAccount: "CxEkVoCUwSAprvAhdWRPH63JeioQVNDtyZYEMRXuLu6x",
    decimals: 8,
    baseDecimals: 9,
    baseLot: 10_000_000n,
    tick: 100n,
    planningMark: 666_700n,
  },
  {
    id: 4,
    symbol: "NVDA",
    assetClass: stock,
    feed: 1314,
    feedAccount: "3AD13yFytFWiLQbcGsnEXDeWZ9GZezSx6Y3NqZRoJMaC",
    decimals: 5,
    baseDecimals: 6,
    baseLot: 5_000n,
    tick: 100n,
    planningMark: 716_500n,
  },
  {
    id: 5,
    symbol: "TSLA",
    assetClass: stock,
    feed: 1435,
    feedAccount: "8L7ccCxTBZaLsMMdhAod5fFnpdEWGSDPW4y1td7y3y8N",
    decimals: 5,
    baseDecimals: 6,
    baseLot: 2_000n,
    tick: 100n,
    planningMark: 794_400n,
  },
  {
    id: 6,
    symbol: "AAPL",
    assetClass: stock,
    feed: 922,
    feedAccount: "B3P5AnSryJKeMk3FZcXsmpKVqoNmGYQE1rfE5KaoZNt1",
    decimals: 5,
    baseDecimals: 6,
    baseLot: 2_000n,
    tick: 100n,
    planningMark: 688_000n,
  },
  {
    id: 7,
    symbol: "GME",
    assetClass: stock,
    feed: 1160,
    feedAccount: "BjxWySYsKPbDfsNxLRPocTEB55RRPbAuWqMqUJHVgqpE",
    decimals: 5,
    baseDecimals: 6,
    baseLot: 50_000n,
    tick: 100n,
    planningMark: 1_027_000n,
  },
  {
    id: 8,
    symbol: "SPYx",
    assetClass: ASSET_CLASS.index,
    feed: 1843,
    feedAccount: "CWMAJWFKWt3ftkmvFNdmEDsaQeSc2TTKtkVAUgMHNdTo",
    decimals: 8,
    baseDecimals: 6,
    baseLot: 1_000n,
    tick: 100n,
    planningMark: 731_010n,
  },
  {
    id: 9,
    symbol: "XAU",
    assetClass: ASSET_CLASS.metal,
    feed: 346,
    feedAccount: "9Eko45pM9kMQpz9N5d6Rcki8FMKUeyFb1tWhvixhBHBn",
    decimals: 3,
    baseDecimals: 6,
    baseLot: 200n,
    tick: 100n,
    planningMark: 719_210n,
  },
  {
    id: 10,
    symbol: "XAG",
    assetClass: ASSET_CLASS.metal,
    feed: 345,
    feedAccount: "EB7efVhxL25Jthxf6jJyzFdbJnRvsvJ2CurdRxyGucmS",
    decimals: 5,
    baseDecimals: 6,
    baseLot: 20_000n,
    tick: 100n,
    planningMark: 828_600n,
  },
];

/** The launch's risk settings, the same on every market. */
export const LAUNCH_RISK = {
  imBps: 2_000,
  mmBps: 1_000,
  liqPenaltyBps: 100,
  takerFeeBps: 5,
  /** The smallest order, 1 USDC. */
  minNotional: 1_000_000n,
} as const;

/** The funding step a market with an extension is charged by, in seconds. */
export const FUNDING_STEP = 3_600n;

/** The funding settings of an asset class (docs/next-layout/05-markets-risk-funding-and-sessions.md, 5.2). */
export function launchExtSettings(assetClass: number): MarketExtSettings {
  return {
    assetClass,
    baseMicroBp: 1_000_000,
    skewMaxMicroBp: 10_000_000,
    scaleAtoms: 10_000_000_000n,
    multPpm: assetClass === crypto ? 1_000_000 : 500_000,
  };
}

/**
 * The limits a launch market is created with: `base`, the mainnet profile's limits,
 * with the launch's risk settings, its class's funding cap and step, and
 * `openInterestCap`, what the insurance set aside for this market covers at its
 * planning mark (`openInterestCapFor` of the operator profiles), a fifth of it per seat.
 */
export function launchLimits(
  market: LaunchMarket,
  base: MarketLimits,
  openInterestCap: bigint,
): MarketLimits {
  return {
    ...base,
    ...LAUNCH_RISK,
    fundingCapBps: market.assetClass === crypto ? 50 : 25,
    fundingInterval: FUNDING_STEP,
    openInterestCap,
    positionCap: openInterestCap / 5n,
  };
}

/** The settings `createMarket` takes for `market`, in USDC, collateral token 0, with `limits`. */
export function launchMarketSettings(
  market: LaunchMarket,
  limits: MarketLimits,
): MarketSettings {
  return {
    kind: MARKET_KIND.perp,
    baseSymbol: market.symbol,
    quoteSymbol: "USDC",
    baseToken: 0,
    quoteToken: 0,
    tick: market.tick,
    baseLot: market.baseLot,
    capacity: 1_024,
    limits,
    priceSource: {
      feed: market.feed,
      baseDecimals: market.baseDecimals,
      quoteDecimals: 6,
    },
  };
}
