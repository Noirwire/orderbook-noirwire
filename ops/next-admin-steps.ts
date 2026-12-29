/**
 * Each step of `ops/next-admin.ts`: the instructions it shows and sends, what
 * it prints first, and how it reads back what it sent. A step the upgrade
 * authority or the inbox admin signs on Solana is shown and never sent from
 * here; a step with its own `send` moves funds or grows accounts around its
 * instructions.
 */
import { permissionPdaFromAccount } from "@magicblock-labs/ephemeral-rollups-sdk";
import {
  TOKEN_PROGRAM_ID,
  createAssociatedTokenAccountIdempotentInstruction,
  getAssociatedTokenAddressSync,
  getMint,
  unpackAccount,
} from "@solana/spl-token";
import {
  PublicKey,
  Transaction,
  type Commitment,
  type Connection,
  type Keypair,
  type TransactionInstruction,
} from "@solana/web3.js";
import {
  ACCOUNT_LEN,
  ASSET_CLASS,
  AddressesV4,
  GROW_KIND,
  INBOX_MODE,
  INSURANCE_SEAT,
  CLAIM_BOOK_MAX_ENTRIES,
  InboxInstructionsV4,
  InstructionsV4,
  LAUNCH_MARKETS,
  MARKET_ACCESS,
  MARKET_STATUS,
  MeterInstructionsV4,
  ORACLE_HEALTH,
  POOL_PAGE_NUMBERS,
  RECORD_STATE,
  RISK_ROWS_PER_PAGE,
  SIZING,
  GROUP_WAIT,
  SIZING_GROUPS,
  CORE4,
  VAULT,
  VAULT_HOLDERS,
  VAULT_MODE,
  VaultInstructionsV4,
  vaultEntryOf,
  claimOf,
  clockOf,
  decodeClaimBook,
  decodeCursor,
  decodeDepositClaim,
  decodeInbox,
  decodeLedger,
  decodeMarket,
  decodeMarketExt,
  decodeMeter,
  decodePriceFeed,
  decodeRiskPage,
  decodeRoot4,
  decodeVault,
  exposureLoss,
  freeSeats,
  groupAllowance,
  groupOf,
  growToFullSize,
  largestCap,
  launchExtSettings,
  launchLimits,
  launchMarketSettings,
  lossSettingsOf,
  marginUsedBps,
  marketExtAddress,
  marketsWithExt,
  packedMarks,
  positionOn,
  sessionAuthorityOf,
  sizingOf,
  startWindDown,
  type CursorState,
  type Exchange,
  type InboxRecord,
  type InboxState,
  type MarketLimits,
  type MarketParams,
  type MeterState,
  type RiskRow,
  type Root4,
  type Seat,
  type SizingSettings,
  type VaultLimits,
  type VaultState,
} from "../sdk/dist/index.js";
import {
  atomsPerLot,
  gapBps,
  gatherQuotes,
  referenceOf,
  referenceSources,
  type Lot,
  type Quote,
} from "../sdk/dist/operator/index.js";
import { statusCode } from "./administering";
import { schedulesOf } from "./session-calendar";
import { depositingAs, sendingAs, type Target } from "./deployment";
import { riskPagesOf } from "./keeper-layout";
import { heldKey } from "./keys";
import { shown } from "./leaving";
import { limitsOf } from "./limits";
import { insuranceNow } from "./keeping";
import { keeperDepositFor, keeperFloorRefusal } from "./launch";
import { keeperChecked, recordedKeeperDeposit } from "./markchecking";
import { collateralTokenOf, lotsCovered, quotePasses } from "./market";
import {
  INBOX_SKIP_WARNING,
  NEXT_ADMIN_ACTIONS,
  NEXT_ADMIN_HELP,
  bookedAhead,
  claimBookRefusal,
  deadAfterRefusal,
  gateNames,
  gatesAfter,
  groupWaitOpenRefusal,
  opensGroupWait,
  inboxModeRefusal,
  inboxSkipRefusal,
  limitsRefusal,
  markLines,
  markedUpTo,
  marksOf,
  overrideRefusal,
  overrideRequested,
  readinessRefusal,
  refundToRefusal,
  resumeCheckRefusal,
  resumeReference,
  reusableRefundAccount,
  riseLine,
  rollupTime,
  sweepSeenRefusal,
  sweepUpTo,
  sweptAmount,
  updateReadsBack,
  windDownOpenRefusal,
  viewReadOf,
  windDownNotice,
  windDownRefusal,
  type AnnouncedRise,
  type CheckedLimits,
  type CreditRead,
  type NextAdminAction,
  type NextAdminRequest,
  type PendingRecord,
  type RefundAccount,
  type ResumeFacts,
  type ViewRead,
} from "./next-admin-request";
import {
  claimBookCloseRefusal,
  claimBookSteps,
  claimSlots,
  legacyClaims,
  readClaimBook,
  type ClaimBookStep,
} from "./claim-book";
import { deployedProgram } from "./program";
import { send, simulatedError, until, withFullBudget } from "./sending";
import { heldInRollup } from "./tokens";

/** What every step reads before it sends, so its read-back compares with it. */
export type AdminContext = {
  on: Target;
  exchange: Exchange;
  /** The admin; a step signed on Solana names its own signer. */
  signer: PublicKey;
  next: InstructionsV4;
  addresses: AddressesV4;
  rootData: Uint8Array;
  root: Root4;
  meter: MeterState | null;
  /** The deposit inbox's cursor in the rollup, or null where there is none. */
  cursor: CursorState | null;
  perps: number[];
  withExt: (marketId: number) => boolean;
};

type RequestOf<K extends NextAdminAction> = Extract<
  NextAdminRequest,
  { action: K }
>;

/** Sends a step's instructions as the admin, once the dry run's checks passed. */
type Sender<R> = (
  ctx: AdminContext,
  request: R,
  admin: Keypair,
  instructions: TransactionInstruction[],
) => Promise<void>;

export type AdminStep<R> = {
  build: (ctx: AdminContext, request: R) => Promise<TransactionInstruction[]>;
  /** A line once what was sent reads back, or null until it does. */
  readBack: (ctx: AdminContext, request: R) => Promise<string | null>;
  /** Who signs it on Solana, when not the admin: it is shown and never sent from here. */
  signedOnSolanaBy?: "the program's upgrade authority" | "the inbox admin";
  send?: Sender<R>;
};

const namesOf = (gates: number) => gateNames(gates).join(", ") || "none";

async function accountData(
  on: Target,
  address: PublicKey,
  what: string,
  commitment?: Commitment,
) {
  const account = await on.rollup.getAccountInfo(address, commitment);
  if (account === null) {
    throw new Error(`${what} is not readable here. Nothing was sent.`);
  }
  return account.data;
}

const rootNow = async (ctx: AdminContext) =>
  accountData(ctx.on, ctx.addresses.root4, "The root record");

const paramsOf = async (
  ctx: AdminContext,
  marketId: number,
): Promise<MarketParams> =>
  decodeMarket(
    await accountData(
      ctx.on,
      ctx.on.instructions.addresses.market(marketId),
      `Market ${marketId}`,
    ),
  ).params;

const extOf = async (ctx: AdminContext, marketId: number) =>
  decodeMarketExt(
    await accountData(
      ctx.on,
      marketExtAddress(ctx.on.instructions.programId, marketId),
      `The extension of market ${marketId}`,
    ),
  );

const meterNow = async (ctx: AdminContext) =>
  decodeMeter(
    await accountData(
      ctx.on,
      new MeterInstructionsV4(ctx.on.instructions.programId).meter,
      "The meter",
    ),
  );

/** The ledger where the rollup serves it; a sealed one is null. */
async function ledgerSeats(ctx: AdminContext) {
  const ledger = await ctx.on.rollup.getAccountInfo(
    ctx.on.instructions.addresses.ledger,
  );
  return ledger === null
    ? null
    : decodeLedger(ledger.data, ctx.exchange.layout).seats;
}

/** Whether market `marketId` is missing, created but not finalised, or ready. */
export async function marketStanding(
  on: Target,
  marketId: number,
): Promise<"missing" | "unfinished" | "ready"> {
  const account = await on.rollup.getAccountInfo(
    on.instructions.addresses.market(marketId),
  );
  if (account === null) return "missing";
  return decodeMarket(account.data).header.ready ? "ready" : "unfinished";
}

/** Finishes a created market: finalised and restricted to paused in one transaction, so it is never active before its outside price check. */
export function finishingInstructions(
  programId: PublicKey,
  admin: PublicKey,
  marketId: number,
  withExt: boolean,
): TransactionInstruction[] {
  const next = new InstructionsV4(programId);
  return [
    next.finalizeMarket(admin, marketId),
    next.restrictMarket(admin, marketId, MARKET_STATUS.paused, withExt),
  ];
}

/**
 * Every perp market of `perps` against `settings`, and each group's loss against its
 * share of the insurance seat, as label and line pairs. A ledger the rollup does not
 * serve leaves the shares unread, and says so.
 */
