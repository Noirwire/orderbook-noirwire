/**
 * A perp market's extension on the next layout, `["market-ext", id]`: its asset class,
 * the settings of its funding rate, its funding as anyone reads it (the index, the end of
 * the last step written and the rate that step charged) and its session; and the two
 * fields of the root record that go with it.
 */
import { PublicKey } from "@solana/web3.js";
import { Reader, type Writer } from "../bytes.js";
import { decodeHeader, type Header } from "../accounts.js";

/** Bit 3 of the root record's `gates`, `new_funding`: a market with an extension is charged by its funding clock. */
export const NEW_FUNDING = 1 << 3;
/** Bit 9 of the root record's `gates`, `sessions`: a stock or metal market may be closed. Opening is never gated. */
export const SESSIONS = 1 << 9;

export const MARKET_EXT_SEED = "market-ext";
export const MARKET_EXT_TAG = "nwmktext";
export const MARKET_EXT_LEN = 256;

/** A market's stored session. */
export const SESSION = { open: 0, closed: 1 } as const;
/** A market's asset class. Only a stock or a metal market closes. */
export const ASSET_CLASS = { crypto: 0, stock: 1, index: 2, metal: 3 } as const;

/** Micro-basis-points in one basis point: a rate of 1,000,000 is 0.01% of the mark per eight hours. */
export const FUNDING_MICRO_BP = 1_000_000n;

const HEADER_LEN = 16;
const ROOT4_MARKET_EXT_MASK_AT = 64;
const ROOT4_SESSION_AUTHORITY_AT = 96;
const CLOCK_AT = 48;
const CLOCK_RUNNING = 1;
const WIND_DOWN_AT = 120;

/** The largest multiplier `m` an extension takes, in parts per million: one. */
export const MULT_PPM_MAX = 1_000_000;

/**
 * The settings of an extension, given at the attach and changed by `updateMarketExt`.
 * The rate's cap is the market's own `fundingCapBps`, and neither the base rate nor the
 * imbalance term may pass it; `multPpm` is 1 to `MULT_PPM_MAX`.
 */
export type MarketExtSettings = {
  assetClass: number;
  /** `I`, the base rate, in micro-basis-points per eight hours. */
  baseMicroBp: number;
  /** `S_max`, the largest imbalance term, in micro-basis-points per eight hours. */
  skewMaxMicroBp: number;
  /** The users' net position, in quote atoms, at which the imbalance term saturates. */
  scaleAtoms: bigint;
  /** `m`, the multiplier, in parts per million. */
  multPpm: number;
};

/** A market's extension as the program lays it out. */
export type MarketExt = {
  header: Header;
  settings: MarketExtSettings;
  /** The market's funding index after the last call that settled its clock. */
  fundingIndex: bigint;
  /** The end of the step in progress, in rollup seconds; 0 while the clock is idle. */
  due: bigint;
  /** The end of the last step written: the market's last funding time. */
  lastFundingTime: bigint;
  /** The rate the last step charged, in micro-basis-points per eight hours, positive when longs pay; 0 when it charged nothing. */
  rateMicroBp: bigint;
  /** The house seat's position in lots, as the root record names it; the users together hold the opposite. */
  houseNetLots: bigint;
  /** The seconds of the step in progress that counted: the session open, and neither the market nor the exchange paused. */
  openSeconds: number;
  /** Whether the clock counts and charges: the new funding rule is on for the market. */
  running: boolean;
  /** `SESSION.open` or `SESSION.closed`. */
  session: number;
  /** Whether the exchange was paused at the last call that settled the clock. */
  exchangePaused: boolean;
  /**
   * The wind-down record: the settlement price, 0 while the market is not wound down,
   * and the short lots not yet settled.
   */
  windDown: { price: bigint; shortLots: bigint };
  /** The rollup time the rise of maintenance `marginRiseBps` was announced; 0 when none is. */
  marginRiseAt: bigint;
  /** The rollup time the market's status last entered or left paused; 0 before the first. */
  pauseChangedAt: bigint;
  /**
   * The maintenance margin announced, in basis points, which the same update sent again
   * a full day in which neither the exchange nor the market was paused applies; 0 when
   * none is announced.
   */
  marginRiseBps: number;
};

/** `settings` after `writer`, as `attach_market_ext_v4` and `update_market_ext_v4` read them. */
export function extSettingsData(
  writer: Writer,
  settings: MarketExtSettings,
): Writer {
  return writer
    .u8(settings.assetClass)
    .u32(settings.baseMicroBp)
    .u32(settings.skewMaxMicroBp)
    .u64(settings.scaleAtoms)
    .u32(settings.multPpm);
}

/** The extension's address for `marketId`. */
export function marketExtAddress(
  programId: PublicKey,
  marketId: number,
): PublicKey {
  return PublicKey.findProgramAddressSync(
    [Buffer.from(MARKET_EXT_SEED), Buffer.from([marketId])],
    programId,
  )[0];
}

export function decodeMarketExt(data: Uint8Array): MarketExt {
  if (data.length !== MARKET_EXT_LEN) {
    throw new Error(
      `expected ${MARKET_EXT_LEN} bytes of market extension data, got ${data.length}`,
    );
  }
  const header = decodeHeader(data);
  if (header.tag !== MARKET_EXT_TAG) {
    throw new Error(`expected a ${JSON.stringify(MARKET_EXT_TAG)} account`);
  }
  const reader = new Reader(data, HEADER_LEN);
  const assetClass = reader.u8();
  reader.skip(3);
  const baseMicroBp = reader.u32();
  const skewMaxMicroBp = reader.u32();
  const multPpm = reader.u32();
  const scaleAtoms = reader.u64();
  const fundingIndex = reader.i64();
  reader.seek(CLOCK_AT);
  const due = reader.i64();
  reader.skip(8);
  const lastFundingTime = reader.i64();
  const rateMicroBp = reader.i64();
  const houseNetLots = reader.i64();
  reader.skip(16);
  const openSeconds = reader.u32();
  const running = reader.u8() === CLOCK_RUNNING;
  const session = reader.u8();
  const exchangePaused = reader.u8() === 1;
  reader.seek(WIND_DOWN_AT);
  const windDown = { price: reader.u64(), shortLots: reader.u64() };
  const marginRiseAt = reader.i64();
  const pauseChangedAt = reader.i64();
  const marginRiseBps = reader.u16();
  return {
    header,
    settings: {
      assetClass,
      baseMicroBp,
      skewMaxMicroBp,
      scaleAtoms,
      multPpm,
    },
    fundingIndex,
    due,
    lastFundingTime,
    rateMicroBp,
    houseNetLots,
    openSeconds,
    running,
    session,
    exchangePaused,
    windDown,
    marginRiseAt,
    pauseChangedAt,
    marginRiseBps,
  };
}

/** The ids of the markets that have an extension, by rising id, from the root record's data. */
export function marketsWithExt(root4: Uint8Array): number[] {
  const mask = new Reader(root4, ROOT4_MARKET_EXT_MASK_AT).u64();
  return Array.from({ length: 64 }, (_, id) => id).filter(
    (id) => (mask >> BigInt(id)) & 1n,
  );
}

/** The key that may set sessions besides the admin, from the root record's data; null for none. */
export function sessionAuthorityOf(root4: Uint8Array): PublicKey | null {
  const key = new Reader(root4, ROOT4_SESSION_AUTHORITY_AT).pubkey();
  return key.equals(PublicKey.default) ? null : key;
}
