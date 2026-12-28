/**
 * The clone the move's rehearsal builds on the local network from the facts
 * `make rehearse-facts` records (`ops/rehearse-facts.ts`), and the accounting it
 * checks the move with. The live seat ledger and order books are sealed, so the
 * clone copies the exchange's shape, not its bytes: its seat capacity, every perp
 * market's settings and mark and its collateral's custody, filled with a
 * population of seats a seed draws on the first perp market, in every state the
 * current layout allows, and a long and a short on each other perp market.
 * `tests/v4/rehearsal.ts` builds it and runs the drill; `docs/REHEARSAL.md` says
 * what that proves and what it cannot.
 *
 * Run on its own it refuses every endpoint but the local one, checks the facts and
 * prints the clone it would build. The Makefile runs it before it starts the local
 * network (`make rehearse-migration`).
 */
import { readFileSync } from "fs";
import {
  EXCHANGE_LAYOUT,
  type MarketSettings,
  type Seat,
  type TokenBalance,
} from "../sdk/dist/index.js";
import { shown } from "./leaving";
import type { Facts, MarketFact } from "./rehearse-facts";
import { positiveInteger } from "./upkeep";

/** The local rollup's port, the one endpoint the rehearsal sends to. */
export const LOCAL_ROLLUP = "http://127.0.0.1:7799";
/** The facts the rehearsal clones when none are named: an exchange shaped like the live one. */
export const SAMPLE_FACTS = "tests/fixtures/rehearsal-facts.json";
/** Seats the population draws when `SEATS` is not set: enough to take real time, few enough to end in minutes. */
export const DEFAULT_SEATS = 256;
const LOCAL_HOSTS = ["127.0.0.1", "localhost", "[::1]"];
const BPS = 10_000n;

/** Why the rehearsal must not send to `url`, or null: it sends to the local network alone. */
export function localRefusal(url: string): string | null {
  let host: string;
  try {
    host = new URL(url).hostname;
  } catch {
    return `RPC ${url} is not an address. Nothing was sent.`;
  }
  return LOCAL_HOSTS.includes(host)
    ? null
    : `RPC ${url} is not the local network: the rehearsal runs on 127.0.0.1 alone. Nothing was sent.`;
}

export type RehearsalSettings = {
  facts: string;
  seed: number;
  seats: number;
  report: string;
};

/** `FACTS`, `SEED`, `SEATS`, `REPORT` and `RPC` as the rehearsal reads them; any endpoint but the local one is refused. */
export function rehearsalSettings(
  env: Record<string, string | undefined>,
): RehearsalSettings {
  const refusal = localRefusal(env.RPC || LOCAL_ROLLUP);
  if (refusal) throw new Error(refusal);
  return {
    facts: env.FACTS || SAMPLE_FACTS,
    seed: positiveInteger("SEED", env.SEED, 1, 0x7fffffff),
    seats: positiveInteger("SEATS", env.SEATS, DEFAULT_SEATS),
    report: env.REPORT || "target/rehearsal/report.json",
  };
}

/** The facts in `text`, refused unless they are of an exchange on the current layout with a perp market and its mark. */
export function parseFacts(text: string): Facts {
  const facts = JSON.parse(text) as Facts;
  if (facts.layoutWord !== EXCHANGE_LAYOUT) {
    throw new Error(
      `The facts are of an exchange whose layout is ${facts.layout}: the move starts from the current layout only.`,
    );
  }
  if (facts.seatCapacity === null) {
    throw new Error("The facts carry no seat capacity.");
  }
  if (facts.exchange.perpMarkets.length === 0) {
    throw new Error("The facts carry no perp market's settings.");
  }
  for (const id of facts.exchange.perpMarkets) {
    if (perpOf(facts, id).price === null) {
      throw new Error(`The facts carry no mark for perp market ${id}.`);
    }
  }
  return facts;
}

const perpOf = (facts: Facts, id: number): MarketFact => {
  const market = facts.markets.find((each) => each.id === id);
  if (market === undefined) {
    throw new Error(`The facts carry no settings for perp market ${id}.`);
  }
  return market;
};

/** A perp market the clone copies: its settings, bound to no price source (the local oracle key publishes its mark), and the facts' mark on its tick. */
export type ClonedMarket = {
  marketId: number;
  market: MarketSettings;
  mark: bigint;
};

