/**
 * Prices as the operator reads them, with no key: a MagicBlock price
 * account's observation byte by byte, a price in quote atoms per lot, and the
 * reference a first mark is checked against (the median of free public
 * prices). Importing it touches nothing, and nothing here reads the
 * environment: the caller passes every URL.
 */
import type { PublicKey } from "@solana/web3.js";
import { bytesEqual } from "../bytes.js";
import { MAGICBLOCK_ORACLE_ID } from "../constants.js";

/** `programs/noirwire-orderbook/src/magicblock_oracle.rs`: where a MagicBlock price account keeps its fields. */
const ORIGINAL_PRICE_UPDATE_LEN = 134;
/** The size MagicBlock grew every price account to on 2026-12-17; the fields read sit where they did. */
const RESIZED_PRICE_UPDATE_LEN = 144;
const VERIFICATION_AT = 40;
const FULLY_VERIFIED = 1;
const FEED_ID_AT = 41;
const PRICE_AT = 73;
const EXPO_AT = 89;
const PUBLISH_TIME_AT = 93;

export type Observation = {
  price: bigint;
  expo: number;
  publishTime: number;
};

const MAGICBLOCK_DISCRIMINATOR = Uint8Array.of(
  234,
  161,
  14,
  36,
  172,
  239,
  15,
  232,
);
/** `magicblock_oracle.rs`: the exponent field of a price of eight decimals. */
const MAGICBLOCK_STORED_DECIMALS = 8;
/** The exponent every market's binding is fixed at. */
export const BOUND_EXPO = -MAGICBLOCK_STORED_DECIMALS;

function hasPriceUpdateLength(data: Uint8Array): boolean {
  return (
    data.length === ORIGINAL_PRICE_UPDATE_LEN ||
    data.length === RESIZED_PRICE_UPDATE_LEN
  );
}

/** An account as `getAccountInfo` returns it. */
export type RawAccount = { owner: PublicKey; data: Uint8Array };

/**
 * The program's checks on one MagicBlock price account as the rollup serves
 * it: the bound address, the owning program, the size, the discriminator, full
 * verification, the feed (the account's own address), the exponent and a
 * positive price. The account stores its exponent as +8 and is read at the
 * binding's -8. Anything the program would refuse is an error that says which
 * check; nothing here is a looser read of what the program would reject.
 */
export function checkedObservation(
  address: PublicKey,
  account: RawAccount | null,
  bound: PublicKey,
): Observation {
  if (!address.equals(bound)) {
    throw new Error(
      `${address.toBase58()} is not the bound account ${bound.toBase58()}`,
    );
  }
  if (!account)
    throw new Error(`${address.toBase58()} is missing in the rollup`);
  if (!account.owner.equals(MAGICBLOCK_ORACLE_ID)) {
    throw new Error(
      `${address.toBase58()} is owned by ${account.owner.toBase58()}, not ${MAGICBLOCK_ORACLE_ID.toBase58()}`,
    );
  }
  const { data } = account;
  if (!hasPriceUpdateLength(data)) {
    throw new Error(
      `${address.toBase58()} is ${data.length} bytes, not ${ORIGINAL_PRICE_UPDATE_LEN} or ${RESIZED_PRICE_UPDATE_LEN}`,
    );
  }
  if (!bytesEqual(data.subarray(0, 8), MAGICBLOCK_DISCRIMINATOR)) {
    throw new Error(`${address.toBase58()} is not a MagicBlock price update`);
  }
  if (data[VERIFICATION_AT] !== FULLY_VERIFIED) {
    throw new Error(`${address.toBase58()} is not fully verified`);
  }
  if (
    !bytesEqual(data.subarray(FEED_ID_AT, FEED_ID_AT + 32), address.toBytes())
  ) {
    throw new Error(`${address.toBase58()} is for another feed`);
  }
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const stored = view.getInt32(EXPO_AT, true);
  if (stored !== MAGICBLOCK_STORED_DECIMALS) {
    throw new Error(
      `${address.toBase58()} has exponent ${stored}, the binding's is ${BOUND_EXPO}`,
    );
  }
  const price = view.getBigInt64(PRICE_AT, true);
  if (price <= 0n) {
    throw new Error(`${address.toBase58()} has a price of ${price}`);
  }
  return {
    price,
    expo: BOUND_EXPO,
    publishTime: Number(view.getBigInt64(PUBLISH_TIME_AT, true)),
  };
}

