import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
  PERMISSION_PROGRAM_ID,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { instructionData } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";
import {
  marketSettingsData,
  type MarketSettings,
  type OrderInput,
  type OrderKeyCall,
} from "../instructions.js";
import { Addresses } from "../addresses.js";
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

/** Builds the instructions of the next layout, with the accounts in the program's order. */
export class InstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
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
   * `marketIds`, which must include every perp market the exchange has.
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
        ...marketIds.flatMap((id) =>
          this.addresses.riskAccounts(id).map(readonly),
        ),
      ],
      instructionData("dev_activate_v4").build(),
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
}
