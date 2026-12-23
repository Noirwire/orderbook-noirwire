import type { Connection, PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  decodeExchange,
  decodePriceFeed,
  decodeStats,
  decodeTape,
  type PriceFeed,
  type Stats,
  type Tape,
} from "./accounts.js";
import { Addresses } from "./addresses.js";
import { PROGRAM_ID } from "./constants.js";
import { subscribe } from "./internal/accountSubscription.js";
import { AddressesV4, decodeStats4 } from "./v4/accounts.js";

export type Unsubscribe = () => Promise<void>;

/**
 * The statistics account of an exchange whose layout word is `layout`, and how
 * to read it: the next layout's (`decodeStats4`, a column for each of 56 ids)
 * once it is active, the current layout's before. Neither layout writes the
 * other's account.
 */
export function statsAccountOf(
  layout: number,
  programId: PublicKey = PROGRAM_ID,
): { address: PublicKey; decode: (data: Uint8Array) => Stats } {
  return layout === EXCHANGE_LAYOUT_NEXT
    ? { address: new AddressesV4(programId).stats4, decode: decodeStats4 }
    : { address: new Addresses(programId).stats, decode: decodeStats };
}

/** Public reads and subscriptions, for any connection to the rollup or the filter. */
export class MarketReader {
  readonly addresses: Addresses;

  constructor(
    readonly connection: Connection,
    programId: PublicKey = PROGRAM_ID,
  ) {
    this.addresses = new Addresses(programId);
  }

  private async read<T>(
    address: PublicKey,
    decode: (data: Uint8Array) => T,
  ): Promise<T> {
    const account = await this.connection.getAccountInfo(address);
    if (!account) throw new Error(`${address.toBase58()} is not readable here`);
    return decode(account.data);
  }

  tape(marketId: number): Promise<Tape> {
    return this.read(this.addresses.tape(marketId), decodeTape);
  }

  priceFeed(marketId: number): Promise<PriceFeed> {
    return this.read(this.addresses.priceFeed(marketId), decodePriceFeed);
  }

  /** The statistics of the exchange's layout (`statsAccountOf`), read after the exchange. */
  async stats(): Promise<Stats> {
    const { layout } = await this.read(this.addresses.exchange, decodeExchange);
    const { address, decode } = statsAccountOf(
      layout,
      this.addresses.programId,
    );
    return this.read(address, decode);
  }

  subscribeTape(marketId: number, onChange: (tape: Tape) => void): Unsubscribe {
    return subscribe(
      this.connection,
      this.addresses.tape(marketId),
      decodeTape,
      onChange,
    );
  }

  subscribePriceFeed(
    marketId: number,
    onChange: (feed: PriceFeed) => void,
  ): Unsubscribe {
    return subscribe(
      this.connection,
      this.addresses.priceFeed(marketId),
      decodePriceFeed,
      onChange,
    );
  }

  /**
   * Every change to the statistics of either layout, each read as its own
   * (`statsAccountOf`): only the active layout's account changes, so the
   * subscription follows the exchange across its activation, with no read of
   * the exchange.
   */
  subscribeStats(onChange: (stats: Stats) => void): Unsubscribe {
    const next = new AddressesV4(this.addresses.programId);
    const subscriptions = [
      subscribe(this.connection, this.addresses.stats, decodeStats, onChange),
      subscribe(this.connection, next.stats4, decodeStats4, onChange),
    ];
    return async () => {
      await Promise.all(subscriptions.map((unsubscribe) => unsubscribe()));
    };
  }
}
