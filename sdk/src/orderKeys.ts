import { Keypair, PublicKey } from "@solana/web3.js";
import { sha256 } from "@noble/hashes/sha256";
import { MAX_EXPIRY_AHEAD, ORDER_KEYS } from "./constants.js";
import type { View } from "./accounts.js";

const DOMAIN = new TextEncoder().encode("noirwire-orderbook/order-key/v1");

/**
 * How long a key that stopped being live stays out of use, in milliseconds.
 * An instruction it signed is refused once it expires, at most
 * `MAX_EXPIRY_AHEAD` seconds after it was signed, and the client may resend
 * the same signed bytes until then; that is only safe while the key is not
 * live again. The rest is a margin for the clock of the device against the
 * rollup's.
 */
export const REUSE_COOLDOWN_MS = (MAX_EXPIRY_AHEAD + 30) * 1000;

/**
 * Order key `index` from a 32-byte seed: the Ed25519 seed is
 * `sha256("noirwire-orderbook/order-key/v1" || seed || index as u64 little endian)`.
 * The seed is the only secret; every key the trader ever uses follows from it,
 * so a wallet that keeps the seed can rebuild its keys on another device.
 */
export function deriveOrderKey(seed: Uint8Array, index: number): Keypair {
  if (seed.length !== 32) throw new Error("the order key seed is 32 bytes");
  if (!Number.isSafeInteger(index) || index < 0) {
    throw new Error("the order key index is a non-negative integer");
  }
  const counter = new Uint8Array(8);
  new DataView(counter.buffer).setBigUint64(0, BigInt(index), true);
  const input = new Uint8Array(DOMAIN.length + 32 + 8);
  input.set(DOMAIN);
  input.set(seed, DOMAIN.length);
  input.set(counter, DOMAIN.length + 32);
  return Keypair.fromSeed(sha256(input));
}

/** One live slot of the view: which derived key sits there. */
export type LiveKey = { slot: number; index: number; keypair: Keypair };

/**
 * The derivation index of each slot's live key, the next index never yet
 * derived, and which retired keys may not come back yet. It holds no secret:
 * without the seed it names nothing.
 *
 * `cooling` lists `[index, readyAtMs]` for each retired key still waiting out
 * `REUSE_COOLDOWN_MS`. `coolingFloor`, `[below, readyAtMs]`, says that every
 * index under `below` that is not live waits until `readyAtMs`; it stands in
 * for the history a manager could not know. A checkpoint without `cooling`
 * (an older client's) is read as a floor under `nextIndex`. A checkpoint
 * that matches the view is trusted as the only history of its seed: one seed
 * is used by one client at a time.
 */
export type OrderKeyCheckpoint = {
  indices: number[];
  nextIndex: number;
  cooling?: [number, number][];
  coolingFloor?: [number, number];
  recoveringUntil?: number;
};

/**
 * `take` while a manager has no history of earlier keys: after `fromView`, or
 * a `restore` whose checkpoint does not match the view. A key another device
 * retired seconds ago may sit above every live key, so no index is safe to
 * name until one cooldown has passed. `readyAtMs` is when `take` works.
 */
export class OrderKeysRecovering extends Error {
  constructor(readonly readyAtMs: number) {
    super("the order keys are recovering; try again in a moment");
    this.name = "OrderKeysRecovering";
  }
}

/** The clock a manager reads, in milliseconds; tests drive it. */
export type OrderKeyOptions = { nowMs?: () => number };

/** A checkpoint read from untrusted JSON, or null when it is not one. */
export function parseOrderKeyCheckpoint(
  value: unknown,
): OrderKeyCheckpoint | null {
  if (typeof value !== "object" || value === null) return null;
  const { indices, nextIndex, cooling, coolingFloor, recoveringUntil } =
    value as Record<string, unknown>;
  const isIndex = (each: unknown): each is number =>
    Number.isSafeInteger(each) && (each as number) >= 0;
  const isPair = (each: unknown): each is [number, number] =>
    Array.isArray(each) &&
    each.length === 2 &&
    isIndex(each[0]) &&
    Number.isSafeInteger(each[1]);
  if (!Array.isArray(indices) || !indices.every(isIndex)) return null;
  if (!isIndex(nextIndex)) return null;
  const checkpoint: OrderKeyCheckpoint = { indices, nextIndex };
  if (cooling !== undefined) {
    if (!Array.isArray(cooling) || !cooling.every(isPair)) return null;
    checkpoint.cooling = cooling;
  }
  if (coolingFloor !== undefined) {
    if (!isPair(coolingFloor)) return null;
    checkpoint.coolingFloor = coolingFloor;
  }
  if (recoveringUntil !== undefined) {
    if (!Number.isSafeInteger(recoveringUntil)) return null;
    checkpoint.recoveringUntil = recoveringUntil as number;
  }
  return checkpoint;
}