/** What the clone copies of the facts: the first perp market, which the population fills, beside every other perp market (`sides`). */
export type Clone = ClonedMarket & {
  sides: ClonedMarket[];
  seatCapacity: number;
  maxSeatsPerDay: number;
  maxSteps: number;
  minSeatDeposit: bigint;
  custodyVisibility: "sealed" | "public";
  /** The insurance seat's collateral where the facts know it, else the launch's 3,000 USDC. */
  insurance: bigint;
};

const LAUNCH_INSURANCE = 3_000_000_000n;

export function cloneOf(facts: Facts): Clone {
  const [first, ...others] = facts.exchange.perpMarkets.map((id) =>
    clonedMarket(perpOf(facts, id)),
  );
  const big = BigInt;
  const collateral = facts.tokens.find(
    ({ index }) => index === facts.exchange.collateralToken,
  );
  return {
    ...first,
    sides: others,
    seatCapacity: facts.seatCapacity ?? 0,
    maxSeatsPerDay: facts.exchange.maxSeatsPerDay,
    maxSteps: facts.exchange.maxSteps,
    minSeatDeposit: big(facts.exchange.minSeatDeposit),
    custodyVisibility:
      collateral?.custodyVisibility === "public" ? "public" : "sealed",
    insurance:
      facts.insurance === null ? LAUNCH_INSURANCE : big(facts.insurance),
  };
}

function clonedMarket(fact: MarketFact): ClonedMarket {
  const { params } = fact;
  const big = BigInt;
  const tick = big(params.tick);
  const mark = big(fact.price?.mark ?? "0");
  return {
    marketId: fact.id,
    market: {
      kind: params.kind,
      baseSymbol: fact.baseSymbol,
      quoteSymbol: fact.quoteSymbol,
      baseToken: params.baseToken,
      quoteToken: params.quoteToken,
      tick,
      baseLot: big(params.baseLot),
      capacity: fact.capacity,
      limits: {
        minSize: big(params.minSize),
        minNotional: big(params.minNotional),
        bandBps: params.bandBps,
        imBps: params.imBps,
        mmBps: params.mmBps,
        takerFeeBps: params.takerFeeBps,
        liqPenaltyBps: params.liqPenaltyBps,
        fundingCapBps: params.fundingCapBps,
        maxMoveBps: params.maxMoveBps,
        maxOpenOrders: params.maxOpenOrders,
        maxPriceAge: big(params.maxPriceAge),
        fundingInterval: big(params.fundingInterval),
        minPublishGap: params.minPublishGap,
        openInterestCap: big(params.openInterestCap),
        liqBufferBps: params.liqBufferBps,
        liqInsuranceShareBps: params.liqInsuranceShareBps,
        feeInsuranceShareBps: params.feeInsuranceShareBps,
        settleWindow: big(params.settleWindow),
        positionCap: big(params.positionCap),
      },
    },
    mark: mark - (mark % tick),
  };
}

/** A seeded stream of numbers in [0, 1): the same seed draws the same population on every machine. */
export function drawing(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 0x100000000;
  };
}

/**
 * The states a seat of the population is put in. `long`, `short`, `guarded` (long,
 * with a take profit and a stop loss armed), `keyReset` (long, a bid resting, then
 * its keys replaced, which moves its seat epoch on) and the last two hold a
 * position; `maker` rests orders on both sides at many prices and holds none;
 * `spot` holds a balance of a token other than the collateral; `liquidatable` is
 * below maintenance and `underwater` below zero once the mark falls by
 * `crashBps`. The fee, insurance and keeper seats and the counterparty are the
 * story's own, beside the population.
 */
export const ROLES = [
  "flat",
  "long",
  "short",
  "maker",
  "guarded",
  "spot",
  "keyReset",
  "liquidatable",
  "underwater",
] as const;
export type Role = (typeof ROLES)[number];

/** How often each role is drawn once every role has a seat, in hundredths. */
const ROLE_WEIGHTS: Record<Role, number> = {
  flat: 25,
  long: 20,
  short: 20,
  maker: 15,
  guarded: 8,
  spot: 6,
  keyReset: 3,
  liquidatable: 2,
  underwater: 1,
};

export type Resting = { side: "bid" | "ask"; ticks: number; lots: bigint };

export type PlannedSeat = {
  role: Role;
  /** Collateral atoms the seat takes, its first deposit. */
  collateral: bigint;
  /** The position's lots, taken from the counterparty; 0 for none. */
  lots: bigint;
  /** Post-only orders, each `ticks` from the mark, never nearer than `NEAREST_RESTING_TICKS`. */
  resting: Resting[];
  /** Atoms of the second token, a balance other than the collateral. */
  spot: bigint;
};

