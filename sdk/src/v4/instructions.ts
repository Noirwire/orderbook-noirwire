import { PublicKey, TransactionInstruction } from "@solana/web3.js";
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
  marketSettingsData,
  orderKeyCall,
  type AssetKind,
  type MarketSettings,
  type OrderInput,
  type OrderKeyCall,
} from "../instructions.js";
import { Addresses, type CustodyToken } from "../addresses.js";
import { SECRET_LEN } from "../internal/sizes.js";
import { AddressesV4, RISK_ROWS_PER_PAGE } from "./accounts.js";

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

/** What `place_order_v4` takes besides an order key's usual call: the risk pages the order is valued against. */
export type PlaceOrderV4Call = Omit<OrderKeyCall, "riskMarkets"> & {
  /**
   * The risk pages to pass, by page number. The market's own page is writable.
   * Every perp market the exchange has must be in a page named here.
   */
  riskPages: number[];
};

/** What `cancel_order_v4` and `cancel_all_v4` take: an order key's usual call, with no risk markets. */
export type CancelV4Call = Omit<OrderKeyCall, "riskMarkets">;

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
   * A test network's build only: the admin moves an exchange of the current layout to the
   * next one, creating the root record and risk page 0 with a row for each of
   * `marketIds`, which must be every market the exchange has, each ready. Every id below
   * `MAX_MARKETS` is named in rising order: a market of `marketIds` by its market, book
   * and price feed, and any other id by its market address alone.
   */
  devActivate(admin: PublicKey, marketIds: number[]) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        writable(this.next.riskPage(0)),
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

  /** The admin sets the root record's feature gates to `gates`; `CORE4` is the only bit there is. */
  setFeatures(admin: PublicKey, gates: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.next.root4),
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

  /** A test network's build only: `publishPrice` on the next layout, which also writes the market's risk row. */
  publishPrice(
    oracle: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
  ) {
    return this.instruction(
      [
        signer(oracle),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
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
   * whatever the sync changed, in the same transaction.
   */
  syncPrice(marketId: number, oraclePrice: PublicKey) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        readonly(oraclePrice),
        writable(this.next.riskPageOf(marketId)),
      ],
      instructionData("sync_price_v4").u8(marketId).build(),
    );
  }

  /** `setPriceSource` on the next layout: rebinds a paused market to feed number `feed` and sets its risk row. */
  setPriceSource(admin: PublicKey, marketId: number, feed: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
      ],
      instructionData("set_price_source_v4").u8(marketId).u32(feed).build(),
    );
  }

  /** A test network's build only: `resetPrice` on the next layout, which also sets the market's risk row. */
  resetPrice(
    admin: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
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
   * from them. The market's own page is writable.
   */
  resumeMarket(admin: PublicKey, marketId: number, riskPages: number[]) {
    const own = Math.floor(marketId / RISK_ROWS_PER_PAGE);
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        ...riskPages.map((page) =>
          page === own
            ? writable(this.next.riskPage(page))
            : readonly(this.next.riskPage(page)),
        ),
      ],
      instructionData("resume_market_v4").u8(marketId).build(),
    );
  }

  /** `restrictMarket` on the next layout: pauses a market or leaves it reduce-only, and sets its risk row. */
  restrictMarket(admin: PublicKey, marketId: number, status: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        readonly(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        writable(this.next.riskPageOf(marketId)),
      ],
      instructionData("restrict_market_v4").u8(marketId).u8(status).build(),
    );
  }

  /** `placeOrder` on the next layout, valued against the risk pages in `call.riskPages`. */
  placeOrder(call: PlaceOrderV4Call, order: OrderInput) {
    const own = Math.floor(call.marketId / RISK_ROWS_PER_PAGE);
    const data = instructionData("place_order_v4")
      .i64(call.expiresAt)
      .pubkey(call.replacement)
      .u64(call.clientOrderId)
      .u8(call.marketId)
      .u8(order.side)
      .u8(order.orderType)
      .u64(order.price)
      .u64(order.size)
      .fixed(order.secret, SECRET_LEN)
      .bool(order.reduceOnly)
      .i64(order.expiry ?? 0n);
    return this.instruction(
      [
        signer(call.orderKey),
        writable(this.addresses.view(call.owner)),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.market(call.marketId)),
        writable(this.addresses.book(call.marketId)),
        readonly(this.addresses.priceFeed(call.marketId)),
        writable(this.addresses.tape(call.marketId)),
        writable(this.addresses.stats),
        ...call.riskPages.map((page) =>
          page === own
            ? writable(this.next.riskPage(page))
            : readonly(this.next.riskPage(page)),
        ),
      ],
      data.build(),
    );
  }

  private cancelMetas(call: CancelV4Call): Meta[] {
    return [
      signer(call.orderKey),
      writable(this.addresses.view(call.owner)),
      readonly(this.addresses.exchange),
      writable(this.addresses.ledger),
      writable(this.addresses.market(call.marketId)),
      writable(this.addresses.book(call.marketId)),
      readonly(this.addresses.priceFeed(call.marketId)),
    ];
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
   * row of every perp market the exchange has; a withdrawal without one is refused.
   */
  withdraw(
    owner: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskPages: number[],
  ) {
    return this.instruction(
      [
        signer(owner),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.current.custodyLeg(token, to),
        ...riskPages.map((page) => readonly(this.next.riskPage(page))),
      ],
      assetKind(instructionData("withdraw_v4"), asset).u64(amount).build(),
    );
  }

  /** `withdrawByKey` on the next layout, with the risk pages `withdraw` takes. */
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
  ) {
    return this.instruction(
      [
        signer(orderKey),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.current.custodyLeg(token, to),
        ...riskPages.map((page) => readonly(this.next.riskPage(page))),
      ],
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
}