/** A key handed out for one instruction, with the key that replaces it. */
export type OrderKeyUse = {
  slot: number;
  keypair: Keypair;
  replacement: Keypair;
  replacementIndex: number;
};

/**
 * Keeps the four live order keys and the pool of keys they come from.
 *
 * Keys are reused. `take` hands out a live key and its replacement: the
 * lowest derivation index that is not live, not another call's replacement
 * and not cooling, and a new index only when none is ready, so the pool
 * settles at about the peak send rate times `REUSE_COOLDOWN_MS`, plus the
 * four live keys. `confirm` records that the swap landed and `release` that
 * it did not. A key that stops being live is retired and comes back only
 * after `REUSE_COOLDOWN_MS`, by which time every instruction it signed has
 * expired; a replacement that never became live signed nothing and is ready
 * at once. A key whose instruction may still run is neither: its slot stays
 * lent, to nobody else, until `settle`.
 */
export class OrderKeyManager {
  private live: LiveKey[];
  private nextIndex: number;
  private pending = new Map<number, OrderKeyUse>();
  /** Retired indices and when each may be handed out again. */
  private cooling = new Map<number, number>();
  /** Every index under `floorBelow` that is not live waits until `floorUntil`. */
  private floorBelow = 0;
  private floorUntil = 0;
  /** No history: nothing is handed out until then, whatever its index. */
  private recoveringUntil = 0;
  private readonly clock: () => number;

  private constructor(
    readonly seed: Uint8Array,
    live: LiveKey[],
    nextIndex: number,
    options: OrderKeyOptions,
  ) {
    this.live = live;
    this.nextIndex = nextIndex;
    this.clock = options.nowMs ?? Date.now;
  }

  /** The first four keys, for `open_trader`. */
  static fresh(
    seed: Uint8Array,
    options: OrderKeyOptions = {},
  ): OrderKeyManager {
    const live = Array.from({ length: ORDER_KEYS }, (_, slot) => ({
      slot,
      index: slot,
      keypair: deriveOrderKey(seed, slot),
    }));
    return new OrderKeyManager(seed, live, ORDER_KEYS, options);
  }

  /**
   * Finds where the four keys a view holds sit in the derivation, searching
   * up to `searchLimit` indices. It has no history, and a key retired
   * moments ago by another device can sit above every live key, so every
   * index that is not live is unknown. For `REUSE_COOLDOWN_MS` from now
   * `take` throws `OrderKeysRecovering` and hands nothing out; callers wait
   * with `waitUntilReady` (a recovered manager waits one cooldown, 90
   * seconds, before its first instruction). Prefer `restore` with a current
   * checkpoint, which needs no wait.
   */
  static fromView(
    seed: Uint8Array,
    view: Pick<View, "orderKeys">,
    searchLimit = 100_000,
    options: OrderKeyOptions = {},
  ): OrderKeyManager {
    const wanted = view.orderKeys.map((key) => key.toBase58());
    const live: LiveKey[] = [];
    for (
      let index = 0;
      index < searchLimit && live.length < wanted.length;
      index += 1
    ) {
      const keypair = deriveOrderKey(seed, index);
      const slot = wanted.indexOf(keypair.publicKey.toBase58());
      if (slot >= 0) live.push({ slot, index, keypair });
    }
    if (live.length !== wanted.length) {
      throw new Error("the view's order keys do not all derive from this seed");
    }
    live.sort((a, b) => a.slot - b.slot);
    const nextIndex = Math.max(...live.map((key) => key.index)) + 1;
    const keys = new OrderKeyManager(seed, live, nextIndex, options);
    keys.recoverUntil(keys.clock() + REUSE_COOLDOWN_MS);
    return keys;
  }

