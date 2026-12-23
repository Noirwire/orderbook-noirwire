/**
 * One instruction of every kind the client builds, from fixed keys and
 * arguments, so their accounts and bytes can be compared with the program's
 * interface file and with a recorded snapshot. No network is involved.
 */
import { PublicKey, TransactionInstruction } from "@solana/web3.js";
import {
  EXIT_KIND,
  EXIT_WHOLE,
  Instructions,
  InstructionsV4,
  MARKET_KIND,
  MARKET_STATUS,
  MAX_FIRES_PER_PASS,
  MAX_MARKETS,
  ORDER_TYPE,
  POOL_PAGE_NUMBERS,
  REAP_MAX,
  SIDE,
  TRIGGER_KIND,
  type MarketLimits,
} from "../sdk/dist/index.js";

const key = (fill: number) => new PublicKey(new Uint8Array(32).fill(fill));

/** `instruction` without its last `remaining` accounts, which the interface file does not declare. */
const declaredOnly = (instruction: TransactionInstruction, remaining: number) =>
  new TransactionInstruction({
    ...instruction,
    keys: instruction.keys.slice(0, -remaining),
  });

export const limits: MarketLimits = {
  minSize: 1n,
  minNotional: 1_000_000n,
  bandBps: 400,
  imBps: 1_000,
  mmBps: 500,
  takerFeeBps: 5,
  liqPenaltyBps: 100,
  fundingCapBps: 10,
  maxMoveBps: 250,
  maxOpenOrders: 32,
  maxPriceAge: 3_600n,
  fundingInterval: 2n,
  minPublishGap: 1,
  openInterestCap: 1_000_000n,
  liqBufferBps: 100,
  liqInsuranceShareBps: 0,
  feeInsuranceShareBps: 0,
  settleWindow: 900n,
  positionCap: 200_000n,
};

