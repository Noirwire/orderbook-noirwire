/**
 * The custody meter and its shortfall sweep on the next layout
 * (docs/next-layout/02-money-margin-and-liquidation.md, 7.1, 10.7 and 11): what custody
 * owes the seats, and the sweep that a scan sets, a range of seats at a time, and one
 * apply per risk page takes off the perp markets' recorded shortfall.
 */
import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { Addresses, type CustodyToken } from "../addresses.js";
import { instructionData, Reader } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";
import { AddressesV4, RISK_ROWS_PER_PAGE } from "./accounts.js";
import { CURSOR_SEED } from "./inbox.js";

export const METER_SEED = "meter";
export const METER_TAG = "nwmeter_";
export const METER_LEN = 88;
/** The most seats one `reconcile_scan_v4` reads. */
export const SCAN_SEATS_PER_CALL = 4_096;

const HEADER_LEN = 16;

/** The custody meter as the program lays it out. */
export type MeterState = {
  ready: boolean;
  /** What custody owes the seats, in collateral atoms. */
  booked: bigint;
  /** The most `booked` may reach; a deposit past it is refused, an inbox credit waits. */
  cap: bigint;
  highWater: bigint;
  /** Every inflow `booked` took, wrapping. */
  inflowTotal: bigint;
  /** Every outflow `booked` gave back, wrapping. */
  outflowTotal: bigint;
  /** What the pending sweep may still take off the recorded shortfall; 0 when none is pending. */
  sweepSurplus: bigint;
  /** The ledger's `debt_epoch` when the scan that set the sweep ended. */
  sweepEpoch: number;
  /** The cap's stage, which `setCustodyCap` keeps or raises by one. */
  stage: number;
  /** The risk page the pending sweep goes to next, plus one; 0 when none is pending. */
  sweepNext: number;
};

export function decodeMeter(data: Uint8Array): MeterState {
  if (data.length !== METER_LEN) {
    throw new Error(`expected ${METER_LEN} bytes, got ${data.length}`);
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== METER_TAG) {
    throw new Error(`expected a ${JSON.stringify(METER_TAG)} account`);
  }
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const booked = reader.u64();
  const cap = reader.u64();
  const highWater = reader.u64();
  const inflowTotal = reader.u64();
  const outflowTotal = reader.u64();
  reader.u64();
  reader.u64();
  const sweepSurplus = reader.u64();
  const sweepEpoch = reader.u32();
  const stage = reader.u8();
  const sweepNext = reader.u8();
  return {
    ready,
    booked,
    cap,
    highWater,
    inflowTotal,
    outflowTotal,
    sweepSurplus,
    sweepEpoch,
    stage,
    sweepNext,
  };
}

/** The risk page a pending sweep applies to next, or undefined when none is pending. */
export function nextSweepPage(meter: MeterState): number | undefined {
  return meter.sweepNext === 0 ? undefined : meter.sweepNext - 1;
}

/** The perp market ids of `perpMarketIds` that risk page `page` holds, by rising id. */
export function perpMarketsOfPage(
  perpMarketIds: number[],
  page: number,
): number[] {
  return perpMarketIds
    .filter((id) => Math.floor(id / RISK_ROWS_PER_PAGE) === page)
    .sort((a, b) => a - b);
}

type Meta = { pubkey: PublicKey; isSigner: boolean; isWritable: boolean };

const signer = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: true,
  isWritable: false,
});
const writable = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: true,
});
const readonly = (pubkey: PublicKey): Meta => ({
  pubkey,
  isSigner: false,
  isWritable: false,
});

/** Builds the meter's instructions, with the accounts in the program's order. */
export class MeterInstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
  }

  /** The custody meter, at `["meter"]`. */
  get meter(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(METER_SEED)],
      this.programId,
    )[0];
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }

  /**
   * Anyone: reads the next `count` seats, 1 to `SCAN_SEATS_PER_CALL`, of the sweep every
   * reconcile form shares. `riskPages` are the pages that hold every perp market's row,
   * by rising page number; once the pool is on, `poolPages` are all eight. The call
   * that reads the last seat sets the sweep, which `reconcileApply` then takes off page
   * by page, from the lowest page holding a perp market.
   */
  reconcileScan(count: number, riskPages: number[], poolPages?: number[]) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.meter),
        ...riskPages.map((page) => readonly(this.next.riskPage(page))),
        ...(poolPages === undefined
          ? []
          : [
              writable(this.next.sidecar),
              ...poolPages.map((page) => writable(this.next.poolPage(page))),
            ]),
      ],
      instructionData("reconcile_scan_v4").u16(count).build(),
    );
  }

  /**
   * Anyone: applies the pending sweep to risk page `page`, the one `nextSweepPage`
   * names. `perpMarketIds` are every perp market of the page, by rising id
   * (`perpMarketsOfPage`); a market not yet finalized is named too and passed over.
   */
  reconcileApply(page: number, perpMarketIds: number[]) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        readonly(this.addresses.ledger),
        writable(this.meter),
        writable(this.next.riskPage(page)),
        ...perpMarketIds.map((id) => writable(this.addresses.market(id))),
      ],
      instructionData("reconcile_apply_v4").u8(page).build(),
    );
  }

  /**
   * The exchange admin only: sets the meter's cap and stage. The stage is the meter's or
   * the next; a cap may not fall below what the meter books, and may rise only while
   * custody (`token`, the collateral token) and the cursor's unswept credit cover it.
   */
  setCustodyCap(
    admin: PublicKey,
    token: CustodyToken,
    cap: bigint,
    stage: number,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.meter),
        readonly(this.addresses.custody(token)),
        readonly(
          PublicKey.findProgramAddressSync(
            [Buffer.from(CURSOR_SEED)],
            this.programId,
          )[0],
        ),
      ],
      instructionData("set_custody_cap_v4").u64(cap).u8(stage).build(),
    );
  }

  /**
   * A test network's admin only: creates the meter with `cap`, booking what custody of
   * the collateral token (`token`) holds now, paid by the exchange.
   */
  devMeter(admin: PublicKey, cap: bigint, token: CustodyToken) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.meter),
        readonly(this.addresses.custody(token)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("dev_meter_v4").u64(cap).build(),
    );
  }
}
