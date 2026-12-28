/**
 * Reads, and only reads, the public facts of the exchange of `PROGRAM_ID` behind
 * `RPC`, the rollup endpoint, and writes them as JSON to `OUT`: its layout word,
 * pause, seat capacity, the seats in use and the fee and insurance seats where the
 * endpoint serves the sealed ledger, its settings and tokens, each custody balance
 * that is public, every market's settings and mark with the feed it is bound to,
 * the statistics, and the length, lamports and owner of every account of the
 * program it can name. With `SOLANA_RPC` it also reads the program's bytes on Solana
 * and records their sha256 and upgrade authority. The move's rehearsal builds its
 * clone from this file (`docs/REHEARSAL.md`).
 *
 * It loads no key and sends nothing, takes no arguments, and refuses to run while
 * any setting names a key file. The Makefile is the way in (`make rehearse-facts`).
 */
import { createHash } from "crypto";
import { readFileSync, statSync, writeFileSync } from "fs";
import { Connection, PublicKey } from "@solana/web3.js";
import {
  EXCHANGE_LAYOUT,
  EXCHANGE_LAYOUT_NEXT,
  INSURANCE_SEAT,
  Instructions,
  LAYOUT_FROZEN,
  decodeExchange,
  decodeLedger,
  decodeMarket,
  decodePriceFeed,
  decodeStats,
  perpMarketIdsOf,
  type Exchange,
  type MarketParams,
  type QuoteGuard,
} from "../sdk/dist/index.js";
import { programDataOf } from "../sdk/dist/operator/index.js";
import { shown } from "./leaving";
import { freezeFacts } from "./next-layouting";

/** The seat taker fees are paid to. */
const FEE_SEAT = 0;
/** The market ids an exchange of the current layout can hold. */
const MARKET_IDS = Array.from({ length: 8 }, (_, id) => id);
/** The largest file a key file can be: 64 numbers as JSON. */
const KEY_FILE_MOST_BYTES = 512;

/** `T` as JSON carries it: every whole number past 2^53 and every key as text. */
export type Textual<T> = {
  [K in keyof T]: T[K] extends bigint
    ? string
    : T[K] extends PublicKey
      ? string
      : T[K] extends PublicKey | null
        ? string | null
        : T[K];
};

const text = (value: unknown): unknown =>
  typeof value === "bigint"
    ? value.toString()
    : value instanceof PublicKey
      ? value.toBase58()
      : value;

/** `value` with its top-level whole numbers and keys as text. */
export const textual = <T extends object>(value: T): Textual<T> =>
  Object.fromEntries(
    Object.entries(value).map(([name, field]) => [name, text(field)]),
  ) as Textual<T>;

/** An account as an endpoint served it, or null where it served nothing. */
export type Served = {
  data: Uint8Array;
  lamports: number;
  owner: PublicKey;
} | null;

export type AccountFact = {
  name: string;
  address: string;
  served: boolean;
  length: number | null;
  lamports: number | null;
  owner: string | null;
};

export type MarketFact = {
  id: number;
  baseSymbol: string;
  quoteSymbol: string;
  capacity: number;
  params: Textual<MarketParams>;
  /** The mark and the feed it is bound to; null where the price feed is not served. */
  price: {
    mark: string;
    publishTime: string;
    feed: number;
    expo: number;
    baseDecimals: number;
    quoteDecimals: number;
    account: string;
  } | null;
  /** From the public statistics; null where they are not served. */
  openInterest: string | null;
  volume: string | null;
};

export type TokenFact = {
  index: number;
  mint: string;
  custody: string;
  custodyVisibility: string;
  /** Null where the endpoint does not serve the custody balance (a sealed custody). */
  custodyBalance: string | null;
};

