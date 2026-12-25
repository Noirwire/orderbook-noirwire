/**
 * The admin's steps on the next layout once it is active, one a run:
 *
 *   ACTION=features OPEN=<a feature> | CLOSE=<feature,feature>
 *   ACTION=update-market MARKET=<id> [OPEN_INTEREST_CAP=<lots>] [POSITION_CAP=<lots>]
 *     [MAX_PRICE_AGE=<seconds>]
 *   ACTION=market-status MARKET=<id> STATUS=paused|reduce-only|active
 *   ACTION=create-market MARKET=<launch market id> OPEN_INTEREST_CAP=<lots>
 *   ACTION=heap MARKET=<id>
 *   ACTION=market-ext MARKET=<launch market id>
 *   ACTION=custody-cap CAP=<atoms> [STAGE=<the meter's stage, or one above>]
 *   ACTION=inbox-skip DEPOSITOR=<public key>
 *   ACTION=sizing KEEPER_STEPS=<steps> GAPS=<bp,bp,bp> SHARES=<bp,bp,bp>
 *   ACTION=loss-settings PROFIT_WAIT=<seconds> DEAD_AFTER=<seconds>
 *   ACTION=insurance-spent MARKET=<id>
 *   ACTION=session-authority AUTHORITY=<public key>
 *   [APPLY=yes]
 *
 * `features` opens the feature `OPEN` names or closes those `CLOSE` names, by the
 * contract's feature names, and changes no other bit of the root record's gates
 * (`set_features_v4`: one newly set bit a call, each with its prerequisites);
 * after sending it reads the gates back and fails unless they are the word it
 * sent. `update-market` writes a market's limits
 * back with the figures given (`update_market_v4`), `market-status` restricts or
 * resumes a market (`restrict_market_v4`, `resume_market_v4`), each naming the
 * market's extension when it has one. `create-market` creates a launch market
 * with the launch's settings and the cap given (`create_market_v4`), grows its
 * book and tape and finalises it; a market a run created and did not finalise
 * is taken up where it stands, its book and tape grown and it finalised, with
 * nothing created again. `heap` creates a perp market's trigger heap
 * (`add_heap_v4`) or, once it has one, grows it by a step (`grow_heap_v4`), and
 * `market-ext` gives a launch market its extension with the launch's funding
 * settings for its class (`attach_market_ext_v4`). `custody-cap` sets the custody meter's cap
 * (`set_custody_cap_v4`), and `inbox-skip` passes the stuck record of the
 * deposit inbox (`inbox_skip_v4`). `sizing` writes the sizing settings
 * (`set_sizing_v4`), one figure a group for the gaps and the shares: crypto,
 * stocks and index, metals; first it prints every perp market against them, the
 * margin its maintenance seat uses over the keeper's steps and what a gap of its
 * group costs at its cap and mark, and each group's loss against its share of
 * the insurance seat. While the sizing bit is set, `update-market` names the
 * ledger and every perp market's risk page, which the check reads.
 * `loss-settings` writes the profit wait and the dead-feed age
 * (`set_loss_settings_v4`), `insurance-spent` zeroes a market's insurance spend
 * (`clear_insurance_spent_v4`) and `session-authority` names the key that may
 * open and close sessions beside the admin (`set_session_authority_v4`).
 *
 * The command shows the instruction it would send, and without APPLY=yes it
 * loads no key and sends nothing. With it, it loads the admin key, simulates the
 * call, stops on a refusal with the program's error, and sends.
 * docs/LAUNCH.md is the runbook.
 *
 * The Makefile is the way in (`make local-next-admin`,
 * `make rehearsal-next-admin`, `make mainnet-next-admin`).
 */
