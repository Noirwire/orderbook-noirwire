import {
  PublicKey,
  SYSVAR_INSTRUCTIONS_PUBKEY,
  TransactionInstruction,
} from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
  PERMISSION_PROGRAM_ID,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { instructionData } from "../bytes.js";
import { MAX_MARKETS, PROGRAM_ID } from "../constants.js";
import {
  assetKind,
  Instructions,
  marketLimitsData,
  marketSettingsData,
  orderKeyCall,
  type AccountsSweep,
  type AssetKind,
  type LiquidationRange,
  type MarketAccess,
  type MarketLimits,
  type MarketSettings,
  type OrderInput,
  type OrderKeyCall,
} from "../instructions.js";
import { Addresses, type CustodyToken } from "../addresses.js";
import { SECRET_LEN } from "../internal/sizes.js";
import {
  AddressesV4,
  POOL_PAGE_NUMBERS,
  RISK_ROWS_PER_PAGE,
} from "./accounts.js";
import {
  extSettingsData,
  marketExtAddress,
  type MarketExtSettings,
} from "./funding.js";
import { CURSOR_SEED } from "./inbox.js";
import { METER_SEED } from "./meter.js";
import type { SizingSettings } from "./sizing.js";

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

/** The decimals a market's price may be stored with. */
export const PRICE_DECIMALS = [8, 5, 3] as const;

/**
 * The pool accounts a call names after its risk pages: the sidecar, then the pool pages
 * by number, 1 to 8, each once and writable. Left out, the call names none. Once the
 * pool is on, a call that may touch another seat (an order, a liquidation, a reconcile)
 * names all eight, `POOL_PAGE_NUMBERS`; a call on the caller's own seat names at least
 * its home page (`homePageOf`) when the seat holds a position in the pool.
 */
export type PoolPart = { poolPages?: number[] };

/** What `place_order_v4` takes besides an order key's usual call: the risk pages the order is valued against. */
export type PlaceOrderV4Call = Omit<OrderKeyCall, "riskMarkets"> &
  PoolPart & {
    /**
     * The risk pages to pass, by page number: exactly the pages that hold the row of the
     * market and, for a perp market or a liquidation, of every perp market the exchange
     * has, in rising order, each once. The market's own page is writable.
     */
    riskPages: number[];
    /**
     * The market has an extension (the root record's `marketsWithExt`): it is named
     * writable, and the market's funding clock settles before the call. Left out, the
     * extension's address is named read-only, which a market with one refuses.
     */
    withExt?: boolean;
    /**
     * The market has a published trigger heap (`Root4.heapCapacities[marketId]` above
     * zero): an order names it last, since its fills arm the exits of the makers it
     * fills. A market with one refuses an order without it. An order that carries exits
     * names it either way.
     */
    withHeap?: boolean;
  };

/**
 * What `cancel_order_v4`, `cancel_all_v4` and `sync_view_v4` take: an order key's usual
 * call, and the risk pages and extension flag an order on the market takes, which the call
 * names with an order's flags and never reads, so no public account's signature list tells
 * it from an order. Left out, `riskPages` is the page of the market's own row, which is all
 * an order names only while every perp market's row is on that page: a caller names the
 * pages an order names, as `TraderClient` does from the root record
 * (`NextLayoutValuation`).
 */
export type CancelV4Call = Omit<OrderKeyCall, "riskMarkets"> &
  PoolPart &
  Partial<Pick<PlaceOrderV4Call, "riskPages" | "withExt">>;

/**
 * What `transfer_between_balances_v4` takes: an order key's usual call with no market,
 * and exactly the risk pages, by number and in rising order, that hold the row of every
 * perp market the exchange has. Once the pool is on the call names the sidecar, writable,
 * which `poolPages` brings: pass `poolPages`, `[]` when the seat holds nothing in the
 * pool, or the call is refused with `PrincipalUnnamed`.
 */
export type TransferV4Call = Omit<OrderKeyCall, "riskMarkets" | "marketId"> &
  PoolPart & {
    riskPages: number[];
  };

/** An account the rollup creates or closes with its owner-only permission: the account, then the permission. */
const sealed = (account: PublicKey): Meta[] => [
  writable(account),
  writable(permissionPdaFromAccount(account)),
];

/**
 * One take profit or stop loss as a trader asks for it
 * (docs/next-layout/01-seats-pool-and-conditional-orders.md, 12.2).
 */
export type ExitSpec = {
  /** `EXIT_KIND.takeProfit` or `EXIT_KIND.stopLoss`. */
  kind: number;
  /** `EXIT_WHOLE` to close the whole position. */
  flags: number;
  shareBps?: number;
  size?: number;
  trigger: bigint;
  /** The worst price the close may fill at; zero or left out for the default. */
  worst?: bigint;
  /** Unix seconds after which the exit is dead; zero or left out for never. */
  expiry?: bigint;
  /** The receipt secret of the order the exit places when it fires. */
  secret: Uint8Array;
};

/** `specs` after `data` as the program reads a list of them: a u32 count, then 48 bytes each. */
const exitSpecs = (
  data: ReturnType<typeof instructionData>,
  specs: ExitSpec[],
) => {
  data.u32(specs.length);
  for (const spec of specs) exitSpec(data, spec);
  return data;
};

/** One spec's 48 bytes after `data`. */
const exitSpec = (data: ReturnType<typeof instructionData>, spec: ExitSpec) =>
  data
    .u8(spec.kind)
    .u8(spec.flags)
    .u16(spec.shareBps ?? 0)
    .u32(spec.size ?? 0)
    .u64(spec.trigger)
    .u64(spec.worst ?? 0n)
    .i64(spec.expiry ?? 0n)
    .fixed(spec.secret, SECRET_LEN);

/** The data of an instruction that opens with the four order keys. */
const withOrderKeys = (name: string, orderKeys: PublicKey[]) => {
  const data = instructionData(name);
  for (const key of orderKeys) data.pubkey(key);
  return data;
};

