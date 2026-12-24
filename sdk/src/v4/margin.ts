import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import type { Position, View } from "../accounts.js";
import { Addresses } from "../addresses.js";
import { instructionData, Reader } from "../bytes.js";
import {
  HEADER_LEN,
  ORDER_KEYS,
  ORDER_RESULT_LEN,
  PROGRAM_ID,
  RESULTS,
} from "../constants.js";
import { orderKeyCall, type OrderKeyCall } from "../instructions.js";
import {
  AddressesV4,
  SIDECAR_PREFIX_LEN,
  SIDECAR_ROW_LEN,
} from "./accounts.js";

/**
 * Isolated margin (docs/next-layout/02-money-margin-and-liquidation.md, section 4): a
 * perp market a seat holds in isolated margin keeps its money in a bucket on the seat's
 * sidecar row, is valued and liquidated on that bucket alone, and never draws on
 * collateral. Only the first four slots, the inline ones, can be isolated.
 */

/**
 * Bit 4 of `Root4.gates`, `isolated_margin`: it needs `CORE4`. While it is clear no order
 * but a reduce-only one is placed on a market a seat holds in isolated margin.
 */
export const ISOLATED_MARGIN = 1 << 4;

/** `OrderResult.kind` of `set_margin_mode_v4`: `filled` is 1 for isolated, 0 for cross. */
export const RESULT_MARGIN_MODE = 30;
/** `OrderResult.kind` of `move_isolated_v4`: `filled` holds the bucket's cash after it, as a signed 64-bit number (`bucketCashOfResult`). */
export const RESULT_MOVE_ISOLATED = 31;

/** The seat byte whose bit `k` says inline slot `k` is held in isolated margin. */
export const SEAT_ISOLATED_AT = 123;
/** Where a view's seat snapshot starts in the view account's data. */
export const VIEW_SEAT_AT =
  HEADER_LEN + 32 + ORDER_KEYS * 32 + 4 + 4 + 8 + RESULTS * ORDER_RESULT_LEN;
/** The inline slots, the only ones a bucket can belong to. */
export const BUCKETS = 4;
const BUCKET_LEN = 24;
const BUCKET_MODE_AT = 17;
const BPS = 10_000n;

type Meta = { pubkey: PublicKey; isSigner: boolean; isWritable: boolean };

/**
 * What `set_margin_mode_v4` and `move_isolated_v4` take: an order key's usual call on one
 * perp market and the pool pages the seat's slots live on, `[]` when it holds no
 * position in the pool. The sidecar is always named, since it holds the buckets.
 */
export type MarginV4Call = Omit<OrderKeyCall, "riskMarkets"> & {
  poolPages: number[];
};

/** Builds the two isolated margin instructions, with the accounts in the program's order. */
export class MarginInstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
  }

  /**
   * Puts `call.marketId` in isolated margin when `isolated`, else back in cross. Refused
   * while the seat holds a position, an order or an exit on the market
   * (`MarginModeLocked`); isolated needs a free inline slot
   * (`IsolatedNeedsInlineSlot`), `isolated_margin` and an exchange that is not paused,
   * and `new_claims` when the seat holds no slot of the market. Back to cross the
   * bucket's cash joins collateral; a bucket in debt is refused
   * (`IsolatedDebtOutstanding`).
   */
  setMarginMode(call: MarginV4Call, isolated: boolean): TransactionInstruction {
    return this.instruction(
      [...this.common(call), ...this.poolMetas(call.poolPages)],
      orderKeyCall(instructionData("set_margin_mode_v4"), call)
        .bool(isolated)
        .build(),
    );
  }

  /**
   * Moves `amount` from collateral into the bucket of `call.marketId`, or out of it when
   * negative. `riskPages` are exactly the pages that hold the row of every perp market
   * the exchange has, by rising page number. Money goes in only while `isolated_margin`
   * is on and the exchange is not paused, except to repay the bucket's debt; it comes
   * out down to the bucket's initial margin at a usable mark (`maxRemovable`).
   */
  moveIsolated(
    call: MarginV4Call & { riskPages: number[] },
    amount: bigint,
  ): TransactionInstruction {
    return this.instruction(
      [
        ...this.common(call),
        ...call.riskPages.map((page) => readonly(this.next.riskPage(page))),
        ...this.poolMetas(call.poolPages),
      ],
      orderKeyCall(instructionData("move_isolated_v4"), call)
        .i64(amount)
        .build(),
    );
  }

  private common(call: MarginV4Call): Meta[] {
    return [
      { pubkey: call.orderKey, isSigner: true, isWritable: false },
      writable(this.addresses.view(call.owner)),
      readonly(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.addresses.ledger),
    ];
  }

  private poolMetas(poolPages: number[]): Meta[] {
    return [
      writable(this.next.sidecar),
      ...poolPages.map((page) => writable(this.next.poolPage(page))),
    ];
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }
}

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

/** One inline slot's bucket on a sidecar row. */
export type Bucket = { isolated: boolean; cash: bigint };