  /**
   * Picks up from a checkpoint the client saved earlier, deriving a handful
   * of keys instead of searching from index 0. A slot whose key moved on
   * since the checkpoint is looked for among the indices handed out around
   * and after it, `window` of them, and then among every lower index, where
   * the reused pool lives: it searches only `[0, nextIndex + window)` and
   * throws, quickly, when a key is not there (use `fromView`). Save `checkpoint` after every
   * confirmed call to keep that distance small.
   *
   * The checkpoint carries which keys are cooling. One that matches the view
   * but has no `cooling` (an older client's, whose keys only ever grew, so
   * no index at or above its `nextIndex` was used) reads every index below
   * `nextIndex` that is not live as cooling for `REUSE_COOLDOWN_MS` from
   * now, and takes at once. One that no longer matches the view's keys
   * means another device moved them, so there is no history: as with
   * `fromView`, `take` throws `OrderKeysRecovering` for one cooldown. A
   * recovery in progress is kept in the checkpoint (`recoveringUntil`), so
   * a restart does not shorten it.
   */
  static restore(
    seed: Uint8Array,
    view: Pick<View, "orderKeys">,
    checkpoint: OrderKeyCheckpoint,
    window = 256,
    options: OrderKeyOptions = {},
  ): OrderKeyManager {
    const first = Math.max(0, checkpoint.nextIndex - 2 * ORDER_KEYS);
    const derived = new Map<number, Keypair>();
    const at = (index: number): Keypair => {
      let keypair = derived.get(index);
      if (!keypair) {
        keypair = deriveOrderKey(seed, index);
        derived.set(index, keypair);
      }
      return keypair;
    };
    const searched = (slot: number, wanted: PublicKey): LiveKey => {
      const ranges: [number, number][] = [
        [first, checkpoint.nextIndex + window],
        [0, first],
      ];
      for (const [from, to] of ranges) {
        for (let index = from; index < to; index++) {
          const keypair = at(index);
          if (keypair.publicKey.equals(wanted)) {
            return { slot, index, keypair };
          }
        }
      }
      throw new Error(
        "an order key moved further than the checkpoint reaches; use fromView",
      );
    };
    let moved = false;
    const live = view.orderKeys.map((wanted, slot) => {
      const keypair = at(checkpoint.indices[slot]);
      if (keypair.publicKey.equals(wanted)) {
        return { slot, index: checkpoint.indices[slot], keypair };
      }
      moved = true;
      return searched(slot, wanted);
    });
    const highest = Math.max(...live.map((key) => key.index));
    const nextIndex = Math.max(checkpoint.nextIndex, highest + 1);
    const keys = new OrderKeyManager(seed, live, nextIndex, options);
    const now = keys.clock();
    for (const [index, readyAt] of checkpoint.cooling ?? []) {
      if (readyAt > now && !live.some((key) => key.index === index)) {
        keys.cooling.set(index, readyAt);
      }
    }
    if (checkpoint.coolingFloor && checkpoint.coolingFloor[1] > now) {
      keys.coolBelow(checkpoint.coolingFloor[0], checkpoint.coolingFloor[1]);
    }
    if (checkpoint.recoveringUntil && checkpoint.recoveringUntil > now) {
      keys.recoverUntil(checkpoint.recoveringUntil);
    }
    if (moved) {
      keys.recoverUntil(now + REUSE_COOLDOWN_MS);
    } else if (checkpoint.cooling === undefined) {
      keys.coolEverythingBelow(nextIndex);
    }
    return keys;
  }

  /** Where the four live keys sit in the derivation and which retired keys cool, to save and `restore` from. */
  get checkpoint(): OrderKeyCheckpoint {
    const now = this.clock();
    const checkpoint: OrderKeyCheckpoint = {
      indices: this.live.map((key) => key.index),
      nextIndex: this.nextIndex,
      cooling: [...this.cooling].filter(([, readyAt]) => readyAt > now),
    };
    if (this.floorUntil > now && this.floorBelow > 0) {
      checkpoint.coolingFloor = [this.floorBelow, this.floorUntil];
    }
    if (this.recoveringUntil > now) {
      checkpoint.recoveringUntil = this.recoveringUntil;
    }
    return checkpoint;
  }

  /** Whether `take` refuses now, because the manager has no history yet. */
  get recovering(): boolean {
    return this.clock() < this.recoveringUntil;
  }

  /** Resolves once `take` can hand a key out; at once for a manager with history. */
  async waitUntilReady(signal?: AbortSignal): Promise<void> {
    while (this.recovering) {
      signal?.throwIfAborted();
      await new Promise((resolve) =>
        setTimeout(
          resolve,
          Math.min(1000, this.recoveringUntil - this.clock()),
        ),
      );
    }
  }

  get publicKeys(): PublicKey[] {
    return this.live.map((key) => key.keypair.publicKey);
  }

  /**
   * A live key not currently lent out, with a replacement: the lowest index
   * that is ready (not live, not another call's replacement, past its
   * cooldown), else a new one.
   */
  take(): OrderKeyUse {
    if (this.clock() < this.recoveringUntil) {
      throw new OrderKeysRecovering(this.recoveringUntil);
    }
    const free = this.live.find((key) => !this.pending.has(key.slot));
    if (!free) throw new Error("every order key is in use");
    const replacementIndex = this.readyIndex();
    const use = {
      slot: free.slot,
      keypair: free.keypair,
      replacement: deriveOrderKey(this.seed, replacementIndex),
      replacementIndex,
    };
    if (replacementIndex === this.nextIndex) this.nextIndex += 1;
    this.pending.set(free.slot, use);
    return use;
  }