async function sizingReport(
  ctx: AdminContext,
  settings: SizingSettings,
): Promise<[string, string][]> {
  const lines: [string, string][] = [];
  const losses: [bigint, bigint, bigint] = [0n, 0n, 0n];
  for (const id of ctx.perps) {
    const params = await paramsOf(ctx, id);
    const page = decodeRiskPage(
      await accountData(
        ctx.on,
        ctx.addresses.riskPageOf(id),
        `The risk page of ${id}`,
      ),
    );
    const row = page.rows[id % RISK_ROWS_PER_PAGE];
    if (row === null || row === undefined) continue;
    const group = groupOf(row.assetClass);
    const loss = exposureLoss(
      {
        group,
        mark: row.mark,
        openInterestCap: params.openInterestCap,
        liqPenaltyBps: params.liqPenaltyBps,
      },
      settings.gapBps[group],
    );
    losses[group] += loss;
    const used = marginUsedBps(params, settings.keeperSteps);
    lines.push([
      `market ${id}`,
      `${SIZING_GROUPS[group]}, mark ${row.mark}, cap ${params.openInterestCap} lots: a seat at maintenance uses ${used} of ${params.mmBps} bp over ${settings.keeperSteps} steps (${used < params.mmBps ? "fits" : "refused"}); a gap of ${settings.gapBps[group]} bp costs ${loss} atoms`,
    ]);
  }
  const seats = await ledgerSeats(ctx);
  const insurance = seats === null ? null : seats[INSURANCE_SEAT].collateral;
  SIZING_GROUPS.forEach((name, group) => {
    const loss = losses[group] ?? 0n;
    const allowance =
      insurance === null
        ? 0n
        : groupAllowance(settings, group, insurance > 0n ? insurance : 0n);
    lines.push([
      name,
      insurance === null
        ? `loses ${loss} atoms at its gap; the ledger is not served here, so its share of insurance is not read`
        : `loses ${loss} atoms at its gap against ${allowance} of insurance ${insurance}: ${loss <= allowance ? "fits" : "does not fit; lower its caps"}`,
    ]);
  });
  return lines;
}

/** The limits `update-market` writes: the market's own, with the figures given. */
async function limitsAfter(
  ctx: AdminContext,
  request: RequestOf<"update-market">,
) {
  const found = await paramsOf(ctx, request.marketId);
  const kept = limitsOf(found);
  return {
    found,
    kept,
    limits: {
      ...kept,
      openInterestCap: request.openInterestCap ?? kept.openInterestCap,
      positionCap: request.positionCap ?? kept.positionCap,
      maxPriceAge: request.maxPriceAge ?? kept.maxPriceAge,
      imBps: request.imBps ?? kept.imBps,
      mmBps: request.mmBps ?? kept.mmBps,
    },
  };
}

/** The USDC atoms `fund-insurance` moves: its whole USDC at the collateral's decimals. */
async function insuranceAtoms(ctx: AdminContext, usdc: bigint) {
  const token = collateralTokenOf(ctx.exchange);
  const { decimals } = await getMint(ctx.on.solana, token.mint);
  return { token, atoms: usdc * 10n ** BigInt(decimals) };
}

const inboxesOf = (ctx: AdminContext) =>
  new InboxInstructionsV4(ctx.on.instructions.programId);

/** The inbox on Solana at `commitment`, or null before it is set up. */
async function inboxNow(ctx: AdminContext, commitment?: Commitment) {
  const account = await ctx.on.solana.getAccountInfo(
    inboxesOf(ctx).inbox,
    commitment,
  );
  return account === null ? null : decodeInbox(account.data);
}

/** The inbox on Solana at `commitment`, refused before it is set up. */
async function inboxSetUp(ctx: AdminContext, commitment?: Commitment) {
  const found = await inboxNow(ctx, commitment);
  if (found === null) {
    throw new Error(
      "The inbox is not set up: ACTION=inbox-setup first. Nothing was sent.",
    );
  }
  return found;
}

/** The deposit cursor in the rollup at `commitment`, refused where there is none. */
async function cursorNow(
  ctx: AdminContext,
  commitment?: Commitment,
): Promise<CursorState> {
  const account = await ctx.on.rollup.getAccountInfo(
    inboxesOf(ctx).cursor,
    commitment,
  );
  if (account === null) {
    throw new Error(
      `The inbox cursor is not readable here${commitment ? ` at ${commitment} commitment` : ""}. Nothing was sent.`,
    );
  }
  return decodeCursor(account.data);
}

/** The cursor as a sweep is held to it: read at finalized commitment, or no sweep. */
const cursorFinalized = (ctx: AdminContext) => cursorNow(ctx, "finalized");

/** The claim book in the rollup at `commitment`, or null before it is created. */
async function claimBookNow(ctx: AdminContext, commitment?: Commitment) {
  const account = await ctx.on.rollup.getAccountInfo(
    inboxesOf(ctx).claimBook,
    commitment,
  );
  return account === null ? null : decodeClaimBook(account.data);
}

/** The slots a mark may spend: the book and the cursor read at one slot, against the inbox `found`. */
async function claimSlotsNow(ctx: AdminContext, found: InboxState) {
  const { book, cursor } = await readClaimBook(
    ctx.on.rollup,
    inboxesOf(ctx),
    "finalized",
  );
  return claimSlots(book, found.records, cursor.nextSeq);
}

/** How `depositor`'s view reads in the rollup at finalized commitment, its permission read where the view is sealed from this reader. */
async function viewRead(
  ctx: AdminContext,
  depositor: PublicKey,
): Promise<ViewRead> {
  const view = ctx.on.instructions.addresses.view(depositor);
  const account = await ctx.on.rollup.getAccountInfo(view, "finalized");
  const permitted =
    account === null &&
    (await ctx.on.rollup.getAccountInfo(
      permissionPdaFromAccount(view),
      "finalized",
    )) !== null;
  return viewReadOf(
    account,
    permitted,
    depositor,
    ctx.on.instructions.programId,
  );
}

/** Refuses to open the group wait where the program would, from every perp market's row at the rollup's clock. */
async function refuseGroupWait(
  ctx: AdminContext,
  request: RequestOf<"features">,
): Promise<void> {
  const opens = opensGroupWait(request, ctx.root.gates);
  if (!opens && (request.open & GROUP_WAIT) === 0) return;
  const refusal = groupWaitOpenRefusal(
    request,
    ctx.root.gates,
    await listedRows(ctx),
    lossSettingsOf(ctx.rootData).profitWait,
    BigInt(await clockOf(ctx.on.rollup)),
  );
  if (refusal) throw new Error(refusal);
}

const features: AdminStep<RequestOf<"features">> = {
  async build(ctx, request) {
    const gates = gatesAfter(ctx.root.gates, request);
    if (gates === ctx.root.gates) {
      throw new Error(
        `The gates are ${ctx.root.gates} (${namesOf(ctx.root.gates)}) already. Nothing was sent.`,
      );
    }
    const refusal = windDownOpenRefusal(
      request,
      lossSettingsOf(ctx.rootData).deadAfter,
    );
    if (refusal) throw new Error(refusal);
    await refuseGroupWait(ctx, request);
    shown(
      "gates",
      `${ctx.root.gates} (${namesOf(ctx.root.gates)}) to ${gates} (${namesOf(gates)})`,
    );
    const pages = opensGroupWait(request, ctx.root.gates)
      ? riskPagesOf(ctx.perps)
      : [];
    return [ctx.next.setFeatures(ctx.signer, gates, pages)];
  },
  async readBack(ctx, request) {
    const sent = gatesAfter(ctx.root.gates, request);
    const gates = decodeRoot4(await rootNow(ctx)).gates;
    return gates === sent ? `${gates} (${namesOf(gates)})` : null;
  },
};

/** The limits of a market `update-market` checks, a cap the market does not set read as 0. */
const checkedLimits = (from: MarketLimits): CheckedLimits => ({
  openInterestCap: from.openInterestCap ?? 0n,
  positionCap: from.positionCap ?? 0n,
  maxPriceAge: from.maxPriceAge,
  imBps: from.imBps,
  mmBps: from.mmBps,
});

/** The rise of maintenance market `marketId`'s extension records; none where the market has no extension. */
async function announcedRise(
  ctx: AdminContext,
  marketId: number,
): Promise<AnnouncedRise> {
  if (!ctx.withExt(marketId)) return { bps: 0, at: 0n };
  const { marginRiseBps, marginRiseAt } = await extOf(ctx, marketId);
  return { bps: marginRiseBps, at: marginRiseAt };
}

const updateMarket: AdminStep<RequestOf<"update-market">> = {
  async build(ctx, request) {
    const { found, kept, limits } = await limitsAfter(ctx, request);
    const refusal = limitsRefusal(
      checkedLimits(kept),
      checkedLimits(limits),
      {
        status: found.status,
        exchangePaused: ctx.exchange.paused,
        withExt: ctx.withExt(request.marketId),
      },
      overrideRequested(process.env),
    );
    if (refusal) throw new Error(`${refusal} Nothing was sent.`);
    shown(
      "limits",
      `market ${request.marketId}: open interest cap ${kept.openInterestCap} to ${limits.openInterestCap}, position cap ${kept.positionCap} to ${limits.positionCap}, max price age ${kept.maxPriceAge} to ${limits.maxPriceAge}, initial margin ${kept.imBps} to ${limits.imBps} bp, maintenance margin ${kept.mmBps} to ${limits.mmBps} bp`,
    );
    const rise = riseLine(
      kept.mmBps,
      limits.mmBps,
      await announcedRise(ctx, request.marketId),
    );
    if (rise) shown("this send", rise);
    return [
      ctx.next.updateMarket(
        ctx.signer,
        request.marketId,
        limits,
        ctx.withExt(request.marketId),
        (ctx.root.gates & SIZING) === 0 ? undefined : riskPagesOf(ctx.perps),
      ),
    ];
  },
  async readBack(ctx, request) {
    const { kept: read, limits } = await limitsAfter(ctx, request);
    const announced = await announcedRise(ctx, request.marketId);
    const outcome = updateReadsBack(
      checkedLimits(limits),
      checkedLimits(read),
      announced,
      BigInt(await clockOf(ctx.on.rollup)),
    );
    if (outcome === "announced") {
      return `market ${request.marketId}: maintenance ${announced.bps} bp announced at ${rollupTime(announced.at)}, its limits unchanged (maintenance ${read.mmBps} bp); send the same line again a full day later, a day in which neither the exchange nor the market is paused, to apply it`;
    }
    return outcome === "written"
      ? `market ${request.marketId}: open interest cap ${read.openInterestCap}, position cap ${read.positionCap}, max price age ${read.maxPriceAge} s, margins ${read.imBps} and ${read.mmBps} bp`
      : null;
  },
};

