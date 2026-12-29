/**
 * Which instructions the keeper sends, by the exchange's layout. On the
 * current layout they are the ones it has always sent, built the same way. On
 * the next layout the liquidation sweep, the unwind of a takeover, the sync of
 * its own view, the shortfall covers, the reconcile and the release sweep
 * (`release_empty_seats_v4`) are their `_v4` forms, valued against the risk
 * pages that hold the row of every perp market; the trigger sweep has no
 * next-layout form, so the keeper sends none there. On neither layout does
 * the keeper send a funding call:
 * the crank does (`ops/crank.ts`).
 *
 * On the next layout every margin check reads a market's risk row, and a seat
 * that holds a position on a market whose row is older than its max price age
 * cannot be liquidated on any market. So before the liquidation sweep the
 * keeper sends `sync_price_v4` for every perp market whose row has passed half
 * its max price age, which anyone may send. The current layout has no row:
 * there the crank keeps the prices fresh. A market the root record lists with
 * an extension refuses a sync, an order, a sweep or a trigger pass that does
 * not name it (`MarketExtMissing`), so each of them names it there.
 *
 * Once the root record turns the pool on, a seat may keep positions beyond its
 * four slots in the pool, and every call that may touch another seat reads
 * every seat whole: the keeper's order, sweep and reconcile name the sidecar
 * and all eight pool pages, and so do its covers, without which a seat with a
 * position in the pool is not covered, and the sync of its own view, which may
 * hold a position it took over in the pool. Then, with all four of its inline
 * slots tagged, the keeper also reaps beside a sweep its own exits on each
 * market whose slot it holds flat with no order, and on each market where it
 * may hold a position in the pool (`ownReaps`), so a slot that still lists an
 * exit that protects nothing is free again for a takeover; and it reaps other
 * seats' exits a few at a time (`otherReaps`).
 */
import {
  ComputeBudgetProgram,
  PublicKey,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT_NEXT,
  Instructions,
  InstructionsV4,
  MAX_COMPUTE_UNITS,
  MeterInstructionsV4,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  RISK_ROWS_PER_PAGE,
  SEAT_SLOTS,
  homePageOf,
  perpMarketsOfPage,
  type AccountsSweep,
  type LiquidationRange,
  type OrderInput,
  type OrderKeyCall,
  type Seat,
} from "../sdk/dist/index.js";

/** A perp market's risk row as the keeper reads it, and the price account its feed is bound to (the default key when it is bound to none). */
export type RowAge = {
  marketId: number;
  publishTime: bigint;
  maxPriceAge: number;
  boundTo: PublicKey;
};

/** One `sync_price_v4` the keeper sends, and the market it refreshes. */
export type RowRefresh = { marketId: number; sync: TransactionInstruction };

/**
 * Seconds a risk row may age before the keeper syncs its market: half the row's
 * max price age, so the row is fresh again well before an order or a
 * liquidation could find it stale.
 */
export const refreshAfterSeconds = (maxPriceAge: number): number =>
  Math.floor(maxPriceAge / 2);

/**
 * The syncs that refresh every row in `rows` older than `refreshAfterSeconds`
 * of its max price age at `now`, the rollup's clock in seconds, each naming
 * the account its market is bound to, and the market's extension when it is
 * one of `extended`, the markets the root record lists with one, which refuse
 * a sync without it. A market bound to no account has nothing to sync.
 */
export function rowRefreshes(
  next: InstructionsV4,
  rows: RowAge[],
  now: number,
  extended: number[] = [],
): RowRefresh[] {
  return rows
    .filter(
      ({ publishTime, maxPriceAge, boundTo }) =>
        !boundTo.equals(PublicKey.default) &&
        BigInt(now) - publishTime > BigInt(refreshAfterSeconds(maxPriceAge)),
    )
    .map(({ marketId, boundTo }) => ({
      marketId,
      sync: next.syncPrice(marketId, boundTo, extended.includes(marketId)),
    }));
}

