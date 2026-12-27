/**
 * The account-wide sweep of the next layout
 * (docs/next-layout/02-money-margin-and-liquidation.md, 10.8): how the result of
 * `liquidate_accounts_v4` says where the next call goes on.
 */

const SEAT_MASK = 0xffff_ffffn;
const MARKET_SHIFT = 32n;
const MARKET_MASK = 0xffn;
const NAMED_BIT = 1n << 40n;

/** Where an account-wide sweep ended. */
export type AccountsCursor = {
  /** The seat the next call starts at. */
  nextStart: number;
  /** For that seat, the first market still to try (`fromMarket` of the next call). */
  nextMarket: number;
  /** The seat is due a takeover on `nextMarket`, which the next call must act on. */
  named: boolean;
};

/** The cursor in the `orderSeq` of a `liquidateAccounts` result. */
export function accountsCursor(orderSeq: bigint): AccountsCursor {
  return {
    nextStart: Number(orderSeq & SEAT_MASK),
    nextMarket: Number((orderSeq >> MARKET_SHIFT) & MARKET_MASK),
    named: (orderSeq & NAMED_BIT) !== 0n,
  };
}