/** Every perp market's risk row the risk pages hold, by market id. */
async function perpRows(ctx: AdminContext): Promise<Map<number, RiskRow>> {
  const rows = new Map<number, RiskRow>();
  for (const id of ctx.perps) {
    const page = decodeRiskPage(
      await accountData(
        ctx.on,
        ctx.addresses.riskPageOf(id),
        `The risk page of ${id}`,
      ),
    );
    const row = page.rows[id % RISK_ROWS_PER_PAGE];
    if (row !== null && row !== undefined) rows.set(id, row);
  }
  return rows;
}

/**
 * The lots insurance covers on market `marketId` at `mark`: once the sizing
 * bit is set, the largest cap its group's share of insurance leaves after
 * every other market of the group (`largestCap`), as the program sizes them;
 * before it, the launch's cover from the same insurance (`lotsCovered`).
 */
function coveredLots(
  ctx: AdminContext,
  rows: Map<number, RiskRow>,
  marketId: number,
  found: MarketParams,
  mark: bigint,
  insurance: bigint,
): bigint {
  if ((ctx.root.gates & SIZING) === 0) {
    return lotsCovered({ insurance }, mark, found);
  }
  const own = rows.get(marketId);
  if (own === undefined) {
    throw new Error(
      `The risk row of market ${marketId} is not readable here, so its cover could not be sized. Nothing was sent.`,
    );
  }
  const settings = sizingOf(ctx.rootData);
  const group = groupOf(own.assetClass);
  let others = 0n;
  for (const [id, row] of rows) {
    if (id === marketId || groupOf(row.assetClass) !== group) continue;
    others += exposureLoss({ ...row, group }, settings.gapBps[group]);
  }
  return largestCap(
    settings,
    group,
    insurance,
    others,
    mark,
    found.liqPenaltyBps,
  );
}

/**
 * What the sources that answered give as the outside price: the reference in
 * quote atoms per lot, or why they give none (too few answered, or those that
 * did do not agree).
 */
function sourcesAnswer(
  quotes: Pick<Quote, "atoms" | "timed">[],
): { atoms: bigint } | { why: string } {
  try {
    return { atoms: referenceOf(quotes) };
  } catch (error) {
    return { why: error instanceof Error ? error.message : String(error) };
  }
}

/**
 * The resume's outside price in quote atoms per `lot`: the reference of the
 * market's public sources, fetched now. The operator's override is taken only
 * where they give none, and is printed first on its own line. No price from
 * the sources and no override is refused, naming the market and the override.
 */
async function outsidePrice(
  request: RequestOf<"market-status">,
  lot: Lot,
): Promise<bigint> {
  const reference = resumeReference(request.referenceOverride ?? null);
  const symbol =
    LAUNCH_MARKETS.find(({ id }) => id === request.marketId)?.symbol ?? "";
  const answered = await gatherQuotes(referenceSources(lot, fetch, symbol));
  const { quotes, skipped } = answered;
  for (const { name, atoms, note } of quotes) {
    console.error(
      `reference source ${name}: ${atoms} quote atoms per lot${note ? ` (${note})` : ""}`,
    );
  }
  for (const { name, why } of skipped) {
    console.error(`reference source ${name} skipped: ${why}`);
  }
  const answer = sourcesAnswer(quotes);
  if (reference.from === "override") {
    const refusal = overrideRefusal(request.marketId, symbol, answer);
    if (refusal !== null) throw new Error(refusal);
    const atoms = atomsPerLot(reference.price, lot);
    shown(
      "OVERRIDE",
      `the outside price is REFERENCE=${process.env.REFERENCE} USD, ${atoms} quote atoms a lot, typed by the operator and not fetched, because the public sources gave none (${"why" in answer ? answer.why : ""}): check it on two public exchanges before APPLY=yes`,
    );
    return atoms;
  }
  if (!("atoms" in answer)) {
    throw new Error(
      `Market ${request.marketId} (${symbol}) has no outside price from its public sources: ${answer.why} (each source skipped is listed above). Read the price in USD of one whole base token on two public exchanges now, and give it as REFERENCE=<it> REFERENCE_OVERRIDE=yes. Nothing was sent.`,
    );
  }
  const median = answer.atoms;
  shown(
    "outside price",
    `${median} quote atoms a lot, the median of ${quotes.map(({ name }) => name).join(", ")}`,
  );
  return median;
}

/**
 * The resume's checks, the mark check's own: the outside price, the mark's
 * age and health, the USDC guard, any recorded shortfall, the cover insurance
 * gives the open interest cap, the upgrade authority and the keeper, printed
 * as they are read; refused unless the verdict says a resume is safe.
 */
async function resumeChecked(
  ctx: AdminContext,
  request: RequestOf<"market-status">,
  found: MarketParams,
) {
  if (request.status !== "active") return;
  const { on } = ctx;
  const unready = readinessRefusal(
    request.marketId,
    ctx.withExt(request.marketId),
    ctx.root.heapCapacities[request.marketId] ?? 0,
  );
  if (unready) throw new Error(`${unready} Nothing was sent.`);
  const feed = decodePriceFeed(
    await accountData(
      on,
      on.instructions.addresses.priceFeed(request.marketId),
      `The price of market ${request.marketId}`,
    ),
  );
  const mark = feed.price;
  const reference = await outsidePrice(request, {
    baseLot: found.baseLot,
    baseDecimals: feed.binding.baseDecimals,
    quoteDecimals: feed.binding.quoteDecimals,
  });
  const recorded = recordedKeeperDeposit(on);
  const keeper = await keeperChecked(on, recorded !== undefined);
  const insurance = await insuranceNow(
    on,
    keeperDepositFor(recorded, keeper.collateral),
  );
  const rows = await perpRows(ctx);
  const shortfall = [...rows.values()].reduce(
    (most, row) =>
      row.uncoveredShortfall > most ? row.uncoveredShortfall : most,
    0n,
  );
  const clock = await clockOf(on.rollup);
  const { upgradeAuthority } = await deployedProgram(on);
  const facts: ResumeFacts = {
    mark,
    ageSeconds: BigInt(clock) - feed.publishTime,
    maxPriceAge: found.maxPriceAge,
    oracleHealth: found.oracleHealth,
    guardPasses: quotePasses(ctx.exchange, clock),
    shortfall,
    covered: coveredLots(ctx, rows, request.marketId, found, mark, insurance),
    openInterestCap: found.openInterestCap,
    adminUpgrades:
      on.mainnet && (upgradeAuthority?.equals(ctx.exchange.admin) ?? false),
    keeperWhy:
      keeper.why ??
      keeperFloorRefusal({
        collateral: keeper.collateral,
        positionCap: found.positionCap,
        mark,
        imBps: found.imBps,
      }),
  };
  shown(
    "mark",
    `market ${request.marketId}: ${mark} quote atoms a lot, ${mark > 0n ? `${gapBps(mark, reference)} bp from the outside price` : "no mark"}, ${facts.ageSeconds} s old of ${facts.maxPriceAge} s, health ${facts.oracleHealth === ORACLE_HEALTH.healthy ? "healthy" : "NOT healthy"}`,
  );
  shown("USDC guard", facts.guardPasses ? "passing" : "NOT passing");
  shown("shortfall", `${shortfall} atoms at most on any perp market`);
  shown(
    "cover",
    `${facts.covered} lots at this mark from ${insurance} atoms of insurance, against an open interest cap of ${facts.openInterestCap}`,
  );
  shown(
    "keeper",
    `${keeper.collateral === null ? "no seat read" : `${keeper.collateral} atoms collateral`}; ${facts.keeperWhy === null ? "funded and running" : "NOT ready"}`,
  );
  const refusal = resumeCheckRefusal(facts, reference);
  if (refusal) {
    throw new Error(
      `Market ${request.marketId} is not resumed: ${refusal}. Nothing was sent.`,
    );
  }
}

const marketStatus: AdminStep<RequestOf<"market-status">> = {
  async build(ctx, request) {
    const found = await paramsOf(ctx, request.marketId);
    if (found.status === statusCode(request.status)) {
      throw new Error(
        `Market ${request.marketId} already has the status ${request.status}. Nothing was sent.`,
      );
    }
    await resumeChecked(ctx, request, found);
    shown("status", `market ${request.marketId} to ${request.status}`);
    return [
      request.status === "active"
        ? ctx.next.resumeMarket(
            ctx.signer,
            request.marketId,
            riskPagesOf([...ctx.perps, request.marketId]),
            ctx.withExt(request.marketId),
          )
        : ctx.next.restrictMarket(
            ctx.signer,
            request.marketId,
            statusCode(request.status),
            ctx.withExt(request.marketId),
          ),
    ];
  },
  async readBack(ctx, request) {
    const { status } = await paramsOf(ctx, request.marketId);
    return status === statusCode(request.status)
      ? `market ${request.marketId} ${request.status}`
      : null;
  },
};