export type Facts = {
  programId: string;
  /** The program's bytes on Solana, without the zero tail of the account's spare room; null without `SOLANA_RPC`. */
  program: {
    sha256: string;
    bytes: number;
    upgradeAuthority: string | null;
  } | null;
  layoutWord: number;
  layout: "current" | "frozen" | "next" | "other";
  paused: boolean;
  seatCapacity: number | null;
  /** The seats taken by traders, the fee and insurance seats left out; null where the ledger is sealed here. */
  seatsInUse: number | null;
  /** The next seat a shortfall sweep reads, 0 when none is under way; null where the ledger is sealed here. */
  sweepAt: number | null;
  exchange: {
    admin: string;
    gate: string;
    oracle: string;
    maxSteps: number;
    collateralToken: number;
    maxSeatsPerDay: number;
    minSeatDeposit: string;
    perpMarkets: number[];
    quote: Textual<QuoteGuard>;
  };
  tokens: TokenFact[];
  stats: { orders: string; fills: string } | null;
  /** The insurance seat's and the fee seat's collateral; null where the ledger is sealed here. */
  insurance: string | null;
  fees: string | null;
  markets: MarketFact[];
  accounts: AccountFact[];
};

/**
 * Why the reader must not run, or null. It takes no arguments, and no setting may
 * name a key file (`isKeyFile`): it loads none, and a run that names one was
 * meant for another command.
 */
export function keyFileRefusal(
  args: string[],
  env: Record<string, string | undefined>,
  isKeyFile: (path: string) => boolean,
): string | null {
  if (args.length > 0) {
    return `It takes no arguments, only RPC, SOLANA_RPC, PROGRAM_ID and OUT; ${args.length} were given. Nothing was read.`;
  }
  const naming = Object.entries(env)
    .filter(([, value]) => value !== undefined && isKeyFile(value))
    .map(([name]) => name);
  return naming.length === 0
    ? null
    : `${naming.join(", ")} name a key file. This reader loads no key: run it where no setting names one. Nothing was read.`;
}

/** Whether `path` is a file of a key as the Solana tools write one: 64 bytes as a JSON list. */
export function isKeyFile(path: string): boolean {
  try {
    const file = statSync(path);
    if (!file.isFile() || file.size > KEY_FILE_MOST_BYTES) return false;
    const listed: unknown = JSON.parse(readFileSync(path, "utf8"));
    return (
      Array.isArray(listed) &&
      listed.length === 64 &&
      listed.every((byte) => Number.isInteger(byte) && byte >= 0 && byte < 256)
    );
  } catch {
    return false;
  }
}

/** Every account of the program the reader names for `exchange`, by a name that says which it is. */
export function namedAccounts(
  instructions: Instructions,
  exchange: Exchange,
): [string, PublicKey][] {
  const { addresses } = instructions;
  return [
    ["exchange", addresses.exchange],
    ["ledger", addresses.ledger],
    ["stats", addresses.stats],
    ...registered(exchange).map(({ index, token }): [string, PublicKey] => [
      `custody ${index}`,
      token.custody,
    ]),
    ...MARKET_IDS.flatMap((id): [string, PublicKey][] => [
      [`market ${id}`, addresses.market(id)],
      [`book ${id}`, addresses.book(id)],
      [`tape ${id}`, addresses.tape(id)],
      [`price feed ${id}`, addresses.priceFeed(id)],
      [`trigger book ${id}`, addresses.triggers(id)],
    ]),
  ];
}

const registered = (exchange: Exchange) =>
  exchange.tokens
    .map((token, index) => ({ token, index }))
    .filter(({ token }) => !token.mint.equals(PublicKey.default));

/** What the reader read: each named account as served, each token's custody balance where served, the program's data. */
export type Reads = {
  programId: PublicKey;
  accounts: [string, PublicKey, Served][];
  custody: Map<number, bigint | null>;
  programData: Uint8Array | null;
};

const layoutOf = (word: number): Facts["layout"] =>
  word === EXCHANGE_LAYOUT
    ? "current"
    : word === LAYOUT_FROZEN
      ? "frozen"
      : word === EXCHANGE_LAYOUT_NEXT
        ? "next"
        : "other";