/**
 * The price sync of an exchange whose layout word is `layout`: `sync_price` on
 * the current layout and `sync_price_v4` on the next, which also refreshes the
 * market's risk row, and names the market's extension when `withExt` says the
 * root record lists one. The crank builds its price syncs here.
 */
export function priceSync(
  current: Instructions,
  layout: number,
): (
  marketId: number,
  oraclePrice: PublicKey,
  withExt?: boolean,
) => TransactionInstruction {
  if (layout !== EXCHANGE_LAYOUT_NEXT) {
    return (marketId, oraclePrice) => current.syncPrice(marketId, oraclePrice);
  }
  const next = new InstructionsV4(current.programId);
  return (marketId, oraclePrice, withExt = false) =>
    next.syncPrice(marketId, oraclePrice, withExt);
}

/** The pages that hold the risk rows of `marketIds`, rising, each once. */
export const riskPagesOf = (marketIds: number[]): number[] =>
  [...new Set(marketIds.map((id) => Math.floor(id / RISK_ROWS_PER_PAGE)))].sort(
    (a, b) => a - b,
  );

/**
 * The builders the keeper's client signs its order-key calls with on the
 * next layout: an order (the unwind), the sync of its view and the liquidation
 * sweep are their `_v4` forms, valued against `riskPages`, with the pool pages
 * `poolPages` when the pool is on, and an order or a sweep on one of `extended`
 * names the market's extension.
 */
class NextLayoutKeyCalls extends Instructions {
  private readonly v4: InstructionsV4;

  constructor(
    programId: PublicKey,
    private riskPages: number[],
    private poolPages: number[] | undefined,
    public extended: number[],
  ) {
    super(programId);
    this.v4 = new InstructionsV4(programId);
  }

  /** From here on, the pages of the perp markets `perpIds`, with the pool's when `poolOn`, and the markets `extended` with an extension. */
  repage(perpIds: number[], poolOn: boolean, extended: number[]): void {
    this.riskPages = riskPagesOf(perpIds);
    this.poolPages = poolOn ? POOL_PAGE_NUMBERS : undefined;
    this.extended = extended;
  }

  /** The call's pages, and its market's extension when it has one. */
  private valued(call: OrderKeyCall) {
    return {
      ...call,
      riskPages: this.riskPages,
      poolPages: this.poolPages,
      withExt: this.extended.includes(call.marketId),
    };
  }

  override placeOrder(call: OrderKeyCall, order: OrderInput) {
    return this.v4.placeOrder(this.valued(call), order);
  }

  override syncView(call: OrderKeyCall) {
    return this.v4.syncView(this.valued(call));
  }

  override liquidateRange(call: OrderKeyCall, range: LiquidationRange) {
    return this.v4.liquidateRange(this.valued(call), range);
  }

  override liquidateAccounts(call: OrderKeyCall, sweep: AccountsSweep) {
    return this.v4.liquidateAccounts(this.valued(call), sweep);
  }

  /**
   * The whole compute budget in place of `extend_compute`'s 400,000 units: a
   * range values up to `RANGE_VALUED_PER_CALL` seats of twelve markets and
   * ends where the next would be, so one call goes as far as the budget lets.
   */
  override extendCompute() {
    return ComputeBudgetProgram.setComputeUnitLimit({
      units: MAX_COMPUTE_UNITS,
    });
  }
}

