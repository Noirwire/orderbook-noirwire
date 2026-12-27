import {
  PublicKey,
  SystemProgram,
  TransactionInstruction,
} from "@solana/web3.js";
import {
  DELEGATION_PROGRAM_ID,
  EPHEMERAL_VAULT_ID,
  MAGIC_CONTEXT_ID,
  MAGIC_PROGRAM_ID,
  PERMISSION_PROGRAM_ID,
  delegateBufferPdaFromDelegatedAccountAndOwnerProgram,
  delegationMetadataPdaFromDelegatedAccount,
  delegationRecordPdaFromDelegatedAccount,
  permissionPdaFromAccount,
} from "@magicblock-labs/ephemeral-rollups-sdk";
import { CUSTODY_VISIBILITIES, type CustodyVisibility } from "./accounts.js";
import { Addresses, type CustodyToken } from "./addresses.js";
import { instructionData, Writer } from "./bytes.js";
import {
  DEFAULT_MAX_SEATS_PER_DAY,
  MARKET_STATUS,
  PROGRAM_ID,
  TOKEN_PROGRAM_ID,
} from "./constants.js";
import {
  ownerActionMessage,
  ownerProofInstruction,
  ownerSignedBytes,
  type OwnerMessageForm,
} from "./ownerAuth.js";
import { SECRET_LEN, SYMBOL_LEN } from "./internal/sizes.js";

export type ExchangeSettings = {
  gate: PublicKey;
  oracle: PublicKey;
  maxSteps: number;
  /** Fixed when the exchange is created. `updateExchange` cannot change it. */
  collateralToken: number;
  /**
   * The most seats `open_trader` opens in one UTC day of the rollup clock,
   * which bounds what a stolen gate key can spend. Defaults to
   * `DEFAULT_MAX_SEATS_PER_DAY`. It counts views, which the gate opens: a
   * seat is taken by a view's first deposit.
   */
  maxSeatsPerDay?: number;
  /**
   * The collateral atoms a deposit must bring to take a seat; 0 for no
   * minimum. Defaults to 0, so `updateExchange` must name it to keep one.
   */
  minSeatDeposit?: bigint;
};

/** What `updateExchange` changes: everything but the collateral token, which is fixed for life. */
export type ExchangeUpdate = Omit<ExchangeSettings, "collateralToken">;

export type MarketLimits = {
  minSize: bigint;
  minNotional: bigint;
  bandBps: number;
  imBps: number;
  mmBps: number;
  takerFeeBps: number;
  liqPenaltyBps: number;
  fundingCapBps: number;
  maxMoveBps: number;
  maxOpenOrders: number;
  maxPriceAge: bigint;
  fundingInterval: bigint;
  /**
   * @deprecated Not sent. A market is created active; `restrictMarket` pauses
   * it or makes it reduce-only, and `resumeMarket` is the one way back.
   * Anything but active here is refused by the builder.
   */
  status?: number;
  /** RULES 9: seconds that must pass between two publishes. Defaults to 1. */
  minPublishGap?: number;
  /** RULES 12: the most lots held long on the market. Defaults to 2^24 lots, the highest cap the engine accepts. */
  openInterestCap?: bigint;
  /** RULES 8: how far above maintenance a liquidation brings the target. Defaults to 100 bps. */
  liqBufferBps?: number;
  /** RULES 8: the share of the penalty that goes to insurance. Defaults to none. */
  liqInsuranceShareBps?: number;
  /** RULES 12a: the share of taker fees that goes to insurance. Defaults to none. */
  feeInsuranceShareBps?: number;
  /** RULES 9: seconds a settled gap keeps collateral from leaving any seat. Defaults to 900. */
  settleWindow?: bigint;
  /**
   * RULES 3 and 6: the largest position, long or short in lots, an order may
   * reach and a fill may build on one seat. Required, with no default: an
   * update that left it out would otherwise lift a cap the admin had set.
   */
  positionCap: bigint;
};

const MAX_OPEN_INTEREST_CAP = 1n << 24n;
const DEFAULT_SETTLE_WINDOW = 900n;

/**
 * RULES 9: the MagicBlock feed a market reads, fixed when it is created. The
 * price is `price * 10^-8` USD per whole base token; `baseDecimals` and
 * `quoteDecimals` turn it into quote atoms per lot.
 */
export type PriceSourceSettings = {
  /** MagicBlock's feed number (SOL/USD is 6). Zero binds nothing, which only a test network's build accepts. */
  feed: number;
  baseDecimals: number;
  quoteDecimals: number;
};

/**
 * A test network's market, bound to no source and priced by the oracle key. It carries
 * SOL's 9 base decimals and USDC's 6, since binding the market to a feed later keeps the
 * decimals it was created with: with none, every price from the feed would be read
 * 1,000 times too high.
 */
export const UNBOUND_PRICE_SOURCE: PriceSourceSettings = {
  feed: 0,
  baseDecimals: 9,
  quoteDecimals: 6,
};

export type MarketSettings = {
  kind: number;
  baseSymbol: string;
  quoteSymbol: string;
  baseToken: number;
  quoteToken: number;
  tick: bigint;
  baseLot: bigint;
  capacity: number;
  limits: MarketLimits;
  /** Defaults to `UNBOUND_PRICE_SOURCE`, which the mainnet build refuses. */
  priceSource?: PriceSourceSettings;
};

/** RULES 9a: the USDC guard's source and limits. */
export type QuoteSettings = {
  /** MagicBlock's feed number for USDC/USD (7). */
  feed: number;
  /** How far from one dollar, in bps, USDC may be before perps turn reduce-only. */
  depegBps: number;
  /** Seconds one healthy observation keeps the guard passing. */
  maxAge: bigint;
};

export type AssetKind = { collateral: true } | { spot: number };

/** RULES 3a: a perp market's two public switches. */
export type MarketAccess = { makersListed: boolean; takersListed: boolean };