/** The program's bytes as `sha256` of them without the zero tail an extended account carries. */
function programFact(data: Uint8Array): Facts["program"] {
  const { bytes, upgradeAuthority } = programDataOf(data);
  let end = bytes.length;
  while (end > 0 && bytes[end - 1] === 0) end -= 1;
  return {
    sha256: createHash("sha256").update(bytes.subarray(0, end)).digest("hex"),
    bytes: end,
    upgradeAuthority: upgradeAuthority?.toBase58() ?? null,
  };
}

function marketFact(
  id: number,
  served: (name: string) => Served,
  stats: ReturnType<typeof decodeStats> | null,
): MarketFact | null {
  const market = served(`market ${id}`);
  if (market === null) return null;
  const { params, baseSymbol, quoteSymbol, capacity } = decodeMarket(
    market.data,
  );
  const feedAccount = served(`price feed ${id}`);
  const feed = feedAccount === null ? null : decodePriceFeed(feedAccount.data);
  return {
    id,
    baseSymbol,
    quoteSymbol,
    capacity,
    params: textual(params),
    price:
      feed === null
        ? null
        : {
            mark: feed.price.toString(),
            publishTime: feed.publishTime.toString(),
            feed: feed.binding.feed,
            expo: feed.binding.expo,
            baseDecimals: feed.binding.baseDecimals,
            quoteDecimals: feed.binding.quoteDecimals,
            account: feed.binding.account.toBase58(),
          },
    openInterest: stats?.openInterest[id].toString() ?? null,
    volume: stats?.volume[id].toString() ?? null,
  };
}

/**
 * The facts in `reads`, decoded by the client's decoders and, for the ledger's
 * header, by the reader the preflight and the move's tool share (`freezeFacts`).
 * Throws when the exchange was not served.
 */
export function factsOf(reads: Reads): Facts {
  const byName = new Map(reads.accounts.map(([name, , held]) => [name, held]));
  const served = (name: string) => byName.get(name) ?? null;
  const exchangeAccount = served("exchange");
  if (exchangeAccount === null) {
    throw new Error("No exchange at that program here. Nothing was written.");
  }
  const exchange = decodeExchange(exchangeAccount.data);
  const ledgerAccount = served("ledger");
  const { ledger } = freezeFacts(exchange, ledgerAccount?.data ?? null);
  const seats =
    ledger === null || ledgerAccount === null
      ? null
      : decodeLedger(ledgerAccount.data, exchange.layout).seats;
  const statsAccount = served("stats");
  const stats = statsAccount === null ? null : decodeStats(statsAccount.data);
  return {
    programId: reads.programId.toBase58(),
    program: reads.programData === null ? null : programFact(reads.programData),
    layoutWord: exchange.layout,
    layout: layoutOf(exchange.layout),
    paused: exchange.paused,
    seatCapacity: exchange.seatCapacity,
    seatsInUse: ledger === null ? null : ledger.openSeats - 2,
    sweepAt: ledger === null ? null : ledger.reconcileCursor,
    exchange: {
      admin: exchange.admin.toBase58(),
      gate: exchange.gate.toBase58(),
      oracle: exchange.oracle.toBase58(),
      maxSteps: exchange.maxSteps,
      collateralToken: exchange.collateralToken,
      maxSeatsPerDay: exchange.maxSeatsPerDay,
      minSeatDeposit: exchange.minSeatDeposit.toString(),
      perpMarkets: perpMarketIdsOf(exchange),
      quote: textual(exchange.quote),
    },
    tokens: registered(exchange).map(({ token, index }) => ({
      index,
      mint: token.mint.toBase58(),
      custody: token.custody.toBase58(),
      custodyVisibility: token.custodyVisibility,
      custodyBalance: reads.custody.get(index)?.toString() ?? null,
    })),
    stats:
      stats === null
        ? null
        : { orders: stats.orders.toString(), fills: stats.fills.toString() },
    insurance: seats?.[INSURANCE_SEAT].collateral.toString() ?? null,
    fees: seats?.[FEE_SEAT].collateral.toString() ?? null,
    markets: MARKET_IDS.flatMap((id) => {
      const fact = marketFact(id, served, stats);
      return fact === null ? [] : [fact];
    }),
    accounts: reads.accounts.map(([name, address, held]) => ({
      name,
      address: address.toBase58(),
      served: held !== null,
      length: held?.data.length ?? null,
      lamports: held?.lamports ?? null,
      owner: held?.owner.toBase58() ?? null,
    })),
  };
}