export type KeeperCalls = {
  /** What the keeper's client builds with; none on the current layout, where it builds its own. */
  client: Instructions | undefined;
  /**
   * One reconcile call over `count` seats. On the current layout it names the
   * perp markets `swept` gives, as it always has; on the next layout every perp
   * market of the root record, finished or not, which the program requires.
   */
  reconcileShortfall(swept: number[], count: number): TransactionInstruction;
  /**
   * The reconcile calls over `count` seats that together lower the records of
   * the markets `owed`, each sent as often as the whole table needs. On the
   * current layout the one call above. On the next layout one call per risk
   * page that holds an owed market, over the ids of that page, naming the perp
   * markets of the root record in it and the page alone, so the calls fit a
   * transaction however many perps there are.
   */
  reconcileRanges(
    swept: number[],
    owed: number[],
    count: number,
  ): TransactionInstruction[];
  coverShortfallRange(
    marketId: number,
    start: number,
    count: number,
  ): TransactionInstruction;
  /** Whether the trigger sweep runs on this layout. */
  upkeep: boolean;
  /** The release of the empty, unpinned seats of `start..start + count`, which anyone sends: `release_empty_seats` or, on the next layout, `release_empty_seats_v4`. */
  release(
    caller: PublicKey,
    start: number,
    count: number,
  ): TransactionInstruction;
  /**
   * The syncs sent before the liquidation sweep (`rowRefreshes`); null on the
   * current layout, which has no risk rows.
   */
  refreshes: ((rows: RowAge[], now: number) => RowRefresh[]) | null;
  /**
   * Has the client name, from its next call on, the pages of the perp markets
   * `perpIds` (and the pool's when `poolOn`), after the root record is read
   * again: a perp created during a sweep on a page none had held makes every
   * call that names the old pages `RiskPageMismatch`; and the extensions of the
   * markets `extended`, since a market given one during a sweep refuses every
   * call that does not name it (`MarketExtMissing`). Nothing on the current
   * layout, which names no page.
   */
  repage(perpIds: number[], poolOn: boolean, extended?: number[]): void;
  /**
   * The reaps the keeper sends for its own seat `seatIndex`, as `seat` reads,
   * beside a sweep (`ownReaps`); none but on the next layout with the pool on.
   */
  ownReaps(seat: KeeperSeat, seatIndex: number): OwnReap[];
  /**
   * The reaps of other seats' exits for `pairs` (`nextReaps`); none but on the
   * next layout with the pool on.
   */
  otherReaps(pairs: ReapPair[]): TransactionInstruction[];
  /** The perp markets whose trigger heap exists, which every reap names. */
  heaped: number[];
  /**
   * On the next layout, the custody meter's sweep (`MeterInstructionsV4`): a
   * scan of `count` seats, naming every perp market's page and the pool's
   * while it is on, and the apply of risk page `page` over the perp markets of
   * the root record on it. Null on the current layout, which has no meter.
   */
  meter: {
    scan(count: number): TransactionInstruction;
    apply(page: number): TransactionInstruction;
  } | null;
};

/** The keeper's seat as its view reads, with how many positions the seat keeps in the pool, which the view's snapshot counts. */
export type KeeperSeat = Seat & { overflowCount?: number };

/** One `reap_exits_v4` of the keeper's own seat, and the market it reaps. */
export type OwnReap = { marketId: number; reap: TransactionInstruction };

/**
 * The `reap_exits_v4` calls of seat `seatIndex` that may free a slot of its own,
 * when none of its `SEAT_SLOTS` inline slots is free, on the markets `heaped`
 * whose heap exists: one for each market whose inline slot it holds flat with no
 * resting order, and, while it keeps a position in the pool, one for each market
 * it holds no inline slot for, since the view does not say which markets its pool
 * positions are on. Such a slot may still list an exit that protects nothing, and
 * a takeover never uses a slot that lists one, so a takeover on another market
 * would need the pool or be `LiquidatorSlotsFull`. The reap releases those exits;
 * one that finds none changes nothing. None when no slot can list such an exit.
 */
export function ownReaps(
  next: InstructionsV4,
  seat: KeeperSeat,
  seatIndex: number,
  heaped: number[],
): OwnReap[] {
  const tagged = seat.positions.filter(({ slot }) => slot !== null);
  if (tagged.length < SEAT_SLOTS) return [];
  const inline = new Set(tagged.map(({ marketId }) => marketId));
  const flat = tagged
    .filter(({ base, openOrders }) => base === 0n && openOrders === 0)
    .map(({ marketId }) => marketId);
  const pooled =
    (seat.overflowCount ?? 0) > 0 ? heaped.filter((id) => !inline.has(id)) : [];
  return [...flat.filter((id) => heaped.includes(id)), ...pooled].map(
    (marketId) => ({ marketId, reap: reapOf(next, seatIndex, marketId) }),
  );
}