import {
  ACCOUNT_LEN,
  AddressesV4,
  EXCHANGE_LAYOUT_NEXT,
  GROW_KIND,
  INSURANCE_SEAT,
  InboxInstructionsV4,
  InstructionsV4,
  LAUNCH_MARKETS,
  MeterInstructionsV4,
  POOL_PAGE_NUMBERS,
  RISK_ROWS_PER_PAGE,
  SIZING,
  SIZING_GROUPS,
  decodeLedger,
  decodeMarket,
  decodeMeter,
  decodeRiskPage,
  decodeRoot4,
  exposureLoss,
  groupAllowance,
  groupOf,
  growToFullSize,
  launchExtSettings,
  launchLimits,
  launchMarketSettings,
  lossSettingsOf,
  marginUsedBps,
  marketsWithExt,
  type Exchange,
  type SizingSettings,
} from "../sdk/dist/index.js";
import { PublicKey, type TransactionInstruction } from "@solana/web3.js";
import { DRY_RUN_LINE, adminSigner, statusCode } from "./administering";
import { rollupIsRunBy, run, sendingAs, type Target } from "./deployment";
import { riskPagesOf } from "./keeper-layout";
import { shown } from "./leaving";
import { limitsOf } from "./limits";
import { exchangeInRollup } from "./market";
import { gateNames, gatesAfter, nextAdminRequest } from "./next-admin-request";
import type { NextAdminRequest } from "./next-admin-request";
import { instructionLines } from "./next-layouting";
import { deployedAsBuilt } from "./program";
import { send, simulatedError, until, withFullBudget } from "./sending";

const namesOf = (gates: number) => gateNames(gates).join(", ") || "none";

/** Whether market `marketId` is missing, created but not finalised, or ready. */
async function marketStanding(
  on: Target,
  marketId: number,
): Promise<"missing" | "unfinished" | "ready"> {
  const account = await on.rollup.getAccountInfo(
    on.instructions.addresses.market(marketId),
  );
  if (account === null) return "missing";
  return decodeMarket(account.data).header.ready ? "ready" : "unfinished";
}

/** The root record's gates as the rollup serves them now. */
async function gatesNow(on: Target): Promise<number> {
  const root4 = new AddressesV4(on.instructions.programId).root4;
  return decodeRoot4(await accountData(on, root4, "The root record")).gates;
}

async function accountData(on: Target, address: PublicKey, what: string) {
  const account = await on.rollup.getAccountInfo(address);
  if (account === null) {
    throw new Error(`${what} is not readable here. Nothing was sent.`);
  }
  return account.data;
}

const collateralOf = (exchange: Exchange) => {
  const token = exchange.tokens[exchange.collateralToken];
  return { mint: token.mint, custodyNonce: token.custodyNonce };
};

/**
 * Every perp market of `perps` against `settings`, and each group's loss against its
 * share of the insurance seat, as label and line pairs. A ledger the rollup does not
 * serve leaves the shares unread, and says so.
 */
