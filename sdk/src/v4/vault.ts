import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EPHEMERAL_VAULT_ID,
  MAGIC_PROGRAM_ID,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { instructionData, Reader } from "../bytes.js";
import { PROGRAM_ID } from "../constants.js";
import { Addresses } from "../addresses.js";
import type { OrderResult } from "../accounts.js";
import type { OrderInput } from "../instructions.js";
import { SECRET_LEN } from "../internal/sizes.js";
import { AddressesV4, RISK_ROWS_PER_PAGE } from "./accounts.js";
import { marketExtAddress } from "./funding.js";
import type { PlaceOrderV4Call } from "./instructions.js";

/**
 * Bit 6 of the root record's `gates`, `vault`: the vault may be created and take deposit
 * requests. Set only beside `NEW_CLAIMS`. Clearing it never stops a cancel, a withdrawal
 * request, a close or a claim.
 */
export const VAULT = 1 << 6;
/**
 * Bit 7, `shared_budget`: a seat with a shared budget may place shared-budget orders. Set
 * only beside `NEW_CLAIMS`. Clearing it never stops a cancel or a fill of one resting.
 */
export const SHARED_BUDGET = 1 << 7;

/** The vault account: its address seed, tag and length. */
export const VAULT_SEED = "vault";
export const VAULT_TAG = "nwvault_";
export const VAULT_LEN = 5_376;
export const VAULT_HOLDERS = 64;
const VAULT_ENTRY_LEN = 80;
const VAULT_HOLDERS_AT = 256;

/** A seat's shared budget: its address seed (followed by the seat, u32 LE), tag and length. */
export const BUDGET_SEED = "budget";
export const BUDGET_TAG = "nwbudget";
export const BUDGET_LEN = 64;

/**
 * The vault's door as the account stores it: closed, the admin's allowlist only, or open
 * to anyone. `setMode` sets only the first two; the open door is refused (`VaultModeRefused`).
 */
export const VAULT_MODE = { closed: 0, allowlist: 1, open: 2 } as const;
/** `VaultEntry.flags` bit 0: the admin allowed the owner to request deposits. */
export const VAULT_ALLOWED = 1;

const HEADER_LEN = 16;
const encoder = new TextEncoder();

export type VaultEntry = {
  owner: PublicKey;
  /** Free shares, which may be asked to be withdrawn. */
  shares: bigint;
  /** The deposit waiting for the next close, in atoms. */
  pendingDeposit: bigint;
  /** The shares waiting to be paid at the next close. */
  pendingWithdraw: bigint;
  /** What the holder may claim now, in atoms. */
  claim: bigint;
  allowed: boolean;
};

/**
 * The vault account. The share price after the last close is `equity / totalShares`;
 * every pending deposit and withdrawal of an epoch is priced at the one equity struck at
 * its close, so the price a request gets is not known before then.
 */
export type VaultState = {
  ready: boolean;
  seat: number;
  escrowSeat: number;
  mode: number;
  holderCount: number;
  epoch: number;
  botKey: PublicKey;
  totalShares: bigint;
  lockedShares: bigint;
  equity: bigint;
  pendingDeposits: bigint;
  depositedIn: bigint;
  cancelled: bigint;
  refunded: bigint;
  priced: bigint;
  paidOut: bigint;
  collected: bigint;
  capTotal: bigint;
  capHolder: bigint;
  minDeposit: bigint;
  floor: bigint;
  shareMax: bigint;
  epochSeconds: bigint;
  nextCutoff: bigint;
  impairGrace: bigint;
  markAge: bigint;
  capacity: number;
  /** The entries in use, by table index. */
  holders: { index: number; entry: VaultEntry }[];
};

/** The inputs of the next close's price: what it will divide, and what waits on it. */
export type SharePriceInputs = {
  totalShares: bigint;
  equity: bigint;
  pendingDeposits: bigint;
  pendingWithdrawShares: bigint;
};

export type VaultLimits = {
  capTotal: bigint;
  capHolder: bigint;
  minDeposit: bigint;
  floor: bigint;
  epochSeconds: bigint;
  impairGrace: bigint;
  markAge: bigint;
};

/** What `vault_close_epoch_v4` returns: its six numbers, in atoms but `minted` and `burned`. */
export type VaultCloseResult = {
  minted: bigint;
  burned: bigint;
  refunded: bigint;
  priced: bigint;
  paid: bigint;
  equity: bigint;
};

export type SharedBudget = {
  ready: boolean;
  seat: number;
  showCap: bigint;
  owner: PublicKey;
};

