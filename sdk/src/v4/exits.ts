import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import type { OrderResult } from "../accounts.js";
import { instructionData, Reader } from "../bytes.js";
import type { OrderInput } from "../instructions.js";
import {
  compactU16,
  MAX_BASE_CHAIN_TRANSACTION_BYTES,
  MAX_ROLLUP_TRANSACTION_BYTES,
  type Reach,
} from "../wireTransaction.js";
import { EXIT_KIND, EXIT_WHOLE, type PoolSlot } from "./accounts.js";
import type {
  ExitSpec,
  InstructionsV4,
  PlaceOrderV4Call,
} from "./instructions.js";

/** The most exits a position holds that still protect it, and the most one call sets or one order carries. */
export const EXIT_LIMIT = 8;
/** The most heap positions one `audit_heap_v4` checks. */
export const AUDIT_RANGE_MAX = 256;
/**
 * A record's flag bit 3: the first exit of its kind on a slot that held no place of that
 * kind, so it claimed its own slot and counts as one of its position's two places in the
 * heap. Every exit that has neither this bit nor `EXIT_RECORD_PLACE` is best effort.
 */
export const EXIT_RECORD_GUARANTEED = 8;
/** A record's flag bit 5: the order it rides on has gone, so it covers no further fill. */
export const EXIT_RECORD_PARENT_DONE = 32;

const BODY_AT = 16;
const PARENT_SEQ_AT = BODY_AT + 32;
const CUM_AT = BODY_AT + 76;
const HEAP_BEST_EFFORT_AT = 12;

/** What an exit that rides on an order reads of it: the order's sequence, and the lots its fills opened so far. */
export type ExitParent = { orderSeq: bigint; filled: number };

/** The order an exit record rides on, or null for an exit set on its own (`set_trigger_v4`) or a slot that holds no exit. */
export function exitParentOf(slot: PoolSlot): ExitParent | null {
  const reader = new Reader(slot.bytes);
  const orderSeq = reader.seek(PARENT_SEQ_AT).u64();
  const filled = reader.seek(CUM_AT).u32();
  return orderSeq === 0n && filled === 0 ? null : { orderSeq, filled };
}

/** The best-effort records a heap's bytes count (bytes 12 to 16): those that hold neither of a position's two places. */
export function heapBestEffortOf(data: Uint8Array): number {
  return new Reader(data).seek(HEAP_BEST_EFFORT_AT).u32();
}

/**
 * The passes of `fire_triggers_v4` on every market that may have left work, as the Stats4
 * account's bytes count them (header bytes 12 to 16, wrapping at 2^32). A pass that moved
 * it took every step it was given or ran out of room to judge the records due, so the
 * caller should send another.
 */
export function saturatedPassesOf(stats4: Uint8Array): number {
  return new Reader(stats4).seek(STATS4_SATURATED_AT).u32();
}

const STATS4_SATURATED_AT = 12;

/**
 * Admin only, read only: checks `count` positions, 1 to `AUDIT_RANGE_MAX`, of heap
 * region `region` (`HEAP_REGION`) of market `marketId` from `cursor`, and the record each
 * names on its seat's home page, which `poolPages` must name. It returns the position
 * after the last one checked as return data; a mismatch fails with `HeapCorrupt`, and a
 * cursor past the region's end with `HeapAuditRange`.
 */
export function auditHeap(
  next: InstructionsV4,
  admin: PublicKey,
  marketId: number,
  region: number,
  cursor: number,
  count: number,
  poolPages: number[],
): TransactionInstruction {
  const read = (pubkey: PublicKey) => ({
    pubkey,
    isSigner: false,
    isWritable: false,
  });
  return new TransactionInstruction({
    programId: next.programId,
    keys: [
      { pubkey: admin, isSigner: true, isWritable: false },
      read(next.addresses.exchange),
      read(next.next.heap(marketId)),
      ...poolPages.map((page) => read(next.next.poolPage(page))),
    ],
    data: instructionData("audit_heap_v4")
      .u8(marketId)
      .u8(region)
      .u32(cursor)
      .u16(count)
      .build(),
  });
}

/** The bytes of a one-message legacy transaction of `instructions` that `feePayer` pays for. */
export function transactionBytes(
  instructions: TransactionInstruction[],
  feePayer: PublicKey,
): number {
  const keys = new Set([feePayer.toBase58()]);
  const signers = new Set([feePayer.toBase58()]);
  for (const instruction of instructions) {
    keys.add(instruction.programId.toBase58());
    for (const meta of instruction.keys) {
      keys.add(meta.pubkey.toBase58());
      if (meta.isSigner) signers.add(meta.pubkey.toBase58());
    }
  }
  const compiled = instructions.reduce(
    (sum, { keys: metas, data }) =>
      sum +
      1 +
      compactU16(metas.length).length +
      metas.length +
      compactU16(data.length).length +
      data.length,
    0,
  );
  return (
    compactU16(signers.size).length +
    64 * signers.size +
    3 +
    compactU16(keys.size).length +
    32 * keys.size +
    32 +
    compactU16(instructions.length).length +
    compiled
  );
}