  /**
   * The swap landed: the replacement is the live key of that slot now.
   * Only the use the slot is lent to right now changes anything, so a call
   * that reports late cannot overwrite what a newer call established. With
   * `view`, the slot takes whichever key the view shows there.
   */
  confirm(use: OrderKeyUse, view?: Pick<View, "orderKeys">): void {
    if (this.pending.get(use.slot) !== use) return;
    if (view) return void this.settle(use, view);
    this.pending.delete(use.slot);
    this.place({
      slot: use.slot,
      index: use.replacementIndex,
      keypair: use.replacement,
    });
  }

  /**
   * The instruction did not run: the key is still live and may be reused,
   * and its replacement, which signed nothing, is ready at once. Like
   * `confirm`, it acts only for the use the slot is lent to, and with `view`
   * the slot takes whichever key the view shows there, so a swap that
   * landed without its result being seen is not mistaken for a refusal.
   */
  release(use: OrderKeyUse, view?: Pick<View, "orderKeys">): void {
    if (this.pending.get(use.slot) !== use) return;
    if (view) return void this.settle(use, view);
    this.pending.delete(use.slot);
  }

  /**
   * Ends the loan of a slot by what the view shows there, and says whether
   * the lent key was used: true when the view holds another key in its place.
   * A key the slot lost is retired; a replacement that did not become live
   * is ready again. Call it only once the instruction can no longer run, or
   * its result has been read; until then the slot stays lent and `take`
   * passes it over.
   */
  settle(use: OrderKeyUse, view: Pick<View, "orderKeys">): boolean {
    if (this.pending.get(use.slot) !== use) return false;
    const observed = view.orderKeys[use.slot];
    const landed = observed.equals(use.replacement.publicKey);
    const located = landed
      ? {
          slot: use.slot,
          index: use.replacementIndex,
          keypair: use.replacement,
        }
      : this.located(use.slot, observed);
    this.pending.delete(use.slot);
    this.place(located);
    return !observed.equals(use.keypair.publicKey);
  }

  /** The derived key that `observed` is, as the live key of `slot`. */
  private located(slot: number, observed: PublicKey): LiveKey {
    const current = this.live[slot];
    if (current.keypair.publicKey.equals(observed)) return current;
    for (let index = this.nextIndex + ORDER_KEYS - 1; index >= 0; index -= 1) {
      const keypair = deriveOrderKey(this.seed, index);
      if (keypair.publicKey.equals(observed)) {
        const now = this.clock();
        for (let skipped = this.nextIndex; skipped < index; skipped += 1) {
          this.cooling.set(skipped, now + REUSE_COOLDOWN_MS);
        }
        this.nextIndex = Math.max(this.nextIndex, index + 1);
        return { slot, index, keypair };
      }
    }
    throw new Error("the view's order keys do not all derive from this seed");
  }

  /**
   * Brings the slots that are not lent out in line with what the view holds.
   * A slot that is lent out is left to its own call, which settles it with
   * `confirm` or `release`: clearing it here would lend the same key twice
   * while that call is still in flight.
   */
  resync(view: Pick<View, "orderKeys">): void {
    view.orderKeys.forEach((observed, slot) => {
      if (!this.pending.has(slot)) {
        this.place(this.located(slot, observed));
      }
    });
  }

  /** Makes `next` the live key of its slot; the key it replaces is retired now. */
  private place(next: LiveKey): void {
    const old = this.live[next.slot];
    if (old.index !== next.index) {
      this.cooling.set(old.index, this.clock() + REUSE_COOLDOWN_MS);
    }
    this.cooling.delete(next.index);
    this.live[next.slot] = next;
  }

  private recoverUntil(until: number): void {
    this.recoveringUntil = Math.max(this.recoveringUntil, until);
  }

  private coolEverythingBelow(below: number): void {
    this.coolBelow(below, this.clock() + REUSE_COOLDOWN_MS);
  }

  private coolBelow(below: number, until: number): void {
    this.floorBelow = Math.max(this.floorBelow, below);
    this.floorUntil = Math.max(this.floorUntil, until);
  }

  /** The lowest index that may be a replacement now, or the next new one. */
  private readyIndex(): number {
    const now = this.clock();
    for (const [index, readyAt] of this.cooling) {
      if (readyAt <= now) this.cooling.delete(index);
    }
    const reserved = new Set<number>(this.live.map((key) => key.index));
    for (const use of this.pending.values()) reserved.add(use.replacementIndex);
    let index = this.floorUntil > now ? this.floorBelow : 0;
    while (index < this.nextIndex) {
      if (!reserved.has(index) && !this.cooling.has(index)) return index;
      index += 1;
    }
    return this.nextIndex;
  }
}
