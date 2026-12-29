/**
 * A dead-feed wind-down on the next layout
 * (docs/next-layout/05-markets-risk-funding-and-sessions.md, 7.9): the admin closes a perp
 * market whose feed has been silent for `dead_after` seconds at one settlement price,
 * within the market's move band of its last mark (anyone may, at the last mark, after twice
 * as long), and anyone then settles every seat's
 * position on it at that price. `decodeMarketExt(data).windDown` reads the record.
 */
import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import type { MarketParams } from "../accounts.js";
import { Addresses } from "../addresses.js";
import { instructionData } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";
import { AddressesV4 } from "./accounts.js";
import { marketExtAddress } from "./funding.js";
import type { PoolPart } from "./instructions.js";

/** Bit 14 of the root record's `gates`, `wind_down`: a market with a dead feed may be wound down. It needs no other bit, and gates only the start: a market already wound down settles whatever it says. */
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
 * What `start_wind_down_v4` names besides the market: the starter, who signs (the admin,
 * or anyone once the feed has been silent twice as long), and the price account the
 * market's feed is bound to (`PriceFeed.binding.account`), whose newest observation the
 * start reads.
 */
export type StartWindDownAccounts = {
  starter: PublicKey;
  oraclePrice: PublicKey;
  programId?: PublicKey;
};

/**
 * What a settlement names besides the market: the risk pages by rising page number, the
 * market's own alone while `GROUP_CAPS` is off and every perp market's page while it is
 * on; and, once the pool is on, all eight pool pages. Every risk page is named writable,
 * since under `PROFIT_WAIT` a settlement may mark a market's row on any of them
 * (`docs/next-layout/08-loss-bounds.md`, 4.5), as a liquidation's are, and one that names
 * a page read only is refused `DebtMarkUnnamed` before any seat is valued.
 */
export type SettleWoundDownAccounts = PoolPart & {
  riskPages: number[];
  programId?: PublicKey;
};

/**
 * Winds market `marketId` down at `price`, in quote atoms a lot. The admin may once its
 * feed has been silent for `dead_after` seconds and its mark is older than the market's
 * `maxPriceAge`, at a price inside `windDownBand`, while the exchange is paused too.
 * Anyone else may once the feed has been silent for twice `dead_after`, at exactly the
 * last mark, and is refused with `ExchangePaused` while the exchange is paused. Refused,
 * changing nothing, with `WindDownState` on a market that is not a perp or is wound down
 * already, `WindDownEarly` while the feed is not silent long enough or the mark is no
 * older than `maxPriceAge`, `WindDownPrice` for a price outside `windDownBand` (for anyone
 * but the admin, any price but the last mark), `WrongPriceAccount` unless `oraclePrice` is
 * the account the feed is bound to, and the read's own error (`WrongPriceAccountOwner` to
 * `WrongPriceExponent`) when that account holds no observation that can be read. The
 * market becomes paused for good.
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
      signer(accounts.starter),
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
      writable(next.stats4),
      ...accounts.riskPages.map((page) => writable(next.riskPage(page))),
      ...pool,
    ],
  };
}

/**
 * Anyone: settles seat `seat` on the wound-down market `marketId` at its settlement
 * price. Its resting orders there are released, its position is closed at the price
 * with its funding as the index stood, and a debt the close leaves is paid as a
 * liquidation's is. No fee and no reward. A seat that holds nothing there is a success
 * that changes nothing. Refused with `WindDownState` on a market not wound down. The
 * market's own record admits it, not `WIND_DOWN`, and it runs while the exchange is
 * paused, as a liquidation does.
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

/**
 * `settleWoundDown` for every seat from `start`, `count` of them, in one call. A seat
 * the program refuses alone, which it leaves as it was, is passed over and the rest are
 * settled; `decodePassedOver` reads the seats passed over from the call's return data.
 */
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

/** The most seats a range's return data names, four bytes each. */
export const PASSED_OVER_REPORTED = 256;

/**
 * The seats a `settleWoundDownRange` call passed over, from its return data: the first
 * `PASSED_OVER_REPORTED` of them, each a u32 little endian; none when the call returned
 * no data. The call's log names every one, with the refusal.
 */
export function decodePassedOver(returnData: Uint8Array): number[] {
  if (
    returnData.length % 4 !== 0 ||
    returnData.length > 4 * PASSED_OVER_REPORTED
  ) {
    throw new Error(
      `expected up to ${PASSED_OVER_REPORTED} seats of four bytes, got ${returnData.length} bytes`,
    );
  }
  const view = new DataView(
    returnData.buffer,
    returnData.byteOffset,
    returnData.byteLength,
  );
  const seats: number[] = [];
  for (let at = 0; at < returnData.length; at += 4) {
    seats.push(view.getUint32(at, true));
  }
  return seats;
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