/** `magicblock_oracle.rs` `ALLOWED_DECIMALS`: the exponent fields the program reads. */
const ALLOWED_STORED_DECIMALS = [MAGICBLOCK_STORED_DECIMALS, 5, 3];

/**
 * A price account's observation read at the binding's exponent `expo`, eight decimals
 * unless given, or null for anything the program would refuse to read against it: the
 * account stores its decimals as one of three, five or eight, the negation of `expo`.
 */
export function observationIn(
  data: Uint8Array,
  expo: number = BOUND_EXPO,
): Observation | null {
  if (!hasPriceUpdateLength(data)) return null;
  if (!bytesEqual(data.subarray(0, 8), MAGICBLOCK_DISCRIMINATOR)) return null;
  if (data[VERIFICATION_AT] !== FULLY_VERIFIED) return null;
  const view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  const stored = view.getInt32(EXPO_AT, true);
  if (!ALLOWED_STORED_DECIMALS.includes(stored) || stored !== -expo) {
    return null;
  }
  return {
    price: view.getBigInt64(PRICE_AT, true),
    expo,
    publishTime: Number(view.getBigInt64(PUBLISH_TIME_AT, true)),
  };
}

/** What a market's price has to satisfy on its first `sync_price`, from its settings. */
export type FirstSyncLimits = {
  /** The market's `max_price_age`. */
  maxPriceAge: number;
  /**
   * The publish time of the market's current mark. The price has to be stamped
   * after it, or the program refuses the sync (`PriceTimeWentBackwards`). Omitted
   * where the caller has no market to compare with.
   */
  markPublishTime?: number;
};

/**
 * RULES 9: why the first `sync_price` would fail, or null when it would pass.
 * The price has to be no older than `maxPriceAge`, not from the future and
 * stamped after the market's current mark (`markPublishTime`, when given).
 */
export function firstSyncFailure(
  observation: Observation,
  clock: number,
  limits: FirstSyncLimits,
): string | null {
  const age = clock - observation.publishTime;
  if (age < 0) return "MagicBlock's price is from the future";
  if (age > limits.maxPriceAge) {
    return `MagicBlock's price is ${age} s old, past max_price_age ${limits.maxPriceAge}`;
  }
  if (
    limits.markPublishTime !== undefined &&
    observation.publishTime <= limits.markPublishTime
  ) {
    return `MagicBlock's price is stamped ${observation.publishTime}, not after the market's current mark at ${limits.markPublishTime}, so the sync would be refused (PriceTimeWentBackwards): wait for a newer publication`;
  }
  return null;
}

/** A held mark, as a rebind leaves it: the book holds positions or orders, so the rebind keeps the mark. */
export type HeldMark = {
  publishTime: number;
  acceptedAt: number;
  /** The market's `min_publish_gap`, in seconds. */
  minPublishGap: number;
};

/**
 * RULES 9: why the first `sync_price` after a rebind would be refused if the
 * book holds a mark, or null. A mark is replaced only by a price stamped at
 * least `min_publish_gap` seconds after it, and only that long after it was
 * accepted. A book with nothing in it has its mark cleared by the rebind and
 * has no such wait, so this says nothing of it.
 */
export function heldMarkSyncFailure(
  observation: Observation,
  clock: number,
  held: HeldMark,
): string | null {
  const stamped = observation.publishTime - held.publishTime;
  if (stamped < held.minPublishGap) {
    return `MagicBlock's price is stamped ${observation.publishTime}, ${stamped} s after the held mark at ${held.publishTime}, under min_publish_gap ${held.minPublishGap} s (PricePublishedTooSoon): wait for a newer publication`;
  }
  const waited = clock - held.acceptedAt;
  if (waited < held.minPublishGap) {
    return `the held mark was accepted ${waited} s ago, under min_publish_gap ${held.minPublishGap} s (PricePublishedTooSoon): wait`;
  }
  return null;
}