/** The ticks between the mark and the counterparty's farthest order: the population rests beyond them. */
export const COUNTERPARTY_TICKS = 5;
const NEAREST_RESTING_TICKS = COUNTERPARTY_TICKS + 1;
/** How far beyond the initial margin the mark falls for the crash, in bps of the mark. */
const CRASH_PAST_MARGIN_BPS = 500n;
/** Collateral of a flat seat with odd figures, so rounding shows. */
const AWKWARD = [1n, 7n, 999_999n, 1_000_001n, 123_456_789n];
const ONE_TOKEN = 1_000_000_000n;
/** The open interest cap a market takes when its settings name none. */
const DEFAULT_OPEN_INTEREST_CAP = 1n << 24n;

/** How far, in bps, the mark falls once the population is built: past the initial margin, so a seat opened at it goes under. */
export const crashBps = (market: MarketSettings): bigint =>
  BigInt(market.limits.imBps) + CRASH_PAST_MARGIN_BPS;

/** The fewest lots an order may carry at `mark`. */
export function leastLotsAt(market: MarketSettings, mark: bigint): bigint {
  const byNotional = (market.limits.minNotional + mark - 1n) / mark;
  return byNotional > market.limits.minSize
    ? byNotional
    : market.limits.minSize;
}

/**
 * The population of `seats` seats `seed` draws for `market` at `mark`: one of each
 * role first, so every state exists from nine seats on, then roles by
 * `ROLE_WEIGHTS`. Collateral is sized from the market's margins and `crashBps`: a
 * position survives the crash with room, `liquidatable` ends between zero and
 * maintenance, `underwater` below zero. Throws when the positions would pass the
 * market's open interest cap.
 */
export function population(
  seed: number,
  seats: number,
  market: MarketSettings,
  mark: bigint,
): PlannedSeat[] {
  const draw = drawing(seed);
  const between = (low: number, high: number) =>
    low + Math.floor(draw() * (high - low + 1));
  const odd = () => BigInt(between(0, 999_999));
  const least = leastLotsAt(market, mark);
  const { imBps, mmBps, bandBps } = market.limits;
  const im = BigInt(imBps);
  const crash = crashBps(market);
  const farthest = Math.max(
    NEAREST_RESTING_TICKS,
    Math.floor(Number((mark * BigInt(bandBps)) / BPS / market.tick) * 0.8),
  );
  const notional = (lots: bigint) => lots * mark;
  const share = (lots: bigint, bps: bigint) => (notional(lots) * bps) / BPS;
  const rest = (side: Resting["side"]): Resting => ({
    side,
    ticks: between(NEAREST_RESTING_TICKS, farthest),
    lots: least * BigInt(between(1, 3)),
  });
  const restingMargin = (resting: Resting[]) =>
    resting.reduce((sum, { lots }) => sum + share(lots, im + 1_000n), 0n);
  const surviving = (lots: bigint) =>
    share(lots, crash + BigInt(mmBps) + 1_500n + BigInt(between(0, 5_000))) +
    odd();
  const roleAt = (nth: number): Role => {
    if (nth < ROLES.length) return ROLES[nth];
    let pick = between(1, 100);
    for (const role of ROLES) {
      pick -= ROLE_WEIGHTS[role];
      if (pick <= 0) return role;
    }
    return "flat";
  };
  let flats = 0;
  const planned = Array.from({ length: seats }, (_, nth): PlannedSeat => {
    const role = roleAt(nth);
    const lots = least * BigInt(between(1, 4));
    switch (role) {
      case "flat":
        flats += 1;
        return {
          role,
          collateral:
            AWKWARD[flats - 1] ??
            BigInt(between(1, 5_000)) * 1_000_000n + odd(),
          lots: 0n,
          resting: [],
          spot: 0n,
        };
      case "maker": {
        const resting = Array.from({ length: between(4, 12) }, (_, at) =>
          rest(at % 2 === 0 ? "bid" : "ask"),
        );
        return {
          role,
          collateral: restingMargin(resting) + odd(),
          lots: 0n,
          resting,
          spot: 0n,
        };
      }
      case "spot":
        return {
          role,
          collateral: BigInt(between(1, 100)) * 1_000_000n + odd(),
          lots: 0n,
          resting: [],
          spot: BigInt(between(1, 10)) * ONE_TOKEN + odd(),
        };
      case "liquidatable":
        return {
          role,
          collateral: share(
            lots,
            crash + ((BPS - crash) * BigInt(mmBps)) / BPS / 2n,
          ),
          lots,
          resting: [],
          spot: 0n,
        };
      case "underwater":
        return {
          role,
          collateral: share(lots, im + 100n),
          lots,
          resting: [],
          spot: 0n,
        };
      default: {
        const resting =
          role === "keyReset"
            ? [rest("bid")]
            : role === "guarded"
              ? []
              : Array.from({ length: between(0, 2) }, () =>
                  rest(draw() < 0.5 ? "bid" : "ask"),
                );
        return {
          role,
          collateral: surviving(lots) + restingMargin(resting),
          lots,
          resting,
          spot: 0n,
        };
      }
    }
  });
  const longLots = planned
    .filter(({ role }) => role !== "short")
    .reduce((sum, { lots }) => sum + lots, 0n);
  const cap = market.limits.openInterestCap ?? DEFAULT_OPEN_INTEREST_CAP;
  if (longLots > cap) {
    throw new Error(
      `The population holds ${longLots} lots long, past the market's open interest cap of ${cap}: draw fewer seats.`,
    );
  }
  return planned;
}