/** Every instruction the client builds, by the program's name for it. */
export function builtInstructions(
  instructions: Instructions,
): Record<string, TransactionInstruction> {
  const next = new InstructionsV4(instructions.programId);
  const admin = key(1);
  const other = key(2);
  const keys = [3, 4, 5, 6].map(key);
  const token = { mint: key(7), custodyNonce: 1n };
  const settings = {
    gate: key(8),
    oracle: key(9),
    maxSteps: 16,
    collateralToken: 0,
    maxSeatsPerDay: 1_000,
    minSeatDeposit: 0n,
  };
  const use = {
    orderKey: key(10),
    owner: key(11),
    expiresAt: 1n,
    replacement: key(12),
    clientOrderId: 1n,
    marketId: 1,
  };
  const spotMarket = {
    kind: MARKET_KIND.spot,
    baseSymbol: "NSOL",
    quoteSymbol: "NUSD",
    baseToken: 1,
    quoteToken: 0,
    tick: 100n,
    baseLot: 1_000_000n,
    capacity: 1024,
    limits,
    priceSource: { feed: 6, baseDecimals: 9, quoteDecimals: 6 },
  };
  const sample = {
    side: SIDE.bid,
    orderType: ORDER_TYPE.limit,
    price: 100n,
    size: 1n,
    secret: new Uint8Array(16).fill(13),
    reduceOnly: false,
    expiry: 0n,
  };
  return {
    initialize_exchange: instructions.initializeExchange(admin, settings),
    update_exchange: instructions.updateExchange(admin, settings),
    set_paused: instructions.setPaused(admin, true),
    propose_admin: instructions.proposeAdmin(admin, null),
    accept_admin: instructions.acceptAdmin(admin),
    register_token: instructions.registerToken(admin, 0, token, "sealed"),
    delegate_exchange: instructions.delegateExchange(admin, other),
    undelegate_exchange: instructions.undelegateExchange(admin),
    withdraw_exchange: instructions.withdrawExchange(admin, 1n),
    create_ledger: instructions.createLedger(admin),
    finalize_ledger: instructions.finalizeLedger(admin),
    create_market_v2: instructions.createMarket(admin, 1, spotMarket),
    grow_account: instructions.growAccount(admin, 0, 0, other, 1),
    finalize_market: instructions.finalizeMarket(admin, 1),
    update_market_v2: instructions.updateMarket(admin, 1, limits),
    open_trader: instructions.openTrader(admin, other, keys),
    open_trader_signed: instructions.openTraderSigned(admin, other, keys, 1n),
    set_order_keys: instructions.setOrderKeys(admin, keys),
    set_order_keys_signed: instructions.setOrderKeysSigned(admin, keys, 0, 1n),
    close_trader: instructions.closeTrader(admin),
    deposit: instructions.deposit(admin, other, token, other, { spot: 1 }, 1n),
    withdraw: instructions.withdraw(
      admin,
      other,
      token,
      { collateral: true },
      1n,
    ),
    withdraw_by_key: instructions.withdrawByKey(
      admin,
      other,
      key(12),
      1n,
      other,
      token,
      { collateral: true },
      1n,
    ),
    place_order: instructions.placeOrder(use, sample),
    cancel_order: instructions.cancelOrder(use, 1n),
    cancel_all: instructions.cancelAll(use, 1),
    sync_view: instructions.syncView(use),
    liquidate: instructions.liquidate(use, 1, 1n, 1n),
    extend_compute: instructions.extendCompute(),
    publish_price: instructions.publishPrice(admin, 1, 1n, 1n),
    dev_activate_v4: declaredOnly(next.devActivate(admin, []), MAX_MARKETS),
    dev_create_risk_page_v4: next.devCreateRiskPage(admin, 1),
    create_market_v4: next.createMarket(admin, 7, spotMarket, 5),
    publish_price_v4: next.publishPrice(admin, 7, 1n, 1n),
    place_order_v4: next.placeOrder({ ...use, riskPages: [] }, sample),
    sync_price_v4: next.syncPrice(7, other),
    set_price_source_v4: next.setPriceSource(admin, 7, 6),
    reset_price_v4: next.resetPrice(admin, 7, 1n, 1n),
    resume_market_v4: next.resumeMarket(admin, 7, []),
    restrict_market_v4: next.restrictMarket(admin, 7, MARKET_STATUS.paused),
    cancel_order_v4: next.cancelOrder(use, 1n),
    cancel_all_v4: next.cancelAll(use, 1),
    withdraw_v4: next.withdraw(
      admin,
      other,
      token,
      { collateral: true },
      1n,
      [],
    ),
    withdraw_by_key_v4: next.withdrawByKey(
      admin,
      other,
      key(12),
      1n,
      other,
      token,
      { collateral: true },
      1n,
      [],
    ),
    set_features_v4: next.setFeatures(admin, 1),
    liquidate_v4: next.liquidate({ ...use, riskPages: [] }, 1, 1n, 1n),
    liquidate_range_v4: next.liquidateRange(
      { ...use, riskPages: [] },
      { start: 2, count: 256, size: 1n, worstPrice: 1n, maxTakeovers: 4 },
    ),
    cover_shortfall_v4: next.coverShortfall(7, 2),
    cover_shortfall_range_v4: next.coverShortfallRange(7, 2, 256),
    reconcile_shortfall_v4: next.reconcileShortfall([], [], 256),
    reconcile_shortfall_range_v4: next.reconcileShortfallRange(
      8,
      15,
      [],
      [],
      256,
    ),
    fund_insurance_v4: next.fundInsurance(admin, other, token, 1n),
    move_fees_to_insurance_v4: next.moveFeesToInsurance(admin, 1n),
    collect_fees_v4: next.collectFees(admin, other, token, { spot: 1 }, 1n, []),
    update_funding_v4: next.updateFunding(7),
    schedule_funding_v4: next.scheduleFunding(admin, 7, 1n, 1n, 1n),
    open_trader_v4: next.openTrader(admin, other, keys),
    open_trader_signed_v4: next.openTraderSigned(admin, other, keys, 1n),
    deposit_v4: next.deposit(admin, other, token, other, { spot: 1 }, 1n),
    set_order_keys_v4: next.setOrderKeys(admin, keys),
    set_order_keys_signed_v4: next.setOrderKeysSigned(admin, keys, 0, 1n),
    sync_view_v4: next.syncView(use),
    transfer_between_balances_v4: next.transferBetweenBalances(
      { ...use, riskPages: [] },
      true,
      1,
      1n,
    ),
    close_trader_v4: next.closeTrader(admin),
    update_market_v4: next.updateMarket(admin, 7, limits),
    set_market_access_v4: next.setMarketAccess(admin, 7, {
      makersListed: true,
      takersListed: false,
    }),
    set_seat_access_v4: next.setSeatAccess(admin, other, 2n, true),
    add_pool_page_v4: next.addPoolPage(admin, 1, 79),
    grow_pool_page_v4: next.growPoolPage(admin, 1, 80),
    publish_pool_supply_v4: declaredOnly(
      next.publishPoolSupply(),
      POOL_PAGE_NUMBERS.length,
    ),
    dev_sidecar_v4: next.devSidecar(admin),
    dev_pool_reserve_v4: next.devPoolReserve(admin, 1, 2),
    add_heap_v4: next.addHeap(admin, 7),
    grow_heap_v4: next.growHeap(admin, 7),
    set_trigger_v4: next.setTrigger(
      { ...use, riskPages: [] },
      {
        kind: EXIT_KIND.stopLoss,
        flags: EXIT_WHOLE,
        trigger: 1n,
        worst: 1n,
        expiry: 1n,
        secret: new Uint8Array(16).fill(3),
      },
    ),
    fire_triggers_v4: next.fireTriggers(7, MAX_FIRES_PER_PASS, []),
    cancel_trigger_v4: next.cancelTrigger({ ...use, riskPages: [] }, 1n),
    reap_exits_v4: next.reapExits(2, 7, REAP_MAX),
    reset_price: instructions.resetPrice(admin, 1, 1n, 1n),
    sync_price: instructions.syncPrice(1, other),
    sync_quote: instructions.syncQuote(other),
    set_price_source_v2: instructions.setPriceSource(admin, 1, 6),
    set_quote_source_v2: instructions.setQuoteSource(admin, {
      feed: 7,
      depegBps: 100,
      maxAge: 180n,
    }),
    update_funding: instructions.updateFunding(1),
    schedule_funding: instructions.scheduleFunding(admin, 1, 1n, 1n, 1n),
    cover_shortfall: instructions.coverShortfall(1, 2),
    reconcile_shortfall: instructions.reconcileShortfall([], 256),
    transfer_between_balances: instructions.transferBetweenBalances(
      use,
      true,
      0,
      1n,
    ),
    resume_market: instructions.resumeMarket(admin, 1, []),
    move_fees_to_insurance: instructions.moveFeesToInsurance(admin, 1n),
    collect_fees: instructions.collectFees(
      admin,
      other,
      token,
      { spot: 1 },
      1n,
      [],
    ),
    restrict_market: instructions.restrictMarket(
      admin,
      1,
      MARKET_STATUS.paused,
    ),
    fund_insurance: instructions.fundInsurance(admin, other, token, 1n),
    close_unused_trader: instructions.closeUnusedTrader(admin, other),
    set_market_access: instructions.setMarketAccess(admin, 1, {
      makersListed: true,
      takersListed: false,
    }),
    set_seat_access: instructions.setSeatAccess(
      admin,
      other,
      { makerMarkets: 2n, takerMarkets: 3n, blocked: true },
      [],
    ),
    extend_ledger: instructions.extendLedger(admin, 33),
    liquidate_range: instructions.liquidateRange(use, {
      start: 2,
      count: 256,
      size: 1n,
      worstPrice: 1n,
      maxTakeovers: 4,
    }),
    cover_shortfall_range: instructions.coverShortfallRange(1, 2, 256),
    release_empty_seats: instructions.releaseEmptySeats(admin, 2, 2048),
    create_trigger_book: instructions.createTriggerBook(admin, 1),
    finalize_trigger_book: instructions.finalizeTriggerBook(admin, 1),
    set_trigger: instructions.setTrigger(use, {
      kind: TRIGGER_KIND.stopLoss,
      triggerPrice: 90n,
      worstPrice: 80n,
      size: 0n,
      expiry: 0n,
      secret: new Uint8Array(16).fill(13),
    }),
    cancel_trigger: instructions.cancelTrigger(use, TRIGGER_KIND.takeProfit),
    fire_triggers: instructions.fireTriggers(1, MAX_FIRES_PER_PASS),
    sweep_triggers: instructions.sweepTriggers(1, 2048),
    scan_seat_layout: instructions.scanSeatLayout(admin, 2048),
    activate_layout: instructions.activateLayout(admin),
  };
}

/** Each instruction's accounts, as `<address> <signer><writable>`, and its data in hex. */
export function snapshot(built: Record<string, TransactionInstruction>) {
  return Object.fromEntries(
    Object.entries(built).map(([name, instruction]) => [
      name,
      {
        keys: instruction.keys.map(
          (account) =>
            `${account.pubkey.toBase58()} ${account.isSigner ? "s" : "-"}${account.isWritable ? "w" : "-"}`,
        ),
        data: instruction.data.toString("hex"),
      },
    ]),
  );
}