/**
 * RULES 9: `price * 10^expo` USD per whole base token in quote atoms per lot,
 * `price * base_lot * 10^(expo + quote_decimals - base_decimals)`, rounded
 * down, as the program scales it.
 */
export function atomsPerLot(
  observation: Pick<Observation, "price" | "expo">,
  lot: Lot,
): bigint {
  const e = observation.expo + lot.quoteDecimals - lot.baseDecimals;
  const units = observation.price * lot.baseLot;
  return e >= 0 ? units * 10n ** BigInt(e) : units / 10n ** BigInt(-e);
}

/** How long each reference source has to answer before it is skipped. */
export const SOURCE_TIMEOUT_MS = 10_000;

/**
 * The oldest a source's price may be, by the stamp the source gives it, for
 * the reference to take it: a closed market's last trade is hours or days old
 * and is dropped, never taken as the price now.
 */
export const MAX_QUOTE_AGE_S = 120;

/** The widest gap, in basis points of the lower, between the two prices a median of two sources rests on. */
export const SOURCES_AGREE_BPS = 100n;

/** The fewest sources that answered for a reference to stand. */
export const MIN_SOURCES = 2;

/** The lot a price is converted to: quote atoms per lot, as the program scales a mark. */
export type Lot = {
  baseLot: bigint;
  baseDecimals: number;
  quoteDecimals: number;
};

/** A positive decimal price as an integer and its exponent: "106.50" is 10650 at -2. */
export type DecimalPrice = { price: bigint; expo: number };

const DECIMAL = /^(\d{1,18})(?:\.(\d{1,18}))?$/;

/** A price a source gave as a decimal string. Anything else, and zero, is an error. */
export function decimalPrice(text: unknown): DecimalPrice {
  const match = typeof text === "string" ? DECIMAL.exec(text) : null;
  if (!match) {
    throw new Error(
      `the price is not a decimal string: ${JSON.stringify(text)}`,
    );
  }
  const fraction = match[2] ?? "";
  const price = BigInt(match[1] + fraction);
  if (price <= 0n) throw new Error(`the price is ${text}`);
  return { price, expo: -fraction.length };
}

/** A price a source gave as a JSON number. Anything else, and zero, is an error. */
function numberPrice(value: unknown): DecimalPrice {
  if (typeof value !== "number") {
    throw new Error(`the price is not a number: ${JSON.stringify(value)}`);
  }
  return decimalPrice(String(value));
}

/** The mid of a bid and an ask, exactly: their sum, halved one decimal further down. */
function midPrice(bid: DecimalPrice, ask: DecimalPrice): DecimalPrice {
  const expo = Math.min(bid.expo, ask.expo);
  const scaled = (side: DecimalPrice) =>
    side.price * 10n ** BigInt(side.expo - expo);
  return { price: (scaled(bid) + scaled(ask)) * 5n, expo: expo - 1 };
}

/** A price and the time its source stamps it with, in seconds; no time where the source stamps none. */
export type Priced = DecimalPrice & { time?: number };

/** A time a source gave as an ISO 8601 date, in seconds. */
function isoTime(text: unknown): number {
  const ms = typeof text === "string" ? Date.parse(text) : NaN;
  if (Number.isNaN(ms)) {
    throw new Error(`the time is not a date: ${JSON.stringify(text)}`);
  }
  return Math.floor(ms / 1000);
}

const SECONDS = /^\d{1,12}$/;

/** A time a source gave as a string of whole seconds. */
function secondsTime(text: unknown): number {
  if (typeof text !== "string" || !SECONDS.test(text)) {
    throw new Error(
      `the time is not a count of seconds: ${JSON.stringify(text)}`,
    );
  }
  return Number(text);
}

/** A time a source gave as a number of milliseconds, in seconds. */
function millisTime(value: unknown): number {
  const ms = typeof value === "number" ? new Date(value).getTime() : NaN;
  if (Number.isNaN(ms)) {
    throw new Error(
      `the time is not a count of milliseconds: ${JSON.stringify(value)}`,
    );
  }
  return Math.floor(ms / 1000);
}

function member(value: unknown, key: string): unknown {
  return typeof value === "object" && value !== null
    ? (value as Record<string, unknown>)[key]
    : undefined;
}