/** A position on a perp market other than the first, held by a seat of its own. */
export type SidePlan = {
  marketId: number;
  side: "long" | "short";
  lots: bigint;
  /** Collateral atoms the seat takes: more than twice the position's initial margin, so no move of the mark in the story reaches it. */
  collateral: bigint;
};

/** A long and a short on each of `sides`, their sizes and collateral drawn from `seed`. */
export function sidePlans(seed: number, sides: ClonedMarket[]): SidePlan[] {
  const draw = drawing(seed ^ 0x2545f491);
  return sides.flatMap(({ marketId, market, mark }) =>
    (["long", "short"] as const).map((side) => {
      const lots =
        leastLotsAt(market, mark) * BigInt(1 + Math.floor(draw() * 4));
      const initial = (lots * mark * BigInt(market.limits.imBps)) / BPS;
      return {
        marketId,
        side,
        lots,
        collateral: 2n * initial + BigInt(1 + Math.floor(draw() * 1_000_000)),
      };
    }),
  );
}

/** How many of the move's calls the abort drill sends before it aborts: from 1 to `most`, drawn from `seed`. */
export const abortAfter = (seed: number, most: number): number =>
  1 + Math.floor(drawing(seed ^ 0x5bd1e995)() * most);

export type PositionMoney = {
  marketId: number;
  base: bigint;
  quote: bigint;
  fundingCheckpoint: bigint;
  openBidLots: bigint;
  openAskLots: bigint;
  openOrders: number;
};

/** What a seat holds that the move must carry to the atom. */
export type SeatMoney = {
  seat: number;
  owner: string;
  collateral: bigint;
  spot: TokenBalance[];
  positions: PositionMoney[];
};

/** Every open seat's money, by its index: the fee and insurance seats are seats 0 and 1. */
export const moneyOf = (seats: Seat[]): SeatMoney[] =>
  seats.flatMap((seat, at) =>
    seat.status === 1
      ? [
          {
            seat: at,
            owner: seat.owner.toBase58(),
            collateral: seat.collateral,
            spot: seat.spot.map(({ available, locked }) => ({
              available,
              locked,
            })),
            positions: seat.positions.map((position) => ({
              marketId: position.marketId,
              base: position.base,
              quote: position.quote,
              fundingCheckpoint: position.fundingCheckpoint,
              openBidLots: position.openBidLots,
              openAskLots: position.openAskLots,
              openOrders: position.openOrders,
            })),
          },
        ]
      : [],
  );

const shownValue = (value: unknown) =>
  JSON.stringify(value, (_, field) =>
    typeof field === "bigint" ? field.toString() : field,
  );

/**
 * Every way `after` differs from `before`, seat by seat: a seat gained or lost, or
 * a different owner, collateral, balance or position. A total that matches while
 * two seats exchanged value is still a difference. Empty when equal.
 */
export function moneyDifferences(
  before: SeatMoney[],
  after: SeatMoney[],
): string[] {
  const afterBySeat = new Map(after.map((seat) => [seat.seat, seat]));
  const beforeSeats = new Set(before.map(({ seat }) => seat));
  const differences: string[] = after
    .filter(({ seat }) => !beforeSeats.has(seat))
    .map(({ seat }) => `seat ${seat}: open after, not before`);
  for (const was of before) {
    const now = afterBySeat.get(was.seat);
    if (now === undefined) {
      differences.push(`seat ${was.seat}: open before, not after`);
      continue;
    }
    for (const field of ["owner", "collateral", "spot", "positions"] as const) {
      const [then, later] = [shownValue(was[field]), shownValue(now[field])];
      if (then !== later) {
        differences.push(`seat ${was.seat} ${field}: ${then} became ${later}`);
      }
    }
  }
  return differences;
}