/**
 * RULES 3a: a seat's lists and block flag, set together. Bit `m` of
 * `makerMarkets` lists the seat as a maker on market `m`, of `takerMarkets`
 * as a taker; only perp markets may be named. The arguments are 64 bits wide
 * and the program stores one byte each, so a bit above 7 is refused.
 */
export type SeatAccess = {
  makerMarkets: bigint;
  takerMarkets: bigint;
  blocked: boolean;
};

/** What a sweep of `liquidate_range` asks of the seats from `start` for `count` of them. */
export type LiquidationRange = {
  start: number;
  count: number;
  /** The most lots to take over from each target. */
  size: bigint;
  /** The worst liquidation price accepted, as in `liquidate`. */
  worstPrice: bigint;
  /** The sweep ends after this many takeovers. */
  maxTakeovers: number;
};

/**
 * What an account-wide sweep asks (`liquidate_accounts_v4`, next layout): a range, whose
 * size and worst price are for the market the call acts on, and for the seat at `start`
 * the first market still to try.
 */
export type AccountsSweep = LiquidationRange & { fromMarket: number };

export type OrderInput = {
  side: number;
  orderType: number;
  price: bigint;
  size: bigint;
  secret: Uint8Array;
  reduceOnly: boolean;
  /** RULES 4: when a resting remainder stops being valid, unix seconds; 0 or absent for never. */
  expiry?: bigint;
};

/** What a trader asks `set_trigger` for: one take-profit or stop-loss on one market. */
export type TriggerParams = {
  /** `TRIGGER_KIND.takeProfit` or `TRIGGER_KIND.stopLoss`. */
  kind: number;
  /** The mark that fires the trigger, in quote atoms per lot, on the market's tick. */
  triggerPrice: bigint;
  /** The worst price of the reduce-only market order the trigger places. */
  worstPrice: bigint;
  /** Zero for the whole position at the time of firing, else a fixed number of lots. */
  size: bigint;
  /** Unix seconds after which the trigger is dropped; 0 or absent for never. */
  expiry?: bigint;
  /**
   * The 16-byte receipt secret every order the trigger places carries, drawn by
   * the trader as `place_order`'s is (`randomSecret`). Its fills' receipts are
   * `receipt(secret, fillSeq, role)`.
   */
  secret: Uint8Array;
};

/** What every instruction signed by an order key carries first. */
export type OrderKeyCall = {
  orderKey: PublicKey;
  owner: PublicKey;
  expiresAt: bigint;
  replacement: PublicKey;
  clientOrderId: bigint;
  marketId: number;
  /**
   * Every perp market the exchange has, as `Addresses.riskAccounts`. Every
   * order-key instruction names them, whichever market it is for, so that no
   * public account's signature list tells one kind from another; `place_order`
   * on a perp market, `liquidate` and `transfer_between_balances` refuse
   * without them.
   */
  riskMarkets?: number[];
};

type Meta = { pubkey: PublicKey; isSigner: boolean; isWritable: boolean };

const meta = (
  pubkey: PublicKey,
  isSigner: boolean,
  isWritable: boolean,
): Meta => ({
  pubkey,
  isSigner,
  isWritable,
});
const signer = (pubkey: PublicKey) => meta(pubkey, true, false);
const payer = (pubkey: PublicKey) => meta(pubkey, true, true);
const writable = (pubkey: PublicKey) => meta(pubkey, false, true);
const readonly = (pubkey: PublicKey) => meta(pubkey, false, false);
/** An account the program keeps sealed, followed by its permission. */
const sealed = (account: PublicKey): Meta[] => [
  writable(account),
  writable(permissionPdaFromAccount(account)),
];

/** The data of `publish_price` and `reset_price`, which carry the same fields. */
function pricePoint(
  name: "publish_price" | "reset_price",
  marketId: number,
  price: bigint,
  publishTime: bigint,
): Buffer {
  return instructionData(name).u8(marketId).u64(price).i64(publishTime).build();
}

function exchangeSettings(writer: Writer, settings: ExchangeSettings): Writer {
  return writer
    .pubkey(settings.gate)
    .pubkey(settings.oracle)
    .u8(settings.maxSteps)
    .u8(settings.collateralToken)
    .u32(settings.maxSeatsPerDay ?? DEFAULT_MAX_SEATS_PER_DAY)
    .u64(settings.minSeatDeposit ?? 0n);
}

function exchangeUpdate(writer: Writer, settings: ExchangeUpdate): Writer {
  return writer
    .pubkey(settings.gate)
    .pubkey(settings.oracle)
    .u8(settings.maxSteps)
    .u32(settings.maxSeatsPerDay ?? DEFAULT_MAX_SEATS_PER_DAY)
    .u64(settings.minSeatDeposit ?? 0n);
}

/** A market's limits, as `update_market_v2` and `update_market_v4` read them. */
export function marketLimitsData(writer: Writer, limits: MarketLimits): Writer {
  if ((limits.status ?? MARKET_STATUS.active) !== MARKET_STATUS.active) {
    throw new Error(
      "a market's status is not a limit: use restrictMarket and resumeMarket",
    );
  }
  return writer
    .u64(limits.minSize)
    .u64(limits.minNotional)
    .u16(limits.bandBps)
    .u16(limits.imBps)
    .u16(limits.mmBps)
    .u16(limits.takerFeeBps)
    .u16(limits.liqPenaltyBps)
    .u16(limits.fundingCapBps)
    .u16(limits.maxMoveBps)
    .u16(limits.maxOpenOrders)
    .i64(limits.maxPriceAge)
    .i64(limits.fundingInterval)
    .u16(limits.minPublishGap ?? 1)
    .u64(limits.openInterestCap ?? MAX_OPEN_INTEREST_CAP)
    .u16(limits.liqBufferBps ?? 100)
    .u16(limits.liqInsuranceShareBps ?? 0)
    .u16(limits.feeInsuranceShareBps ?? 0)
    .i64(limits.settleWindow ?? DEFAULT_SETTLE_WINDOW)
    .u64(limits.positionCap);
}

