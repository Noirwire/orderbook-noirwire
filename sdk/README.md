# @noirwire/orderbook

The TypeScript client for NoirWire's private order book, which runs inside MagicBlock's Private Ephemeral Rollup: addresses, instruction builders, account decoders, reusable order keys, receipts, sign-in to the private endpoint, and a `TraderClient` whose `placeOrder` confirms from the trader's own view.

Orders rest and match inside a private rollup. Other traders and the public cannot read the book, the ledger of seats or another trader's view, except that a trader can find each side's best price inside the crossing band with a few post-only orders ([DESIGN.md](../docs/DESIGN.md) section 1, limit 4); the rollup operator can see, order, delay or drop transactions inside the rollup. The tape of fills, the mark prices, the market settings and the lifetime counters are public. Every trading instruction is signed by an order key from a pool the trader's seed derives, and a key comes back only after every instruction it signed has expired. An observer who learns one order key can list the signatures of that key, so the order book, positions and balances stay hidden, but orders signed by the same key can be tied together; fills, timing, deposits and withdrawals can link activity too ([DESIGN.md](../docs/DESIGN.md) section 1).

## Install

The package is not published to npm. `make sdk` in this repository builds it and packs `sdk/noirwire-orderbook-<version>.tgz`; install that file by path or by URL:

```
npm install /path/to/noirwire-orderbook-<version>.tgz @solana/web3.js tweetnacl
```

Node 24 or newer, or a browser. The package is ESM only.

## A trader

A trader signs in to the private endpoint as the owner, which gives a connection that may read the trader's own view. The same connection sends. The order keys come from a seed only the trader keeps.

```ts
import nacl from "tweetnacl";
import {
  OrderKeyManager,
  ORDER_TYPE,
  PROGRAM_ID,
  SIDE,
  TraderClient,
  privateConnection,
} from "@noirwire/orderbook";

const rollupUrl = "https://devnet-tee.magicblock.app";
const marketId = 0;

// `owner` is the trader's Keypair, `seed` a 32-byte secret the owner keeps.
const connection = await privateConnection(
  rollupUrl,
  owner.publicKey,
  async (message) => nacl.sign.detached(message, owner.secretKey),
);

// The four keys the trader's account was opened with; see `OrderKeyManager.restore`
// and `OrderKeyManager.fromView` to pick them up again on another device.
const keys = OrderKeyManager.fresh(seed);

const client = new TraderClient(
  connection,
  connection,
  owner.publicKey,
  keys,
  PROGRAM_ID,
);
await client.ready();

const placed = await client.placeOrder(
  marketId,
  {
    side: SIDE.bid,
    orderType: ORDER_TYPE.postOnly,
    price: 100_000n, // quote atoms per lot, a multiple of the market's tick
    size: 10n, // lots
    reduceOnly: false,
  },
  { expirySeconds: 5 },
);

if (placed.outcome === "placed") {
  console.log(placed.result.status, placed.result.orderSeq);
} else if (placed.outcome === "unknown") {
  console.log((await placed.settled).outcome); // it could still have run: wait for what became of it
}

client.close();
```

`placeOrder` returns `placed` once the result shows in the trader's view, `expired` when the order can no longer run, or `unknown` while it could still run; `settled` then resolves to one of the first two. A call the program refuses throws `TransactionFailed`; an order the client can see is invalid from the market's public settings throws `OrderInvalid`, before anything is signed. `cancelOrder`, `cancelAll` and `syncView` return the result, or throw `OutcomeUnknown`, whose `settled` resolves to it.

Every call reads the exchange's perp markets, at most every 30 seconds, and names all of them whatever market it is for, so that the public accounts a call names do not tell what kind of call it is. No call asks the compute budget program for compute: `cancelAll` and `liquidate` are sent with the program's `extend_compute` instead, for 400,000 units.

Save `keys.checkpoint` after every call and pass it to `OrderKeyManager.restore` to start a later session without searching the derivation from the start.