/** The most accounts one `getMultipleAccounts` request names. */
const ACCOUNTS_A_REQUEST = 100;

async function served(
  connection: Connection,
  addresses: PublicKey[],
): Promise<Served[]> {
  const found: Served[] = [];
  for (let at = 0; at < addresses.length; at += ACCOUNTS_A_REQUEST) {
    const infos = await connection.getMultipleAccountsInfo(
      addresses.slice(at, at + ACCOUNTS_A_REQUEST),
    );
    found.push(
      ...infos.map((info) =>
        info === null
          ? null
          : { data: info.data, lamports: info.lamports, owner: info.owner },
      ),
    );
  }
  return found;
}

async function read(): Promise<void> {
  const refusal = keyFileRefusal(process.argv.slice(2), process.env, isKeyFile);
  if (refusal) throw new Error(refusal);
  const { RPC, SOLANA_RPC, PROGRAM_ID, OUT } = process.env;
  if (!RPC || !PROGRAM_ID || !OUT) {
    throw new Error(
      "Set RPC, the rollup endpoint, PROGRAM_ID and OUT, the file the facts are written to. Nothing was read.",
    );
  }
  const instructions = new Instructions(new PublicKey(PROGRAM_ID));
  const rollup = new Connection(RPC, "confirmed");
  const exchangeAccount = await rollup.getAccountInfo(
    instructions.addresses.exchange,
  );
  if (exchangeAccount === null) {
    throw new Error("No exchange at that program here. Nothing was written.");
  }
  const named = namedAccounts(
    instructions,
    decodeExchange(exchangeAccount.data),
  );
  const held = await served(
    rollup,
    named.map(([, address]) => address),
  );
  const custody = new Map<number, bigint | null>();
  for (const [name, address] of named) {
    if (!name.startsWith("custody ")) continue;
    const balance = await rollup
      .getTokenAccountBalance(address)
      .catch(() => null);
    custody.set(
      Number(name.slice("custody ".length)),
      balance === null ? null : BigInt(balance.value.amount),
    );
  }
  const programData = SOLANA_RPC
    ? ((
        await new Connection(SOLANA_RPC, "confirmed").getAccountInfo(
          instructions.addresses.programData,
        )
      )?.data ?? null)
    : null;
  const facts = factsOf({
    programId: instructions.programId,
    accounts: named.map(([name, address], at) => [name, address, held[at]]),
    custody,
    programData,
  });
  writeFileSync(OUT, `${JSON.stringify(facts, null, 2)}\n`);
  shown("program", facts.programId);
  shown("layout", `${facts.layout} (${facts.layoutWord.toString(16)})`);
  shown("seat capacity", String(facts.seatCapacity));
  shown(
    "seats in use",
    facts.seatsInUse === null
      ? "not readable here: the ledger is sealed"
      : String(facts.seatsInUse),
  );
  shown("markets", facts.markets.map(({ id }) => id).join(", ") || "none");
  shown(
    "accounts",
    `${facts.accounts.filter((account) => account.served).length} of ${facts.accounts.length} served`,
  );
  shown("written", OUT);
  shown("sent", "nothing");
}

if (require.main === module) {
  read().catch((error) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exit(1);
  });
}