function priceSource(writer: Writer, source: PriceSourceSettings): Writer {
  return writer
    .u32(source.feed)
    .u8(source.baseDecimals)
    .u8(source.quoteDecimals);
}

/** The settings a market is created with, as `create_market_v2` and `create_market_v4` read them. */
export function marketSettingsData(
  writer: Writer,
  settings: MarketSettings,
): Writer {
  return priceSource(
    marketLimitsData(
      writer
        .u8(settings.kind)
        .fixed(settings.baseSymbol, SYMBOL_LEN)
        .fixed(settings.quoteSymbol, SYMBOL_LEN)
        .u8(settings.baseToken)
        .u8(settings.quoteToken)
        .u64(settings.tick)
        .u64(settings.baseLot)
        .u16(settings.capacity),
      settings.limits,
    ),
    settings.priceSource ?? UNBOUND_PRICE_SOURCE,
  );
}

/** Writes which pool of a seat a deposit or a withdrawal moves. */
export function assetKind(writer: Writer, asset: AssetKind): Writer {
  if ("collateral" in asset) return writer.u8(0);
  return writer.u8(1).u8(asset.spot);
}

function keySwap(
  writer: Writer,
  call: Pick<OrderKeyCall, "expiresAt" | "replacement" | "clientOrderId">,
): Writer {
  return writer
    .i64(call.expiresAt)
    .pubkey(call.replacement)
    .u64(call.clientOrderId);
}

/** Writes the arguments every order-key instruction opens with: the key swap and the market. */
export function orderKeyCall(
  writer: Writer,
  call: Omit<OrderKeyCall, "riskMarkets">,
): Writer {
  return keySwap(writer, call).u8(call.marketId);
}

/** Builds every instruction of the program, with the accounts in the program's order. */
export class Instructions {
  readonly addresses: Addresses;

  constructor(readonly programId: PublicKey = PROGRAM_ID) {
    this.addresses = new Addresses(programId);
  }

  private instruction(keys: Meta[], data: Buffer): TransactionInstruction {
    return new TransactionInstruction({
      programId: this.programId,
      keys,
      data,
    });
  }

  private administer(admin: PublicKey): Meta[] {
    return [signer(admin), writable(this.addresses.exchange)];
  }

  private administerMarket(admin: PublicKey, marketId: number): Meta[] {
    return [
      signer(admin),
      readonly(this.addresses.exchange),
      writable(this.addresses.market(marketId)),
    ];
  }

  /** The admin moving `token` between custody and `tokenAccount`, against the ledger. */
  private administerCustody(
    admin: PublicKey,
    token: CustodyToken,
    tokenAccount: PublicKey,
  ): Meta[] {
    return [
      signer(admin),
      readonly(this.addresses.exchange),
      writable(this.addresses.ledger),
      ...this.custodyLeg(token, tokenAccount),
    ];
  }

  /** `token`'s custody authority and custody, the other side of the movement, and the token program. */
  custodyLeg(token: CustodyToken, tokenAccount: PublicKey): Meta[] {
    return [
      readonly(this.addresses.custodyAuthority(token.custodyNonce)),
      writable(this.addresses.custody(token)),
      writable(tokenAccount),
      readonly(TOKEN_PROGRAM_ID),
    ];
  }

  /** What `update_funding` names, which `schedule_funding` names again for the task. */
  private fundingMetas(marketId: number): Meta[] {
    return [
      readonly(this.addresses.exchange),
      writable(this.addresses.market(marketId)),
      writable(this.addresses.book(marketId)),
      readonly(this.addresses.priceFeed(marketId)),
    ];
  }

  private riskMetas(marketIds: number[] | undefined, active?: number): Meta[] {
    return (marketIds ?? [])
      .filter((id) => id !== active)
      .flatMap((id) => this.addresses.riskAccounts(id).map(readonly));
  }

  initializeExchange(admin: PublicKey, settings: ExchangeSettings) {
    return this.instruction(
      [
        payer(admin),
        writable(this.addresses.exchange),
        readonly(this.programId),
        readonly(this.addresses.programData),
        readonly(SystemProgram.programId),
      ],
      exchangeSettings(
        instructionData("initialize_exchange"),
        settings,
      ).build(),
    );
  }

  /** Changes the gate, the oracle, the step limit, the daily view cap and the minimum seat deposit. */
  updateExchange(admin: PublicKey, settings: ExchangeUpdate) {
    return this.instruction(
      this.administer(admin),
      exchangeUpdate(instructionData("update_exchange"), settings).build(),
    );
  }

  /**
   * Pauses or resumes the exchange. On the next layout a resume also names `named`, read
   * only: the root record and every market extension (`InstructionsV4.resume`).
   */
  setPaused(admin: PublicKey, paused: boolean, named: PublicKey[] = []) {
    return this.instruction(
      [...this.administer(admin), ...named.map(readonly)],
      instructionData("set_paused").bool(paused).build(),
    );
  }

  proposeAdmin(admin: PublicKey, nominee: PublicKey | null) {
    return this.instruction(
      this.administer(admin),
      instructionData("propose_admin").option(nominee).build(),
    );
  }

  acceptAdmin(nominee: PublicKey) {
    return this.instruction(
      [signer(nominee), writable(this.addresses.exchange)],
      instructionData("accept_admin").build(),
    );
  }