## 0.12.1

A subscription notification that is not a well-formed view no longer throws out of the websocket's message handler: the feed drops it and connects afresh, which reads the view again once the new subscription is confirmed.

## 0.12.0

Order keys are reused. No program change: the program refuses a replacement only if it is one of the four live keys, the owner or the default key, and keeps no history of earlier keys. The rollup looks up every signer it has not seen before against Solana, and a fresh key on every instruction missed its cache every time.

- `OrderKeyManager.take()` picks the replacement as the lowest derivation index that is not a live key, not the replacement of a call in flight and not cooling; it derives a new index only when none qualifies. The pool settles at about the peak send rate times `REUSE_COOLDOWN_MS` plus four keys.
- A key that stops being live (`confirm`, `settle`, `resync`) is retired and comes back only `REUSE_COOLDOWN_MS` later (90 seconds: `MAX_EXPIRY_AHEAD` plus a 30 second margin for clock skew). Until then an instruction it signed could still run, and a resend of its signed bytes is safe only while the key is not live again. A replacement that never became live (`release`, or a `settle` that shows the old key still there) signed nothing and is ready at once.
- `OrderKeyCheckpoint` gains `cooling` (`[index, readyAtMs][]`) and `coolingFloor` (`[below, readyAtMs]`); `restore` reads them and `checkpoint` writes them. A checkpoint that matches the view but has no `cooling` (from 0.11 or earlier) reads every non-live index below its `nextIndex` as cooling for one cooldown from the start; its keys only ever grew, so nothing above it was used, and `take` works at once.
- `fromView`, and a `restore` whose checkpoint no longer matches the view (another client moved the keys), have no history, and a key retired moments ago can sit above every live key. So a recovered manager waits one cooldown, 90 s, before its first instruction: until then `take` throws `OrderKeysRecovering` (message "the order keys are recovering; try again in a moment", with `readyAtMs`), and `await keys.waitUntilReady()` waits it out. `keys.recovering` says whether it is waiting, and the wait is kept in the checkpoint (`recoveringUntil`) so a restart does not shorten it.
- One seed, one client at a time. A checkpoint that matches the view is trusted as this client's own history; if another process signs with the same seed meanwhile, it can rotate through the saved keys and back, and the checkpoint would then miss keys that process retired. Give each device or process its own seed, or stop every other one before starting with a shared seed and use `fromView`.
- `restore` finds a live key anywhere below `nextIndex` plus the window, not only near `nextIndex`, because reused keys sit low. It searches only `[0, nextIndex + window)` and throws ("use fromView") quickly when a key is not there; `fromView` is the full search.
- `OrderKeyManager.fresh`, `fromView` and `restore` take `{ nowMs }` to replace the clock in tests. `REUSE_COOLDOWN_MS` and `parseOrderKeyCheckpoint` are exported.
- An observer who learns one order key can now list the signatures of that key and tie together the orders it signed; the order book, positions and balances stay hidden.

## 0.11.0