/** The four buckets of seat `seat`'s row in the sidecar bytes `data`, by inline slot. */
export function sidecarBuckets(data: Uint8Array, seat: number): Bucket[] {
  const row = SIDECAR_PREFIX_LEN + seat * SIDECAR_ROW_LEN;
  if (data.length < row + SIDECAR_ROW_LEN) {
    throw new Error(`the sidecar holds no row for seat ${seat}`);
  }
  const reader = new Reader(data);
  return Array.from({ length: BUCKETS }, (_, slot) => {
    const at = row + slot * BUCKET_LEN;
    return {
      cash: reader.seek(at).i64(),
      isolated: data[at + BUCKET_MODE_AT] === 1,
    };
  });
}

/** The isolated byte of the seat at `offset` in `data`: a ledger's seat or a view's snapshot (`VIEW_SEAT_AT`). */
export function isolatedMaskAt(data: Uint8Array, offset: number): number {
  return data[offset + SEAT_ISOLATED_AT];
}

/** Whether `position` sits in an inline slot the seat holds in isolated margin. */
export function isIsolated(position: Position, isolatedMask: number): boolean {
  const slot = position.slot;
  return slot !== null && slot < BUCKETS && (isolatedMask & (1 << slot)) !== 0;
}

/** The bucket's cash the view's newest result reports, when it is a `move_isolated_v4` result; else null. */
export function bucketCashOfResult(view: View): bigint | null {
  const newest = view.results[0];
  if (newest === undefined || newest.kind !== RESULT_MOVE_ISOLATED) return null;
  return BigInt.asIntN(64, newest.filled);
}

/** What a UI needs to value one isolated position: all in quote atoms and lots, as the engine stores them. */
export type IsolatedInputs = {
  /** The bucket's cash. */
  cash: bigint;
  /** Lots, positive long. */
  base: bigint;
  quote: bigint;
  /** `base * (funding index - checkpoint)`: what the position owes and has not yet paid. */
  unpaidFunding: bigint;
};

const abs = (value: bigint) => (value < 0n ? -value : value);
const floorDiv = (a: bigint, b: bigint) =>
  a / b - (a % b !== 0n && a < 0n !== b < 0n ? 1n : 0n);

/** The bucket's equity at `mark`: its cash plus the position's value, less unpaid funding. */
export function bucketEquity(inputs: IsolatedInputs, mark: bigint): bigint {
  return inputs.cash + inputs.base * mark + inputs.quote - inputs.unpaidFunding;
}

/** Whether the engine would liquidate the bucket at `mark`: `10000 * equity < |base| * mark * mm`. */
export function isBucketLiquidatable(
  inputs: IsolatedInputs,
  mark: bigint,
  mmBps: bigint,
): boolean {
  return BPS * bucketEquity(inputs, mark) < abs(inputs.base) * mark * mmBps;
}

/**
 * The mark at which the bucket becomes liquidatable: for a long the highest liquidatable
 * mark (liquidatable at it and below), for a short the lowest (at it and above); null
 * for a flat position, or a long no mark of zero or more liquidates.
 */
export function isolatedLiquidationPrice(
  inputs: IsolatedInputs,
  mmBps: bigint,
): bigint | null {
  const fixed = inputs.cash + inputs.quote - inputs.unpaidFunding;
  if (inputs.base > 0n) {
    const below = -BPS * fixed;
    if (below <= 0n) return null;
    return floorDiv(below - 1n, inputs.base * (BPS - mmBps));
  }
  if (inputs.base < 0n) {
    const lots = -inputs.base;
    if (fixed < 0n) return 0n;
    return floorDiv(BPS * fixed, lots * (BPS + mmBps)) + 1n;
  }
  return null;
}

/** The lots of the slot's resting orders, as the seat stores them. */
export type OpenLots = { openBidLots: bigint; openAskLots: bigint };

/**
 * The worst-case size the engine holds a slot to for initial margin:
 * `max(base + open bids, open asks - base)`, never below zero.
 */
export function worstCaseLots(base: bigint, open: OpenLots): bigint {
  const long = base + open.openBidLots;
  const short = open.openAskLots - base;
  const worst = long > short ? long : short;
  return worst > 0n ? worst : 0n;
}

/**
 * The most `move_isolated_v4` can take out of the bucket at `mark`: what keeps
 * `10000 * (equity - amount) >= lots * mark * im`, rounded down, and never more than the
 * cash, with `lots` the worst case of the position and its resting orders
 * (`worstCaseLots`). A slot with no position and no order gives the whole cash.
 */
export function maxRemovable(
  inputs: IsolatedInputs,
  mark: bigint,
  imBps: bigint,
  open: OpenLots,
): bigint {
  if (inputs.cash <= 0n) return 0n;
  const lots = worstCaseLots(inputs.base, open);
  if (lots === 0n) return inputs.cash;
  const room = floorDiv(
    BPS * bucketEquity(inputs, mark) - lots * mark * imBps,
    BPS,
  );
  if (room <= 0n) return 0n;
  return room < inputs.cash ? room : inputs.cash;
}