const createMarket: AdminStep<RequestOf<"create-market">> = {
  async build(ctx, request) {
    const standing = await marketStanding(ctx.on, request.marketId);
    if (standing === "ready") {
      throw new Error(
        `Market ${request.marketId} exists already and is finalised. Nothing was sent.`,
      );
    }
    if (standing === "unfinished") {
      shown(
        "market",
        `market ${request.marketId} was created by a run that stopped before finalising it: its book and tape are grown to full size, and it is finalised and restricted to paused, with nothing created again`,
      );
      return finishingInstructions(
        ctx.on.instructions.programId,
        ctx.signer,
        request.marketId,
        false,
      );
    }
    const market = LAUNCH_MARKETS.find(({ id }) => id === request.marketId);
    if (!market) throw new Error("Not a launch market. Nothing was sent.");
    refuseDeadAfter(lossSettingsOf(ctx.rootData).deadAfter, [
      market.assetClass,
    ]);
    const base = limitsOf(await paramsOf(ctx, 0));
    shown(
      "market",
      `${market.symbol}-PERP at id ${market.id}, feed ${market.feedAccount}, open interest cap ${request.openInterestCap} lots; its book and tape are grown after, and it is finalised and restricted to paused in one transaction, so it opens only by a resume with its outside price check`,
    );
    return [
      ctx.next.createMarket(
        ctx.signer,
        market.id,
        launchMarketSettings(
          market,
          launchLimits(market, base, request.openInterestCap),
        ),
        market.decimals,
      ),
    ];
  },
  async send(ctx, request, admin, instructions) {
    const connection = await sendingWith(ctx, admin);
    const id = request.marketId;
    if ((await marketStanding(ctx.on, id)) === "missing") {
      await simulatedAndSent(connection, instructions, admin, request.action);
    }
    const programId = ctx.on.instructions.programId;
    const addresses = ctx.on.instructions.addresses;
    await growToFullSize(
      connection,
      admin,
      GROW_KIND.book,
      id,
      addresses.book(id),
      ACCOUNT_LEN.book,
      programId,
    );
    await growToFullSize(
      connection,
      admin,
      GROW_KIND.tape,
      id,
      addresses.tape(id),
      ACCOUNT_LEN.tape,
      programId,
    );
    shown(
      "finalize, paused",
      await send(
        connection,
        finishingInstructions(programId, admin.publicKey, id, false),
        admin,
      ),
    );
  },
  async readBack(ctx, request) {
    const account = await ctx.on.rollup.getAccountInfo(
      ctx.on.instructions.addresses.market(request.marketId),
    );
    if (account === null) return null;
    const market = decodeMarket(account.data);
    return market.header.ready && market.params.status === MARKET_STATUS.paused
      ? `market ${request.marketId} finalised and paused`
      : null;
  },
};

const heap: AdminStep<RequestOf<"heap">> = {
  async build(ctx, request) {
    const found = await ctx.on.rollup.getAccountInfo(
      ctx.addresses.heap(request.marketId),
    );
    shown(
      "heap",
      found === null
        ? `market ${request.marketId} has none: creating it`
        : `market ${request.marketId}: growing it from ${ctx.root.heapCapacities[request.marketId] ?? 0} entries`,
    );
    return [
      found === null
        ? ctx.next.addHeap(ctx.signer, request.marketId)
        : ctx.next.growHeap(ctx.signer, request.marketId),
    ];
  },
  async readBack(ctx, request) {
    const before = ctx.root.heapCapacities[request.marketId] ?? 0;
    const after =
      decodeRoot4(await rootNow(ctx)).heapCapacities[request.marketId] ?? 0;
    return after > before
      ? `market ${request.marketId}: ${after} entries`
      : null;
  },
};

const marketExt: AdminStep<RequestOf<"market-ext">> = {
  async build(ctx, request) {
    const market = LAUNCH_MARKETS.find(({ id }) => id === request.marketId);
    if (!market) throw new Error("Not a launch market. Nothing was sent.");
    if (ctx.withExt(market.id)) {
      throw new Error(
        `Market ${market.id} has its extension already. Nothing was sent.`,
      );
    }
    shown(
      "extension",
      `${market.symbol}-PERP at id ${market.id} with the launch's funding settings for its class`,
    );
    return [
      ctx.next.attachMarketExt(
        ctx.signer,
        market.id,
        launchExtSettings(market.assetClass),
        POOL_PAGE_NUMBERS,
      ),
    ];
  },
  async readBack(ctx, request) {
    return marketsWithExt(await rootNow(ctx)).includes(request.marketId)
      ? `market ${request.marketId} has its extension`
      : null;
  },
};

const custodyCap: AdminStep<RequestOf<"custody-cap">> = {
  async build(ctx, request) {
    const meters = new MeterInstructionsV4(ctx.on.instructions.programId);
    const stage = request.stage ?? (await meterNow(ctx)).stage;
    shown("cap", `${request.cap} atoms at stage ${stage}`);
    const token = ctx.exchange.tokens[ctx.exchange.collateralToken];
    return [
      meters.setCustodyCap(
        ctx.signer,
        { mint: token.mint, custodyNonce: token.custodyNonce },
        request.cap,
        stage,
      ),
    ];
  },
  async readBack(ctx, request) {
    const { cap, stage } = await meterNow(ctx);
    return cap === request.cap ? `${cap} atoms at stage ${stage}` : null;
  },
};

const inboxSkip: AdminStep<RequestOf<"inbox-skip">> = {
  async build(ctx, request) {
    for (const line of INBOX_SKIP_WARNING) shown("warning", line);
    const refusal = inboxSkipRefusal(ctx.cursor);
    if (refusal) throw new Error(`${refusal} Nothing was sent.`);
    shown(
      "skip",
      `the cursor at record ${ctx.cursor?.nextSeq}, the route closed: the stuck record of ${request.depositor}`,
    );
    return [
      inboxesOf(ctx).inboxSkip(ctx.signer, new PublicKey(request.depositor)),
    ];
  },
  async readBack(ctx, request) {
    const before = ctx.cursor?.nextSeq ?? 0n;
    const { nextSeq } = await cursorNow(ctx);
    if (nextSeq <= before) return null;
    const book = await claimBookNow(ctx);
    const held = book && claimOf(book, new PublicKey(request.depositor));
    if (held) {
      shown(
        "claim book",
        `${request.depositor}'s entry holds ${held.amount} atoms`,
      );
    }
    const claim = await ctx.on.rollup.getAccountInfo(
      inboxesOf(ctx).depositClaim(new PublicKey(request.depositor)),
    );
    return `the cursor moved from record ${before} to ${nextSeq}${claim === null ? "" : `; ${request.depositor}'s claim holds ${decodeDepositClaim(claim.data).amount} atoms`}`;
  },
};

const sizing: AdminStep<RequestOf<"sizing">> = {
  async build(ctx, request) {
    for (const [label, line] of await sizingReport(ctx, request.settings)) {
      shown(label, line);
    }
    return [ctx.next.setSizing(ctx.signer, request.settings)];
  },
  async readBack(ctx, request) {
    const read = sizingOf(await rootNow(ctx));
    return JSON.stringify(read) === JSON.stringify(request.settings)
      ? `keeper steps ${read.keeperSteps}, gaps ${read.gapBps.join(", ")} bp, shares ${read.shareBps.join(", ")} bp`
      : null;
  },
};

/** Refuses a dead-feed age too long for a market of one of `assetClasses`. */
function refuseDeadAfter(deadAfter: number, assetClasses: number[]): void {
  const refusal = deadAfterRefusal(deadAfter, schedulesOf(assetClasses));
  if (refusal) throw new Error(refusal);
}

/** Every listed perp market with its risk row. */
async function listedRows(ctx: AdminContext) {
  const markets: { marketId: number; row: RiskRow }[] = [];
  for (const id of ctx.perps) {
    const { rows } = decodeRiskPage(
      await accountData(
        ctx.on,
        ctx.addresses.riskPageOf(id),
        `The risk page of ${id}`,
      ),
    );
    const row = rows[id % RISK_ROWS_PER_PAGE];
    if (row) markets.push({ marketId: id, row });
  }
  return markets;
}

const lossSettings: AdminStep<RequestOf<"loss-settings">> = {
  async build(ctx, request) {
    const classes = (await listedRows(ctx)).map(({ row }) => row.assetClass);
    refuseDeadAfter(request.settings.deadAfter, classes);
    const before = lossSettingsOf(ctx.rootData);
    shown(
      "loss settings",
      `profit wait ${before.profitWait} s to ${request.settings.profitWait} s, dead after ${before.deadAfter} s to ${request.settings.deadAfter} s`,
    );
    return [
      ctx.next.setLossSettings(
        ctx.signer,
        request.settings.profitWait,
        request.settings.deadAfter,
      ),
    ];
  },
  async readBack(ctx, request) {
    const read = lossSettingsOf(await rootNow(ctx));
    return read.profitWait === request.settings.profitWait &&
      read.deadAfter === request.settings.deadAfter
      ? `profit wait ${read.profitWait} s, dead after ${read.deadAfter} s`
      : null;
  },
};