For the program that holds take-profit and stop-loss triggers. Every market has a sealed trigger book, and every order-key instruction names it, so apps built on 0.10 must move to this version before the program changes. The wire changed (three instructions were renamed, two account lists changed and the seat's bytes mean something else), so an earlier client's calls fail loudly rather than misdecode.

- `MAX_PERP_MARKETS` is 6: the program refuses a seventh perp market (`TooManyPerpMarkets`).
- The exchange's layout has two phases. An exchange the earlier build made reads `layoutState` `"preActivation"` (`EXCHANGE_LAYOUT_PRE_ACTIVATION`, "NWX2") until the admin has scanned every seat and activated it; it then reads `"live"` (`EXCHANGE_LAYOUT`, "NWX3"). `seatCapacity` is set in both. Before activation only the migration and a few admin instructions run; the others fail with `LayoutNotActive` (`LAYOUT_ERROR`, with `LAYOUT_ERROR_MESSAGE`).
- `scanSeatLayout(admin, count)` and `activateLayout(admin)` are the two migration instructions, and `Addresses.layoutScan` and `decodeLayoutScan` read the scan's progress (`{ cursor, capacity }`). Activation is refused until the cursor equals the ledger's capacity and the exchange is paused.
- `decodeSeat(data, layout, offset?)` and `decodeLedger(data, exchangeLayoutWord)` take the seat layout: `seatLayoutOf(exchange.layout)` gives it (1 before activation, 2 after), a view snapshot's own `layout` names its seat's, and 0 is the 448-byte seat. At layout 2 the access lists are one byte each, `Seat.seatEpoch` and the 24-bit `slotGenerations` are read, and `SNAPSHOT_LAYOUT_IDENTITY` names it; layouts 0 and 1 still decode. `View.snapshotOld` is true for any snapshot not at layout 2: sync to rewrite it.
- `updateMarket`, `setPriceSource` and `setQuoteSource` send the program's `update_market_v2`, `set_price_source_v2` and `set_quote_source_v2`; the earlier names are gone from the program. `syncPrice` names the exchange first, read-only.
- `setOrderKeys` and `setOrderKeysSigned` take no market list: their accounts are the owner (or the proof), the view, the exchange and the ledger, writable. A reset by a seated owner moves the seat to its next epoch, which ends its triggers everywhere without a trigger book named. `OwnerReplacement.perpMarkets` is gone.
- A perp market's trigger book is always sized for `MAX_SEATS` seats (`PERP_TRIGGER_BOOK_LEN`, `TRIGGER_BOOK_VERSION` 2) whatever the ledger holds, so `setupTriggerBook` needs no extended ledger first. `decodeTriggerBookHeader`, `decodeTriggerRecord` (80 bytes, no client id, with the seat epoch and a 24-bit generation) and `triggerBookIsCurrent` read a book through a port that serves it; `TriggerRecord.blockedByRestingOrders` and `TRIGGER_FLAG.blockedByRestingOrders` are new.
- A trigger status of `blockedByRestingOrders` (`TRIGGER_STATUS.blockedByRestingOrders`, 3) says a stop was refused for margin the seat's own resting orders hold; the orders are left alone and `nextAttempt` is when it is tried again.
- `fireTriggers` refuses 0 and more than `MAX_FIRES_PER_PASS`. A `sweepTriggers` call may stop before its slots; the book's `sweepCursor` is where the next call resumes.

- `Addresses.triggers(marketId)` is the book, at `["trigger", market_id]` (`TRIGGER_SEED`). Every builder of an order-key instruction (`placeOrder`, `cancelOrder`, `cancelAll`, `syncView`, `liquidate`, `liquidateRange`, `transferBetweenBalances`) now names it, writable, after the stats account and before the risk accounts.
- `setTrigger(call, { kind, triggerPrice, worstPrice, size, expiry?, secret })` and `cancelTrigger(call, kind)` are order-key instructions; `TraderClient.setTrigger(marketId, trigger)` and `TraderClient.cancelTrigger(marketId, kind)` send them. `kind` is `TRIGGER_KIND.takeProfit` or `stopLoss`; a `size` of 0 closes whatever position stands when the trigger fires. A refusal that depends on the seat's position, side or other trigger is a result with status `RESULT_STATUS.refused` and its `code` (`TRIGGER_ERROR` for the new ones), never a thrown error; `TRIGGER_RESULT_KIND` names the two result kinds. The result's `clientOrderId` is the trigger's own id.
- `fireTriggers(marketId, maxFires, riskMarkets?)` and `sweepTriggers(marketId, count)` are for anyone and carry no key. Firing places the reduce-only market order of each due trigger, at most `MAX_FIRES_PER_PASS`; a sweep reads up to `SWEEP_TRIGGER_SLOTS_PER_CALL` slots and returns nothing.
- `createTriggerBook(admin, marketId)` and `finalizeTriggerBook(admin, marketId)` set up a market's book, with `growAccount` and `GROW_KIND.triggers` between them; `setupTriggerBook(connection, admin, marketId, kind)` runs the three. A perp market's book is `triggerAccountLen(MAX_SEATS)` bytes (a spot market's holds none). A market needs its book before anyone trades on it.
- The trigger book is sealed, so no client can read it through a public endpoint (only a test reads one, through the rollup's own port). The trader's own view shows the status of their triggers instead: `view.snapshot.triggerStatus` is `{ marketId, takeProfit, stopLoss }`, each `{ state: "armed" | "unfillable" | "blockedByRestingOrders" | "gone", nextAttempt? }`, as of the last `syncView` on that market, or `null` when unknown (any other call rewrites the snapshot, and so does a successful `setTrigger` or `cancelTrigger` on that market, so sync again). `unfillable` means no order could carry the trigger's fixed size now: at the market's current mark if the trigger is crossed (where the worst price is clipped around the mark), otherwise at the prices it was set with. It follows the market, so a lowered minimum or a position that shrank to the trigger's size reads `armed` at the next sync. `nextAttempt` is absent unless a fire attempt found it unfillable, so a minimum raised after the set reads `{ state: "unfillable" }` at the next sync.
- The orders a trigger places carry the trader's own `secret` (16 bytes, drawn with `randomSecret` as for `placeOrder`), so the receipts of a fired order are `receipt(secret, fillSeq, role)`; pass the secret to `ownFills`. `TraderClient.setTrigger` draws one when the trigger carries none and returns it.
- `resetSlotGeneration` is gone, and so is the slot that stopped taking triggers at 255 positions: a slot's generation is 24 bits, and past it the seat moves to its next epoch and every slot starts again. `Seat.slotGenerations` lists the generation of every physical slot, untagged ones included, and `Position.generation` is the same number for a tagged slot; `Seat.seatEpoch` is the epoch.
- `TRIGGER_ERROR` (163, 164, 166 to 174) and `TRIGGER_TRANSACTION_ERROR` (6163 and so on) name the trigger refusals; 165 is retired and never reused.
- The move to the grown ledger is over, so its builders and names are gone: `migrateExchange`, `createRelayoutLedger`, `relayoutSeats`, `finishRelayout`, `relayoutLedger`, `Addresses.legacyLedger`, `Exchange.relayoutNext`, `EXCHANGE_LAYOUT_RELAYOUT`, `LEGACY_LEDGER_SEED`, `LEGACY_LEDGER_PREFIX`, `LEGACY_SEATS`, `LEGACY_LEDGER_LEN` and `RELAYOUT_SEATS_PER_CALL`. `layoutState` is `"unmigrated"` or `"live"`. The refusals 157, 158 and 160 to 162 are gone; the other numbers are unchanged. `decodeLegacySeat` stays, for views not synced since the move.

## 0.10.0

For the program that reads MagicBlock's price oracle alone. The program has no second price, so the client has no breaker, no mark source and no price update to post.

- A market's price source is a MagicBlock feed number: `PriceSourceSettings` is `{ feed, baseDecimals, quoteDecimals }` (SOL/USD is feed 6, USDC/USD is feed 7), and `QuoteSettings` is `{ feed, depegBps, maxAge }`. The exponent is fixed at -8. `magicblockPriceAccount(feed)` is the account the market reads; the receiver and push-oracle ids and the account helper built on them are gone.
- `syncPrice(marketId, oraclePrice)` takes the market, the price feed and the one MagicBlock account, with no fourth account. `syncQuote(oraclePrice)` takes the exchange and the USDC account.
- `setPriceSource(admin, marketId, feed)` rebinds a market to a feed number while the market is paused; a market with positions keeps its mark. `setQuoteSource` binds the USDC guard to a feed number. `setMarkSource` is gone.
- `SourceBinding` and `QuoteGuard` carry `feed` where they carried `feedId`, and no `maxConfBps`. `Market` loses `breakerBps`, `markFeed`, `breakerAge` and `liquidationBand`.
- The operator entry point drops the breaker, the liquidation gate and the paid reference price: `firstSyncFailure(observation, clock, limits)` checks one MagicBlock observation, `checkedObservation(address, account, bound)` reads one as the program does, `referenceSources(lot, fetch)` and `launchReferenceSources(fetch)` take only the public exchanges, and `MAINNET_MARK_SOURCE` is gone. `maxAgeLiquidation` is gone from `MarketLimits` and `MarketParams`: liquidation uses `maxPriceAge` and is refused unless every market it values is healthy. `SourceRecord.conf` and `QuoteGuard.conf`, and `QuoteGuard.expo`, are gone (reserved bytes). The mainnet profile launches with `maxPriceAge` 10, since MagicBlock publishes about ten times a second with whole-second publish times.

## 0.9.0

For the program that grows its trader ledger and holds four markets per seat. A trader no longer gets a seat when its view opens: the first collateral deposit takes one, and an empty seat goes back to the exchange. Apps built on 0.8 must move to this version before the program changes, because the seat layout and several instructions' accounts changed.

- A seat is 304 bytes (`SEAT_LEN`) and holds up to `SEAT_SLOTS` (4) markets. `Seat.perp` is gone: read positions with `positionOn(seat, marketId)`, or `seat.positions`, each tagged with its `marketId`. `decodeSeat` reads the new layout and `decodeLegacySeat` the 448-byte one.
- The ledger lives at `["ledger-v2"]` (`SEEDS.ledger`), sized from its length (`ledgerSeats`, `ledgerLen`); `freeSeats` walks its free list. `LEGACY_LEDGER_SEED` names the old one.
- A view records `NO_SEAT` until a deposit seats it. An order-key call on an unseated view throws `NotSeated`; `TraderClient.confirmSeat` runs `sync_view` and says whether the seat is held. `seatDepositRefusal` says why a first deposit would be refused before anything is signed.
- `openTrader` and `openTraderSigned` take no ledger; `deposit` takes the view writable; `setSeatAccess` takes the view and `bigint` market lists.
- `decodeExchange` adds `layoutState`, `minSeatDeposit`, `relayoutNext` and `seatCapacity`. The custody cap and `setCustodyCap` are gone.
- New builders: `extendLedger`, `migrateExchange`, `liquidateRange`, `coverShortfallRange`, `releaseEmptySeats`, `createRelayoutLedger`, `relayoutSeats`, `finishRelayout`; `TraderClient.liquidateRange`. A liquidation whose liquidator has no free slot reports `liquidatorSlotsFull`, and a full seat refuses an order with `SlotsFull` (93).

## 0.8.2

A wait that was computed from a clock reading and came out slightly negative no longer makes Node print `TimeoutNegativeWarning`; it is treated as no wait.

## 0.8.1

`verifyOwnerSignature` and the proof builders also take the off-chain message specification's header (`"spec"`), which the program accepts; pass `programId` to `verifyOwnerSignature` for it to be checked. 0.8.0 as first packed knew only `"raw"` and `"envelope"`.

## 0.8.0

The owner can consent to opening a trader and to replacing its order keys by signing a message instead of a transaction, and an order key can withdraw to the owner's own token account. Nothing existing changed, except that `View.ownerNonce` now reads the counter of owner key replacements, signed or not (`set_order_keys` moves it too), and that the package depends on `@noble/curves` 1.9.7.

- `ownerActionMessage` is the text to sign. `ownerExpiry(rollupClockSeconds, lifetime = 100)` is the expiry to put in it (never more than `MAX_OWNER_EXPIRY_AHEAD`, 120 seconds, past the rollup's clock), and `verifyOwnerSignature(message, signature, owner, programId?)` checks a signature before anything is paid for, returning `"raw"`, `"envelope"`, `"spec"` (the Anza off-chain message specification's header, `ownerActionSpecEnvelope`, checked when `programId` is given) or null.
- A hardware wallet signs the Solana off-chain message format, not the raw bytes. `ownerActionEnvelope(message)` is that wrapping (version 0, limited UTF-8), and the program takes either form of exactly the action's text. `Instructions.openTraderProof` and `setOrderKeysProof` take the form (`"raw"` by default) the signature covers.
- `openSignedTransaction(connection, instructions, gate, open)` and `replaceKeysSignedTransaction(connection, instructions, feePayer, replacement)` build and sign the whole transaction, the proof first. The gate pays for the open; any key can pay for the replacement, since the owner does not sign it.
- `OWNER_ERROR` (151 to 154) and `OWNER_TRANSACTION_ERROR` (6151 to 6154, as `TransactionFailed.code` reports them) name the refusals.
- `TraderClient.withdrawByKey(token, asset, amount, expirySeconds?)` pays the owner's associated token account for the token's mint. The program writes no result for it, so the client reads the key swap in the view instead; a refusal throws `TransactionFailed` with the key still live, and a withdrawal sent but not seen throws `WithdrawalUnknown`, whose `settled` resolves to the withdrawal, to null once it can no longer run, or to a `WithdrawalUndetermined` (`undetermined: true`) when the owner replaced the order keys since the send (`View.ownerNonce` moved), because the replacement key in the slot is then no proof the withdrawal ran: read the owner's token account to tell. It is never reported as withdrawn in that case. It names every perp market the exchange has, which fits one packet for at most seven; an exchange with eight perp markets cannot use it.

## 0.7.0

A second entry point, `@noirwire/orderbook/operator`, holds what an operator decides without a network, a file or a key: the test and mainnet profiles' settings, reading a MagicBlock price account, the reference price a first mark is checked against, the launch steps and the check before `resume_market`, the access lists' values, and whether a deployed program is the mainnet build. Nothing in it reads the environment, and every function that asks a server takes a `fetch` to ask with. The main entry point is unchanged.

```ts
import {
  MAINNET_MARKET,
  gatherQuotes,
  launchReferenceSources,
  referenceOf,
} from "@noirwire/orderbook/operator";

const { quotes } = await gatherQuotes(launchReferenceSources());
const reference = referenceOf(quotes); // quote atoms per lot of MAINNET_MARKET
```

## 0.6.0

This version removes what earlier versions kept only so old callers would still compile. TypeScript names every caller it breaks.

- `TraderClient.transferBetweenBalances(toCollateral, spotToken, amount, expirySeconds?)` and `TraderClient.liquidate(marketId, target, size, worstPrice, expirySeconds?)` no longer take a `riskMarkets` array before `expirySeconds`. Plain JavaScript that still passes the array followed by `expirySeconds` now hands the array over as the expiry: drop the array.
- `PlaceOrderOptions.riskMarkets` is gone. Every call already names every perp market the exchange has, read from the exchange. `OrderKeyCall.riskMarkets` and the `riskMarkets` of `Instructions.withdraw` stay: they are what the builders name.
- `LIQUIDATION_STATUS` loses `targetSeatNotOpen`, `noPosition`, `notLiquidatable` and `worstPriceExceeded`, which the program never writes: it records each of them as `nothingToLiquidate`.
- `headerLen` is gone; `HEADER_LEN` is the same number.
- `ExchangeUpdate` no longer has a `collateralToken` field. The collateral token is fixed when the exchange is created, and `updateExchange` never sent it.

## More

The whole repository, its design documents and what the program does and does not guarantee are in the [root README](../README.md). This package is the client only; the program is in `programs/` and the rules it enforces are in `docs/RULES.md`.
