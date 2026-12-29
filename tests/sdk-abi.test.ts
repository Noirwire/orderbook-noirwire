/**
 * The byte layout the SDK reads each account with, pinned against
 * `tests/fixtures/sdk-abi.json`: every account's length, and for the price
 * account, the price feed, the market, its extension, the root record, the risk
 * page and the view, where each field sits. The offsets are the program's own
 * (its structs and their assertions), so a change of size or place on either side
 * fails here.
 */
import { PublicKey } from "@solana/web3.js";
import { expect } from "chai";
import {
  ACCOUNT_LEN,
  CURSOR_LEN,
  DEPOSIT_CLAIM_LEN,
  INBOX_LEN,
  MAGICBLOCK_ORACLE_ID,
  MARKET_EXT_LEN,
  MIGRATION_LEN,
  MIN_SEATS,
  RISK_PAGE_LEN,
  ROOT4_LEN,
  STATS4_LEN,
  BUDGET_LEN,
  METER_LEN,
  VAULT_LEN,
  decodeClaimBook,
  decodeCursor,
  decodeDepositClaim,
  decodeInbox,
  decodeLayoutScan,
  decodeMarket,
  decodeMarketExt,
  decodeMeter,
  decodeMigration,
  decodePriceFeed,
  decodeRiskPage,
  decodeRoot4,
  decodeSharedBudget,
  decodeStats,
  decodeStats4,
  decodeTape,
  decodeVault,
  decodeView,
  heapLen,
  ledgerLen,
  lossSettingsOf,
  marketsWithExt,
  poolPageLen,
  sessionAuthorityOf,
  sidecarLen,
  sizingOf,
  triggerAccountLen,
} from "../sdk/dist/index.js";
import {
  checkedObservation,
  observationIn,
} from "../sdk/dist/operator/index.js";
import fixture from "./fixtures/sdk-abi.json";

type Value = string | number | boolean;
type Field = [string, number, string, Value?, Value?];

const WIDTHS: Record<string, number> = {
  u8: 1,
  u16: 2,
  u32: 4,
  i32: 4,
  u64: 8,
  i64: 8,
};

/** A value that differs between offsets, so a field read from another place is wrong. */
function valueAt(at: number, type: string): Value {
  if (type === "u8") return (at % 200) + 1;
  if (type === "u16") return at + 1_000;
  if (type === "u32" || type === "i32") return at + 100_000;
  return String(at * 1_000 + 7);
}

function write(data: Buffer, at: number, type: string, value: Value): void {
  if (type === "pubkey") {
    data.fill(Number(value), at, at + 32);
  } else if (type === "text") {
    data.write(String(value), at);
  } else {
    let rest = BigInt(value);
    for (let byte = 0; byte < WIDTHS[type]; byte += 1) {
      data[at + byte] = Number(rest & 0xffn);
      rest >>= 8n;
    }
  }
}

function tagged(length: number, tag: string): Buffer {
  const data = Buffer.alloc(length);
  data.write(tag);
  return data;
}

const DECODERS: Record<string, (data: Buffer) => unknown> = {
  priceFeed: decodePriceFeed,
  market: decodeMarket,
  marketExt: decodeMarketExt,
  root4: (data) => ({
    ...decodeRoot4(data),
    marketsWithExt: marketsWithExt(data),
    sizing: sizingOf(data),
    loss: lossSettingsOf(data),
    sessionAuthority: sessionAuthorityOf(data),
  }),
  riskPage: decodeRiskPage,
  view: decodeView,
};

const SDK_LENGTHS: Record<string, number> = {
  priceFeed: ACCOUNT_LEN.priceFeed,
  market: ACCOUNT_LEN.market,
  marketExt: MARKET_EXT_LEN,
  root4: ROOT4_LEN,
  riskPage: RISK_PAGE_LEN,
  view: ACCOUNT_LEN.view,
  tape: ACCOUNT_LEN.tape,
  stats: ACCOUNT_LEN.stats,
  layoutScan: ACCOUNT_LEN.layoutScan,
  stats4: STATS4_LEN,
  inbox: INBOX_LEN,
  cursor: CURSOR_LEN,
  depositClaim: DEPOSIT_CLAIM_LEN,
  migration: MIGRATION_LEN,
  vault: VAULT_LEN,
  sharedBudget: BUDGET_LEN,
  meter: METER_LEN,
};