/** Coinbase Exchange's `ticker` answer: the last trade, `price`, at `time`. */
export function coinbasePrice(answer: unknown): Priced {
  return {
    ...decimalPrice(member(answer, "price")),
    time: isoTime(member(answer, "time")),
  };
}

/** Kraken's `Ticker` answer: `c[0]`, the last trade, of the one pair in `result`; a non-empty `error` is a refusal. Kraken stamps no time. */
export function krakenPrice(answer: unknown): DecimalPrice {
  const errors = member(answer, "error");
  if (Array.isArray(errors) && errors.length > 0) {
    throw new Error(`Kraken said ${errors.join(", ")}`);
  }
  const result = member(answer, "result");
  const pairs =
    typeof result === "object" && result !== null ? Object.values(result) : [];
  if (pairs.length !== 1) {
    throw new Error(`Kraken gave ${pairs.length} pairs, not one`);
  }
  const closed = member(pairs[0], "c");
  return decimalPrice(Array.isArray(closed) ? closed[0] : undefined);
}

/** Bitstamp's `ticker` answer: the last trade, `last`, at `timestamp`, in seconds. */
export function bitstampPrice(answer: unknown): Priced {
  return {
    ...decimalPrice(member(answer, "last")),
    time: secondsTime(member(answer, "timestamp")),
  };
}

/** Gate's spot `tickers` answer for one pair: the last trade, `last`. Gate stamps no time. */
export function gatePrice(answer: unknown): DecimalPrice {
  if (!Array.isArray(answer)) throw new Error("Gate gave no ticker list");
  if (answer.length !== 1) {
    throw new Error(`Gate gave ${answer.length} tickers, not one`);
  }
  return decimalPrice(member(answer[0], "last"));
}

/** Robinhood's `quotes` answer: the regular session's last trade, `last_trade_price`, at `venue_last_trade_time`. */
export function robinhoodPrice(answer: unknown): Priced {
  return {
    ...decimalPrice(member(answer, "last_trade_price")),
    time: isoTime(member(answer, "venue_last_trade_time")),
  };
}

/** Webull's `getQuote` answer: the session's last trade, `close`, at `mkTradeTime`. */
export function webullPrice(answer: unknown): Priced {
  return {
    ...decimalPrice(member(answer, "close")),
    time: isoTime(member(answer, "mkTradeTime")),
  };
}

/** Stock Analysis's quote answer: the regular session's last price, `data.p`, at `data.ts`, in milliseconds. */
export function stockAnalysisPrice(answer: unknown): Priced {
  const data = member(answer, "data");
  return {
    ...numberPrice(member(data, "p")),
    time: millisTime(member(data, "ts")),
  };
}

/** Gold API's answer: the spot price of one troy ounce, `price`, at `updatedAt`. */
export function goldApiPrice(answer: unknown): Priced {
  return {
    ...numberPrice(member(answer, "price")),
    time: isoTime(member(answer, "updatedAt")),
  };
}

/** Swissquote's `bboquotes` answer: the mid of the first quote's bid and ask for one troy ounce, at its `ts`, in milliseconds. */
export function swissquotePrice(answer: unknown): Priced {
  const first = Array.isArray(answer) ? answer[0] : undefined;
  const spreads = member(first, "spreadProfilePrices");
  const quote = Array.isArray(spreads) ? spreads[0] : undefined;
  return {
    ...midPrice(
      numberPrice(member(quote, "bid")),
      numberPrice(member(quote, "ask")),
    ),
    time: millisTime(member(first, "ts")),
  };
}

type Venue = {
  name: string;
  /** The address of the answer for one market, by the source's own symbol for it. */
  url: (symbol: string) => string;
  parse: (answer: unknown) => Priced;
  /** Printed beside the source's price. */
  note?: string;
};