function tagged(data: Uint8Array, tag: string, length: number): Reader {
  if (data.length !== length) {
    throw new Error(`expected ${length} bytes, got ${data.length}`);
  }
  const reader = new Reader(data);
  if (new TextDecoder().decode(reader.bytes(8)) !== tag) {
    throw new Error(`expected a ${JSON.stringify(tag)} account`);
  }
  return reader;
}

function entryAt(reader: Reader, index: number): VaultEntry {
  reader.seek(VAULT_HOLDERS_AT + index * VAULT_ENTRY_LEN);
  const owner = reader.pubkey();
  const shares = reader.u64();
  const pendingDeposit = reader.u64();
  const pendingWithdraw = reader.u64();
  const claim = reader.u64();
  const flags = reader.u32();
  return {
    owner,
    shares,
    pendingDeposit,
    pendingWithdraw,
    claim,
    allowed: (flags & VAULT_ALLOWED) !== 0,
  };
}

export function decodeVault(data: Uint8Array): VaultState {
  const reader = tagged(data, VAULT_TAG, VAULT_LEN);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const seat = reader.u32();
  const escrowSeat = reader.u32();
  const mode = reader.u8();
  reader.u8();
  const holderCount = reader.u16();
  const epoch = reader.u32();
  const botKey = reader.pubkey();
  reader.seek(96);
  const totalShares = reader.u64();
  const lockedShares = reader.u64();
  const equity = reader.u64();
  const pendingDeposits = reader.u64();
  const depositedIn = reader.u64();
  const cancelled = reader.u64();
  const refunded = reader.u64();
  const priced = reader.u64();
  const paidOut = reader.u64();
  const collected = reader.u64();
  const capTotal = reader.u64();
  const capHolder = reader.u64();
  const minDeposit = reader.u64();
  const floor = reader.u64();
  const shareMax = reader.u64();
  const epochSeconds = reader.i64();
  const nextCutoff = reader.i64();
  const impairGrace = reader.i64();
  const markAge = reader.i64();
  const capacity = reader.u16();
  const holders = Array.from({ length: VAULT_HOLDERS }, (_, index) => ({
    index,
    entry: entryAt(reader, index),
  })).filter(({ entry }) => !entry.owner.equals(PublicKey.default));
  return {
    ready,
    seat,
    escrowSeat,
    mode,
    holderCount,
    epoch,
    botKey,
    totalShares,
    lockedShares,
    equity,
    pendingDeposits,
    depositedIn,
    cancelled,
    refunded,
    priced,
    paidOut,
    collected,
    capTotal,
    capHolder,
    minDeposit,
    floor,
    shareMax,
    epochSeconds,
    nextCutoff,
    impairGrace,
    markAge,
    capacity,
    holders,
  };
}

/** `owner`'s entry, or undefined when it has none. */
export function vaultEntryOf(
  vault: VaultState,
  owner: PublicKey,
): VaultEntry | undefined {
  return vault.holders.find(({ entry }) => entry.owner.equals(owner))?.entry;
}

export function sharePriceInputs(vault: VaultState): SharePriceInputs {
  return {
    totalShares: vault.totalShares,
    equity: vault.equity,
    pendingDeposits: vault.pendingDeposits,
    pendingWithdrawShares: vault.holders.reduce(
      (sum, { entry }) => sum + entry.pendingWithdraw,
      0n,
    ),
  };
}

/**
 * What `shares` were worth at the last close, rounded down, as the close pays them; the
 * next close prices at the equity it strikes then, which may differ.
 */
export function valueOfShares(vault: VaultState, shares: bigint): bigint {
  if (vault.totalShares === 0n) return 0n;
  return (shares * vault.equity) / vault.totalShares;
}

/** Whether `owner` may request a deposit through the door as it stands. */
export function doorAdmits(vault: VaultState, owner: PublicKey): boolean {
  if (vault.mode === VAULT_MODE.open) return true;
  if (vault.mode !== VAULT_MODE.allowlist) return false;
  return vaultEntryOf(vault, owner)?.allowed ?? false;
}

export function decodeVaultClose(returnData: Uint8Array): VaultCloseResult {
  if (returnData.length !== 48) {
    throw new Error(
      `expected 48 bytes of close result, got ${returnData.length}`,
    );
  }
  const reader = new Reader(returnData);
  return {
    minted: reader.u64(),
    burned: reader.u64(),
    refunded: reader.u64(),
    priced: reader.u64(),
    paid: reader.u64(),
    equity: reader.u64(),
  };
}