  /**
   * Records `token.mint` with the custody of `token.custodyNonce`, which must
   * already be in the rollup. `sealed` is refused unless that custody balance
   * has a private permission that nobody reads through; `public` is refused
   * if it has any permission. The address looked at is
   * `Addresses.custodyPermission`. The nonce and the choice are recorded with
   * the token and never change.
   */
  registerToken(
    admin: PublicKey,
    index: number,
    token: CustodyToken,
    visibility: CustodyVisibility,
  ) {
    return this.instruction(
      [
        ...this.administer(admin),
        readonly(this.addresses.custodyAuthority(token.custodyNonce)),
        readonly(this.addresses.custody(token)),
        readonly(this.addresses.custodyPermission(token)),
      ],
      instructionData("register_token")
        .u8(index)
        .pubkey(token.mint)
        .u64(token.custodyNonce)
        .u8(CUSTODY_VISIBILITIES.indexOf(visibility))
        .build(),
    );
  }

  delegateExchange(admin: PublicKey, validator: PublicKey) {
    const exchange = this.addresses.exchange;
    return this.instruction(
      [
        payer(admin),
        writable(
          delegateBufferPdaFromDelegatedAccountAndOwnerProgram(
            exchange,
            this.programId,
          ),
        ),
        writable(delegationRecordPdaFromDelegatedAccount(exchange)),
        writable(delegationMetadataPdaFromDelegatedAccount(exchange)),
        writable(exchange),
        readonly(this.programId),
        readonly(DELEGATION_PROGRAM_ID),
        readonly(SystemProgram.programId),
      ],
      instructionData("delegate_exchange").pubkey(validator).build(),
    );
  }

  undelegateExchange(admin: PublicKey) {
    return this.instruction(
      [
        payer(admin),
        writable(this.addresses.exchange),
        readonly(MAGIC_PROGRAM_ID),
        writable(MAGIC_CONTEXT_ID),
      ],
      instructionData("undelegate_exchange").build(),
    );
  }

  withdrawExchange(admin: PublicKey, lamports: bigint) {
    return this.instruction(
      [payer(admin), writable(this.addresses.exchange)],
      instructionData("withdraw_exchange").u64(lamports).build(),
    );
  }

  private rollupPrograms(): Meta[] {
    return [
      readonly(PERMISSION_PROGRAM_ID),
      writable(EPHEMERAL_VAULT_ID),
      readonly(MAGIC_PROGRAM_ID),
    ];
  }

  createLedger(admin: PublicKey) {
    const ledger = this.addresses.ledger;
    return this.instruction(
      [
        ...this.administer(admin),
        writable(ledger),
        writable(this.addresses.stats),
        writable(permissionPdaFromAccount(ledger)),
        ...this.rollupPrograms(),
      ],
      instructionData("create_ledger").build(),
    );
  }