/**
 * What the census books for `seats`, computed apart from the program: collateral,
 * the collateral token's spot balance, and each position's
 * `quote - base * (index - checkpoint)` at its market's funding index.
 */
export function bookedSum(
  seats: SeatMoney[],
  fundingIndex: Map<number, bigint>,
  collateralToken: number,
): bigint {
  return seats.reduce((sum, seat) => {
    const cash = seat.spot[collateralToken];
    return seat.positions.reduce(
      (held, { marketId, base, quote, fundingCheckpoint }) =>
        held +
        quote -
        base * ((fundingIndex.get(marketId) ?? 0n) - fundingCheckpoint),
      sum + seat.collateral + cash.available + cash.locked,
    );
  }, 0n);
}

/** An account's bytes and lamports as the port served them. */
export type Held = { data: Buffer; lamports: number };

/**
 * Every way the accounts in `after` differ from `before`, by name: an account
 * gone, or its bytes or its lamports changed where `allowed` does not list that
 * change for its name. Empty when equal.
 */
export function heldDifferences(
  before: Map<string, Held>,
  after: Map<string, Held | null>,
  allowed: Map<string, ("bytes" | "lamports")[]>,
): string[] {
  const differences: string[] = [];
  for (const [name, was] of before) {
    const now = after.get(name);
    const may = allowed.get(name) ?? [];
    if (now === undefined || now === null) {
      differences.push(`${name}: gone`);
      continue;
    }
    if (!may.includes("bytes") && !now.data.equals(was.data)) {
      const at = was.data.findIndex((byte, nth) => now.data[nth] !== byte);
      differences.push(
        `${name}: bytes changed${at < 0 ? ` in length, ${was.data.length} to ${now.data.length}` : ` from byte ${at}`}`,
      );
    }
    if (!may.includes("lamports") && now.lamports !== was.lamports) {
      differences.push(
        `${name}: lamports ${was.lamports} became ${now.lamports}`,
      );
    }
  }
  return differences;
}

/** One call of the move: its step, how long it took, the rent the exchange paid for it and the fee the admin paid. */
export type StepCost = {
  step: string;
  seconds: number;
  rent: number;
  fees: number;
};

type Tally = { calls: number; seconds: number; rent: number; fees: number };

export type CostReport = {
  steps: (Tally & { step: string })[];
  total: Tally;
  /** The longest span, in seconds, from a pause to the unpause that ended it: no user could withdraw in it. */
  longestOutageSeconds: number;
};

/** `costs` per step in the order the steps first ran, and in total, with the longest of `outages`. */
export function costReport(costs: StepCost[], outages: number[]): CostReport {
  const add = (tally: Tally, cost: StepCost): Tally => ({
    calls: tally.calls + 1,
    seconds: tally.seconds + cost.seconds,
    rent: tally.rent + cost.rent,
    fees: tally.fees + cost.fees,
  });
  const none: Tally = { calls: 0, seconds: 0, rent: 0, fees: 0 };
  const bySteps = new Map<string, Tally>();
  for (const cost of costs) {
    bySteps.set(cost.step, add(bySteps.get(cost.step) ?? none, cost));
  }
  return {
    steps: [...bySteps].map(([step, tally]) => ({ step, ...tally })),
    total: costs.reduce(add, none),
    longestOutageSeconds: Math.max(0, ...outages),
  };
}

function plan(): void {
  const settings = rehearsalSettings(process.env);
  const facts = parseFacts(readFileSync(settings.facts, "utf8"));
  const clone = cloneOf(facts);
  const seats = population(
    settings.seed,
    settings.seats,
    clone.market,
    clone.mark,
  );
  shown("facts", settings.facts);
  shown(
    "clone",
    `${clone.seatCapacity} seats, perp market ${clone.marketId} (${clone.market.baseSymbol}/${clone.market.quoteSymbol}) at mark ${clone.mark}, ${clone.custodyVisibility} custody`,
  );
  shown(
    "population",
    `${seats.length} seats from seed ${settings.seed}: ${ROLES.map((role) => `${seats.filter((seat) => seat.role === role).length} ${role}`).join(", ")}`,
  );
  for (const side of sidePlans(settings.seed, clone.sides)) {
    shown(
      "side",
      `perp market ${side.marketId}: a ${side.side} of ${side.lots} lots on a seat of its own`,
    );
  }
  shown("report", settings.report);
}

if (require.main === module) {
  try {
    plan();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  }
}