/** The free public sources the reference is taken from. Fixed: no key, and no other host on any network. */
const VENUES = {
  coinbase: {
    name: "Coinbase",
    url: (pair) => `https://api.exchange.coinbase.com/products/${pair}/ticker`,
    parse: coinbasePrice,
  },
  kraken: {
    name: "Kraken",
    url: (pair) => `https://api.kraken.com/0/public/Ticker?pair=${pair}`,
    parse: krakenPrice,
  },
  krakenTokenized: {
    name: "Kraken",
    url: (pair) =>
      `https://api.kraken.com/0/public/Ticker?pair=${pair}&asset_class=tokenized_asset`,
    parse: krakenPrice,
  },
  bitstamp: {
    name: "Bitstamp",
    url: (pair) => `https://www.bitstamp.net/api/v2/ticker/${pair}/`,
    parse: bitstampPrice,
  },
  gate: {
    name: "Gate",
    url: (pair) =>
      `https://api.gateio.ws/api/v4/spot/tickers?currency_pair=${pair}`,
    parse: gatePrice,
    note: "priced in USDT",
  },
  robinhood: {
    name: "Robinhood",
    url: (ticker) => `https://api.robinhood.com/quotes/${ticker}/`,
    parse: robinhoodPrice,
  },
  webull: {
    name: "Webull",
    url: (id) =>
      `https://quotes-gw.webullfintech.com/api/stock/tickerRealTime/getQuote?tickerId=${id}`,
    parse: webullPrice,
  },
  stockAnalysis: {
    name: "Stock Analysis",
    url: (ticker) => `https://stockanalysis.com/api/quotes/s/${ticker}`,
    parse: stockAnalysisPrice,
  },
  goldApi: {
    name: "Gold API",
    url: (metal) => `https://api.gold-api.com/price/${metal}`,
    parse: goldApiPrice,
  },
  swissquote: {
    name: "Swissquote",
    url: (metal) =>
      `https://forex-data-feed.swissquote.com/public-quotes/bboquotes/instrument/${metal}/USD`,
    parse: swissquotePrice,
  },
} satisfies Record<string, Venue>;

type VenueId = keyof typeof VENUES;

/**
 * What each source calls each launch market, by the market's symbol: a crypto
 * market's USD pair on three exchanges; a US stock's ticker at three quote
 * services (Webull's own id for it), each stamping the regular session's last
 * trade, so a closed market reads stale; the S&P token on the two exchanges
 * that list it, which trade it all day (Gate against USDT), and its fund, SPY,
 * at the stock services; gold's and silver's spot price per troy ounce. A
 * source that stamps no time (Kraken, Gate) is read and shown, but
 * `referenceOf` never counts it.
 */
const REFERENCE_SYMBOLS: Record<string, Partial<Record<VenueId, string>>> = {
  SOL: { coinbase: "SOL-USD", kraken: "SOLUSD", bitstamp: "solusd" },
  BTC: { coinbase: "BTC-USD", kraken: "XBTUSD", bitstamp: "btcusd" },
  ETH: { coinbase: "ETH-USD", kraken: "ETHUSD", bitstamp: "ethusd" },
  HYPE: { coinbase: "HYPE-USD", kraken: "HYPEUSD", bitstamp: "hypeusd" },
  NVDA: { robinhood: "NVDA", webull: "913257561", stockAnalysis: "nvda" },
  TSLA: { robinhood: "TSLA", webull: "913255598", stockAnalysis: "tsla" },
  AAPL: { robinhood: "AAPL", webull: "913256135", stockAnalysis: "aapl" },
  GME: { robinhood: "GME", webull: "913255341", stockAnalysis: "gme" },
  SPYx: {
    krakenTokenized: "SPYxUSD",
    gate: "SPYX_USDT",
    robinhood: "SPY",
    webull: "913243251",
    stockAnalysis: "spy",
  },
  XAU: { goldApi: "XAU", swissquote: "XAU", webull: "913420437" },
  XAG: { goldApi: "XAG", swissquote: "XAG", webull: "925281086" },
};

/**
 * Refuses a price its source stamped more than `MAX_QUOTE_AGE_S` before `now`,
 * as a closed market's last trade is, or as far after it, which no honest
 * stamp is. Both in seconds.
 */
function refuseStale(name: string, time: number, now: number): void {
  const age = Math.floor(now - time);
  const stamped = new Date(time * 1000).toISOString();
  if (age > MAX_QUOTE_AGE_S) {
    throw new Error(
      `${name}'s price is stamped ${stamped}, ${age} s old, past the ${MAX_QUOTE_AGE_S} s a reference takes: its market may be closed`,
    );
  }
  if (-age > MAX_QUOTE_AGE_S) {
    throw new Error(
      `${name}'s price is stamped ${stamped}, ${-age} s ahead of this machine's clock`,
    );
  }
}