const FIXED_DECODERS: Record<string, (data: Buffer) => unknown> = {
  tape: decodeTape,
  stats: decodeStats,
  layoutScan: (data) => {
    data.writeUInt32LE(1, 16);
    return decodeLayoutScan(data);
  },
  stats4: decodeStats4,
  inbox: decodeInbox,
  cursor: decodeCursor,
  depositClaim: decodeDepositClaim,
  migration: decodeMigration,
  vault: decodeVault,
  sharedBudget: decodeSharedBudget,
  meter: decodeMeter,
};

function refusesOtherLengths(
  decode: (data: Buffer) => unknown,
  length: number,
  tag: string,
): void {
  for (const wrong of [length - 1, length + 1]) {
    expect(() => decode(tagged(wrong, tag)), `${wrong} bytes`).to.throw(
      `${length}`,
    );
  }
}

describe("the SDK's account layouts", () => {
  for (const [name, account] of Object.entries(fixture.accounts)) {
    const { length, tag } = account;
    const presets = ("presets" in account ? account.presets : []) as [
      number,
      string,
      Value,
    ][];
    const fields = account.fields as Field[];

    it(`reads ${name} at ${length} bytes and no other length`, () => {
      expect(SDK_LENGTHS[name]).to.equal(length);
      refusesOtherLengths(DECODERS[name], length, tag);
    });

    it(`reads every pinned field of ${name} from its place`, () => {
      const data = tagged(length, tag);
      for (const [at, type, value] of presets) write(data, at, type, value);
      for (const [, at, type, value] of fields) {
        write(
          data,
          at,
          type,
          value ?? (type === "pubkey" ? (at % 250) + 1 : valueAt(at, type)),
        );
      }
      const decoded = DECODERS[name](data);
      for (const [path, at, type, value, expected] of fields) {
        const read = path
          .split(".")
          .reduce((node: any, key) => node?.[key], decoded);
        const wanted =
          type === "pubkey"
            ? new PublicKey(Buffer.alloc(32, (at % 250) + 1)).toBase58()
            : (expected ?? value ?? valueAt(at, type));
        expect(String(read), `${path} at ${at}`).to.equal(String(wanted));
      }
    });
  }

  for (const [name, entry] of Object.entries(fixture.fixedLengths)) {
    const [length, tag] = entry as [number, string];
    it(`reads ${name} at ${length} bytes and no other length`, () => {
      expect(SDK_LENGTHS[name]).to.equal(length);
      FIXED_DECODERS[name](tagged(length, tag));
      refusesOtherLengths(FIXED_DECODERS[name], length, tag);
    });
  }

  it("sizes the accounts that grow by the pinned strides", () => {
    const { claimBookOf212Entries: claimBook, ...strided } =
      fixture.variableLengths;
    expect({
      ledgerOf2048Seats: ledgerLen(MIN_SEATS),
      sidecarOf8192Seats: sidecarLen(8_192),
      poolPageOf79Slots: poolPageLen(79),
      heapOf195Entries: heapLen(195),
      triggerBookOfOneSeat: triggerAccountLen(1),
    }).to.deep.equal(strided);
    decodeClaimBook(tagged(claimBook, "nwclaimb"));
    expect(() => decodeClaimBook(tagged(claimBook + 1, "nwclaimb"))).to.throw(
      `a claim book is not ${claimBook + 1} bytes`,
    );
  });

  describe("the price account", () => {
    const { oracle } = fixture;
    const captured = Buffer.from(oracle.capturedSol, "hex");
    const feed = new PublicKey(captured.subarray(41, 73));
    const account = (data: Buffer) => ({ owner: MAGICBLOCK_ORACLE_ID, data });
    const sized = (length: number) => {
      const data = Buffer.alloc(length);
      captured.copy(data);
      return data;
    };

    it(`reads the captured account at ${oracle.lengths.join(" and ")} bytes`, () => {
      expect(captured.length).to.equal(Math.max(...oracle.lengths));
      for (const length of oracle.lengths) {
        const data = sized(length);
        for (const seen of [
          observationIn(data),
          checkedObservation(feed, account(data), feed),
        ]) {
          expect(String(seen?.price)).to.equal(oracle.price);
          expect(seen?.publishTime).to.equal(oracle.publishTime);
        }
      }
    });

    it("refuses any other length", () => {
      for (const length of oracle.refused) {
        const data = sized(length);
        expect(observationIn(data), `${length} bytes`).to.equal(null);
        expect(() => checkedObservation(feed, account(data), feed)).to.throw(
          `is ${length} bytes`,
        );
      }
    });
  });
});