const insuranceSpent: AdminStep<RequestOf<"insurance-spent">> = {
  async build(ctx, request) {
    shown("insurance spent", `market ${request.marketId} back to zero`);
    return [ctx.next.clearInsuranceSpent(ctx.signer, request.marketId)];
  },
  async readBack(ctx, request) {
    const row = decodeRiskPage(
      await accountData(
        ctx.on,
        ctx.addresses.riskPageOf(request.marketId),
        `The risk page of ${request.marketId}`,
      ),
    ).rows[request.marketId % RISK_ROWS_PER_PAGE];
    return row?.insuranceSpent === 0n ? `market ${request.marketId}: 0` : null;
  },
};

const sessionAuthority: AdminStep<RequestOf<"session-authority">> = {
  async build(ctx, request) {
    shown("session authority", request.authority);
    return [
      ctx.next.setSessionAuthority(
        ctx.signer,
        new PublicKey(request.authority),
      ),
    ];
  },
  async readBack(ctx, request) {
    const read = sessionAuthorityOf(await rootNow(ctx));
    return read?.toBase58() === request.authority ? request.authority : null;
  },
};

const marketAccess: AdminStep<RequestOf<"market-access">> = {
  async build(ctx, request) {
    shown(
      "access",
      `market ${request.marketId}: makers ${request.makersListed ? "listed" : "open"}, takers ${request.takersListed ? "listed" : "open"}`,
    );
    return [
      ctx.next.setMarketAccess(ctx.signer, request.marketId, {
        makersListed: request.makersListed,
        takersListed: request.takersListed,
      }),
    ];
  },
  async readBack(ctx, request) {
    const { access } = await paramsOf(ctx, request.marketId);
    const makers = (access & MARKET_ACCESS.makersListed) !== 0;
    const takers = (access & MARKET_ACCESS.takersListed) !== 0;
    return makers === request.makersListed && takers === request.takersListed
      ? `market ${request.marketId}: makers ${makers ? "listed" : "open"}, takers ${takers ? "listed" : "open"}`
      : null;
  },
};

const seatAccess: AdminStep<RequestOf<"seat-access">> = {
  async build(ctx, request) {
    shown(
      "access",
      `the seat of ${request.owner}: taker list ${request.takerMarkets.toString(2)}, ${request.blocked ? "blocked" : "not blocked"}; its maker list is kept, so no order is cancelled`,
    );
    return [
      ctx.next.setSeatAccess(
        ctx.signer,
        new PublicKey(request.owner),
        request.takerMarkets,
        request.blocked,
        ctx.root.homePages === 0 ? undefined : POOL_PAGE_NUMBERS,
      ),
    ];
  },
  async readBack(ctx, request) {
    const seats = await ledgerSeats(ctx);
    if (seats === null) {
      return "the ledger is sealed here, so the lists are not read back: the owner's view shows them";
    }
    const seat = seats.find(({ owner }) => owner.toBase58() === request.owner);
    return seat !== undefined &&
      seat.takerMarkets === request.takerMarkets &&
      seat.blocked === request.blocked
      ? `the seat of ${request.owner}: taker list ${seat.takerMarkets.toString(2)}, ${seat.blocked ? "blocked" : "not blocked"}`
      : null;
  },
};

const fundInsurance: AdminStep<RequestOf<"fund-insurance">> = {
  async build(ctx, request) {
    const { token, atoms } = await insuranceAtoms(ctx, request.usdc);
    shown(
      "insurance",
      `${request.usdc} USDC (${atoms} atoms) from the admin's USDC into the insurance seat; USDC the admin holds on Solana is moved into the rollup first`,
    );
    return [
      ctx.next.fundInsurance(
        ctx.signer,
        getAssociatedTokenAddressSync(token.mint, ctx.signer, true),
        token,
        atoms,
      ),
    ];
  },
  async send(ctx, request, admin, instructions) {
    const { token, atoms } = await insuranceAtoms(ctx, request.usdc);
    const deposits = await depositingAs(ctx.on, admin);
    await heldInRollup(
      ctx.on.solana,
      deposits,
      admin,
      token.mint,
      atoms,
      ctx.on.validator,
      token.custodyVisibility,
    );
    await simulatedAndSent(deposits, instructions, admin, request.action);
  },
  async readBack(ctx, request) {
    const { atoms } = await insuranceAtoms(ctx, request.usdc);
    const seats = await ledgerSeats(ctx);
    if (seats !== null) {
      return `the insurance seat holds ${seats[INSURANCE_SEAT].collateral} atoms`;
    }
    const before = ctx.meter?.inflowTotal ?? 0n;
    const { inflowTotal } = await meterNow(ctx);
    return inflowTotal - before >= atoms
      ? `the meter booked ${inflowTotal - before} atoms in; the insurance seat is sealed here`
      : null;
  },
};

const sharedBudget: AdminStep<RequestOf<"shared-budget">> = {
  async build(ctx, request) {
    shown(
      "house seat",
      `seat ${request.seat}: a shared budget of orders of at most ${request.showCap} atoms of notional each, and the house seat the funding clocks count${ctx.root.houseSeat === null ? "" : ` (now seat ${ctx.root.houseSeat})`}`,
    );
    return [
      new VaultInstructionsV4(ctx.on.instructions.programId).enableSharedBudget(
        ctx.signer,
        request.seat,
        request.showCap,
      ),
    ];
  },
  async readBack(ctx, request) {
    const { houseSeat } = decodeRoot4(await rootNow(ctx));
    return houseSeat === request.seat
      ? `seat ${houseSeat} is the house seat`
      : null;
  },
};

const vaultsOf = (ctx: AdminContext) =>
  new VaultInstructionsV4(ctx.on.instructions.programId);

/** The vault in the rollup, or null before it is created. */
async function vaultNow(ctx: AdminContext) {
  const account = await ctx.on.rollup.getAccountInfo(vaultsOf(ctx).vault);
  return account === null ? null : decodeVault(account.data);
}

async function vaultCreated(ctx: AdminContext) {
  const found = await vaultNow(ctx);
  if (found === null) {
    throw new Error(
      "There is no vault: ACTION=vault-init first. Nothing was sent.",
    );
  }
  return found;
}

const doorName = (mode: number) =>
  mode === VAULT_MODE.allowlist ? "allowlist" : "closed";

const botName = (key: PublicKey) =>
  key.equals(PublicKey.default) ? "no bot key" : `bot key ${key.toBase58()}`;

const vaultInit: AdminStep<RequestOf<"vault-init">> = {
  async build(ctx, request) {
    if ((ctx.root.gates & VAULT) === 0) {
      throw new Error(
        "The vault gate is closed: ACTION=features OPEN=vault first. Nothing was sent.",
      );
    }
    if (ctx.exchange.paused) {
      throw new Error(
        "The exchange is paused, and no vault is created then: unpause first. Nothing was sent.",
      );
    }
    if ((await vaultNow(ctx)) !== null) {
      throw new Error("The vault exists already. Nothing was sent.");
    }
    const { limits } = request;
    shown(
      "vault",
      `created closed: total cap ${limits.capTotal}, holder cap ${limits.capHolder}, smallest deposit ${limits.minDeposit}, floor ${limits.floor} atoms, epoch ${limits.epochSeconds} s, impairment grace ${limits.impairGrace} s, mark age ${limits.markAge} s`,
    );
    return [vaultsOf(ctx).init(ctx.signer, limits)];
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    if (found === null || !found.ready) return null;
    return hasLimits(found, request.limits)
      ? `the vault is created, its door ${doorName(found.mode)}, with the limits sent`
      : null;
  },
};

const hasLimits = (found: VaultState, limits: VaultLimits) =>
  (Object.keys(limits) as (keyof VaultLimits)[]).every(
    (limit) => found[limit] === limits[limit],
  );

const vaultAllow: AdminStep<RequestOf<"vault-allow">> = {
  async build(ctx, request) {
    const found = await vaultCreated(ctx);
    const owner = new PublicKey(request.owner);
    const entry = vaultEntryOf(found, owner);
    if ((entry?.allowed ?? false) === request.allowed) {
      throw new Error(
        `${request.owner} is ${request.allowed ? "allowed" : "not allowed"} already. Nothing was sent.`,
      );
    }
    if (entry === undefined && found.holders.length >= VAULT_HOLDERS) {
      throw new Error(
        `The vault's holder table is full, all ${VAULT_HOLDERS} entries in use. Nothing was sent.`,
      );
    }
    shown(
      "vault holder",
      `${request.owner}: ${request.allowed ? "may request deposits" : "may request no more deposits; its shares, requests and claim stay"}`,
    );
    return [vaultsOf(ctx).allow(ctx.signer, owner, request.allowed)];
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    if (found === null) return null;
    const entry = vaultEntryOf(found, new PublicKey(request.owner));
    return (entry?.allowed ?? false) === request.allowed
      ? `${request.owner} is ${request.allowed ? "allowed" : "not allowed"}`
      : null;
  },
};

const vaultLimits: AdminStep<RequestOf<"vault-limits">> = {
  async build(ctx, request) {
    const found = await vaultCreated(ctx);
    if (hasLimits(found, request.limits)) {
      throw new Error("The vault has those limits already. Nothing was sent.");
    }
    for (const limit of Object.keys(request.limits) as (keyof VaultLimits)[]) {
      shown(`vault ${limit}`, `${found[limit]} to ${request.limits[limit]}`);
    }
    return [vaultsOf(ctx).setLimits(ctx.signer, request.limits)];
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    return found !== null && hasLimits(found, request.limits)
      ? "the vault has the limits sent"
      : null;
  },
};