/** `reap_exits_v4` of seat `seat` on `marketId`, as many records as a call may release, naming the seat's home page. */
const reapOf = (next: InstructionsV4, seat: number, marketId: number) =>
  next.reapExits(seat, marketId, REAP_MAX, [homePageOf(seat)]);

/**
 * The most reaps one transaction carries. The calls share every account but the
 * heap and the book of their market and the home page of their seat, so seven
 * with seven pages, seven heaps and seven books fit a packet; eight do not.
 */
export const REAPS_PER_TRANSACTION = 7;

/**
 * The transactions that carry `reaps` in order, at most `REAPS_PER_TRANSACTION`
 * each, each asking for the whole compute budget: a reap that releases a record
 * costs about 40,000 units, and eight are more than the default allows.
 */
export function reapTransactions(
  reaps: TransactionInstruction[],
): TransactionInstruction[][] {
  const transactions: TransactionInstruction[][] = [];
  for (let at = 0; at < reaps.length; at += REAPS_PER_TRANSACTION) {
    transactions.push([
      ComputeBudgetProgram.setComputeUnitLimit({ units: MAX_COMPUTE_UNITS }),
      ...reaps.slice(at, at + REAPS_PER_TRANSACTION),
    ]);
  }
  return transactions;
}

/** A seat and a market the keeper's pass over other seats' exits reaps. */
export type ReapPair = { seat: number; marketId: number };

/** Where the pass over other seats' exits goes on from: a seat, and the index of a market among those with a heap. */
export type ReapCursor = { seat: number; market: number };

/**
 * The next `count` pairs of the keeper's pass over other seats' exits from
 * `cursor`, over the seats below `capacity` but its own seat `own` and the markets
 * `heaped`, each seat's markets in turn and then the next seat, back to seat 0
 * after the last; and where the next pass goes on from. None when there is no
 * market with a heap or no other seat. The pages and the heap are sealed, so the
 * keeper cannot tell which seats list an exit and walks every pair: a reap that
 * finds nothing to release changes nothing. A whole walk takes
 * `(capacity - 1) * heaped.length / count` passes.
 */
export function nextReaps(
  cursor: ReapCursor,
  capacity: number,
  own: number | null,
  heaped: number[],
  count: number,
): { pairs: ReapPair[]; cursor: ReapCursor } {
  const others = capacity - (own !== null && own < capacity ? 1 : 0);
  if (heaped.length === 0 || others <= 0) return { pairs: [], cursor };
  let { seat, market } = cursor;
  if (seat >= capacity || market >= heaped.length) {
    seat = 0;
    market = 0;
  }
  const pairs: ReapPair[] = [];
  const wanted = Math.min(count, others * heaped.length);
  while (pairs.length < wanted) {
    if (seat !== own) pairs.push({ seat, marketId: heaped[market] });
    market += 1;
    if (market === heaped.length) {
      market = 0;
      seat = (seat + 1) % capacity;
    }
  }
  return { pairs, cursor: { seat, market } };
}

/** The compute a trigger pass on the next layout asks for: the whole budget. */
export const FIRE_COMPUTE_UNITS = MAX_COMPUTE_UNITS;

/**
 * The fires a trigger pass of the next layout asks for. Exits are private, so how much
 * a pass of several costs cannot be told beforehand, and only a pass of one is known to
 * fit a transaction whatever the exits behind it hold. Exits due together go one a pass.
 */
export const NEXT_LAYOUT_FIRES_PER_PASS = 1;

/**
 * One trigger pass of the next layout on perp market `marketId` of at most `max`
 * fires, as one transaction's instructions: the compute request, the market's
 * price sync `sync` when one is given, and `fire_triggers_v4`, which names the
 * risk pages of the perp markets `perpIds` and the pool's, and the market's
 * extension when it has one (`withExt`). The program lets nothing else beside a
 * pass (`FireNotAlone`), and in one transaction nobody can act between the mark
 * the sync sets and the pass that fires on it.
 */