  /** Sent with 1,400,000 compute units: it puts every seat above the reserved two on the free list. */
  finalizeLedger(admin: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.stats),
      ],
      instructionData("finalize_ledger").build(),
    );
  }

  /**
   * Adds `seats` (up to `EXTEND_SEATS_PER_CALL`) to the ledger, zeroed and put
   * on the free list, and records the new capacity in the exchange. Refused
   * past `MAX_SEATS`. Send several in one transaction after
   * `ComputeBudgetProgram.setComputeUnitLimit` at 1,400,000.
   */
  extendLedger(admin: PublicKey, seats: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("extend_ledger").u16(seats).build(),
    );
  }

  /**
   * Migration, admin, exchange paused, before activation: reads the next
   * `count` seats of the ledger from where the last call stopped (the first
   * call creates the scan account, `Addresses.layoutScan`) and requires the
   * bytes the active layout reuses to be zero in each. A seat that holds
   * anything else refuses with `SeatLayoutUnexpected` and the scan does not
   * advance. A call that runs out of compute changes nothing: send a smaller
   * `count` and the scan resumes where it was.
   */
  scanSeatLayout(admin: PublicKey, count: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        readonly(this.addresses.ledger),
        writable(this.addresses.layoutScan),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("scan_seat_layout").u16(count).build(),
    );
  }

  /**
   * Migration, admin, exchange paused: stamps the active layout once the scan
   * has read every seat of the ledger as it stands. The one point of no
   * return: afterwards the earlier build must never run on this data.
   */
  activateLayout(admin: PublicKey) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        readonly(this.addresses.ledger),
        readonly(this.addresses.layoutScan),
      ],
      instructionData("activate_layout").build(),
    );
  }

  /**
   * Gives back every empty, unpinned seat among the `count` from `start`
   * (index 2 and up). Anyone may send it; it names the same accounts whatever
   * the range and returns nothing. 1,400,000 compute units.
   */
  releaseEmptySeats(caller: PublicKey, start: number, count: number) {
    return this.instruction(
      [
        signer(caller),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
      ],
      instructionData("release_empty_seats").u32(start).u16(count).build(),
    );
  }

  /**
   * Creates a market's accounts. It sends `create_market_v2`: the settings
   * changed shape (the limits lost the liquidation age and the price source
   * is a feed number), so the earlier name is not accepted. The program
   * refuses a seventh perp market here, before any account is created.
   */
  createMarket(admin: PublicKey, marketId: number, settings: MarketSettings) {
    const book = this.addresses.book(marketId);
    const data = instructionData("create_market_v2").u8(marketId);
    return this.instruction(
      [
        ...this.administer(admin),
        writable(this.addresses.market(marketId)),
        writable(book),
        writable(this.addresses.tape(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        writable(permissionPdaFromAccount(book)),
        ...this.rollupPrograms(),
      ],
      marketSettingsData(data, settings).build(),
    );
  }

  growAccount(
    admin: PublicKey,
    kind: number,
    marketId: number,
    target: PublicKey,
    newLen: number,
  ) {
    return this.instruction(
      [
        ...this.administer(admin),
        writable(target),
        writable(EPHEMERAL_VAULT_ID),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("grow_account").u8(kind).u8(marketId).u32(newLen).build(),
    );
  }

  /**
   * Creates a market's sealed trigger book, at its first growth step. A perp
   * market's book is always sized for `MAX_SEATS` seats whatever the ledger
   * holds today (a spot market's holds none), so it can be made at any point
   * of the ledger's growth and the ledger can be extended afterwards. The
   * market must be finalised. `growAccount` with `GROW_KIND.triggers` then
   * brings it to `PERP_TRIGGER_BOOK_LEN`, and `finalizeTriggerBook` opens it.
   * Every order-key instruction on the market names it, so none runs before.
   * It runs before and after the layout is activated.
   */
  createTriggerBook(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        ...this.administer(admin),
        readonly(this.addresses.market(marketId)),
        ...sealed(this.addresses.triggers(marketId)),
        ...this.rollupPrograms(),
      ],
      instructionData("create_trigger_book").u8(marketId).build(),
    );
  }

  /** Marks a grown trigger book ready; refused unless it has exactly the length its market asks for, the same whatever the ledger's seat capacity. */
  finalizeTriggerBook(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        readonly(this.addresses.market(marketId)),
        writable(this.addresses.triggers(marketId)),
      ],
      instructionData("finalize_trigger_book").u8(marketId).build(),
    );
  }

  finalizeMarket(admin: PublicKey, marketId: number) {
    return this.instruction(
      [
        signer(admin),
        writable(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        writable(this.addresses.tape(marketId)),
        writable(this.addresses.priceFeed(marketId)),
      ],
      instructionData("finalize_market").u8(marketId).build(),
    );
  }

  /** Sends the program's `update_market_v2`: the limits no longer carry a liquidation age, so an earlier build's call is refused. */
  updateMarket(admin: PublicKey, marketId: number, limits: MarketLimits) {
    return this.instruction(
      this.administerMarket(admin, marketId),
      marketLimitsData(
        instructionData("update_market_v2").u8(marketId),
        limits,
      ).build(),
    );
  }

  /**
   * Pauses a market or makes it reduce-only (`MARKET_STATUS.paused` or
   * `MARKET_STATUS.reduceOnly`). Active is refused: `resumeMarket` is the
   * one way back.
   */
  restrictMarket(admin: PublicKey, marketId: number, status: number) {
    return this.instruction(
      this.administerMarket(admin, marketId),
      instructionData("restrict_market").u8(marketId).u8(status).build(),
    );
  }

  /** Creates the owner's view only. The seat is taken by the first deposit. */
  openTrader(gate: PublicKey, owner: PublicKey, orderKeys: PublicKey[]) {
    const view = this.addresses.view(owner);
    const data = instructionData("open_trader");
    for (const key of orderKeys) data.pubkey(key);
    return this.instruction(
      [
        signer(gate),
        signer(owner),
        writable(this.addresses.exchange),
        ...sealed(view),
        ...this.rollupPrograms(),
      ],
      data.build(),
    );
  }

  openTraderSigned(
    gate: PublicKey,
    owner: PublicKey,
    orderKeys: PublicKey[],
    expiresAt: bigint,
  ) {
    const data = instructionData("open_trader_signed");
    for (const key of orderKeys) data.pubkey(key);
    return this.instruction(
      [
        signer(gate),
        readonly(owner),
        writable(this.addresses.exchange),
        ...sealed(this.addresses.view(owner)),
        ...this.rollupPrograms(),
        readonly(new PublicKey("Sysvar1nstructions1111111111111111111111111")),
      ],
      data.i64(expiresAt).build(),
    );
  }

  openTraderProof(
    owner: PublicKey,
    orderKeys: PublicKey[],
    expiresAt: bigint,
    signature: Uint8Array,
    form: OwnerMessageForm = "raw",
  ) {
    return ownerProofInstruction(
      owner,
      ownerSignedBytes(
        ownerActionMessage("open", this.programId, owner, orderKeys, expiresAt),
        form,
        { programId: this.programId, owner },
      ),
      signature,
    );
  }

  /**
   * Replaces all four order keys. A reset by a seated owner also moves the
   * seat to its next epoch, which ends every trigger of the seat on every
   * market without a trigger book being named: the accounts are the owner,
   * the view, the exchange and the ledger, the same whatever markets exist.
   */
  setOrderKeys(owner: PublicKey, orderKeys: PublicKey[]) {
    const data = instructionData("set_order_keys");
    for (const key of orderKeys) data.pubkey(key);
    return this.instruction(
      [
        signer(owner),
        writable(this.addresses.view(owner)),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
      ],
      data.build(),
    );
  }

  /** `setOrderKeys` signed off the chain by the owner. */
  setOrderKeysSigned(
    owner: PublicKey,
    orderKeys: PublicKey[],
    nonce: number,
    expiresAt: bigint,
  ) {
    const data = instructionData("set_order_keys_signed");
    for (const key of orderKeys) data.pubkey(key);
    return this.instruction(
      [
        readonly(owner),
        writable(this.addresses.view(owner)),
        readonly(new PublicKey("Sysvar1nstructions1111111111111111111111111")),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
      ],
      data.u32(nonce).i64(expiresAt).build(),
    );
  }

  setOrderKeysProof(
    owner: PublicKey,
    orderKeys: PublicKey[],
    nonce: number,
    expiresAt: bigint,
    signature: Uint8Array,
    form: OwnerMessageForm = "raw",
  ) {
    return ownerProofInstruction(
      owner,
      ownerSignedBytes(
        ownerActionMessage(
          "replace",
          this.programId,
          owner,
          orderKeys,
          expiresAt,
          nonce,
        ),
        form,
        { programId: this.programId, owner },
      ),
      signature,
    );
  }

  closeTrader(owner: PublicKey) {
    return this.instruction(
      [
        signer(owner),
        writable(this.addresses.exchange),
        writable(this.addresses.ledger),
        ...sealed(this.addresses.view(owner)),
        ...this.rollupPrograms(),
      ],
      instructionData("close_trader").build(),
    );
  }

  /**
   * The admin closes the view of `owner`, with the rent back to the exchange.
   * Refused unless the view never took a seat (`View.used` is zero) and holds
   * none now.
   */
  closeUnusedTrader(admin: PublicKey, owner: PublicKey) {
    return this.instruction(
      [
        ...this.administer(admin),
        writable(this.addresses.ledger),
        ...sealed(this.addresses.view(owner)),
        ...this.rollupPrograms(),
      ],
      instructionData("close_unused_trader").pubkey(owner).build(),
    );
  }

  /**
   * The admin adds `amount` of the collateral token (`token`) to the insurance
   * seat, out of the admin's own token account `from`.
   */
  fundInsurance(
    admin: PublicKey,
    from: PublicKey,
    token: CustodyToken,
    amount: bigint,
  ) {
    return this.instruction(
      this.administerCustody(admin, token, from),
      instructionData("fund_insurance").u64(amount).build(),
    );
  }

  /**
   * Credits the seat of `owner`, out of the depositor's token account `from`,
   * into the custody of `token` (a registered `TokenInfo` is one).
   * The beneficiary is named by its owner key, never by a seat number. It works in the same transaction as the `openTrader` that creates the view.
   * A view with no seat takes one: the deposit must be collateral and at least
   * the exchange's `minSeatDeposit`, and is refused otherwise
   * (`SEAT_ERROR.seatDepositTooSmall`, or `seatTableFull` when none is free).
   */
  deposit(
    depositor: PublicKey,
    from: PublicKey,
    token: CustodyToken,
    owner: PublicKey,
    asset: AssetKind,
    amount: bigint,
  ) {
    return this.instruction(
      [
        signer(depositor),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.custodyLeg(token, from),
      ],
      assetKind(instructionData("deposit"), asset).u64(amount).build(),
    );
  }

  withdraw(
    owner: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskMarkets: number[] = [],
  ) {
    return this.instruction(
      [
        signer(owner),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.custodyLeg(token, to),
        ...this.riskMetas(riskMarkets),
      ],
      assetKind(instructionData("withdraw"), asset).u64(amount).build(),
    );
  }

  withdrawByKey(
    orderKey: PublicKey,
    owner: PublicKey,
    replacement: PublicKey,
    expiresAt: bigint,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    riskMarkets: number[] = [],
  ) {
    return this.instruction(
      [
        signer(orderKey),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...this.custodyLeg(token, to),
        ...this.riskMetas(riskMarkets),
      ],
      assetKind(
        instructionData("withdraw_by_key").i64(expiresAt).pubkey(replacement),
        asset,
      )
        .u64(amount)
        .build(),
    );
  }

  /** The accounts of every order-key instruction, the same for each. */
  private orderKeyMetas(call: OrderKeyCall): Meta[] {
    return [
      signer(call.orderKey),
      writable(this.addresses.view(call.owner)),
      readonly(this.addresses.exchange),
      writable(this.addresses.ledger),
      writable(this.addresses.market(call.marketId)),
      writable(this.addresses.book(call.marketId)),
      readonly(this.addresses.priceFeed(call.marketId)),
      writable(this.addresses.tape(call.marketId)),
      writable(this.addresses.stats),
      writable(this.addresses.triggers(call.marketId)),
      ...this.riskMetas(call.riskMarkets, call.marketId),
    ];
  }

  placeOrder(call: OrderKeyCall, order: OrderInput) {
    const data = orderKeyCall(instructionData("place_order"), call)
      .u8(order.side)
      .u8(order.orderType)
      .u64(order.price)
      .u64(order.size)
      .fixed(order.secret, SECRET_LEN)
      .bool(order.reduceOnly)
      .i64(order.expiry ?? 0n);
    return this.instruction(this.orderKeyMetas(call), data.build());
  }

  cancelOrder(call: OrderKeyCall, orderSeq: bigint) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("cancel_order"), call).u64(orderSeq).build(),
    );
  }

  cancelAll(call: OrderKeyCall, maxCancels: number) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("cancel_all"), call).u32(maxCancels).build(),
    );
  }

  syncView(call: OrderKeyCall) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("sync_view"), call).build(),
    );
  }

  /**
   * Does nothing. Sent after an order-key instruction, it doubles the compute
   * the transaction gets, to 400,000 units, without naming the compute budget
   * program, which would set the transaction apart.
   */
  extendCompute() {
    return this.instruction([], instructionData("extend_compute").build());
  }

  liquidate(
    call: OrderKeyCall,
    target: number,
    size: bigint,
    worstPrice: bigint,
  ) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("liquidate"), call)
        .u32(target)
        .u64(size)
        .u64(worstPrice)
        .build(),
    );
  }

  /**
   * RULES 8: `liquidate` tried blind against each of the seats `range.start`
   * to `range.start + range.count`, with the accounts of `liquidate`. The
   * result's `order_seq` names the first seat the sweep did not finish with.
   * Send it with `extend_compute` and a compute budget above the default.
   */
  liquidateRange(call: OrderKeyCall, range: LiquidationRange) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("liquidate_range"), call)
        .u32(range.start)
        .u16(range.count)
        .u64(range.size)
        .u64(range.worstPrice)
        .u8(range.maxTakeovers)
        .build(),
    );
  }

  /**
   * The account-wide sweep runs on the next layout alone, where a client's builders
   * replace this with `InstructionsV4.liquidateAccounts`; the current layout has no
   * such instruction, so asking for it here is refused before anything is sent.
   */
  liquidateAccounts(
    call: OrderKeyCall,
    sweep: AccountsSweep,
  ): TransactionInstruction {
    throw new Error(
      `liquidate_accounts_v4 runs on the next layout only: market ${call.marketId}, seat ${sweep.start}`,
    );
  }

  /**
   * Sets, or replaces, the take-profit or stop-loss `trigger.kind` names on
   * `call.marketId`. `call.clientOrderId` is kept as the trigger's own id, and
   * `trigger.secret` is the receipt secret of every order it places, so the
   * receipts of its fills are `receipt(trigger.secret, fillSeq, role)`. A refusal that depends on the seat's position,
   * side or other trigger is an outcome in the view (status `refused`, `code`
   * one of `TRIGGER_ERROR` or the engine's), not a failed transaction; the
   * result's `cancelled` is 1 when the call replaced a trigger of the same kind.
   */
  setTrigger(call: OrderKeyCall, trigger: TriggerParams) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("set_trigger"), call)
        .u8(trigger.kind)
        .u64(trigger.triggerPrice)
        .u64(trigger.worstPrice)
        .u64(trigger.size)
        .i64(trigger.expiry ?? 0n)
        .fixed(trigger.secret, SECRET_LEN)
        .build(),
    );
  }

  /**
   * Removes the trigger of `kind` (`TRIGGER_KIND`) on `call.marketId`.
   * Cancelling nothing is not a refusal: the result's `cancelled` is 1 when a
   * trigger was there and 0 when none was.
   */
  cancelTrigger(call: OrderKeyCall, kind: number) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("cancel_trigger"), call).u8(kind).build(),
    );
  }

  /**
   * Anyone may send it, and no key signs it: the fee payer is the only signer
   * of its transaction. Places the reduce-only market order of each trigger
   * the mark has reached, at most `maxFires` (1 to `MAX_FIRES_PER_PASS`; the
   * program refuses 0 and anything above). A pass with nothing due, or on a
   * paused market, succeeds and changes nothing. `riskMarkets` is every perp
   * market the exchange has, as for a perp market's `place_order`.
   */
  fireTriggers(marketId: number, maxFires: number, riskMarkets: number[] = []) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        readonly(this.addresses.priceFeed(marketId)),
        writable(this.addresses.tape(marketId)),
        writable(this.addresses.stats),
        writable(this.addresses.triggers(marketId)),
        ...this.riskMetas(riskMarkets, marketId),
      ],
      instructionData("fire_triggers").u8(marketId).u8(maxFires).build(),
    );
  }

  /**
   * Upkeep, for anyone: reads up to `count` slots (1 to
   * `SWEEP_TRIGGER_SLOTS_PER_CALL`) of the market's trigger book from its
   * cursor, drops the triggers that no longer belong to their seat and queues
   * the ones a pass took and never settled. It may stop before `count` slots
   * once it has changed as many heap entries as one call may; the book's
   * `sweepCursor` (`decodeTriggerBookHeader`) is where the next call resumes.
   * Returns nothing. A trigger is safe whether or not a sweep runs.
   */
  sweepTriggers(marketId: number, count: number) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        readonly(this.addresses.ledger),
        writable(this.addresses.triggers(marketId)),
      ],
      instructionData("sweep_triggers").u8(marketId).u16(count).build(),
    );
  }

  /**
   * A test network's build only, for a market bound to no price source: the
   * oracle key publishes its next mark, within the move limit of the last. The
   * mainnet build has no such instruction. Refused on a feed that has never had
   * a price: its first is the admin's `resetPrice`, which leaves the market
   * reduce-only until `resumeMarket`.
   */
  publishPrice(
    oracle: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
  ) {
    return this.instruction(
      [
        signer(oracle),
        readonly(this.addresses.exchange),
        readonly(this.addresses.market(marketId)),
        writable(this.addresses.priceFeed(marketId)),
      ],
      pricePoint("publish_price", marketId, price, publishTime),
    );
  }

  /**
   * RULES 9: anyone may hand a market its bound MagicBlock price account,
   * `oraclePrice` (`PriceFeed.binding.account`, or `magicblockPriceAccount` of
   * its feed number). Send it in a transaction of its own: it is never part of
   * an order-key transaction, whose accounts stay the same for every
   * instruction. The first sync of a market that has never had a price leaves
   * it reduce-only until `resumeMarket`.
   */
  syncPrice(marketId: number, oraclePrice: PublicKey) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.priceFeed(marketId)),
        readonly(oraclePrice),
      ],
      instructionData("sync_price").u8(marketId).build(),
    );
  }

  /** RULES 9a: anyone may hand the USDC guard its bound MagicBlock account, `Exchange.quote.account`. */
  syncQuote(oraclePrice: PublicKey) {
    return this.instruction(
      [writable(this.addresses.exchange), readonly(oraclePrice)],
      instructionData("sync_quote").build(),
    );
  }

  /**
   * RULES 9: rebinds a market to MagicBlock's feed number `feed`, refused
   * unless the market is paused. A market with no position and no order starts
   * its mark again from the next `syncPrice`; one with positions keeps its
   * mark, which is how a market bound to another source moves to MagicBlock.
   * The market stays paused until `resumeMarket`. Sends the program's
   * `set_price_source_v2`; the earlier name is gone, so an earlier client's
   * call fails.
   */
  setPriceSource(admin: PublicKey, marketId: number, feed: number) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.book(marketId)),
        writable(this.addresses.priceFeed(marketId)),
      ],
      instructionData("set_price_source_v2").u8(marketId).u32(feed).build(),
    );
  }

  /** RULES 9a: sets the USDC guard's source and limits; it fails closed until the next `syncQuote`. Sends the program's `set_quote_source_v2`. */
  setQuoteSource(admin: PublicKey, settings: QuoteSettings) {
    return this.instruction(
      this.administer(admin),
      instructionData("set_quote_source_v2")
        .u32(settings.feed)
        .u16(settings.depegBps)
        .i64(settings.maxAge)
        .build(),
    );
  }

  coverShortfall(marketId: number, seat: number) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.market(marketId)),
      ],
      instructionData("cover_shortfall").u8(marketId).u32(seat).build(),
    );
  }

  /** `coverShortfall` for each of the seats `start` to `start + count` that is flat and in debt. */
  coverShortfallRange(marketId: number, start: number, count: number) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.market(marketId)),
      ],
      instructionData("cover_shortfall_range")
        .u8(marketId)
        .u32(start)
        .u16(count)
        .build(),
    );
  }

  /**
   * Reads the next `count` seats of the table, from where the last call
   * stopped; the records change on the call that reads the last seat.
   * `RECONCILE_SEATS_PER_CALL` is the batch measured to fit one transaction's
   * compute; the program takes any nonzero `count`, and a larger one only
   * risks the call running out of compute and changing nothing. `perpMarketIds` must be every perp market the exchange has,
   * in rising order. Send it after `ComputeBudgetProgram.setComputeUnitLimit`
   * at 1,400,000.
   */
  reconcileShortfall(perpMarketIds: number[], count: number) {
    return this.instruction(
      [
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        ...perpMarketIds.map((id) => writable(this.addresses.market(id))),
      ],
      instructionData("reconcile_shortfall").u16(count).build(),
    );
  }

  /**
   * Moves `amount` of the collateral token between the trader's perpetuals
   * collateral and their spot balance of the same mint (`spotToken` is that
   * mint's token index). The debited side passes the withdrawal checks. It
   * names `call.marketId` like any order-key instruction, and changes nothing
   * on that market.
   */
  transferBetweenBalances(
    call: OrderKeyCall,
    toCollateral: boolean,
    spotToken: number,
    amount: bigint,
  ) {
    return this.instruction(
      this.orderKeyMetas(call),
      orderKeyCall(instructionData("transfer_between_balances"), call)
        .bool(toCollateral)
        .u8(spotToken)
        .u64(amount)
        .build(),
    );
  }

  /**
   * Returns `marketId` to active status. `perpMarketIds` must be every perp
   * market the exchange has, in rising order, `marketId` included when it is
   * one. Refused while any of them records a shortfall, and while `marketId`'s
   * price source is not healthy.
   */
  resumeMarket(admin: PublicKey, marketId: number, perpMarketIds: number[]) {
    return this.instruction(
      [
        ...this.administerMarket(admin, marketId),
        ...perpMarketIds.map((id) => readonly(this.addresses.market(id))),
      ],
      instructionData("resume_market").u8(marketId).build(),
    );
  }

  /**
   * RULES 3a: switches a perp market's maker list and taker list, at any
   * status, effective from this transaction. Both are public. A spot market
   * refuses either.
   */
  setMarketAccess(admin: PublicKey, marketId: number, access: MarketAccess) {
    return this.instruction(
      this.administerMarket(admin, marketId),
      instructionData("set_market_access")
        .u8(marketId)
        .bool(access.makersListed)
        .bool(access.takersListed)
        .build(),
    );
  }

  /**
   * RULES 3a: sets the lists and the block flag of the seat `owner` holds,
   * all at once; sending the same setting again changes nothing. Clearing a
   * maker bit cancels that seat's resting orders on that market. The owner
   * travels in the instruction data, and the accounts are those of
   * `moveFeesToInsurance`, the owner's view and then the book of every perp
   * market, `perpMarketIds` in rising order. A view with no seat takes one
   * when any bit is set; with every bit clear nothing changes.
   *
   * Clearing a maker bit scans that market's book, so on full books the call
   * can need more than the 200,000 compute units a transaction gets by
   * default. Send it after `ComputeBudgetProgram.setComputeUnitLimit` with a
   * higher limit (up to 1,400,000). A call that runs out changes nothing.
   */
  setSeatAccess(
    admin: PublicKey,
    owner: PublicKey,
    access: SeatAccess,
    perpMarketIds: number[],
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
        writable(this.addresses.view(owner)),
        ...perpMarketIds.map((id) => writable(this.addresses.book(id))),
      ],
      instructionData("set_seat_access")
        .pubkey(owner)
        .u64(access.makerMarkets)
        .u64(access.takerMarkets)
        .bool(access.blocked)
        .build(),
    );
  }

  moveFeesToInsurance(admin: PublicKey, amount: bigint) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.ledger),
      ],
      instructionData("move_fees_to_insurance").u64(amount).build(),
    );
  }

  /**
   * Pays fees out of the fee seat and the custody of `token` to `to`, which
   * may not be a custody account. `perpMarketIds` must be every perp market
   * the exchange has, in rising order. Collateral is refused while any of
   * them records a shortfall.
   */
  collectFees(
    admin: PublicKey,
    to: PublicKey,
    token: CustodyToken,
    asset: AssetKind,
    amount: bigint,
    perpMarketIds: number[],
  ) {
    return this.instruction(
      [
        ...this.administerCustody(admin, token, to),
        ...perpMarketIds.map((id) => readonly(this.addresses.market(id))),
      ],
      assetKind(instructionData("collect_fees"), asset).u64(amount).build(),
    );
  }

  /** A test network's build only, for a market bound to no price source. */
  resetPrice(
    admin: PublicKey,
    marketId: number,
    price: bigint,
    publishTime: bigint,
  ) {
    return this.instruction(
      [
        signer(admin),
        readonly(this.addresses.exchange),
        writable(this.addresses.market(marketId)),
        writable(this.addresses.priceFeed(marketId)),
      ],
      pricePoint("reset_price", marketId, price, publishTime),
    );
  }

  updateFunding(marketId: number) {
    return this.instruction(
      this.fundingMetas(marketId),
      instructionData("update_funding").u8(marketId).build(),
    );
  }

  scheduleFunding(
    admin: PublicKey,
    marketId: number,
    taskId: bigint,
    intervalMs: bigint,
    iterations: bigint,
  ) {
    return this.instruction(
      [
        payer(admin),
        ...this.fundingMetas(marketId),
        readonly(MAGIC_PROGRAM_ID),
      ],
      instructionData("schedule_funding")
        .u8(marketId)
        .i64(taskId)
        .i64(intervalMs)
        .i64(iterations)
        .build(),
    );
  }
}