/** Refuses a funder's seat that is not its own or holds too little, where the ledger is readable here; the program's own checks run in the simulation. */
async function funderSeatChecked(
  ctx: AdminContext,
  request: RequestOf<"vault-bootstrap">,
) {
  const seats = await ledgerSeats(ctx);
  if (seats === null) return;
  const seat = seats[request.funderSeat];
  if (seat?.owner.toBase58() !== request.funder) {
    throw new Error(
      `Seat ${request.funderSeat} is not the funder's. Nothing was sent.`,
    );
  }
  if (seat.collateral < request.bootEquity) {
    throw new Error(
      `Seat ${request.funderSeat} holds ${seat.collateral} atoms, below BOOT_EQUITY ${request.bootEquity}. Nothing was sent.`,
    );
  }
}

const vaultBootstrap: AdminStep<RequestOf<"vault-bootstrap">> = {
  async build(ctx, request) {
    if ((ctx.root.gates & CORE4) === 0) {
      throw new Error("The core switch is closed. Nothing was sent.");
    }
    if (ctx.exchange.paused) {
      throw new Error(
        "The exchange is paused, and no money comes into the vault then: unpause first. Nothing was sent.",
      );
    }
    const found = await vaultCreated(ctx);
    if (found.totalShares !== 0n) {
      throw new Error("The vault is bootstrapped already. Nothing was sent.");
    }
    if (
      request.funderSeat === found.seat ||
      request.funderSeat === found.escrowSeat
    ) {
      throw new Error(
        `Seat ${request.funderSeat} is one of the vault's own, which pays for no bootstrap. Nothing was sent.`,
      );
    }
    if (request.bootEquity < found.floor) {
      throw new Error(
        `BOOT_EQUITY ${request.bootEquity} is below the vault's floor ${found.floor}. Nothing was sent.`,
      );
    }
    if (request.bootLocked > found.shareMax) {
      throw new Error(
        `BOOT_LOCKED ${request.bootLocked} is above the vault's most shares ${found.shareMax}. Nothing was sent.`,
      );
    }
    await funderSeatChecked(ctx, request);
    shown(
      "vault bootstrap",
      `${request.bootEquity} atoms from seat ${request.funderSeat} of ${request.funder} for ${request.bootLocked} shares, locked for ever: nothing redeems them`,
    );
    return [
      vaultsOf(ctx).bootstrap(
        ctx.signer,
        new PublicKey(request.funder),
        request.funderSeat,
        request.bootEquity,
        request.bootLocked,
        {
          riskPages: riskPagesOf(ctx.perps),
          poolPages: ctx.root.homePages === 0 ? undefined : POOL_PAGE_NUMBERS,
        },
      ),
    ];
  },
  async send(ctx, request, admin, instructions) {
    const funder = heldKey(request.funderKeyFile ?? "");
    if (funder.publicKey.toBase58() !== request.funder) {
      throw new Error(
        `FUNDER_KEY holds the key of ${funder.publicKey.toBase58()}, not FUNDER ${request.funder}. Nothing was sent.`,
      );
    }
    await simulatedAndSent(
      await sendingAs(ctx.on, admin),
      instructions,
      admin,
      request.action,
      [funder],
    );
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    return found?.lockedShares === request.bootLocked
      ? `the vault holds ${found.lockedShares} locked shares`
      : null;
  },
};

const vaultMode: AdminStep<RequestOf<"vault-mode">> = {
  async build(ctx, request) {
    const { mode } = await vaultCreated(ctx);
    if (mode === request.mode) {
      throw new Error(
        `The vault's door is ${doorName(mode)} already. Nothing was sent.`,
      );
    }
    shown("vault door", `${doorName(mode)} to ${doorName(request.mode)}`);
    return [vaultsOf(ctx).setMode(ctx.signer, request.mode)];
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    return found?.mode === request.mode
      ? `the vault's door is ${doorName(found.mode)}`
      : null;
  },
};

const botKeyOf = (key: string | null) =>
  key === null ? PublicKey.default : new PublicKey(key);

const vaultBot: AdminStep<RequestOf<"vault-bot">> = {
  async build(ctx, request) {
    const { botKey } = await vaultCreated(ctx);
    const key = botKeyOf(request.key);
    if (botKey.equals(key)) {
      throw new Error(
        `The vault has ${botName(botKey)} already. Nothing was sent.`,
      );
    }
    shown("vault bot", `${botName(botKey)} to ${botName(key)}`);
    return [vaultsOf(ctx).setBot(ctx.signer, key)];
  },
  async readBack(ctx, request) {
    const found = await vaultNow(ctx);
    return found?.botKey.equals(botKeyOf(request.key))
      ? `the vault has ${botName(found.botKey)}`
      : null;
  },
};

/** The inbox's admin is the upgrade authority that set it up, and it signs on Solana. */
async function upgradeAuthority(ctx: AdminContext): Promise<PublicKey> {
  const { upgradeAuthority } = await deployedProgram(ctx.on);
  if (upgradeAuthority === null) {
    throw new Error(
      "The program has no upgrade authority, so the inbox cannot be set up. Nothing was sent.",
    );
  }
  return upgradeAuthority;
}

const inboxSetup: AdminStep<RequestOf<"inbox-setup">> = {
  signedOnSolanaBy: "the program's upgrade authority",
  async build(ctx, request) {
    const inboxes = inboxesOf(ctx);
    if ((await inboxNow(ctx)) !== null) {
      throw new Error("The inbox is set up already. Nothing was sent.");
    }
    const authority = await upgradeAuthority(ctx);
    const { mint } = collateralTokenOf(ctx.exchange);
    shown(
      "inbox",
      `set up closed by the upgrade authority ${authority.toBase58()}, for USDC deposits of at least ${request.minDeposit} atoms, swept to ${request.sweepTo}`,
    );
    return [
      createAssociatedTokenAccountIdempotentInstruction(
        authority,
        inboxes.depositVault(mint),
        inboxes.depositAuthority,
        mint,
      ),
      inboxes.initInbox(
        authority,
        mint,
        new PublicKey(request.sweepTo),
        request.minDeposit,
      ),
    ];
  },
  async readBack(ctx, request) {
    const inbox = await inboxNow(ctx);
    return inbox !== null &&
      inbox.ready &&
      inbox.minDeposit === request.minDeposit
      ? `set up ${inbox.open ? "open" : "closed"}, at least ${inbox.minDeposit} atoms, admin ${inbox.admin.toBase58()}`
      : null;
  },
};

const inbox: AdminStep<RequestOf<"inbox">> = {
  signedOnSolanaBy: "the inbox admin",
  async build(ctx, request) {
    const found = await inboxSetUp(ctx);
    const unready = request.open
      ? claimBookRefusal(INBOX_MODE.readsInbox, await claimBookNow(ctx))
      : null;
    if (unready) throw new Error(`${unready} Nothing was sent.`);
    shown(
      "inbox",
      `${found.open ? "open" : "closed"} to ${request.open ? "open" : "closed"}, smallest deposit ${found.minDeposit} to ${request.minDeposit} atoms, signed by its admin ${found.admin.toBase58()}`,
    );
    return [
      inboxesOf(ctx).configureInbox(
        found.admin,
        request.open,
        request.minDeposit,
      ),
    ];
  },
  async readBack(ctx, request) {
    const found = await inboxNow(ctx);
    return found !== null &&
      found.open === request.open &&
      found.minDeposit === request.minDeposit
      ? `${found.open ? "open" : "closed"}, at least ${found.minDeposit} atoms`
      : null;
  },
};

const inboxMark: AdminStep<RequestOf<"inbox-mark">> = {
  signedOnSolanaBy: "the inbox admin",
  async build(ctx, request) {
    const found = await inboxSetUp(ctx, "finalized");
    const upTo = markedUpTo(found, request.toSeq);
    const records: PendingRecord[] = [];
    for (const { seq, depositor, amount, time } of found.records) {
      if (seq <= found.creditAck || seq > upTo) continue;
      const view = await viewRead(ctx, depositor);
      records.push({ seq, depositor, amount, time, view });
    }
    if (BigInt(records.length) !== upTo - found.creditAck) {
      throw new Error(
        `The inbox ring holds ${records.length} of records ${found.creditAck + 1n} to ${upTo}, and each mark goes to its record by place. Nothing was sent.`,
      );
    }
    const credit = await creditRead(ctx, found);
    for (const [label, line] of markLines(records, credit)) shown(label, line);
    shown(
      "inbox",
      `records ${found.creditAck + 1n} to ${upTo} marked as listed, by its admin ${found.admin.toBase58()}: check every line before signing, since a mark is never changed`,
    );
    return [
      inboxesOf(ctx).ackInbox(
        found.admin,
        upTo,
        packedMarks(marksOf(records, credit)),
      ),
    ];
  },
  async readBack(ctx, request) {
    const found = await inboxSetUp(ctx, "finalized");
    const newest = found.nextSeq - 1n;
    return found.creditAck >= (request.toSeq ?? newest)
      ? `marked to record ${found.creditAck} of ${newest}, ${found.creditedTotal} atoms bound for credit in all`
      : null;
  },
};