export function firePass(
  current: Instructions,
  marketId: number,
  max: number,
  perpIds: number[],
  sync: TransactionInstruction | null = null,
  withExt = false,
): TransactionInstruction[] {
  const budget = ComputeBudgetProgram.setComputeUnitLimit({
    units: FIRE_COMPUTE_UNITS,
  });
  const pass = new InstructionsV4(current.programId).fireTriggers(
    marketId,
    max,
    riskPagesOf(perpIds),
    POOL_PAGE_NUMBERS,
    withExt,
  );
  return sync ? [budget, sync, pass] : [budget, pass];
}

/**
 * The keeper's instructions for an exchange whose layout word is `layout` and
 * whose perp markets, on that layout, are `perpIds`; `poolOn` when the root
 * record turns the pool on, `heaped` the perp markets whose trigger heap
 * exists (`marketsWithHeaps`), and `extended` the markets the root record
 * lists with an extension (`marketsWithExt`).
 */
export function keeperCalls(
  current: Instructions,
  layout: number,
  perpIds: number[],
  poolOn = false,
  heaped: number[] = perpIds,
  extended: number[] = [],
): KeeperCalls {
  if (layout !== EXCHANGE_LAYOUT_NEXT) {
    return {
      client: undefined,
      reconcileShortfall: (swept, count) =>
        current.reconcileShortfall(swept, count),
      reconcileRanges: (swept, _owed, count) => [
        current.reconcileShortfall(swept, count),
      ],
      coverShortfallRange: (marketId, start, count) =>
        current.coverShortfallRange(marketId, start, count),
      upkeep: true,
      release: (caller, start, count) =>
        current.releaseEmptySeats(caller, start, count),
      refreshes: null,
      repage: () => {},
      ownReaps: () => [],
      otherReaps: () => [],
      heaped: [],
      meter: null,
    };
  }
  const riskPages = riskPagesOf(perpIds);
  const poolPages = poolOn ? POOL_PAGE_NUMBERS : undefined;
  const next = new InstructionsV4(current.programId);
  const meter = new MeterInstructionsV4(current.programId);
  const client = new NextLayoutKeyCalls(
    current.programId,
    riskPages,
    poolPages,
    extended,
  );
  return {
    client,
    reconcileShortfall: (_swept, count) =>
      next.reconcileShortfall(perpIds, riskPages, count, poolPages),
    reconcileRanges: (_swept, owed, count) =>
      riskPagesOf(owed).map((page) => {
        const first = page * RISK_ROWS_PER_PAGE;
        const last = first + RISK_ROWS_PER_PAGE - 1;
        const inRange = perpIds.filter((id) => id >= first && id <= last);
        return next.reconcileShortfallRange(
          first,
          last,
          inRange,
          [page],
          count,
          poolPages,
        );
      }),
    coverShortfallRange: (marketId, start, count) =>
      next.coverShortfallRange(marketId, start, count, poolPages),
    upkeep: false,
    release: (caller, start, count) =>
      next.releaseEmptySeats(caller, start, count),
    refreshes: (rows, now) => rowRefreshes(next, rows, now, client.extended),
    repage: (ids, on, listed = client.extended) =>
      client.repage(ids, on, listed),
    ownReaps: (seat, seatIndex) =>
      poolOn ? ownReaps(next, seat, seatIndex, heaped) : [],
    otherReaps: (pairs) =>
      poolOn
        ? pairs.map(({ seat, marketId }) => reapOf(next, seat, marketId))
        : [],
    heaped: poolOn ? heaped : [],
    meter: {
      scan: (count) => meter.reconcileScan(count, riskPages, poolPages),
      apply: (page) =>
        meter.reconcileApply(page, perpMarketsOfPage(perpIds, page)),
    },
  };
}
