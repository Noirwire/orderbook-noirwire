/**
 * A dead-feed wind-down on the next layout
 * (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9): the admin closes a perp
 * market whose feed has been silent for `dead_after` seconds at one settlement price,
 * within the market's move band of its last mark, and anyone then settles every seat's
 * position on it at that price. `decodeMarketExt(data).windDown` reads the record.
 */
import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import type { MarketParams } from "../accounts.js";
import { Addresses } from "../addresses.js";
import { instructionData } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";
import { AddressesV4, RISK_ROWS_PER_PAGE } from "./accounts.js";
import { marketExtAddress } from "./funding.js";
import type { PoolPart } from "./instructions.js";

/** Bit 14 of the root record's `gates`, `wind_down`: the admin may wind a market with a dead feed down. It needs no other bit. */
export const WIND_DOWN = 1 << 14;

/** The program's `MAX_PRICE`, the highest price it takes, in quote atoms a lot. */
const MAX_PRICE = 1n << 35n;

const BPS = 10_000n;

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

/**
 * What `start_wind_down_v4` names besides the market: the admin, who signs, and the
 * price account the market's feed is bound to (`PriceFeed.binding.account`), whose
 * newest observation the start reads.
 */
export type StartWindDownAccounts = {
  admin: PublicKey;
  oraclePrice: PublicKey;
  programId?: PublicKey;
};

/**
 * What a settlement names besides the market: the risk pages by rising page number, the
 * market's own writable, which is all it needs while `GROUP_CAPS` is off and every perp
 * market's page while it is on; and, once the pool is on, all eight pool pages.
 */
export type SettleWoundDownAccounts = PoolPart & {
  riskPages: number[];
  programId?: PublicKey;
};

/**
 * Admin only: winds market `marketId` down at `price`, in quote atoms a lot, once its
 * feed has been silent for `dead_after` seconds. Refused, changing nothing, with
 * `WindDownState` on a market that is not a perp or is wound down already,
 * `WindDownEarly` while the feed is not silent, `WindDownPrice` for a price outside
 * `windDownBand`, and `WrongPriceAccount` unless `oraclePrice` is the account the feed
 * is bound to. The market becomes paused for good. It runs while the exchange is paused.
 */
export function startWindDown(
  marketId: number,
  price: bigint,
  accounts: StartWindDownAccounts,
): TransactionInstruction {
  const programId = accounts.programId ?? PROGRAM_ID;
  const addresses = new Addresses(programId);
  const next = new AddressesV4(programId);
  return new TransactionInstruction({
    programId,
    keys: [
      signer(accounts.admin),
      readonly(addresses.exchange),
      readonly(next.root4),
      writable(addresses.market(marketId)),
      writable(addresses.book(marketId)),
      readonly(addresses.priceFeed(marketId)),
      readonly(accounts.oraclePrice),
      writable(marketExtAddress(programId, marketId)),
      writable(next.riskPageOf(marketId)),
    ],
    data: instructionData("start_wind_down_v4").u8(marketId).u64(price).build(),
  });
}

/** The accounts both settlements name, in the program's order. */
function settleKeys(
  marketId: number,
  accounts: SettleWoundDownAccounts,
): { programId: PublicKey; keys: Meta[] } {
  const programId = accounts.programId ?? PROGRAM_ID;
  const addresses = new Addresses(programId);
  const next = new AddressesV4(programId);
  const own = Math.floor(marketId / RISK_ROWS_PER_PAGE);
  const pool =
    accounts.poolPages === undefined
      ? []
      : [
          writable(next.sidecar),
          ...accounts.poolPages.map((page) => writable(next.poolPage(page))),
        ];
  return {
    programId,
    keys: [
      readonly(addresses.exchange),
      readonly(next.root4),
      writable(addresses.ledger),
      writable(addresses.market(marketId)),
      writable(addresses.book(marketId)),
      readonly(addresses.priceFeed(marketId)),
      writable(marketExtAddress(programId, marketId)),
      ...accounts.riskPages.map((page) =>
        page === own
          ? writable(next.riskPage(page))
          : readonly(next.riskPage(page)),
      ),
      ...pool,
    ],
  };
}

/**
 * Anyone: settles seat `seat` on the wound-down market `marketId` at its settlement
 * price. Its resting orders there are released, its position is closed at the price
 * with its funding as the index stood, and a debt the close leaves is paid as a
 * liquidation's is. No fee and no reward. A seat that holds nothing there is a success
 * that changes nothing. Refused with `WindDownState` on a market not wound down and with
 * `ExchangePaused` while the exchange is paused.
 */
export function settleWoundDown(
  marketId: number,
  seat: number,
  accounts: SettleWoundDownAccounts,
): TransactionInstruction {
  return new TransactionInstruction({
    ...settleKeys(marketId, accounts),
    data: instructionData("settle_wound_down_v4")
      .u8(marketId)
      .u32(seat)
      .build(),
  });
}

/** `settleWoundDown` for every seat from `start`, `count` of them, in one call. */
export function settleWoundDownRange(
  marketId: number,
  start: number,
  count: number,
  accounts: SettleWoundDownAccounts,
): TransactionInstruction {
  return new TransactionInstruction({
    ...settleKeys(marketId, accounts),
    data: instructionData("settle_wound_down_range_v4")
      .u8(marketId)
      .u32(start)
      .u16(count)
      .build(),
  });
}

/**
 * The settlement prices `startWindDown` takes on a market whose last accepted mark is
 * `mark`: no further from it than the market's `maxMoveBps`, compared exactly, above zero
 * and no higher than the program's highest price, both ends included. Null for a market with no mark, which cannot be
 * wound down.
 */
export function windDownBand(
  mark: bigint,
  settings: Pick<MarketParams, "maxMoveBps">,
): { low: bigint; high: bigint } | null {
  if (mark <= 0n) return null;
  const reach = (mark * BigInt(settings.maxMoveBps)) / BPS;
  const low = mark - reach;
  const high = mark + reach;
  return {
    low: low < 1n ? 1n : low,
    high: high > MAX_PRICE ? MAX_PRICE : high,
  };
}