/**
 * What a credit checks beside the view, read in the rollup at finalized
 * commitment as the views are: the meter's `booked` with the records bound for
 * credit the cursor has not decided, its cap, the seat minimum, and the seats
 * where the ledger is not sealed from this reader.
 */
async function creditRead(
  ctx: AdminContext,
  found: InboxState,
): Promise<CreditRead> {
  const meter = decodeMeter(
    await accountData(
      ctx.on,
      new MeterInstructionsV4(ctx.on.instructions.programId).meter,
      "The meter",
      "finalized",
    ),
  );
  const cursor = await cursorFinalized(ctx);
  const ledger = await ctx.on.rollup.getAccountInfo(
    ctx.on.instructions.addresses.ledger,
    "finalized",
  );
  const decoded =
    ledger === null ? null : decodeLedger(ledger.data, ctx.exchange.layout);
  return {
    booked: bookedAhead(meter.booked, found.records, cursor.nextSeq),
    cap: meter.cap,
    minSeatDeposit: ctx.exchange.minSeatDeposit,
    seats: decoded?.seats ?? null,
    free: decoded === null ? null : freeSeats(decoded).length,
    claimSlots: await claimSlotsNow(ctx, found),
  };
}

const inboxSweep: AdminStep<RequestOf<"inbox-sweep">> = {
  signedOnSolanaBy: "the inbox admin",
  async build(ctx) {
    const found = await inboxSetUp(ctx, "finalized");
    const cursor = await cursorFinalized(ctx);
    const upTo = sweepUpTo(found, cursor.nextSeq);
    if (upTo === null) {
      throw new Error(
        `Nothing to sweep: swept to record ${found.sweptSeq}, marked to ${found.creditAck}, and the cursor has decided to ${cursor.nextSeq - 1n}. Nothing was sent.`,
      );
    }
    const to = getAssociatedTokenAddressSync(
      found.mint,
      found.sweepOwner,
      true,
    );
    shown(
      "sweep",
      `records ${found.sweptSeq + 1n} to ${upTo}, ${sweptAmount(found, upTo)} atoms bound for credit, to ${to.toBase58()} of the sweep owner ${found.sweepOwner.toBase58()}, signed by the inbox's admin ${found.admin.toBase58()}; no further than the cursor's record ${cursor.nextSeq - 1n} at finalized commitment`,
    );
    return [
      createAssociatedTokenAccountIdempotentInstruction(
        found.admin,
        to,
        found.sweepOwner,
        found.mint,
      ),
      inboxesOf(ctx).sweepInbox(found.admin, found.mint, to, upTo),
    ];
  },
  async readBack(ctx) {
    const found = await inboxSetUp(ctx, "finalized");
    const cursor = await cursorFinalized(ctx);
    return sweepUpTo(found, cursor.nextSeq) === null
      ? `swept to record ${found.sweptSeq}, ${found.sweptTotal} atoms in all; released to record ${found.released}`
      : null;
  },
};

const inboxSweepSeen: AdminStep<RequestOf<"inbox-sweep-seen">> = {
  async build(ctx) {
    const found = await inboxSetUp(ctx, "finalized");
    const cursor = await cursorNow(ctx);
    const refusal = sweepSeenRefusal(found.sweptTotal, cursor);
    if (refusal) throw new Error(`${refusal} Nothing was sent.`);
    const withInbox = cursor.mode === INBOX_MODE.readsInbox;
    shown(
      "swept",
      `${found.sweptTotal} atoms as the inbox shows at finalized commitment, ${cursor.sweptAckedTotal} acknowledged before; acknowledge them only once they are in custody${withInbox ? "" : ", since with the route closed the figure is the admin's word and the inbox is not named"}`,
    );
    return [
      inboxesOf(ctx).acknowledgeSweep(
        ctx.signer,
        collateralTokenOf(ctx.exchange),
        found.sweptTotal,
        withInbox,
      ),
    ];
  },
  async readBack(ctx) {
    const found = await inboxSetUp(ctx, "finalized");
    const { sweptAckedTotal, creditedTotal } = await cursorNow(ctx);
    return sweptAckedTotal === found.sweptTotal
      ? `${sweptAckedTotal} atoms acknowledged as swept, ${creditedTotal - sweptAckedTotal} credited and not yet swept`
      : null;
  },
};

const inboxMode: AdminStep<RequestOf<"inbox-mode">> = {
  async build(ctx, request) {
    const refusal = inboxModeRefusal(request.mode, ctx.cursor, ctx.meter);
    if (refusal) throw new Error(`${refusal} Nothing was sent.`);
    const unready =
      request.mode === INBOX_MODE.closed
        ? null
        : claimBookRefusal(request.mode, await claimBookNow(ctx));
    if (unready) throw new Error(`${unready} Nothing was sent.`);
    shown("inbox mode", `${ctx.cursor?.mode} to ${request.mode}`);
    return [inboxesOf(ctx).setInboxMode(ctx.signer, request.mode)];
  },
  async readBack(ctx, request) {
    const { mode } = await cursorNow(ctx);
    return mode === request.mode
      ? `mode ${mode}, ${mode === INBOX_MODE.readsInbox ? "the rollup reads the inbox" : "closed"}`
      : null;
  },
};

/** The token account `to` as it reads on Solana at finalized commitment, or null where it is no token account. */
async function refundAccount(
  ctx: AdminContext,
  to: PublicKey,
): Promise<RefundAccount> {
  const info = await ctx.on.solana.getAccountInfo(to, "finalized");
  if (info === null || !info.owner.equals(TOKEN_PROGRAM_ID)) return null;
  try {
    return unpackAccount(to, info, TOKEN_PROGRAM_ID);
  } catch {
    return null;
  }
}

/**
 * The token account of the inbox's mint that record `seq`'s depositor already
 * holds and the refund can go to, at finalized commitment. Refused, with
 * nothing sent, where it holds none: the admin then makes one, once.
 */
async function heldRefundAccount(
  ctx: AdminContext,
  seq: bigint,
  record: InboxRecord | undefined,
  mint: PublicKey,
): Promise<string> {
  if (record === undefined) {
    throw new Error(
      `The inbox ring does not hold record ${seq}. Nothing was sent.`,
    );
  }
  const { value } = await ctx.on.solana.getTokenAccountsByOwner(
    record.depositor,
    { mint },
    "finalized",
  );
  const found = reusableRefundAccount(
    seq,
    record,
    mint,
    value.map(({ pubkey, account }) => ({
      address: pubkey,
      account: unpackAccount(pubkey, account, TOKEN_PROGRAM_ID),
    })),
  );
  if (found === null) {
    throw new Error(
      `Depositor ${record.depositor.toBase58()} holds no token account of the mint that can take the refund (an initialised, unfrozen one with no delegate). Make one owned by the depositor, once, and send the refund with TO=<that account>; a depositor who holds an account is never given another. Nothing was sent.`,
    );
  }
  return found;
}

const recordOf = (found: InboxState, seq: bigint) =>
  found.records.find((record) => record.seq === seq);

const inboxRefund: AdminStep<RequestOf<"inbox-refund">> = {
  async build(ctx, request) {
    const found = await inboxSetUp(ctx, "finalized");
    const record = recordOf(found, request.seq);
    const target =
      request.to ??
      (await heldRefundAccount(ctx, request.seq, record, found.mint));
    const to = new PublicKey(target);
    const refusal = refundToRefusal(
      request.seq,
      record,
      found.mint,
      target,
      await refundAccount(ctx, to),
    );
    if (refusal || record === undefined) {
      throw new Error(`${refusal} Nothing was sent.`);
    }
    shown(
      "refund",
      `record ${record.seq}, ${record.amount} atoms, to ${target} of its depositor ${record.depositor.toBase58()}, in place of the depositor's associated token account; anyone may send it, so the admin pays the fee on Solana alone`,
    );
    return [
      inboxesOf(ctx).refundDeposit(
        found.mint,
        record.depositor,
        record.seq,
        to,
      ),
    ];
  },
  async send(ctx, request, admin, instructions) {
    await simulatedAndSent(ctx.on.solana, instructions, admin, request.action);
  },
  async readBack(ctx, request) {
    const record = recordOf(await inboxSetUp(ctx), request.seq);
    return record?.state === RECORD_STATE.refunded
      ? `record ${record.seq} refunded, ${record.amount} atoms`
      : null;
  },
};