/** The return data of `vault_place_v4` and `vault_cancel_v4`: one 64-byte order result. */
export function decodeVaultOrderResult(returnData: Uint8Array): OrderResult {
  if (returnData.length !== 64) {
    throw new Error(
      `expected 64 bytes of order result, got ${returnData.length}`,
    );
  }
  const reader = new Reader(returnData);
  return {
    clientOrderId: reader.u64(),
    orderSeq: reader.u64(),
    filled: reader.u64(),
    filledNotional: reader.u64(),
    rested: reader.u64(),
    cancelled: reader.u64(),
    fee: reader.u64(),
    kind: reader.u8(),
    status: reader.u8(),
    code: reader.u16(),
  };
}

export function decodeSharedBudget(data: Uint8Array): SharedBudget {
  const reader = tagged(data, BUDGET_TAG, BUDGET_LEN);
  const ready = reader.bool();
  reader.seek(HEADER_LEN);
  const seat = reader.u32();
  reader.u32();
  const showCap = reader.u64();
  const owner = reader.pubkey();
  return { ready, seat, showCap, owner };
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

/**
 * The accounts a valuing vault call names after its fixed ones: exactly the risk pages
 * that hold the row of every perp market, by rising page number, then, once the pool is
 * on, the sidecar and the pool pages of the seat valued (its home page), writable.
 */
export type ValuedCall = { riskPages: number[]; poolPages?: number[] };

/**
 * What `vault_place_v4` takes: the vault's bot key signs; the call expires at `expiresAt`;
 * the risk and pool pages are as `place_order_v4` names them.
 */
export type VaultPlaceCall = {
  botKey: PublicKey;
  expiresAt: bigint;
  clientOrderId: bigint;
  marketId: number;
  riskPages: number[];
  poolPages?: number[];
  /**
   * The market has an extension: it is named writable and its funding clock settles
   * before the order, as for `placeOrder`.
   */
  withExt?: boolean;
  /** The market has a published trigger heap: it is named last, as for `placeOrder`. */
  withHeap?: boolean;
};

/**
 * What `vault_cancel_v4` takes: the bot key or the exchange admin signs; `poolPages` are
 * the vault seat's home page once the pool is on.
 */
export type VaultCancelCall = {
  signer: PublicKey;
  expiresAt: bigint;
  clientOrderId: bigint;
  marketId: number;
  poolPages?: number[];
};

/** Builds the vault's and the shared budget's instructions, with the accounts in the program's order. */
export class VaultInstructionsV4 {
  readonly addresses: Addresses;
  readonly next: AddressesV4;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
    this.next = new AddressesV4(programId);
  }

  /** The vault account, at `["vault"]`; it also owns the vault's two seats. */
  get vault(): PublicKey {
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(VAULT_SEED))],
      this.programId,
    )[0];
  }

  /** Seat `seat`'s shared budget, at `["budget", seat u32 LE]`. */
  budget(seat: number): PublicKey {
    const index = Buffer.alloc(4);
    index.writeUInt32LE(seat);
    return PublicKey.findProgramAddressSync(
      [Buffer.from(encoder.encode(BUDGET_SEED)), index],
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

  private valuedMetas(signers: PublicKey[], call: ValuedCall): Meta[] {
    return [
      ...signers.map(signer),
      readonly(this.addresses.exchange),
      readonly(this.next.root4),
      writable(this.vault),
      writable(this.addresses.ledger),
      ...call.riskPages.map((page) => readonly(this.next.riskPage(page))),
      ...this.poolMetas(call.poolPages),
    ];
  }

  private adminMetas(admin: PublicKey): Meta[] {
    return [
      signer(admin),
      readonly(this.addresses.exchange),
      writable(this.vault),
    ];
  }

  private holderMetas(owner: PublicKey): Meta[] {
    return [
      signer(owner),
      readonly(this.addresses.exchange),
      writable(this.vault),
    ];
  }

  private limitsData(name: string, limits: VaultLimits) {
    return instructionData(name)
      .u64(limits.capTotal)
      .u64(limits.capHolder)
      .u64(limits.minDeposit)
      .u64(limits.floor)
      .i64(limits.epochSeconds)
      .i64(limits.impairGrace)
      .i64(limits.markAge);
  }

  /** Admin only, with the `vault` gate open: creates the vault closed, with two seats of its own, paid by the exchange. */
  init(admin: PublicKey, limits: VaultLimits) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.vault),
        writable(this.addresses.ledger),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      this.limitsData("vault_init_v4", limits).build(),
    );
  }

  /**
   * Admin only, once, signed by the admin and by `funder`, the owner of seat `funderSeat`:
   * moves `bootEquity` atoms from that seat to the vault seat for `bootLocked` locked shares,
   * which nothing ever redeems. At most 10,000,000 atoms, with `bootLocked` at least
   * `bootEquity`, else `VaultOutOfBounds`; working capital goes in as a deposit request.
   */
  bootstrap(
    admin: PublicKey,
    funder: PublicKey,
    funderSeat: number,
    bootEquity: bigint,
    bootLocked: bigint,
    call: ValuedCall,
  ) {
    return this.instruction(
      this.valuedMetas([admin, funder], call),
      instructionData("vault_bootstrap_v4")
        .u32(funderSeat)
        .u64(bootEquity)
        .u64(bootLocked)
        .build(),
    );
  }

  /** Admin only: sets the door, `VAULT_MODE.closed` or `VAULT_MODE.allowlist`. */
  setMode(admin: PublicKey, mode: number) {
    return this.instruction(
      this.adminMetas(admin),
      instructionData("vault_set_mode_v4").u8(mode).build(),
    );
  }

  /** Admin only: lets `owner` request deposits while the door is an allowlist, or takes that away. */
  allow(admin: PublicKey, owner: PublicKey, allowed: boolean) {
    return this.instruction(
      this.adminMetas(admin),
      instructionData("vault_allow_v4")
        .pubkey(owner)
        .u8(allowed ? 1 : 0)
        .build(),
    );
  }

  /** Admin only: names the one key that may trade the vault seat; `PublicKey.default` revokes it. */
  setBot(admin: PublicKey, key: PublicKey) {
    return this.instruction(
      this.adminMetas(admin),
      instructionData("vault_set_bot_v4").pubkey(key).build(),
    );
  }

  /** Admin only: sets every limit. */
  setLimits(admin: PublicKey, limits: VaultLimits) {
    return this.instruction(
      this.adminMetas(admin),
      this.limitsData("vault_set_limits_v4", limits).build(),
    );
  }

  /** The owner of `seat` asks to deposit `amount` atoms, which move to the escrow seat now and are priced at the next close. */
  requestDeposit(
    owner: PublicKey,
    seat: number,
    amount: bigint,
    call: ValuedCall,
  ) {
    return this.instruction(
      this.valuedMetas([owner], call),
      instructionData("vault_request_deposit_v4").u64(amount).u32(seat).build(),
    );
  }

  /** The signer's pending deposit becomes its claim. */
  cancelDeposit(owner: PublicKey) {
    return this.instruction(
      this.holderMetas(owner),
      instructionData("vault_cancel_deposit_v4").build(),
    );
  }

  /** `shares` of the signer's free shares wait to be paid at the next close. */
  requestWithdraw(owner: PublicKey, shares: bigint) {
    return this.instruction(
      this.holderMetas(owner),
      instructionData("vault_request_withdraw_v4").u64(shares).build(),
    );
  }

  /** Anyone, at or after the cutoff: prices the epoch's requests; `call` values the vault seat. */
  closeEpoch(payer: PublicKey, call: ValuedCall) {
    return this.instruction(
      this.valuedMetas([payer], call),
      instructionData("vault_close_epoch_v4").build(),
    );
  }

  /**
   * Everything owed to the signer moves to its own seat `seat`. Pass `poolOn` once the
   * pool is on: it names the sidecar writable, where the claim marks the seat to wait with
   * every market group then waiting, and without it the call is refused
   * `PrincipalUnnamed`.
   */
  claim(owner: PublicKey, seat: number, poolOn = false) {
    return this.instruction(
      [
        signer(owner),
        readonly(this.addresses.exchange),
        writable(this.vault),
        writable(this.addresses.ledger),
        readonly(this.next.root4),
        poolOn ? writable(this.next.sidecar) : readonly(this.next.sidecar),
      ],
      instructionData("vault_claim_v4").u32(seat).build(),
    );
  }

  /**
   * Admin only, with the `shared_budget` gate open: gives open seat `seat` a budget of
   * orders of at most `showCap` notional each, and makes it the house seat the funding
   * clocks count, which the root record keeps.
   */
  enableSharedBudget(admin: PublicKey, seat: number, showCap: bigint) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        readonly(this.addresses.ledger),
        writable(this.budget(seat)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("enable_shared_budget_v4").u32(seat).u64(showCap).build(),
    );
  }

  /**
   * Removes seat `seat`'s budget: the admin always, anyone once the seat no longer has
   * the owner it was given to. The root record stops naming it as the house seat unless
   * it still holds a position the funding clocks count.
   */
  closeBudget(signerKey: PublicKey, seat: number) {
    return this.instruction(
      [
        signer(signerKey),
        writable(this.addresses.exchange),
        writable(this.next.root4),
        readonly(this.addresses.ledger),
        writable(this.budget(seat)),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("close_budget_v4").u32(seat).build(),
    );
  }

  /**
   * A shared-budget order from `seat`, the caller's: the accounts of `placeOrder` on the
   * next layout with the seat's budget, then the market's extension, after its fixed
   * accounts. The extension is writable for a market with one (`withExt`), whose funding
   * clock settles before the order. `order` must be post-only and not reduce-only.
   */
  placeSharedOrder(call: PlaceOrderV4Call, seat: number, order: OrderInput) {
    const own = Math.floor(call.marketId / RISK_ROWS_PER_PAGE);
    const ext = marketExtAddress(this.programId, call.marketId);
    return this.instruction(
      [
        signer(call.orderKey),
        writable(this.addresses.view(call.owner)),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.market(call.marketId)),
        writable(this.addresses.book(call.marketId)),
        readonly(this.addresses.priceFeed(call.marketId)),
        writable(this.addresses.tape(call.marketId)),
        writable(this.next.stats4),
        readonly(this.budget(seat)),
        call.withExt ? writable(ext) : readonly(ext),
        ...call.riskPages.map((page) =>
          page === own
            ? writable(this.next.riskPage(page))
            : readonly(this.next.riskPage(page)),
        ),
        ...this.poolMetas(call.poolPages),
      ],
      instructionData("place_shared_order_v4")
        .i64(call.expiresAt)
        .pubkey(call.replacement)
        .u64(call.clientOrderId)
        .u8(call.marketId)
        .u8(order.side)
        .u8(order.orderType)
        .u64(order.price)
        .u64(order.size)
        .fixed(order.secret, SECRET_LEN)
        .bool(order.reduceOnly)
        .i64(order.expiry ?? 0n)
        .build(),
    );
  }

  /**
   * The vault's bot key places `order` for the vault seat, under every check of
   * `place_order_v4`. The result is the return data (`decodeVaultOrderResult`).
   */
  vaultPlace(call: VaultPlaceCall, order: OrderInput) {
    const own = Math.floor(call.marketId / RISK_ROWS_PER_PAGE);
    const ext = marketExtAddress(this.programId, call.marketId);
    return this.instruction(
      [
        signer(call.botKey),
        readonly(this.vault),
        readonly(this.addresses.exchange),
        readonly(this.next.root4),
        writable(this.addresses.ledger),
        writable(this.addresses.market(call.marketId)),
        writable(this.addresses.book(call.marketId)),
        readonly(this.addresses.priceFeed(call.marketId)),
        writable(this.addresses.tape(call.marketId)),
        writable(this.next.stats4),
        call.withExt ? writable(ext) : readonly(ext),
        ...call.riskPages.map((page) =>
          page === own
            ? writable(this.next.riskPage(page))
            : readonly(this.next.riskPage(page)),
        ),
        ...this.poolMetas(call.poolPages),
        ...(call.withHeap ? [writable(this.next.heap(call.marketId))] : []),
      ],
      instructionData("vault_place_v4")
        .i64(call.expiresAt)
        .u64(call.clientOrderId)
        .u8(call.marketId)
        .u8(order.side)
        .u8(order.orderType)
        .u64(order.price)
        .u64(order.size)
        .fixed(order.secret, SECRET_LEN)
        .bool(order.reduceOnly)
        .i64(order.expiry ?? 0n)
        .build(),
    );
  }

  /**
   * The bot key or the exchange admin cancels the vault seat's order `orderSeq`, or with
   * `orderSeq` `"all"` every order it rests on the market. Never refused by a gate, the
   * pause or the market's state.
   */
  vaultCancel(call: VaultCancelCall, orderSeq: bigint | "all") {
    return this.instruction(
      [
        signer(call.signer),
        readonly(this.vault),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.market(call.marketId)),
        writable(this.addresses.book(call.marketId)),
        readonly(this.addresses.priceFeed(call.marketId)),
        ...this.poolMetas(call.poolPages),
      ],
      instructionData("vault_cancel_v4")
        .i64(call.expiresAt)
        .u64(call.clientOrderId)
        .u8(call.marketId)
        .u8(orderSeq === "all" ? 1 : 0)
        .u64(orderSeq === "all" ? 0n : orderSeq)
        .build(),
    );
  }

  private poolMetas(poolPages?: number[]): Meta[] {
    if (poolPages === undefined) return [];
    return [
      writable(this.next.sidecar),
      ...poolPages.map((page) => writable(this.next.poolPage(page))),
    ];
  }
}