/** Builds the instructions of the next layout, with the accounts in the program's order. */
export class InstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;
  private readonly current: Instructions;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
    this.current = new Instructions(programId);
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }

  /**
   * `set_paused` resuming the exchange on the next layout: it names the root record and
   * the extension of every market in `withExt` (the root record's `marketsWithExt`), and
   * is refused with `PauseNotSettled` while a running clock among them has not settled
   * since the pause (`updateFunding` for its market, sent first, settles it).
   */
  resume(admin: PublicKey, withExt: number[]) {
    return this.current.setPaused(admin, false, [
      this.next.root4,
      ...withExt.map((marketId) => marketExtAddress(this.programId, marketId)),
    ]);
  }

  /** The custody meter, which books every collateral flow into or out of custody. */
  private get meter(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(METER_SEED)],
      this.programId,
    )[0];
  }

  /**
   * The custody meter writable, then the deposit cursor read-only: an outflow of custody
   * books the meter and reads the cursor's unswept credit, which covers the meter beside
   * custody.
   */
  private outflowMetas(): Meta[] {
    return [
      writable(this.meter),
      readonly(
        PublicKey.findProgramAddressSync(
          [Buffer.from(CURSOR_SEED)],
          this.programId,
        )[0],
      ),
    ];
  }

  /** The risk pages named, all read-only but the page `marketId`'s own row is in, when given. */
  private riskPageMetas(pages: number[], marketId?: number): Meta[] {
    const own =
      marketId === undefined
        ? undefined
        : Math.floor(marketId / RISK_ROWS_PER_PAGE);
    return pages.map((page) =>
      page === own
        ? writable(this.next.riskPage(page))
        : readonly(this.next.riskPage(page)),
    );
  }

  /** The ledger and the risk pages `pages`, read only, that the sizing check reads; nothing when it is left out. */
  private sizingMetas(pages?: number[]): Meta[] {
    if (pages === undefined) return [];
    return [
      readonly(this.addresses.ledger),
      ...pages.map((page) => readonly(this.next.riskPage(page))),
    ];
  }

  /** The sidecar and the pool pages `poolPages` names, writable; nothing when it is left out. */
  private poolMetas(poolPages?: number[]): Meta[] {
    if (poolPages === undefined) return [];
    return [
      writable(this.next.sidecar),
      ...poolPages.map((page) => writable(this.next.poolPage(page))),
    ];
  }

  /**
   * Admin only: creates pool page `page`, 1 to 8, with `slots` slots, 1 to
   * `POOL_CREATE_SLOTS`, sealed and paid by the exchange.
   */
  addPoolPage(admin: PublicKey, page: number, slots: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        ...sealed(this.next.poolPage(page)),
        ...this.rollupPrograms(),
      ],
      instructionData("add_pool_page_v4").u32(page).u16(slots).build(),
    );
  }

  /** Admin only: adds `slots` slots, 1 to `POOL_GROW_SLOTS`, to pool page `page`, paid by the exchange. */
  growPoolPage(admin: PublicKey, page: number, slots: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.poolPage(page)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("grow_pool_page_v4").u32(page).u16(slots).build(),
    );
  }

  /**
   * Anyone, the fee payer alone signing: copies each pool page's capacity and free slots
   * above its reserve into the root record, where `decodeRoot4` reads them as
   * `poolSupply`. `pages` must be all eight, each once, in any order.
   */
  publishPoolSupply(pages: number[] = POOL_PAGE_NUMBERS) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.next.root4),
        ...pages.map((page) => readonly(this.next.poolPage(page))),
      ],
      instructionData("publish_pool_supply_v4").build(),
    );
  }

  /**
   * A test network's build only: the admin creates the sidecar, then grows it a step per
   * call, paid by the exchange. The call that gives it a row for every seat names the
   * eight pool pages, `poolPages`, and turns the pool on.
   */
  devSidecar(admin: PublicKey, poolPages: number[] = []) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        readonly(this.addresses.ledger),
        ...sealed(this.next.sidecar),
        ...this.rollupPrograms(),
        ...poolPages.map((page) => writable(this.next.poolPage(page))),
      ],
      instructionData("dev_sidecar_v4").build(),
    );
  }

  /**
   * A test network's build only: the admin sets the reserve of pool page `page`, the free
   * slots that only a liquidation takeover may claim.
   */
  devPoolReserve(admin: PublicKey, page: number, reserve: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.poolPage(page)),
      ],
      instructionData("dev_pool_reserve_v4").u32(page).u32(reserve).build(),
    );
  }

  /**
   * A test network's build only: the admin moves an exchange of the current layout to the
   * next one, creating the root record, the next layout's statistics and risk page 0 with
   * a row for each of `marketIds`, which must be every market the exchange has, each
   * ready. Every id below `MAX_MARKETS` is named in rising order: a market of
   * `marketIds` by its market, book and price feed, and any other id by its market
   * address alone.
   */
  devActivate(admin: PublicKey, marketIds: number[]) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        writable(this.next.riskPage(0)),
        writable(this.next.stats4),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
        ...Array.from({ length: MAX_MARKETS }, (_, id) =>
          marketIds.includes(id)
            ? this.addresses.riskAccounts(id)
            : [this.addresses.market(id)],
        )
          .flat()
          .map(readonly),
      ],
      instructionData("dev_activate_v4").build(),
    );
  }

  /**
   * A test network's build only: the admin creates risk page `page`, 1 to 6, empty and
   * paid by the exchange, before the first market of ids `8 * page` to `8 * page + 7`.
   */
  devCreateRiskPage(admin: PublicKey, page: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.riskPage(page)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("dev_create_risk_page_v4").u8(page).build(),
    );
  }

  /**
   * The admin sets the root record's feature gates to `gates`, one newly set bit a call.
   * A change that opens `GROUP_WAIT`, by its own bit or by a gate under a stored one,
   * names in `riskPages` the page of every perp market the root record names, by rising
   * page number, and is refused `GroupWaitUnsettled` while profit waits; any other names
   * none.
   */
  setFeatures(admin: PublicKey, gates: number, riskPages: number[] = []) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.root4),
        ...this.riskPageMetas(riskPages),
      ],
      instructionData("set_features_v4").u32(gates).build(),
    );
  }

  /** `createMarket` on the next layout, for a price stored with `decimals` decimals (8, 5 or 3). */
  createMarket(
    admin: PublicKey,
    marketId: number,
    settings: MarketSettings,
    decimals: number,
  ) {
    const book = this.addresses.book(marketId);
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        writable(this.addresses.market(marketId)),
        writable(book),
        writable(this.addresses.tape(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
        writable(permissionPdaFromAccount(book)),
        readonly(PERMISSION_PROGRAM_ID),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      marketSettingsData(
        instructionData("create_market_v4").u8(marketId),
        settings,
      )
        .u8(decimals)
        .build(),
    );
  }

  /**
   * `finalize_market` on the next layout: the live call's accounts, then the root
   * record and the risk page of the market's row, which the program reads to
   * finalize only a perp `create_market_v4` made.
   */
  finalizeMarket(admin: PublicKey, marketId: number) {
    const live = this.current.finalizeMarket(admin, marketId);
    return this.instruction(
      [
        ...live.keys,
        readonly(this.next.root4),
        readonly(this.next.riskPageOf(marketId)),
      ],
      live.data,
    );
  }

  /**
   * A test network's build only: `publishPrice` on the next layout, which also writes the
   * market's risk row. A market with an extension (`withExt`) settles its funding clock
   * at the old mark first, with its book writable.
   */
  publishPrice(
    oracle: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
    withExt = false,
  ) {
    return this.instruction(
      [
        signer(oracle),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.addresses.market(marketId)),
        this.bookMeta(marketId, withExt),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
        this.clockMeta(marketId, withExt),
      ],
      instructionData("publish_price_v4")
        .u8(marketId)
        .u64(price)
        .i64(publishTime)
        .build(),
    );
  }

  /**
   * `syncPrice` on the next layout: anyone may hand a market its bound price account,
   * `oraclePrice`, which may store 8, 5 or 3 decimals. The market's risk row follows
   * whatever the sync changed, in the same transaction. A market with an extension
   * (`withExt`, the root record's `marketsWithExt`) is synced with it and its book
   * writable: its funding clock settles at the mark before the sync.
   */
  syncPrice(marketId: number, oraclePrice: PublicKey, withExt = false) {
    const book = this.addresses.book(marketId);
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        withExt ? writable(book) : readonly(book),
        writable(this.addresses.priceFeed(marketId)),
        readonly(oraclePrice),
        writable(this.next.riskPageOf(marketId)),
        readonly(this.next.root4),
        ...this.extMetas(marketId, withExt),
      ],
      instructionData("sync_price_v4").u8(marketId).build(),
    );
  }

  /** The market's extension, writable, after a call's own accounts when it has one. */
  private extMetas(marketId: number, withExt: boolean): Meta[] {
    return withExt
      ? [writable(marketExtAddress(this.programId, marketId))]
      : [];
  }

  /**
   * The account a call that settles the market's funding clock names in the extension's
   * place: the extension, writable for a market with one (`withExt`), read-only for one
   * without, whose call reads nothing there.
   */
  private clockMeta(marketId: number, withExt = false): Meta {
    const ext = marketExtAddress(this.programId, marketId);
    return withExt ? writable(ext) : readonly(ext);
  }

  /** The market's book, writable when the call settles the market's funding clock (`withExt`). */
  private bookMeta(marketId: number, withExt: boolean): Meta {
    const book = this.addresses.book(marketId);
    return withExt ? writable(book) : readonly(book);
  }

  /**
   * `setPriceSource` on the next layout: rebinds a paused market to feed number `feed` and
   * sets its risk row. A market with an extension (`withExt`) settles its funding clock
   * first.
   */
  setPriceSource(
    admin: PublicKey,
    marketId: number,
    feed: number,
    withExt = false,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
        readonly(this.next.root4),
        this.clockMeta(marketId, withExt),
      ],
      instructionData("set_price_source_v4").u8(marketId).u32(feed).build(),
    );
  }

  /**
   * A test network's build only: `resetPrice` on the next layout, which also sets the
   * market's risk row. A market with an extension (`withExt`) settles its funding clock
   * first, with its book writable.
   */
  resetPrice(
    admin: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
    withExt = false,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        this.bookMeta(marketId, withExt),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
        readonly(this.next.root4),
        this.clockMeta(marketId, withExt),
      ],
      instructionData("reset_price_v4")
        .u8(marketId)
        .u64(price)
        .i64(publishTime)
        .build(),
    );
  }

  /**
   * `resumeMarket` on the next layout. `riskPages` are the pages that hold the row of
   * every perp market the exchange has, and of the market itself: the shortfalls are read
   * from them. The market's own page is writable. A market with an extension (`withExt`)
   * settles its funding clock first, so the paused span charges nothing.
   */
  resumeMarket(
    admin: PublicKey,
    marketId: number,
    riskPages: number[],
    withExt = false,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.market(marketId)),
        this.bookMeta(marketId, withExt),
        readonly(this.addresses.priceFeed(marketId)),
        this.clockMeta(marketId, withExt),
        ...this.riskPageMetas(riskPages, marketId),
      ],
      instructionData("resume_market_v4").u8(marketId).build(),
    );
  }

  /**
   * The accounts of an admin call that changes one market and sets its risk row from the
   * market's accounts; a market with an extension (`withExt`) settles its funding clock
   * first.
   */
  private administerMarket(
    admin: PublicKey,
    marketId: number,
    withExt: boolean,
  ): Meta[] {
    return [
      signer(admin),
      readonly(this.addresses.exchange),
      writable(this.addresses.market(marketId)),
      this.bookMeta(marketId, withExt),
      readonly(this.addresses.priceFeed(marketId)),
      writable(this.next.riskPageOf(marketId)),
      readonly(this.next.root4),
      this.clockMeta(marketId, withExt),
    ];
  }

  /** `restrictMarket` on the next layout: pauses a market or leaves it reduce-only, and sets its risk row. */
  restrictMarket(
    admin: PublicKey,
    marketId: number,
    status: number,
    withExt = false,
  ) {
    return this.instruction(
      this.administerMarket(admin, marketId, withExt),
      instructionData("restrict_market_v4").u8(marketId).u8(status).build(),
    );
  }

  /**
   * `updateMarket` on the next layout: the same limits under the same bounds, and the
   * market's risk row set from them in the same transaction. A change of `imBps` or
   * `mmBps` is refused unless the market is reduce-only or paused (`restrictMarket`),
   * and `mmBps` rises by 100 at most in one call. While the sizing check is on
   * (`SIZING`), `sizingPages` are the risk pages of every perp market, which the check
   * reads with the ledger.
   */
  updateMarket(
    admin: PublicKey,
    marketId: number,
    limits: MarketLimits,
    withExt = false,
    sizingPages?: number[],
  ) {
    return this.instruction(
      [
        ...this.administerMarket(admin, marketId, withExt),
        ...this.sizingMetas(sizingPages),
      ],
      marketLimitsData(
        instructionData("update_market_v4").u8(marketId),
        limits,
      ).build(),
    );
  }

  /**
   * `setMarketAccess` on the next layout, with its accounts. A market with its maker
   * list off, as every market is created on the next layout, takes resting orders from
   * any seat.
   */
  setMarketAccess(admin: PublicKey, marketId: number, access: MarketAccess) {
    return this.instruction(
      this.current.setMarketAccess(admin, marketId, access).keys,
      instructionData("set_market_access_v4")
        .u8(marketId)
        .bool(access.makersListed)
        .bool(access.takersListed)
        .build(),
    );
  }

  /**
   * `setSeatAccess` on the next layout: the admin sets the taker list and the block of
   * `owner`'s seat, both at once, and keeps its maker list, so no order is cancelled. A
   * blocked seat sends reduce-only orders only. `takerMarkets` names perp markets of ids
   * 0 to 7 only. A seat that holds a position in the pool needs `poolPages`.
   */
  setSeatAccess(
    admin: PublicKey,
    owner: PublicKey,
    takerMarkets: bigint,
    blocked: boolean,
    poolPages?: number[],
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.poolMetas(poolPages),
      ],
      instructionData("set_seat_access_v4")
        .pubkey(owner)
        .u64(takerMarkets)
        .bool(blocked)
        .build(),
    );
  }

  /** The data `place_order_v4` and the liquidations start with: the order key's call. */
  private keyedData(
    name:
      | "place_order_v4"
      | "liquidate_v4"
      | "liquidate_range_v4"
      | "liquidate_accounts_v4"
      | "set_trigger_v4"
      | "cancel_trigger_v4"
      | "replace_trigger_v4"
      | "list_exits_v4"
      | "cancel_exits_v4",
    call: PlaceOrderV4Call,
  ) {
    return instructionData(name)
      .i64(call.expiresAt)
      .pubkey(call.replacement)
      .u64(call.clientOrderId)
      .u8(call.marketId);
  }

  /** The fixed accounts of `place_order_v4`, before its risk pages. */
  private orderAccounts(call: PlaceOrderV4Call): Meta[] {
    return [
      signer(call.orderKey),
      writable(this.addresses.view(call.owner)),
      readonly(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.addresses.ledger),
      writable(this.addresses.market(call.marketId)),
      writable(this.addresses.book(call.marketId)),
      readonly(this.addresses.priceFeed(call.marketId)),
      writable(this.addresses.tape(call.marketId)),
      writable(this.next.stats4),
    ];
  }

  /** The accounts of `place_order_v4`, which the liquidations name too. */
  private orderMetas(call: PlaceOrderV4Call): Meta[] {
    return [
      ...this.orderAccounts(call),
      this.clockMeta(call.marketId, call.withExt),
      ...this.riskPageMetas(call.riskPages, call.marketId),
      ...this.poolMetas(call.poolPages),
    ];
  }

  /**
   * The accounts of the liquidations: those of `place_order_v4` with every risk page
   * writable, since a takeover may mark a closed market's row on any of them
   * (`docs/next-layout/08-loss-bounds.md`, 4.5).
   */
  private liquidationMetas(call: PlaceOrderV4Call): Meta[] {
    const pages = call.riskPages.map((page) => this.next.riskPage(page));
    return this.orderMetas(call).map((meta) =>
      pages.some((page) => page.equals(meta.pubkey))
        ? writable(meta.pubkey)
        : meta,
    );
  }

  /**
   * The accounts of an exit call: those of `place_order_v4`, the market's extension with
   * the same flag (`withExt`), then the market's heap, so no public account's signature
   * list tells an exit call from an order.
   */
  private exitMetas(call: PlaceOrderV4Call): Meta[] {
    return [
      ...this.orderAccounts(call),
      this.clockMeta(call.marketId, call.withExt),
      writable(this.next.heap(call.marketId)),
      ...this.riskPageMetas(call.riskPages, call.marketId),
      ...this.poolMetas(call.poolPages),
    ];
  }

  /**
   * Sets up to eight take profits and stop losses, all or none, on the caller's position
   * on `call.marketId`, with the accounts of `placeOrder` and the market's heap; once the
   * pool is on it names all eight pool pages. The position's first take profit and first
   * stop loss take its two places; any other is best effort, and may be refused for room
   * (`HeapBestEffortFull` and the page's refusals). A refusal that
   * depends on the seat is one result in the view; a set writes one result a spec, in the
   * order given, each carrying its record's handle in `orderSeq` (`exitHandleOf`).
   */
  setTrigger(call: PlaceOrderV4Call, ...specs: ExitSpec[]) {
    return this.instruction(
      this.exitMetas(call),
      exitSpecs(this.keyedData("set_trigger_v4", call), specs).build(),
    );
  }

  /**
   * Cancels the caller's exit on `call.marketId` that `handle` names (`exitHandleOf`), with
   * the accounts of `setTrigger`. A handle that names no exit of the seat on the market is
   * a result in the view with `ExitNotFound`.
   */
  cancelTrigger(call: PlaceOrderV4Call, handle: bigint) {
    return this.instruction(
      this.exitMetas(call),
      this.keyedData("cancel_trigger_v4", call).u64(handle).build(),
    );
  }

  /**
   * Replaces the caller's exit on `call.marketId` that `handle` names with `spec`, of the
   * same kind, in one call, with the accounts of `setTrigger`: the new exit keeps the old
   * one's place and room, and its handle is the result's `orderSeq`; the old handle names
   * nothing from then on. A refusal (`ExitNotFound`, `ExitInvalid`, `ExitLimit`) is a
   * result in the view and changes nothing.
   */
  replaceTrigger(call: PlaceOrderV4Call, handle: bigint, spec: ExitSpec) {
    return this.instruction(
      this.exitMetas(call),
      exitSpec(
        this.keyedData("replace_trigger_v4", call).u64(handle),
        spec,
      ).build(),
    );
  }

  /**
   * Writes the caller's live exits on `call.marketId` into its own view, with the accounts
   * of `setTrigger`: read them with `exitsOfView`. Nothing else is written.
   */
  listExits(call: PlaceOrderV4Call) {
    return this.instruction(
      this.exitMetas(call),
      this.keyedData("list_exits_v4", call).build(),
    );
  }

  /**
   * Takes back every exit of the caller's position on `call.marketId`, without handles,
   * with the accounts of `setTrigger`; the result's `cancelled` says how many went.
   */
  cancelExits(call: PlaceOrderV4Call) {
    return this.instruction(
      this.exitMetas(call),
      this.keyedData("cancel_exits_v4", call).build(),
    );
  }

  /**
   * Anyone: releases up to `max`, 1 to `REAP_MAX`, of seat `seat`'s exits on `marketId`
   * that no longer protect a position, and the pool slot of a position in the pool whose
   * last exit that was once it is no longer in use. Names the sidecar and `poolPages`, the
   * seat's home page; without them the call fails with `ChainIncomplete`. The market's book
   * is read for the orders exits ride on.
   */
  reapExits(seat: number, marketId: number, max: number, poolPages?: number[]) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.next.heap(marketId)),
        readonly(this.addresses.book(marketId)),
        ...this.poolMetas(poolPages),
      ],
      instructionData("reap_exits_v4").u32(seat).u8(marketId).u8(max).build(),
    );
  }

  /**
   * Admin only: creates perp market `marketId`'s trigger heap, sealed and paid by the
   * exchange, and publishes its capacity in the root record (`Root4.heapCapacities`).
   */
  addHeap(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        ...sealed(this.next.heap(marketId)),
        ...this.rollupPrograms(),
      ],
      instructionData("add_heap_v4").u8(marketId).build(),
    );
  }

  /**
   * Admin only: adds `HEAP_GROW_ENTRIES` entries to market `marketId`'s heap, paid by the
   * exchange, and publishes the grown capacity in the root record.
   */
  growHeap(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        writable(this.next.heap(marketId)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("grow_heap_v4").u8(marketId).build(),
    );
  }

  /**
   * Anyone: fires up to `max`, 1 to `MAX_FIRES_PER_PASS`, of `marketId`'s exits the mark
   * has crossed, each as its owner's reduce-only order. Names the instructions sysvar, the
   * risk pages of every perp market by rising page number, the market's own writable, then
   * the pool, all eight pages once it is on. Send it as its own instruction, beside none
   * but the program's `syncPrice` and the compute budget program's, or it fails with
   * `FireNotAlone`. A market with an extension (`withExt`) settles its funding clock
   * before the exits fire; while its session is closed each fill only shrinks its maker.
   */
  fireTriggers(
    marketId: number,
    max: number,
    riskPages: number[],
    poolPages?: number[],
    withExt = false,
  ) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        writable(this.addresses.tape(marketId)),
        writable(this.next.stats4),
        writable(this.next.heap(marketId)),
        readonly(SYSVAR_INSTRUCTIONS_PUBKEY),
        this.clockMeta(marketId, withExt),
        ...this.riskPageMetas(riskPages, marketId),
        ...this.poolMetas(poolPages),
      ],
      instructionData("fire_triggers_v4").u8(marketId).u8(max).build(),
    );
  }

  /**
   * `placeOrder` on the next layout, valued against the risk pages in `call.riskPages`.
   * An order that opens or adds to a position may carry up to eight `exits`, each with a
   * `shareBps` of what it opens or the whole of it, which the market's heap then holds
   * (`orderWithExits` sends more than fit). The heap is named last, with exits or with
   * `call.withHeap`.
   */
  placeOrder(
    call: PlaceOrderV4Call,
    order: OrderInput,
    exits: ExitSpec[] = [],
  ) {
    const heap =
      call.withHeap || exits.length > 0
        ? [writable(this.next.heap(call.marketId))]
        : [];
    return this.instruction(
      [...this.orderMetas(call), ...heap],
      exitSpecs(
        this.keyedData("place_order_v4", call)
          .u8(order.side)
          .u8(order.orderType)
          .u64(order.price)
          .u64(order.size)
          .fixed(order.secret, SECRET_LEN)
          .bool(order.reduceOnly)
          .i64(order.expiry ?? 0n),
        exits,
      ).build(),
    );
  }

  /**
   * `liquidate` on the next layout, with the accounts of `placeOrder` and every risk page
   * writable: every perp market is valued from the risk pages in `call.riskPages`, the
   * market's own page is rewritten, and another market's row may be marked for a debt
   * the takeover left on a leg there. With `PROFIT_WAIT` on, a risk page named read only
   * is refused `DebtMarkUnnamed` before any seat is valued, here and in
   * `liquidateRange` and `liquidateAccounts`. It runs while the exchange is paused and
   * while the core switch is closed.
   */
  liquidate(
    call: PlaceOrderV4Call,
    target: number,
    size: bigint,
    worstPrice: bigint,
  ) {
    return this.instruction(
      this.liquidationMetas(call),
      this.keyedData("liquidate_v4", call)
        .u32(target)
        .u64(size)
        .u64(worstPrice)
        .build(),
    );
  }

  /**
   * `liquidateRange` on the next layout, with the accounts and valuation of `liquidate`.
   * Send it with `extendCompute` and a compute budget above the default.
   */
  liquidateRange(call: PlaceOrderV4Call, range: LiquidationRange) {
    return this.instruction(
      this.liquidationMetas(call),
      this.keyedData("liquidate_range_v4", call)
        .u32(range.start)
        .u16(range.count)
        .u64(range.size)
        .u64(range.worstPrice)
        .u8(range.maxTakeovers)
        .build(),
    );
  }

  /**
   * `liquidate_accounts_v4`, the account-wide sweep, with the accounts of
   * `liquidateRange`: `call.marketId` is the market the call may take positions over
   * on, and every seat is valued once from the risk pages for all its markets. Send
   * it with the whole compute budget; `accountsCursor` reads where it ended.
   */
  liquidateAccounts(call: PlaceOrderV4Call, sweep: AccountsSweep) {
    return this.instruction(
      this.liquidationMetas(call),
      this.keyedData("liquidate_accounts_v4", call)
        .u32(sweep.start)
        .u16(sweep.count)
        .u8(sweep.fromMarket)
        .u64(sweep.size)
        .u64(sweep.worstPrice)
        .u8(sweep.maxTakeovers)
        .build(),
    );
  }

  /** The accounts of the next layout's shortfall covers. */
  private coverMetas(marketId: number, poolPages?: number[]): Meta[] {
    return [
      readonly(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.addresses.ledger),
      writable(this.addresses.market(marketId)),
      writable(this.next.riskPageOf(marketId)),
      ...this.poolMetas(poolPages),
    ];
  }

  /**
   * `coverShortfall` on the next layout, which also writes the market's risk row. Without
   * `poolPages`, all eight, a seat that holds a position in the pool is not read as flat.
   */
  coverShortfall(marketId: number, seat: number, poolPages?: number[]) {
    return this.instruction(
      this.coverMetas(marketId, poolPages),
      instructionData("cover_shortfall_v4").u8(marketId).u32(seat).build(),
    );
  }

  /** `coverShortfallRange` on the next layout, which also writes the market's risk row; `poolPages` as `coverShortfall`. */
  coverShortfallRange(
    marketId: number,
    start: number,
    count: number,
    poolPages?: number[],
  ) {
    return this.instruction(
      this.coverMetas(marketId, poolPages),
      instructionData("cover_shortfall_range_v4")
        .u8(marketId)
        .u32(start)
        .u16(count)
        .build(),
    );
  }

  /**
   * `reconcileShortfall` on the next layout. `perpMarketIds` must be every perp market
   * the exchange has, in rising order, and `riskPages` the pages that hold their rows,
   * each rewritten when its market's record changes. Send it with the compute limit
   * `reconcileShortfall` names. Once the pool is on, `poolPages` are all eight.
   */
  reconcileShortfall(
    perpMarketIds: number[],
    riskPages: number[],
    count: number,
    poolPages?: number[],
  ) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        ...perpMarketIds.map((id) => writable(this.addresses.market(id))),
        ...riskPages.map((page) => writable(this.next.riskPage(page))),
        ...this.poolMetas(poolPages),
      ],
      instructionData("reconcile_shortfall_v4").u16(count).build(),
    );
  }

  /**
   * `reconcileShortfall` over the perp markets of ids `first` to `last` alone.
   * `perpMarketIds` must be every perp market of that range, in rising order, and
   * `riskPages` the pages that hold their rows. The seats' sweep is the one every form
   * shares; the call that reads the last seat lowers only the range's records, and never
   * below what flat seats owe beyond the records outside it.
   */
  reconcileShortfallRange(
    first: number,
    last: number,
    perpMarketIds: number[],
    riskPages: number[],
    count: number,
    poolPages?: number[],
  ) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        ...perpMarketIds.map((id) => writable(this.addresses.market(id))),
        ...riskPages.map((page) => writable(this.next.riskPage(page))),
        ...this.poolMetas(poolPages),
      ],
      instructionData("reconcile_shortfall_range_v4")
        .u8(first)
        .u8(last)
        .u16(count)
        .build(),
    );
  }

  /** `fundInsurance` on the next layout. */
  fundInsurance(
    admin: PublicKey,
    from: PublicKey,
    token: CustodyToken,
    amount: bigint,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        ...this.current.custodyLeg(token, from),
        writable(this.meter),
      ],
      instructionData("fund_insurance_v4").u64(amount).build(),
    );
  }

  /** `moveFeesToInsurance` on the next layout. */
  moveFeesToInsurance(admin: PublicKey, amount: bigint) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
      ],
      instructionData("move_fees_to_insurance_v4").u64(amount).build(),
    );
  }

  /**
   * `collectFees` on the next layout. `riskPages` are the pages that hold the row of
   * every perp market the exchange has; collateral is refused while any of them records
   * a shortfall or a source that is not healthy.
   */
  collectFees(
    admin: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskPages: number[],
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        ...this.current.custodyLeg(token, to),
        ...this.outflowMetas(),
        ...this.riskPageMetas(riskPages),
      ],
      assetKind(instructionData("collect_fees_v4"), asset).u64(amount).build(),
    );
  }

  /** What `update_funding_v4` names, which `schedule_funding_v4` names again for the task. */
  private fundingMetas(marketId: number): Meta[] {
    return [
      readonly(this.addresses.exchange),
      writable(this.addresses.market(marketId)),
      writable(this.addresses.book(marketId)),
      readonly(this.addresses.priceFeed(marketId)),
      writable(this.next.riskPageOf(marketId)),
    ];
  }

  /**
   * `updateFunding` on the next layout, which also writes the funding index to the
   * market's risk row. Anyone may send it, at any time and as often as they like: a
   * market whose funding clock runs is charged the same whatever the schedule. A market
   * with an extension (`withExt`) is named with it.
   */
  updateFunding(marketId: number, withExt = false) {
    return this.instruction(
      [
        ...this.fundingMetas(marketId),
        readonly(this.next.root4),
        ...this.extMetas(marketId, withExt),
      ],
      instructionData("update_funding_v4").u8(marketId).build(),
    );
  }

  /** `scheduleFunding` on the next layout: the task calls `update_funding_v4`, with the market's extension when it has one now (`withExt`). */
  scheduleFunding(
    admin: PublicKey,
    marketId: number,
    taskId: bigint,
    intervalMs: bigint,
    iterations: bigint,
    withExt = false,
  ) {
    return this.instruction(
      [
        { pubkey: admin, isSigner: true, isWritable: true },
        ...this.fundingMetas(marketId),
        readonly(MAGIC_PROGRAM_ID),
        readonly(this.next.root4),
        ...this.extMetas(marketId, withExt),
      ],
      instructionData("schedule_funding_v4")
        .u8(marketId)
        .i64(taskId)
        .i64(intervalMs)
        .i64(iterations)
        .build(),
    );
  }

  /**
   * `attachMarketExt`: the admin gives a created perp market its extension, with
   * `settings`; its clock starts from the house seat's position there, read from the
   * ledger, and from the pool when `poolPages` names all eight, which a house seat with a
   * position in the pool needs.
   */
  attachMarketExt(
    admin: PublicKey,
    marketId: number,
    settings: MarketExtSettings,
    poolPages?: number[],
  ) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        readonly(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        writable(marketExtAddress(this.programId, marketId)),
        writable(this.next.riskPageOf(marketId)),
        readonly(this.addresses.ledger),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
        ...this.poolMetas(poolPages),
      ],
      extSettingsData(
        instructionData("attach_market_ext_v4").u8(marketId),
        settings,
      ).build(),
    );
  }

  /**
   * `setSession`: the admin or the root record's session authority opens or closes a
   * stock or metal market (`SESSION`). A close reads no price, so one sent at a stale,
   * unhealthy or paused mark is recorded too. `SessionTransitionInvalid` means the
   * market has the session asked for already, or `session` is neither open nor closed.
   */
  setSession(authority: PublicKey, marketId: number, session: number) {
    return this.instruction(
      [
        signer(authority),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        writable(marketExtAddress(this.programId, marketId)),
        writable(this.next.riskPageOf(marketId)),
      ],
      instructionData("set_session_v4").u8(marketId).u8(session).build(),
    );
  }

  /** `setSizing`: the admin writes the sizing settings the check reads while `SIZING` is set. */
  setSizing(admin: PublicKey, settings: SizingSettings) {
    const data = instructionData("set_sizing_v4").u8(settings.keeperSteps);
    for (const gap of settings.gapBps) data.u16(gap);
    for (const share of settings.shareBps) data.u16(share);
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.root4),
      ],
      data.build(),
    );
  }

  /**
   * `setLossSettings`: the admin writes how long profit waits after the last perp market
   * settles and how long a mark must be stale before a wind-down may start, in seconds.
   * `LossSettingsInvalid` for a figure outside its bounds; `setFeatures` answers the same
   * when it would open the profit wait before the pool is on, or the wind-down while no
   * dead-feed age is stored.
   */
  setLossSettings(admin: PublicKey, profitWait: number, deadAfter: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.root4),
      ],
      instructionData("set_loss_settings_v4")
        .u32(profitWait)
        .u32(deadAfter)
        .build(),
    );
  }

  /**
   * `clearInsuranceSpent`: the admin zeroes a market's insurance spend and its mark of a
   * capped shortfall. It names the root record, read for the page stamp of the row it
   * writes.
   */
  clearInsuranceSpent(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.next.riskPage(Math.floor(marketId / 8))),
      ],
      instructionData("clear_insurance_spent_v4").u8(marketId).build(),
    );
  }

  /** `setSessionAuthority`: the admin names the key that may set sessions besides it, or none with the default key. */
  setSessionAuthority(admin: PublicKey, authority: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.root4),
      ],
      instructionData("set_session_authority_v4").pubkey(authority).build(),
    );
  }

  /**
   * `updateMarketExt`: the admin replaces the settings of a market's extension, under the
   * bounds of the attach. The funding clock settles first, so each step that ended keeps
   * the settings it ended under.
   */
  updateMarketExt(
    admin: PublicKey,
    marketId: number,
    settings: MarketExtSettings,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        writable(marketExtAddress(this.programId, marketId)),
        writable(this.next.riskPageOf(marketId)),
      ],
      extSettingsData(
        instructionData("update_market_ext_v4").u8(marketId),
        settings,
      ).build(),
    );
  }

  /** The accounts of the cancels and the sync: an order's (`orderMetas`). */
  private cancelMetas(call: CancelV4Call): Meta[] {
    return this.orderMetas({
      ...call,
      riskPages: call.riskPages ?? [
        Math.floor(call.marketId / RISK_ROWS_PER_PAGE),
      ],
    });
  }

  /** `cancelOrder` on the next layout. */
  cancelOrder(call: CancelV4Call, orderSeq: bigint) {
    return this.instruction(
      this.cancelMetas(call),
      orderKeyCall(instructionData("cancel_order_v4"), call)
        .u64(orderSeq)
        .build(),
    );
  }

  /** `cancelAll` on the next layout. */
  cancelAll(call: CancelV4Call, maxCancels: number) {
    return this.instruction(
      this.cancelMetas(call),
      orderKeyCall(instructionData("cancel_all_v4"), call)
        .u32(maxCancels)
        .build(),
    );
  }

  /**
   * `withdraw` on the next layout. `riskPages` are the pages, by number, that hold the
   * row of every perp market the exchange has; a withdrawal without one is refused. A
   * seat that holds a position in the pool needs `poolPages`. The sidecar is always
   * named: writable with `principal` or with `poolPages`, read only otherwise. Once the
   * pool is on, two kinds of withdrawal write the seat's principal and so need the
   * sidecar writable, or are refused with `PrincipalUnnamed` and change nothing: every
   * collateral withdrawal, which lowers the principal, and a spot withdrawal that empties
   * a seat that lists no exit, which gives the seat back and sets its principal to zero.
   * Pass `principal` (or `poolPages`) for both. Any other spot withdrawal reads no
   * principal and needs neither, the profit wait on or off; so a caller that cannot tell
   * whether a spot withdrawal empties its seat passes `principal`, which is never
   * refused once the pool is on. Before the pool is on, none needs it. `principal` is
   * `false` unless given. A position on a wound-down market is valued from its risk
   * row, so no market's extension is named.
   */
  withdraw(
    owner: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskPages: number[],
    poolPages?: number[],
    principal = false,
  ) {
    return this.instruction(
      this.withdrawMetas(
        owner,
        owner,
        to,
        token,
        riskPages,
        poolPages,
        principal,
      ),
      assetKind(instructionData("withdraw_v4"), asset).u64(amount).build(),
    );
  }

  /** The accounts of both withdrawals, whoever signs: the owner, or an order key of the owner's. */
  private withdrawMetas(
    signedBy: PublicKey,
    owner: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    riskPages: number[],
    poolPages: number[] | undefined,
    principal: boolean,
  ): Meta[] {
    return [
      signer(signedBy),
      readonly(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.addresses.ledger),
      poolPages === undefined && !principal
        ? readonly(this.next.sidecar)
        : writable(this.next.sidecar),
      writable(this.addresses.view(owner)),
      ...this.current.custodyLeg(token, to),
      ...this.outflowMetas(),
      ...this.riskPageMetas(riskPages),
      ...(poolPages ?? []).map((page) => writable(this.next.poolPage(page))),
    ];
  }

  /** The permission program, the rollup's rent vault and the magic program, which create and close a view. */
  private rollupPrograms(): Meta[] {
    return [
      readonly(PERMISSION_PROGRAM_ID),
      writable(EPHEMERAL_VAULT_ID),
      readonly(MAGIC_PROGRAM_ID),
    ];
  }

  /**
   * `openTrader` on the next layout: creates the owner's view, which takes no seat until
   * the first deposit. Refused while the core switch is closed or the exchange is paused,
   * and counted against the daily seat limit.
   */
  openTrader(gate: PublicKey, owner: PublicKey, orderKeys: PublicKey[]) {
    return this.instruction(
      [
        signer(gate),
        signer(owner),
        writable(this.addresses.exchange),
        readonly(this.next.root4),
        ...sealed(this.addresses.view(owner)),
        ...this.rollupPrograms(),
      ],
      withOrderKeys("open_trader_v4", orderKeys).build(),
    );
  }

  /**
   * `openTraderSigned` on the next layout: `openTrader` for an owner who does not sign the
   * transaction. Send it after the owner's proof, `Instructions.openTraderProof`.
   */
  openTraderSigned(
    gate: PublicKey,
    owner: PublicKey,
    orderKeys: PublicKey[],
    expiresAt: bigint,
  ) {
    return this.instruction(
      [
        signer(gate),
        readonly(owner),
        writable(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(SYSVAR_INSTRUCTIONS_PUBKEY),
        ...sealed(this.addresses.view(owner)),
        ...this.rollupPrograms(),
      ],
      withOrderKeys("open_trader_signed_v4", orderKeys).i64(expiresAt).build(),
    );
  }

  /**
   * `deposit` on the next layout: credits the seat of `owner` out of the depositor's token
   * account `from`, by the same rules. Refused while the core switch is closed or the
   * exchange is paused. With `principal`, which a collateral deposit needs on an exchange
   * whose pool is on, the sidecar follows, writable, and the deposit raises the seat's
   * principal.
   */
  deposit(
    depositor: PublicKey,
    from: PublicKey,
    token: CustodyToken,
    owner: PublicKey,
    asset: AssetKind,
    amount: bigint,
    principal = false,
  ) {
    return this.instruction(
      [
        signer(depositor),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.current.custodyLeg(token, from),
        writable(this.meter),
        ...(principal ? [writable(this.next.sidecar)] : []),
      ],
      assetKind(instructionData("deposit_v4"), asset).u64(amount).build(),
    );
  }

  /** `setOrderKeys` on the next layout, with its accounts. */
  setOrderKeys(owner: PublicKey, orderKeys: PublicKey[]) {
    return this.instruction(
      this.current.setOrderKeys(owner, orderKeys).keys,
      withOrderKeys("set_order_keys_v4", orderKeys).build(),
    );
  }

  /**
   * `setOrderKeysSigned` on the next layout, with its accounts. Send it after the owner's
   * proof, `Instructions.setOrderKeysProof`.
   */
  setOrderKeysSigned(
    owner: PublicKey,
    orderKeys: PublicKey[],
    nonce: number,
    expiresAt: bigint,
  ) {
    return this.instruction(
      this.current.setOrderKeysSigned(owner, orderKeys, nonce, expiresAt).keys,
      withOrderKeys("set_order_keys_signed_v4", orderKeys)
        .u32(nonce)
        .i64(expiresAt)
        .build(),
    );
  }

  /** `syncView` on the next layout, with the accounts of the cancels. */
  syncView(call: CancelV4Call) {
    return this.instruction(
      this.cancelMetas(call),
      orderKeyCall(instructionData("sync_view_v4"), call).build(),
    );
  }

  /**
   * `transferBetweenBalances` on the next layout: names no market, and values the debit
   * against the risk pages in `call.riskPages` with every position at a fresh mark. Once
   * the pool is on, `call.poolPages` must be given (`[]` names the sidecar alone), and the
   * move lowers the seat's principal out of collateral or raises it into collateral.
   */
  transferBetweenBalances(
    call: TransferV4Call,
    toCollateral: boolean,
    spotToken: number,
    amount: bigint,
  ) {
    return this.instruction(
      [
        signer(call.orderKey),
        writable(this.addresses.view(call.owner)),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        ...this.riskPageMetas(call.riskPages),
        ...this.poolMetas(call.poolPages),
      ],
      instructionData("transfer_between_balances_v4")
        .i64(call.expiresAt)
        .pubkey(call.replacement)
        .u64(call.clientOrderId)
        .bool(toCollateral)
        .u8(spotToken)
        .u64(amount)
        .build(),
    );
  }

  /**
   * `closeTrader` on the next layout: its accounts, then the root record and the sidecar.
   * With `principal`, which closing a seat needs once the pool is on, the sidecar is
   * writable and the seat given back has its principal set to zero; without it the
   * sidecar is read only, as before the pool is on, when it need not exist.
   */
  closeTrader(owner: PublicKey, principal = false) {
    return this.instruction(
      [
        ...this.current.closeTrader(owner).keys,
        readonly(this.next.root4),
        principal ? writable(this.next.sidecar) : readonly(this.next.sidecar),
      ],
      instructionData("close_trader_v4").build(),
    );
  }

  /** `release_empty_seats_v4`: anyone gives back the empty, unpinned seats of `start..start + count`. */
  releaseEmptySeats(caller: PublicKey, start: number, count: number) {
    return this.instruction(
      [
        { pubkey: caller, isSigner: true, isWritable: true },
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.next.sidecar),
      ],
      instructionData("release_empty_seats_v4").u32(start).u16(count).build(),
    );
  }

  /** `withdrawByKey` on the next layout, with the risk pages, pool pages and `principal` `withdraw` takes. */
  withdrawByKey(
    orderKey: PublicKey,
    owner: PublicKey,
    replacement: PublicKey,
    expiresAt: bigint,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskPages: number[],
    poolPages?: number[],
    principal = false,
  ) {
    return this.instruction(
      this.withdrawMetas(
        orderKey,
        owner,
        to,
        token,
        riskPages,
        poolPages,
        principal,
      ),
      assetKind(
        instructionData("withdraw_by_key_v4")
          .i64(expiresAt)
          .pubkey(replacement),
        asset,
      )
        .u64(amount)
        .build(),
    );
  }

  /** `extendCompute`, which runs unchanged on the next layout: it takes no account. */
  extendCompute() {
    return this.current.extendCompute();
  }

  /** `growAccount`, which runs unchanged on the next layout. */
  growAccount(
    admin: PublicKey,
    kind: number,
    marketId: number,
    target: PublicKey,
    newLen: number,
  ) {
    return this.current.growAccount(admin, kind, marketId, target, newLen);
  }
}