const LIMITS: Record<Reach, number> = {
  baseChain: MAX_BASE_CHAIN_TRANSACTION_BYTES,
  rollup: MAX_ROLLUP_TRANSACTION_BYTES,
};

/**
 * `exits` with the pair a position's two places guarantee first, the first stop loss and
 * then the first take profit, and the others after them in the order given.
 */
function placesFirst(exits: ExitSpec[]): ExitSpec[] {
  const firsts = [EXIT_KIND.stopLoss, EXIT_KIND.takeProfit]
    .map((kind) => exits.findIndex((exit) => exit.kind === kind))
    .filter((at) => at >= 0);
  return [
    ...firsts.map((at) => exits[at]),
    ...exits.filter((_, at) => !firsts.includes(at)),
  ];
}

/** How `orderWithExits` sends: the reach its transactions are sized for, and the instructions that open each of them, such as a compute budget. */
export type ExitsSending = {
  reach?: Reach;
  before?: TransactionInstruction[];
};

/**
 * An exit an order carries as a set of its own on the position the order opened: the
 * whole of it when whole, else its share of the order's whole size as a fixed size.
 */
function standalone(exit: ExitSpec, order: OrderInput): ExitSpec {
  if ((exit.flags & EXIT_WHOLE) !== 0) return { ...exit, shareBps: 0, size: 0 };
  const size = Number((order.size * BigInt(exit.shareBps ?? 0)) / 10_000n);
  if (size === 0) {
    throw new Error("an exit's share of the order rounds to no lot");
  }
  return { ...exit, shareBps: 0, size };
}

/**
 * The most of `exits`, from the first, that fit one transaction beside what `build`
 * makes of them, paid by `payer`; null when even `build([])` does not fit.
 */
function mostThatFit(
  exits: ExitSpec[],
  build: (taken: ExitSpec[]) => TransactionInstruction,
  payer: PublicKey,
  { reach = "rollup", before = [] }: ExitsSending,
): number | null {
  for (let taken = exits.length; taken >= 0; taken -= 1) {
    const transaction = [...before, build(exits.slice(0, taken))];
    if (transactionBytes(transaction, payer) <= LIMITS[reach]) return taken;
  }
  return null;
}

/**
 * One transaction of `orderWithExits`, built from the call its sender holds when it sends
 * it. A set that follows the order is built from the order's result too (`placed`, its
 * place result in the view) and is empty, to be sent not at all, unless the order filled
 * its whole size at once.
 */
export type ExitsTransaction = (
  call: PlaceOrderV4Call,
  placed?: Pick<OrderResult, "filled" | "rested">,
) => TransactionInstruction[];

/**
 * The transactions that send `order` with `exits`, up to `EXIT_LIMIT`, on the accounts
 * of `call`, to be sent one after another, each sized for a transaction `reach` takes,
 * paid by its call's order key, with `before` first. Each is built from the call its
 * sender holds then: the accounts of `call`, with an order key of the view that the
 * transaction before has not swapped out.
 *
 * When every exit fits beside the order, the order carries them all and the answer is one
 * transaction: on the rollup, which takes up to 64 KB, eight always do. Otherwise the order
 * carries as many as fit of the first stop loss, then the first take profit, the pair the
 * position's places guarantee, then the others in the order given; in one packet, an order
 * naming all seven risk pages carries two, or one beside a compute budget. The rest follow
 * as sets on the position the order opened (`setTrigger`), as many a transaction as fit:
 * a whole exit closes the whole position, and an exit of a share a fixed size of that
 * share of the order's whole size, so the sets are sized to an order that fills whole at
 * once. Each set is built from the order's result and is empty for an order that rested
 * or filled in part: those exits are not set, and the order keeps the ones it carried. A
 * set built with no result throws.
 */
export function orderWithExits(
  next: InstructionsV4,
  call: PlaceOrderV4Call,
  order: OrderInput,
  exits: ExitSpec[],
  sending: ExitsSending = {},
): ExitsTransaction[] {
  if (exits.length > EXIT_LIMIT) {
    throw new Error(`an order carries at most ${EXIT_LIMIT} exits`);
  }
  const before = sending.before ?? [];
  const ordered = placesFirst(exits);
  const carried = mostThatFit(
    ordered,
    (taken) => next.placeOrder(call, order, taken),
    call.orderKey,
    sending,
  );
  if (carried === null) {
    throw new Error("the order does not fit one transaction");
  }
  const opening = ordered.slice(0, carried);
  const transactions: ExitsTransaction[] = [
    (keyed) => [...before, next.placeOrder(keyed, order, opening)],
  ];
  let left = ordered.slice(carried).map((exit) => standalone(exit, order));
  while (left.length > 0) {
    const taken = mostThatFit(
      left,
      (group) => next.setTrigger(call, ...group),
      call.orderKey,
      sending,
    );
    if (taken === null || taken === 0) {
      throw new Error("no exit fits a set's transaction");
    }
    const group = left.slice(0, taken);
    transactions.push((keyed, placed) => {
      if (placed === undefined) {
        throw new Error("a set that follows an order needs the order's result");
      }
      const whole = placed.filled === order.size && placed.rested === 0n;
      return whole ? [...before, next.setTrigger(keyed, ...group)] : [];
    });
    left = left.slice(taken);
  }
  return transactions;
}