async function sizingReport(
  on: Target,
  exchange: Exchange,
  perps: number[],
  settings: SizingSettings,
): Promise<[string, string][]> {
  const addresses = new AddressesV4(on.instructions.programId);
  const lines: [string, string][] = [];
  const losses: [bigint, bigint, bigint] = [0n, 0n, 0n];
  for (const id of perps) {
    const params = decodeMarket(
      await accountData(
        on,
        on.instructions.addresses.market(id),
        `Market ${id}`,
      ),
    ).params;
    const page = decodeRiskPage(
      await accountData(on, addresses.riskPageOf(id), `The risk page of ${id}`),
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
  const ledger = await on.rollup.getAccountInfo(
    on.instructions.addresses.ledger,
  );
  const insurance =
    ledger === null
      ? null
      : decodeLedger(ledger.data, exchange.layout).seats[INSURANCE_SEAT]
          .collateral;
  SIZING_GROUPS.forEach((name, group) => {
    const loss = losses[group] ?? 0n;
    lines.push([
      name,
      insurance === null
        ? `loses ${loss} atoms at its gap; the ledger is not served here, so its share of insurance is not read`
        : `loses ${loss} atoms at its gap against ${groupAllowance(settings, group, insurance > 0n ? insurance : 0n)} of insurance ${insurance}: ${loss <= groupAllowance(settings, group, insurance > 0n ? insurance : 0n) ? "fits" : "does not fit; lower its caps"}`,
    ]);
  });
  return lines;
}

/** The instruction the request asks for, signed by `admin`. */
async function built(
  on: Target,
  request: NextAdminRequest,
  exchange: Exchange,
  admin: PublicKey,
): Promise<TransactionInstruction> {
  const programId = on.instructions.programId;
  const next = new InstructionsV4(programId);
  const addresses = new AddressesV4(programId);
  const rootData = await accountData(on, addresses.root4, "The root record");
  const root = decodeRoot4(rootData);
  const withExt = (marketId: number) =>
    marketsWithExt(rootData).includes(marketId);
  const perps = Array.from({ length: 64 }, (_, id) => id).filter(
    (id) => (root.perpMask >> BigInt(id)) & 1n,
  );
  const marketParams = async (marketId: number) =>
    decodeMarket(
      await accountData(
        on,
        on.instructions.addresses.market(marketId),
        `Market ${marketId}`,
      ),
    ).params;
  switch (request.action) {
    case "features": {
      const gates = gatesAfter(root.gates, request);
      if (gates === root.gates) {
        throw new Error(
          `The gates are ${root.gates} (${namesOf(root.gates)}) already. Nothing was sent.`,
        );
      }
      shown(
        "gates",
        `${root.gates} (${namesOf(root.gates)}) to ${gates} (${namesOf(gates)})`,
      );
      return next.setFeatures(admin, gates);
    }
    case "update-market": {
      const found = await marketParams(request.marketId);
      const kept = limitsOf(found);
      const limits = {
        ...kept,
        openInterestCap: request.openInterestCap ?? kept.openInterestCap,
        positionCap: request.positionCap ?? kept.positionCap,
        maxPriceAge: request.maxPriceAge ?? kept.maxPriceAge,
        imBps: request.imBps ?? kept.imBps,
        mmBps: request.mmBps ?? kept.mmBps,
      };
      shown(
        "limits",
        `market ${request.marketId}: open interest cap ${kept.openInterestCap} to ${limits.openInterestCap}, position cap ${kept.positionCap} to ${limits.positionCap}, max price age ${kept.maxPriceAge} to ${limits.maxPriceAge}, initial margin ${kept.imBps} to ${limits.imBps} bp, maintenance margin ${kept.mmBps} to ${limits.mmBps} bp (the program takes a margin change only on a market restricted first, and maintenance up 100 bp a call at most)`,
      );
      return next.updateMarket(
        admin,
        request.marketId,
        limits,
        withExt(request.marketId),
        (root.gates & SIZING) === 0 ? undefined : riskPagesOf(perps),
      );
    }
    case "sizing": {
      for (const [label, line] of await sizingReport(
        on,
        exchange,
        perps,
        request.settings,
      )) {
        shown(label, line);
      }
      return next.setSizing(admin, request.settings);
    }
    case "market-status": {
      const found = await marketParams(request.marketId);
      if (found.status === statusCode(request.status)) {
        throw new Error(
          `Market ${request.marketId} already has the status ${request.status}. Nothing was sent.`,
        );
      }
      shown("status", `market ${request.marketId} to ${request.status}`);
      return request.status === "active"
        ? next.resumeMarket(
            admin,
            request.marketId,
            riskPagesOf([...perps, request.marketId]),
            withExt(request.marketId),
          )
        : next.restrictMarket(
            admin,
            request.marketId,
            statusCode(request.status),
            withExt(request.marketId),
          );
    }
    case "create-market": {
      const standing = await marketStanding(on, request.marketId);
      if (standing === "ready") {
        throw new Error(
          `Market ${request.marketId} exists already and is finalised. Nothing was sent.`,
        );
      }
      if (standing === "unfinished") {
        shown(
          "market",
          `market ${request.marketId} was created by a run that stopped before finalising it: its book and tape are grown to full size and it is finalised, and nothing is created again`,
        );
        return next.finalizeMarket(admin, request.marketId);
      }
      const market = LAUNCH_MARKETS.find(({ id }) => id === request.marketId);
      if (!market) throw new Error("Not a launch market. Nothing was sent.");
      const base = limitsOf(await marketParams(0));
      shown(
        "market",
        `${market.symbol}-PERP at id ${market.id}, feed ${market.feedAccount}, open interest cap ${request.openInterestCap} lots; its book and tape are grown and it is finalised after`,
      );
      return next.createMarket(
        admin,
        market.id,
        launchMarketSettings(
          market,
          launchLimits(market, base, request.openInterestCap),
        ),
        market.decimals,
      );
    }
    case "heap": {
      const heap = await on.rollup.getAccountInfo(
        addresses.heap(request.marketId),
      );
      shown(
        "heap",
        heap === null
          ? `market ${request.marketId} has none: creating it`
          : `market ${request.marketId}: growing it from ${root.heapCapacities[request.marketId] ?? 0} entries`,
      );
      return heap === null
        ? next.addHeap(admin, request.marketId)
        : next.growHeap(admin, request.marketId);
    }
    case "market-ext": {
      const market = LAUNCH_MARKETS.find(({ id }) => id === request.marketId);
      if (!market) throw new Error("Not a launch market. Nothing was sent.");
      if (withExt(market.id)) {
        throw new Error(
          `Market ${market.id} has its extension already. Nothing was sent.`,
        );
      }
      shown(
        "extension",
        `${market.symbol}-PERP at id ${market.id} with the launch's funding settings for its class`,
      );
      return next.attachMarketExt(
        admin,
        market.id,
        launchExtSettings(market.assetClass),
        POOL_PAGE_NUMBERS,
      );
    }
    case "custody-cap": {
      const meters = new MeterInstructionsV4(programId);
      const stage =
        request.stage ??
        decodeMeter(await accountData(on, meters.meter, "The meter")).stage;
      shown("cap", `${request.cap} atoms at stage ${stage}`);
      return meters.setCustodyCap(
        admin,
        collateralOf(exchange),
        request.cap,
        stage,
      );
    }
    case "inbox-skip":
      shown("skip", `the stuck record of ${request.depositor}`);
      return new InboxInstructionsV4(programId).inboxSkip(
        admin,
        new PublicKey(request.depositor),
      );
    case "loss-settings": {
      const before = lossSettingsOf(rootData);
      shown(
        "loss settings",
        `profit wait ${before.profitWait} s to ${request.settings.profitWait} s, dead after ${before.deadAfter} s to ${request.settings.deadAfter} s`,
      );
      return next.setLossSettings(
        admin,
        request.settings.profitWait,
        request.settings.deadAfter,
      );
    }
    case "insurance-spent":
      shown("insurance spent", `market ${request.marketId} back to zero`);
      return next.clearInsuranceSpent(admin, request.marketId);
    case "session-authority":
      shown("session authority", request.authority);
      return next.setSessionAuthority(admin, new PublicKey(request.authority));
  }
}

run(async (on) => {
  const request = nextAdminRequest(process.env);
  if (on.profile === "mainnet") await deployedAsBuilt(on);
  await rollupIsRunBy(on);
  shown("network", `${on.network}, program ${on.instructions.programId}`);
  const exchange = await exchangeInRollup(on);
  if (exchange.layout !== EXCHANGE_LAYOUT_NEXT) {
    throw new Error(
      "The next layout is not active: move the exchange first (the next-layout command). Nothing was sent.",
    );
  }
  if (!request.apply) {
    const instruction = await built(on, request, exchange, exchange.admin);
    for (const line of instructionLines(instruction)) {
      shown("would send", line);
    }
    console.log(DRY_RUN_LINE);
    return;
  }
  const admin = adminSigner(on, exchange.admin);
  const connection = await sendingAs(on, admin);
  const resuming =
    request.action === "create-market" &&
    (await marketStanding(on, request.marketId)) === "unfinished";
  const gatesBefore = request.action === "features" ? await gatesNow(on) : null;
  const instructions = withFullBudget(
    await built(on, request, exchange, admin.publicKey),
  );
  if (!resuming) {
    const refusal = await simulatedError(connection, instructions, admin);
    if (refusal) {
      throw new Error(
        `The program refuses ${request.action}: ${refusal}. Nothing was sent.`,
      );
    }
    shown(request.action, await send(connection, instructions, admin));
  }
  if (request.action === "features" && gatesBefore !== null) {
    const sent = gatesAfter(gatesBefore, request);
    const read = await until(
      async () => {
        const gates = await gatesNow(on);
        return gates === sent ? gates : null;
      },
      `the gates to read back ${sent} (${namesOf(sent)})`,
    );
    shown("gates", `${read} (${namesOf(read)}), read back`);
  }
  if (request.action === "create-market") {
    const programId = on.instructions.programId;
    const addresses = on.instructions.addresses;
    const id = request.marketId;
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
      "finalize_market",
      await send(
        connection,
        new InstructionsV4(programId).finalizeMarket(admin.publicKey, id),
        admin,
      ),
    );
  }
});