/** One reference source: what it is called and how to ask it for a price in quote atoms per lot. */
export type ReferenceSource = {
  name: string;
  read: () => Promise<{ atoms: bigint; note?: string; timed: boolean }>;
};

/** `timed` is whether the source stamped the price with a time, which `referenceOf` needs of every quote it counts. */
export type Quote = {
  name: string;
  atoms: bigint;
  note?: string;
  timed: boolean;
};

/** The sources that answered, in the order given, and why each of the others did not. */
export type Gathered = {
  quotes: Quote[];
  skipped: { name: string; why: string }[];
};

/** Asks every source at once. A failure of one is kept as a reason and never stops the others. */
export async function gatherQuotes(
  sources: ReferenceSource[],
): Promise<Gathered> {
  const settled = await Promise.allSettled(
    sources.map((source) => source.read()),
  );
  const gathered: Gathered = { quotes: [], skipped: [] };
  settled.forEach((outcome, at) => {
    const { name } = sources[at];
    if (outcome.status === "fulfilled") {
      gathered.quotes.push({ name, ...outcome.value });
    } else {
      const why =
        outcome.reason instanceof Error
          ? outcome.reason.message
          : String(outcome.reason);
      gathered.skipped.push({ name, why });
    }
  });
  return gathered;
}

/**
 * The reference price: the median of the sources that answered with a time
 * of their own, in quote atoms per lot; a quote whose source stamped none is
 * not counted. Fewer than `MIN_SOURCES` is an error. The highest price must be
 * within `SOURCES_AGREE_BPS` of the lowest, else it is an error: a median is
 * never taken of prices that disagree. The reference is the mean of the middle
 * two, rounded down, for an even number; an odd number's median is the middle
 * price itself.
 */
export function referenceOf(quotes: Pick<Quote, "atoms" | "timed">[]): bigint {
  const counted = quotes.filter(({ timed }) => timed);
  if (counted.length < MIN_SOURCES) {
    throw new Error(
      `${counted.length} reference source${counted.length === 1 ? "" : "s"} answered, ${MIN_SOURCES} needed`,
    );
  }
  const sorted = counted
    .map(({ atoms }) => atoms)
    .sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  if (sorted[0] <= 0n)
    throw new Error("a reference source's price is not positive");
  const [low, high] = [sorted[0], sorted[sorted.length - 1]];
  if ((high - low) * 10_000n > low * SOURCES_AGREE_BPS) {
    throw new Error(
      `the lowest and highest reference prices, ${low} and ${high}, are more than ${SOURCES_AGREE_BPS} bps apart`,
    );
  }
  const middle = Math.floor(sorted.length / 2);
  return sorted.length % 2
    ? sorted[middle]
    : (sorted[middle - 1] + sorted[middle]) / 2n;
}

/**
 * The sources of the reference for `market`, a launch market's symbol (the
 * mainnet profile's SOL unless given), in quote atoms per `lot`: every source
 * the table names for it, and none for a market it does not name. A price
 * stamped more than `MAX_QUOTE_AGE_S` from `now`, in seconds, is refused.
 */
export function referenceSources(
  lot: Lot,
  fetcher: typeof fetch = fetch,
  market = "SOL",
  now: () => number = () => Date.now() / 1000,
): ReferenceSource[] {
  const named = Object.entries(REFERENCE_SYMBOLS[market] ?? {}) as [
    VenueId,
    string,
  ][];
  return named.map(([id, symbol]) => {
    const { name, url, parse, note }: Venue = VENUES[id];
    return {
      name,
      async read() {
        const answer = await fetcher(url(symbol), {
          signal: AbortSignal.timeout(SOURCE_TIMEOUT_MS),
        });
        if (!answer.ok) throw new Error(`${name} answered ${answer.status}`);
        const { time, ...price } = parse(await answer.json());
        if (time !== undefined) refuseStale(name, time, now());
        return {
          atoms: atomsPerLot(price, lot),
          note,
          timed: time !== undefined,
        };
      },
    };
  });
}