const windDown: AdminStep<RequestOf<"wind-down">> = {
  async build(ctx, request) {
    const { marketId, price } = request;
    const hasExt = ctx.withExt(marketId);
    const feed = decodePriceFeed(
      await accountData(
        ctx.on,
        ctx.on.instructions.addresses.priceFeed(marketId),
        `The price of market ${marketId}`,
      ),
    );
    const ext = hasExt ? await extOf(ctx, marketId) : null;
    const found = {
      perp: ctx.perps.includes(marketId),
      hasExt,
      woundDownAt: ext?.windDown.price ?? 0n,
      mark: feed.price,
      maxMoveBps: (await paramsOf(ctx, marketId)).maxMoveBps,
      assetClass: ext?.settings.assetClass ?? ASSET_CLASS.crypto,
      nowMs: Date.now(),
    };
    const refusal = windDownRefusal(marketId, price, found);
    if (refusal) throw new Error(`${refusal} Nothing was sent.`);
    const launched = LAUNCH_MARKETS.find(({ id }) => id === marketId);
    const notice = windDownNotice(
      launched ? `${launched.symbol}-PERP` : `Market ${marketId}`,
      price,
      found,
      {
        markAt: new Date(Number(feed.publishTime) * 1_000),
        chosenAt: new Date(),
      },
    );
    for (const line of notice) shown("users are told", line);
    return [
      startWindDown(marketId, price, {
        starter: ctx.signer,
        oraclePrice: feed.binding.account,
        programId: ctx.on.instructions.programId,
      }),
    ];
  },
  async readBack(ctx, request) {
    const { windDown } = await extOf(ctx, request.marketId);
    if (windDown.price !== request.price) return null;
    const seats = await ledgerSeats(ctx);
    const holding = (seat: Seat) => {
      const { base, openOrders } = positionOn(seat, request.marketId);
      return base !== 0n || openOrders !== 0;
    };
    const left =
      seats === null
        ? "the ledger is sealed here, so the seats left are not counted: the market's health stays settling until the last is settled"
        : `${seats.filter(holding).length} seats still hold a position or an order on it`;
    return `market ${request.marketId}: wound down at ${windDown.price}, ${windDown.shortLots} short lots to settle; ${left}`;
  },
};

const claimBookCall = (ctx: AdminContext, step: ClaimBookStep) =>
  step.kind === "add"
    ? inboxesOf(ctx).addClaimBook(ctx.signer)
    : inboxesOf(ctx).growClaimBook(ctx.signer, step.entries);

async function claimBookClosing(ctx: AdminContext) {
  const { book, cursor } = await readClaimBook(
    ctx.on.rollup,
    inboxesOf(ctx),
    "finalized",
  );
  const found = await inboxSetUp(ctx, "finalized");
  const refusal = claimBookCloseRefusal(book, cursor, found);
  if (refusal) throw new Error(`${refusal} Nothing was sent.`);
  shown("claim book", "empty and reconciled: closing it");
  return [inboxesOf(ctx).closeClaimBook(ctx.signer)];
}

/** Sends the next call the book still needs, reading its length back after each. */
async function claimBookGrown(ctx: AdminContext, admin: Keypair) {
  const connection = await sendingWith(ctx, admin);
  for (;;) {
    const before = (await claimBookNow(ctx))?.capacity ?? null;
    const [step] = claimBookSteps(before);
    if (!step) return;
    await simulatedAndSent(
      connection,
      [claimBookCall(ctx, step)],
      admin,
      "claim-book",
    );
    await until(async () => {
      const after = (await claimBookNow(ctx))?.capacity ?? null;
      return after !== null && after > (before ?? 0) ? after : null;
    }, "the claim book to read back grown");
  }
}

const claimBook: AdminStep<RequestOf<"claim-book">> = {
  async build(ctx, request) {
    if (request.close) return claimBookClosing(ctx);
    const capacity = (await claimBookNow(ctx))?.capacity ?? null;
    const steps = claimBookSteps(capacity);
    if (steps.length === 0) {
      throw new Error(
        `The claim book holds ${capacity} entries, its most, already. Nothing was sent.`,
      );
    }
    shown(
      "claim book",
      `${capacity === null ? "none" : `${capacity} entries`} to ${CLAIM_BOOK_MAX_ENTRIES} entries in ${steps.length} transactions, paid by the exchange; the first is shown`,
    );
    return [claimBookCall(ctx, steps[0])];
  },
  async send(ctx, request, admin, instructions) {
    if (!request.close) return claimBookGrown(ctx, admin);
    await simulatedAndSent(
      await sendingWith(ctx, admin),
      instructions,
      admin,
      request.action,
    );
  },
  async readBack(ctx, request) {
    const book = await claimBookNow(ctx);
    if (request.close) {
      return book === null ? "closed, its rent back to the exchange" : null;
    }
    return book?.capacity === CLAIM_BOOK_MAX_ENTRIES
      ? `${book.capacity} entries, ${book.count} live`
      : null;
  },
};

const legacyClaimsNow = (ctx: AdminContext) =>
  legacyClaims(
    ctx.on.rollup,
    ctx.on.instructions.programId,
    inboxesOf(ctx).cursor,
  );

const legacyClaimsStep: AdminStep<RequestOf<"legacy-claims">> = {
  async build(ctx) {
    const { by, claims } = await legacyClaimsNow(ctx);
    for (const { address, claim } of claims) {
      shown(
        "legacy claim",
        `${address.toBase58()}: ${claim.depositor.toBase58()}, ${claim.amount} atoms, ${claim.records} records`,
      );
    }
    shown(
      "legacy claims",
      `${claims.length} found by ${by === "scan" ? "a scan of the program's accounts" : "the cursor's transaction history, which the rollup must hold whole for this to show every claim"}`,
    );
    return [];
  },
  async send() {},
  async readBack(ctx) {
    return `${(await legacyClaimsNow(ctx)).claims.length} legacy claims, nothing sent`;
  },
};

export const NEXT_ADMIN_STEPS: {
  [K in NextAdminAction]: AdminStep<RequestOf<K>>;
} = {
  features,
  "update-market": updateMarket,
  "market-status": marketStatus,
  "create-market": createMarket,
  heap,
  "market-ext": marketExt,
  "custody-cap": custodyCap,
  "inbox-skip": inboxSkip,
  sizing,
  "loss-settings": lossSettings,
  "insurance-spent": insuranceSpent,
  "session-authority": sessionAuthority,
  "market-access": marketAccess,
  "seat-access": seatAccess,
  "fund-insurance": fundInsurance,
  "shared-budget": sharedBudget,
  "vault-init": vaultInit,
  "vault-mode": vaultMode,
  "vault-bot": vaultBot,
  "vault-allow": vaultAllow,
  "vault-limits": vaultLimits,
  "vault-bootstrap": vaultBootstrap,
  "inbox-setup": inboxSetup,
  inbox,
  "inbox-mark": inboxMark,
  "inbox-sweep": inboxSweep,
  "inbox-sweep-seen": inboxSweepSeen,
  "inbox-mode": inboxMode,
  "inbox-refund": inboxRefund,
  "claim-book": claimBook,
  "legacy-claims": legacyClaimsStep,
  "wind-down": windDown,
};

/** The reference `ACTION=help` prints: one line on each step, and who signs it. */
export const nextAdminHelp = (): string[] =>
  NEXT_ADMIN_ACTIONS.map((action) => {
    const by = NEXT_ADMIN_STEPS[action].signedOnSolanaBy;
    return `${NEXT_ADMIN_HELP[action]}; ${by ? `printed for ${by} to sign on Solana, never sent` : "sent as the admin with APPLY=yes"}`;
  });

/** The step `request` asks for, typed by its action. */
export const stepOf = <K extends NextAdminAction>(
  request: RequestOf<K>,
): AdminStep<RequestOf<K>> =>
  NEXT_ADMIN_STEPS[request.action as K] as AdminStep<RequestOf<K>>;

/** What every step reads before it sends; `signer` is who the instructions name. */
export async function adminContext(
  on: Target,
  exchange: Exchange,
  signer: PublicKey,
): Promise<AdminContext> {
  const programId = on.instructions.programId;
  const addresses = new AddressesV4(programId);
  const rootData = await accountData(on, addresses.root4, "The root record");
  const root = decodeRoot4(rootData);
  const meterAccount = await on.rollup.getAccountInfo(
    new MeterInstructionsV4(programId).meter,
  );
  const cursorAccount = await on.rollup.getAccountInfo(
    new InboxInstructionsV4(programId).cursor,
  );
  return {
    on,
    exchange,
    signer,
    next: new InstructionsV4(programId),
    addresses,
    rootData,
    root,
    meter: meterAccount === null ? null : decodeMeter(meterAccount.data),
    cursor: cursorAccount === null ? null : decodeCursor(cursorAccount.data),
    perps: Array.from({ length: 64 }, (_, id) => id).filter(
      (id) => (root.perpMask >> BigInt(id)) & 1n,
    ),
    withExt: (marketId) => marketsWithExt(rootData).includes(marketId),
  };
}

const sendingWith = (ctx: AdminContext, admin: Keypair) =>
  sendingAs(ctx.on, admin);

/** `simulatedError` for a transaction `signers` sign beside the admin. */
async function cosignedError(
  connection: Connection,
  instructions: TransactionInstruction[],
  admin: Keypair,
  signers: Keypair[],
): Promise<string | null> {
  const transaction = new Transaction({
    feePayer: admin.publicKey,
    ...(await connection.getLatestBlockhash("confirmed")),
  }).add(...instructions);
  const { value } = await connection.simulateTransaction(transaction, [
    admin,
    ...signers,
  ]);
  return value.err === null ? null : JSON.stringify(value.err);
}

/** Simulates `instructions` behind the full compute budget, stops on a refusal with the program's error, and sends. */
export async function simulatedAndSent(
  connection: Connection,
  instructions: TransactionInstruction[],
  admin: Keypair,
  action: string,
  signers: Keypair[] = [],
): Promise<void> {
  const [budget] = withFullBudget(instructions[0]);
  const budgeted = [budget, ...instructions];
  const refusal =
    signers.length === 0
      ? await simulatedError(connection, budgeted, admin)
      : await cosignedError(connection, budgeted, admin, signers);
  if (refusal) {
    throw new Error(
      `The program refuses ${action}: ${refusal}. Nothing was sent.`,
    );
  }
  shown(action, await send(connection, budgeted, admin, signers));
}
