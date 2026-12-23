import { PublicKey } from "@solana/web3.js";
import { Reader } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";

/** The root record's address seed and its length. */
export const ROOT4_SEED = "root4";
export const ROOT4_LEN = 256;
export const ROOT4_TAG = "nwroot4_";
/** Bit 0 of the root record's `gates`, the core switch: while it is clear nothing that opens risk runs. */
export const CORE4 = 1;

/** The next layout's market ids run from 0 to `MARKET_IDS - 1`: one row of a risk page each. */
export const MARKET_IDS = 56;

/** The address seed of the next layout's statistics, which have a column for every market id. */
export const STATS4_SEED = "stats4";

/** A risk page's address seed (followed by the page number), its length and its geometry. */
export const RISK_SEED = "risk";
export const RISK_PAGE_LEN = 800;
export const RISK_PAGE_TAG = "nwrisk__";
export const RISK_ROWS_PER_PAGE = 8;
export const RISK_PAGES = MARKET_IDS / RISK_ROWS_PER_PAGE;
export const RISK_ROW_LEN = 96;
const RISK_ROWS_AT = 32;
const HEADER_LEN = 16;

const encoder = new TextEncoder();

/** The addresses of the next layout's accounts, for one program id. */
export class AddressesV4 {
  constructor(readonly programId: PublicKey = PROGRAM_ID) {}

  get root4(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(ROOT4_SEED))],
      this.programId,
    )[0];
  }

  /** The next layout's statistics, which its orders and liquidations count in. */
  get stats4(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(STATS4_SEED))],
      this.programId,
    )[0];
  }

  /** The risk page that holds market ids `8 * page` to `8 * page + 7`. */
  riskPage(page: number): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(RISK_SEED)), Buffer.from([page])],
      this.programId,
    )[0];
  }

  /** The page that holds `marketId`'s risk row. */
  riskPageOf(marketId: number): PublicKey {
    return this.riskPage(Math.floor(marketId / RISK_ROWS_PER_PAGE));
  }
}

export type Root4 = {
  ready: boolean;
  createdMask: bigint;
  perpMask: bigint;
  gates: number;
};

function checked(
  data: Uint8Array,
  tag: string,
  length: number,
  what: string,
): Reader {
  if (data.length !== length) {
    throw new Error(
      `expected ${length} bytes of ${what} data, got ${data.length}`,
    );
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}

export function decodeRoot4(data: Uint8Array): Root4 {
  const reader = checked(data, ROOT4_TAG, ROOT4_LEN, "root record");
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  return {
    ready,
    createdMask: reader.u64(),
    perpMask: reader.u64(),
    gates: reader.u32(),
  };
}

/** One market's risk fields, as a page row holds them. */
export type RiskRow = {
  mark: bigint;
  publishTime: bigint;
  uncoveredShortfall: bigint;
  fundingIndex: bigint;
  reopenUntil: bigint;
  sessionChangedAt: bigint;
  maxPriceAge: number;
  imBps: number;
  mmBps: number;
  closeGuardBps: number;
  kind: number;
  status: number;
  oracleHealth: number;
  session: number;
  incidentOpen: number;
  assetClass: number;
};

export type RiskPage = {
  ready: boolean;
  page: number;
  /** Bit `r` is set when row `r` holds a created market. */
  present: number;
  writtenAt: bigint;
  /** Row `r` is market id `8 * page + r`; null where its present bit is clear. */
  rows: (RiskRow | null)[];
};

function riskRow(reader: Reader): RiskRow {
  const row = {
    mark: reader.u64(),
    publishTime: reader.i64(),
    uncoveredShortfall: reader.u64(),
    fundingIndex: reader.i64(),
    reopenUntil: reader.i64(),
    sessionChangedAt: reader.i64(),
    maxPriceAge: reader.u32(),
    imBps: reader.u16(),
    mmBps: reader.u16(),
    closeGuardBps: reader.u16(),
    kind: reader.u8(),
    status: reader.u8(),
    oracleHealth: reader.u8(),
    session: reader.u8(),
    incidentOpen: reader.u8(),
    assetClass: reader.u8(),
  };
  return row;
}

export function decodeRiskPage(data: Uint8Array): RiskPage {
  const reader = checked(data, RISK_PAGE_TAG, RISK_PAGE_LEN, "risk page");
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const page = reader.u8();
  const present = reader.u8();
  reader.seek(24);
  const writtenAt = reader.i64();
  const rows = Array.from({ length: RISK_ROWS_PER_PAGE }, (_, at) => {
    reader.seek(RISK_ROWS_AT + at * RISK_ROW_LEN);
    return (present >> at) & 1 ? riskRow(reader) : null;
  });
  return { ready, page, present, writtenAt, rows };
}

/** The row of `marketId` in `page`; throws when the page does not hold it. */
export function riskRowOf(page: RiskPage, marketId: number): RiskRow {
  const row = page.rows[marketId % RISK_ROWS_PER_PAGE];
  if (
    page.page !== Math.floor(marketId / RISK_ROWS_PER_PAGE) ||
    row === null ||
    row === undefined
  ) {
    throw new Error(
      `risk page ${page.page} holds no row of market ${marketId}`,
    );
  }
  return row;
}
