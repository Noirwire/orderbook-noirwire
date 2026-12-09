import { expect } from "chai";
import {
  ORDER_KEYS,
  OrderKeyManager,
  OrderKeysRecovering,
  REUSE_COOLDOWN_MS,
  deriveOrderKey,
  parseOrderKeyCheckpoint,
  type OrderKeyUse,
} from "../sdk/dist/index.js";

const seed = () => globalThis.crypto.getRandomValues(new Uint8Array(32));

function clock(start = 1_000_000) {
  let now = start;
  return {
    nowMs: () => now,
    advance: (ms: number) => {
      now += ms;
    },
  };
}

const viewOf = (keys: OrderKeyManager) => ({ orderKeys: keys.publicKeys });
const viewAt = (secret: Uint8Array, indices: number[]) => ({
  orderKeys: indices.map((index) => deriveOrderKey(secret, index).publicKey),
});
const liveIndices = (keys: OrderKeyManager) => keys.checkpoint.indices;

describe("order key reuse", () => {
  it("starts at indices 0 to 3 and reaches the same keys as open_trader registered", () => {
    const secret = seed();
    const keys = OrderKeyManager.fresh(secret);
    expect(liveIndices(keys)).to.deep.equal([0, 1, 2, 3]);
    expect(keys.publicKeys.map(String)).to.deep.equal(
      viewAt(secret, [0, 1, 2, 3]).orderKeys.map(String),
    );
    expect(keys.checkpoint.nextIndex).to.equal(ORDER_KEYS);
  });

  it("does not hand a retired key out before its cooldown and does after it", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    const first = keys.take();
    expect(first.replacementIndex).to.equal(4);
    keys.confirm(first);
    const retired = first.slot;
    expect(retired).to.equal(0);

    time.advance(REUSE_COOLDOWN_MS - 1);
    const early = keys.take();
    expect(early.replacementIndex, "index 0 is still cooling").to.equal(5);
    keys.release(early);

    time.advance(1);
    const later = keys.take();
    expect(later.replacementIndex, "index 0 is ready").to.equal(0);
  });

  it("never hands out a live key or another call's replacement", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    time.advance(REUSE_COOLDOWN_MS * 10);
    const lent: OrderKeyUse[] = [];
    for (let nth = 0; nth < ORDER_KEYS; nth += 1) lent.push(keys.take());
    const replacements = lent.map((use) => use.replacementIndex);
    expect(new Set(replacements).size).to.equal(ORDER_KEYS);
    for (const index of replacements) {
      expect(liveIndices(keys)).to.not.include(index);
    }
    expect(() => keys.take()).to.throw("every order key is in use");
  });

  it("grows the pool only when nothing is ready", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    for (let nth = 0; nth < 10; nth += 1) {
      keys.confirm(keys.take());
      time.advance(1_000);
    }
    const grown = keys.checkpoint.nextIndex;
    expect(grown).to.equal(ORDER_KEYS + 10);
    time.advance(REUSE_COOLDOWN_MS);
    for (let nth = 0; nth < 10; nth += 1) {
      keys.confirm(keys.take());
      time.advance(1_000);
    }
    expect(keys.checkpoint.nextIndex, "ten ready keys were reused").to.equal(
      grown,
    );
  });

  it("makes a released replacement ready at once", () => {
    const keys = OrderKeyManager.fresh(seed(), clock());
    const use = keys.take();
    keys.release(use);
    expect(keys.take().replacementIndex).to.equal(use.replacementIndex);
  });

  it("makes a replacement ready at once when a settle shows the old key still there", () => {
    const keys = OrderKeyManager.fresh(seed(), clock());
    const use = keys.take();
    expect(keys.settle(use, viewOf(keys))).to.equal(false);
    expect(keys.take().replacementIndex).to.equal(use.replacementIndex);
  });

  it("retires the key a settle shows replaced, and keeps a late report from overwriting a newer call", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    const use = keys.take();
    const view = { orderKeys: [...keys.publicKeys] };
    view.orderKeys[use.slot] = use.replacement.publicKey;
    expect(keys.settle(use, view)).to.equal(true);
    expect(keys.checkpoint.cooling).to.deep.equal([
      [use.slot, time.nowMs() + REUSE_COOLDOWN_MS],
    ]);
    const newer = keys.take();
    keys.confirm(newer);
    const live = liveIndices(keys);
    keys.confirm(use);
    keys.release(use);
    expect(liveIndices(keys), "a late report changes nothing").to.deep.equal(
      live,
    );
  });

  it("keeps the cooling entries across a checkpoint and restore", () => {
    const time = clock();
    const secret = seed();
    const keys = OrderKeyManager.fresh(secret, time);
    keys.confirm(keys.take());
    keys.confirm(keys.take());
    time.advance(10_000);
    const saved = JSON.parse(JSON.stringify(keys.checkpoint));
    expect(saved.cooling).to.have.length(2);
    const restored = OrderKeyManager.restore(
      secret,
      viewOf(keys),
      saved,
      256,
      time,
    );
    expect(restored.checkpoint).to.deep.equal(keys.checkpoint);
    expect(restored.take().replacementIndex, "0 and 1 still cool").to.equal(6);
    time.advance(REUSE_COOLDOWN_MS - 10_000);
    const later = OrderKeyManager.restore(
      secret,
      viewOf(keys),
      saved,
      256,
      time,
    );
    expect(later.take().replacementIndex).to.equal(0);
    expect(later.checkpoint.cooling).to.deep.equal([]);
  });

  it("drops a cooling entry that has passed when it restores", () => {
    const time = clock();
    const secret = seed();
    const keys = OrderKeyManager.fresh(secret, time);
    keys.confirm(keys.take());
    const saved = keys.checkpoint;
    time.advance(REUSE_COOLDOWN_MS);
    const restored = OrderKeyManager.restore(
      secret,
      viewOf(keys),
      saved,
      256,
      time,
    );
    expect(restored.take().replacementIndex).to.equal(0);
  });

  it("applies the floor to a checkpoint of an older client", () => {
    const time = clock();
    const secret = seed();
    const view = viewAt(secret, [8, 9, 2, 3]);
    const old = { indices: [8, 9, 2, 3], nextIndex: 10 };
    const restored = OrderKeyManager.restore(secret, view, old, 256, time);
    const use = restored.take();
    expect(use.replacementIndex, "everything below 10 cools").to.equal(10);
    restored.release(use);
    const saved = restored.checkpoint;
    expect(saved.coolingFloor).to.deep.equal([
      10,
      time.nowMs() + REUSE_COOLDOWN_MS,
    ]);
    time.advance(REUSE_COOLDOWN_MS);
    expect(
      restored.take().replacementIndex,
      "then the lowest is ready",
    ).to.equal(0);
  });

  it("keeps the floor across a checkpoint taken inside it", () => {
    const time = clock();
    const secret = seed();
    const old = { indices: [0, 1, 2, 3], nextIndex: 40 };
    const first = OrderKeyManager.restore(
      secret,
      viewAt(secret, [0, 1, 2, 3]),
      old,
      256,
      time,
    );
    time.advance(5_000);
    const again = OrderKeyManager.restore(
      secret,
      viewAt(secret, [0, 1, 2, 3]),
      JSON.parse(JSON.stringify(first.checkpoint)),
      256,
      time,
    );
    expect(again.take().replacementIndex).to.equal(40);
    time.advance(REUSE_COOLDOWN_MS);
    expect(again.take().replacementIndex).to.equal(4);
  });

  it("applies the floor to fromView, which has no history", () => {
    const time = clock();
    const secret = seed();
    const keys = OrderKeyManager.fromView(
      secret,
      viewAt(secret, [5, 6, 1, 2]),
      100,
      time,
    );
    expect(() => keys.take()).to.throw(OrderKeysRecovering);
    time.advance(REUSE_COOLDOWN_MS - 1);
    expect(() => keys.take()).to.throw(OrderKeysRecovering);
    time.advance(1);
    expect(keys.take().replacementIndex).to.equal(0);
  });

  it("never hands out a high index that another device retired just before fromView", () => {
    const time = clock();
    const secret = seed();
    const keys = OrderKeyManager.fromView(
      secret,
      viewAt(secret, [5, 6, 1, 2]),
      100,
      time,
    );
    const wait = (() => {
      try {
        keys.take();
        return null;
      } catch (error) {
        return error as OrderKeysRecovering;
      }
    })();
    expect(wait).to.be.instanceOf(OrderKeysRecovering);
    expect(wait?.readyAtMs).to.equal(time.nowMs() + REUSE_COOLDOWN_MS);
    expect(wait?.message).to.equal(
      "the order keys are recovering; try again in a moment",
    );
    time.advance(REUSE_COOLDOWN_MS);
    expect(keys.recovering).to.equal(false);
    expect(keys.take().replacementIndex).to.not.be.oneOf([1, 2, 5, 6]);
  });

  it("keeps a recovery across checkpoint and restore", () => {
    const time = clock();
    const secret = seed();
    const view = viewAt(secret, [5, 6, 1, 2]);
    const recovering = OrderKeyManager.fromView(secret, view, 100, time);
    time.advance(30_000);
    const again = OrderKeyManager.restore(
      secret,
      view,
      JSON.parse(JSON.stringify(recovering.checkpoint)),
      256,
      time,
    );
    expect(() => again.take()).to.throw(OrderKeysRecovering);
    time.advance(REUSE_COOLDOWN_MS - 30_000);
    expect(again.take().replacementIndex).to.equal(0);
  });

  it("still takes at once from a checkpoint that matches the view", () => {
    const time = clock();
    const secret = seed();
    const view = viewAt(secret, [8, 9, 2, 3]);
    const old = { indices: [8, 9, 2, 3], nextIndex: 10 };
    expect(
      OrderKeyManager.restore(secret, view, old, 256, time).take()
        .replacementIndex,
    ).to.equal(10);
    const current = { ...old, cooling: [] };
    expect(
      OrderKeyManager.restore(secret, view, current, 256, time).take()
        .replacementIndex,
    ).to.equal(0);
  });

  it("waitUntilReady resolves at once for a manager with history", async () => {
    await OrderKeyManager.fresh(seed(), clock()).waitUntilReady();
  });

  it("treats a checkpoint that no longer matches the view as having no history", () => {
    const time = clock();
    const secret = seed();
    const saved = { indices: [0, 1, 2, 3], nextIndex: 4, cooling: [] };
    const restored = OrderKeyManager.restore(
      secret,
      viewAt(secret, [7, 1, 2, 3]),
      saved,
      256,
      time,
    );
    expect(() => restored.take()).to.throw(OrderKeysRecovering);
    time.advance(REUSE_COOLDOWN_MS);
    expect(restored.take().replacementIndex).to.equal(0);
  });

  it("finds a live key at a low index far below nextIndex", () => {
    const secret = seed();
    const view = viewAt(secret, [3, 0, 12, 7]);
    const checkpoint = {
      indices: [5000, 5001, 5002, 5003],
      nextIndex: 5004,
      cooling: [],
    };
    const restored = OrderKeyManager.restore(secret, view, checkpoint);
    expect(restored.checkpoint.indices).to.deep.equal([3, 0, 12, 7]);
    expect(restored.checkpoint.nextIndex).to.equal(5004);
  });

  it("fails fast when a checkpoint does not fit the view", () => {
    const secret = seed();
    const view = viewAt(secret, [5000, 5001, 5002, 5003]);
    const began = Date.now();
    expect(() =>
      OrderKeyManager.restore(secret, view, {
        indices: [0, 1, 2, 3],
        nextIndex: 300,
        cooling: [],
      }),
    ).to.throw("fromView");
    expect(Date.now() - began).to.be.below(1_000);
  });

  it("still refuses a key that does not derive from the seed", () => {
    const secret = seed();
    const view = viewAt(seed(), [0, 1, 2, 3]);
    expect(() =>
      OrderKeyManager.restore(secret, view, {
        indices: [0, 1, 2, 3],
        nextIndex: 4,
      }),
    ).to.throw("fromView");
  });

  it("settles on a small fixed pool for a keeper that rotates once a second", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    const seen = new Set<number>(liveIndices(keys));
    for (let nth = 0; nth < 1_000; nth += 1) {
      const use = keys.take();
      seen.add(use.replacementIndex);
      keys.confirm(use);
      time.advance(1_000);
    }
    expect(seen.size).to.be.at.most(100);
    expect(seen.size).to.be.at.least(90);
    expect(keys.checkpoint.nextIndex).to.equal(seen.size);
  });

  it("never signs with a key that retired less than the cooldown ago", () => {
    const time = clock();
    const keys = OrderKeyManager.fresh(seed(), time);
    const retiredAt = new Map<number, number>();
    for (let nth = 0; nth < 600; nth += 1) {
      const use = keys.take();
      const before = liveIndices(keys)[use.slot];
      const since = retiredAt.get(use.replacementIndex);
      if (since !== undefined) {
        expect(time.nowMs() - since).to.be.at.least(REUSE_COOLDOWN_MS);
      }
      keys.confirm(use);
      retiredAt.set(before, time.nowMs());
      retiredAt.delete(use.replacementIndex);
      time.advance(700);
    }
  });
});

describe("the order key checkpoint's shape", () => {
  it("reads an older file without the new fields as it was", () => {
    expect(
      parseOrderKeyCheckpoint({ indices: [4, 5, 6, 7], nextIndex: 8 }),
    ).to.deep.equal({ indices: [4, 5, 6, 7], nextIndex: 8 });
  });

  it("round-trips the new fields and rejects malformed ones", () => {
    const full = {
      indices: [0, 1, 2, 3],
      nextIndex: 9,
      cooling: [[4, 123456]],
      coolingFloor: [9, 777],
    };
    expect(
      parseOrderKeyCheckpoint(JSON.parse(JSON.stringify(full))),
    ).to.deep.equal(full);
    for (const bad of [
      { ...full, cooling: "x" },
      { ...full, cooling: [[4]] },
      { ...full, cooling: [[-1, 5]] },
      { ...full, coolingFloor: [1] },
      { ...full, nextIndex: -1 },
      null,
      [],
    ]) {
      expect(parseOrderKeyCheckpoint(bad)).to.equal(null);
    }
  });
});
