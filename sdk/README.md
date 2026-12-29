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

Every call reads the exchange's perp markets, at most every 30 seconds, and names all of them whatever market it is for, so that the public accounts a call names do not tell what kind of call it is. On the next layout every call asks the compute budget program for the whole ceiling, `MAX_COMPUTE_UNITS`, which covers its costliest order. On the current layout, by default no call asks for compute: `cancelAll`, `liquidate`, `liquidateRange` and `liquidateAccounts` are sent with the program's `extend_compute` instead, for 400,000 units. A request for compute is public, so a client that asks for it on one kind of call marks that call. The `computeUnits` option closes this: when it is set, every call the client signs with an order key (an order with or without exits, a cancel, a sync, an exit set, replaced, listed or cancelled, a liquidation, a transfer, a withdrawal) asks for that same number of units, and none is sent with `extend_compute`. Pick one number that covers the costliest call the client sends; a number outside 1 to `MAX_COMPUTE_UNITS` throws when the client is made.

```ts
const client = new TraderClient(
  connection,
  connection,
  owner.publicKey,
  keys,
  PROGRAM_ID,
  {
    computeUnits: 1_400_000,
  },
);
```

On the next layout, `listExits(marketId)` returns the live exits of the position on that market, each an `ExitLine` with its `handle`: `list_exits_v4` writes them into the trader's own view, which only the owner reads, and the client reads the view back and decodes it with `exitsOfView(data)`; a view another call wrote over before the read throws, and the list is sent again. No public account and no log line holds an exit. `replaceExit(marketId, handle, spec)` swaps one exit for a new one of the same kind in one call; the result's `orderSeq` is the new handle, and a refusal is a result whose `code` says why. `cancelExits(marketId)` takes back every exit of the position, without handles; the result's `cancelled` says how many went. The client builds these three itself, with `InstructionsV4`'s `listExits`, `replaceTrigger` and `cancelExits`, and not through its `instructions` option: before each call it reads the root record and names the risk pages of the market and of every perp market it holds, the market's extension when it has one, and, once the pool is on, every pool page. Where the exchange has no root record (the current layout), each throws before anything is signed. The three builders name the accounts of `setTrigger`, those of `placeOrder` with the market's extension and heap, and a list or a cancel of every exit takes the same arguments whatever the position holds, so the public accounts of a list, a replace or a cancel of every exit do not say which it was or how many exits the position holds. Their results are of kind `EXIT_RESULT_KIND` (`listExits` 13, `replaceTrigger` 14, `cancelExits` 15).

Save `keys.checkpoint` after every call and pass it to `OrderKeyManager.restore` to start a later session without searching the derivation from the start.

## The next layout

The next account layout (eleven markets, a pool of positions, a sidecar account) is served by the `_v4` instructions, which `InstructionsV4` and the classes beside it build; everything below is exported from the main entry point. A client sends the next layout's calls only to an exchange that is on it, and reads which one from the exchange's layout word:

```ts
import { EXCHANGE_LAYOUT_NEXT, decodeExchange } from "@noirwire/orderbook";

const exchange = decodeExchange(account.data); // the data of Addresses.exchange
const onNext = exchange.layout === EXCHANGE_LAYOUT_NEXT; // "NWX4"
```

`exchange.layout` is `EXCHANGE_LAYOUT_NEXT` on the next layout and `EXCHANGE_LAYOUT` on the current one (`layoutState` reads `"live"`); the next layout's seats are the current layout's, so `seatCapacity` is set on both. Whether the pool is on is in the root record: `decodeRoot4(data).homePages` is `HOME_PAGES_ON` once it is, and `Root4.gates` holds the feature bits (`ISOLATED_MARGIN`, `INBOX_CREDIT`, `SIZING`, `PROFIT_WAIT` and the others).

The calls that value a seat name risk pages and, once the pool is on, pool pages (`PoolPart`: `poolPages` is `POOL_PAGE_NUMBERS`, or at least `homePageOf(seat)` for a call on the caller's own seat that holds a position in the pool). The examples below take `call` as a `PlaceOrderV4Call`: an order key's usual fields plus `riskPages` and, where it applies, `poolPages`.

### Deposits and withdrawals

`deposit` and `withdraw` take a final `principal` argument, `false` by default. An exchange whose pool is on (`homePages` is `HOME_PAGES_ON`) tracks each seat's principal in the sidecar account, whatever `PROFIT_WAIT` says, so every call that moves collateral names the sidecar writable: pass `true` there, and leave it `false` otherwise (`PrincipalUnnamed` when it is missing). A spot withdrawal writes no principal and needs it only when it empties a seat that lists no exit, which gives the seat back and sets its principal to zero; pass `true` for a spot withdrawal that may do so, since a writable sidecar is never refused once the pool is on. `closeTrader(owner, principal)` takes the same argument: closing a seat once the pool is on needs `true`. The default stays `false` for all of them.

```ts
const next = new InstructionsV4();

next.deposit(depositor, from, token, owner, asset, 1_000_000n, true);
next.withdraw(owner, to, token, asset, 500_000n, riskPages, poolPages, true);
```

`withdrawByKey(orderKey, owner, replacement, expiresAt, to, token, asset, amount, riskPages, poolPages?, principal?)` is the same withdrawal signed by an order key. A seat's principal is `principalOf(sidecarData, seat)`.

### The deposit inbox and claims

A depositor pays on Solana with `baseDeposit(depositor, mint, amount)` of `InboxInstructionsV4`; the rollup then decides each record in order with `inboxCredit(depositors, refundable?, principal?)`. A record that cannot be credited because of its depositor (no usable view, or no seat free) leaves the queue for the depositor's entry of the claim book with `inboxClaim(depositor)`. The book is one account that exists before any record needs it, so no call of the deposit route creates an account. The depositor then ends the claim in one of two ways, and each removes its entry:

```ts
const inbox = new InboxInstructionsV4();

inbox.creditClaim(owner, true); // credit the whole claim to the seat
inbox.refundClaim(owner, to, token); // or pay it back out of custody to `to`
```

`claimBook` is the book's address, `decodeClaimBook(data)` reads it (`count`, `capacity`, `entries`) and `claimOf(book, depositor)` gives a depositor's entry, or null. The book is public: one read shows every outstanding claim. `depositClaim(depositor)` and `decodeDepositClaim(data)` remain only to read the per depositor claim accounts of the layout before the book. `decodeInbox` and `decodeCursor` read the inbox and the rollup's cursor, and `dispositionOf(cursor, seq)` says what became of one record.

The exchange admin creates the book with `addClaimBook(admin)` (`CLAIM_BOOK_CREATE_ENTRIES` entries), grows it with `growClaimBook(admin, entries)` (at most `CLAIM_BOOK_GROW_ENTRIES` a call, never past `CLAIM_BOOK_MAX_ENTRIES`) and closes it when the deposit route is retired with `closeClaimBook(admin)`. `setInboxMode` names the book, and mode 1 is refused without it.

### Isolated margin calls

With the `ISOLATED_MARGIN` gate on, a seat holds a market in isolated margin: its own bucket of cash, so the market's loss cannot reach the rest of the seat. `MarginInstructionsV4` builds the two calls, with the order key's usual fields and the pool pages.

```ts
const margin = new MarginInstructionsV4();

margin.setMarginMode({ ...call, poolPages }, true); // isolated; false returns to cross
margin.moveIsolated({ ...call, poolPages, riskPages }, 250_000n); // into the bucket; negative takes out
```

`setMarginMode` is refused while the seat holds a position, an order or an exit on the market. `maxRemovable`, `bucketEquity` and `isBucketLiquidatable` value a bucket for a screen, `sidecarBuckets(data, seat)` reads the buckets and `bucketCashOfResult(view)` the cash a `moveIsolated` result reports.

### Exits sent with an order

`InstructionsV4.placeOrder(call, order, exits)` takes the take profits and stop losses the order carries, each an `ExitSpec` (`kind` from `EXIT_KIND`, `flags` with `EXIT_WHOLE` to close the whole position, or `shareBps` of what the order opens, and a `trigger` price and `secret`). The market's heap is named last when there are any, and a call carries at most `EXIT_LIMIT` (8).

```ts
next.placeOrder(call, order, [
  { kind: EXIT_KIND.stopLoss, flags: EXIT_WHOLE, trigger: 90_000n, secret },
  { kind: EXIT_KIND.takeProfit, flags: EXIT_WHOLE, trigger: 120_000n, secret },
]);
```

`orderWithExits(next, call, order, exits)` returns the transactions that send an order with more exits than fit one transaction: the order carries as many as fit and the rest follow as sets on the position the order opened.

### Account-wide liquidation

`liquidateAccounts(call, sweep)` builds `liquidate_accounts_v4`: each seat from `sweep.start` is valued once for all its markets, and a seat under maintenance is taken over on `call.marketId` when that is the lowest market it is due on. `AccountsSweep` is a `LiquidationRange` (`start`, `count`, `size`, `worstPrice`, `maxTakeovers`) with `fromMarket`, the first market still to try for the seat at `start`. Send it with the whole compute budget. The result's `orderSeq` carries the cursor, which `accountsCursor` reads:

```ts
const result = await client.liquidateAccounts(marketId, {
  start: 0,
  count: 64,
  size: 10n,
  worstPrice: 90_000n,
  maxTakeovers: 4,
  fromMarket: 0,
});
const { nextStart, nextMarket, named } = accountsCursor(result.orderSeq);
// the next call starts at seat `nextStart` and market `nextMarket`;
// when `named` is true the seat is due a takeover on `nextMarket`, which that call must act on.
```

### Sizing reads and loss settings

`sizingOf(root4)` reads the admin's sizing settings (`SizingSettings`: `keeperSteps`, and a gap and an insurance share for each of three groups). The pure helpers check a market against them as the program does while `SIZING` is on: `marginDeficit` and `marginUsedBps` for the margin rule, `groupLosses`, `groupAllowance` and `largestCap` for the group rule, `groupOf(assetClass)` for a market's group.

`lossSettingsOf(root4)` reads `{ profitWait, deadAfter }`, and `lossSettingsInBounds` checks a pair before `setLossSettings(admin, profitWait, deadAfter)` sends it. With `PROFIT_WAIT` on, a withdrawal above a seat's principal waits after an incident for `profitWait` seconds, never less than `MIN_PROFIT_WAIT` (3,600) and never more than `MAX_PROFIT_WAIT` (seven days), so a setting of 0 waits `MIN_PROFIT_WAIT`. `deadAfter` is `MIN_DEAD_AFTER` (3,600) to `MAX_DEAD_AFTER` (seven days), and the `WIND_DOWN` gate does not open before it is stored. `groupRoom(shareBps, insurance, spentByGroup, group)` is what a group may still spend.

With `GROUP_WAIT` on as well, profit waits only for the market groups a seat traded in during their wait, and for every seat while any market has an incident or records a loss, or inside the wait after a record. A risk page's `wideAt` (`decodeRiskPage`) is when a write last found such a record. The admin opens `GROUP_WAIT` only while nothing waits.

```ts
const { profitWait, deadAfter } = lossSettingsOf(root4Data);
const wait = Math.max(profitWait, MIN_PROFIT_WAIT);
```

### The vault

`VaultInstructionsV4` builds the vault's calls and `decodeVault(data)` reads it. A holder asks with `requestDeposit(owner, seat, amount, valued)` or `requestWithdraw(owner, shares)` (`cancelDeposit(owner)` takes a pending deposit back), anyone prices the epoch with `closeEpoch(payer, valued)`, and the holder moves what it is owed to its own seat with `claim(owner, seat, poolOn)`, `poolOn` true once the pool is on, when the claim names the sidecar writable. `valued` is a `ValuedCall`: `riskPages`, and `poolPages` once the pool is on. `valueOfShares(vault, shares)` is what shares were worth at the last close, `doorAdmits(vault, owner)` says whether the door lets an owner request a deposit, and `decodeVaultClose` and `decodeVaultOrderResult` read the return data of a close and of `vaultPlace` and `vaultCancel`.

```ts
const vault = new VaultInstructionsV4();

vault.requestDeposit(owner, seat, 1_000_000n, { riskPages, poolPages });
vault.closeEpoch(payer, { riskPages, poolPages });
vault.claim(owner, seat, true);
```

### Sessions

A stock or metal market has a session, `SESSION.open` or `SESSION.closed`, while the `SESSIONS` gate is on. `setSession(authority, marketId, session)` sets it, signed by the admin or by the key `sessionAuthorityOf(root4)` names (null for none). `decodeMarketExt(data)` reads the market's extension, `marketsWithExt(root4)` lists the markets that have one, and a call on such a market passes `withExt: true`.

```ts
next.setSession(authority, marketId, SESSION.closed);
```

### Winding down a market with a dead feed

With the `WIND_DOWN` gate on, the admin closes a perp market whose feed has been silent for `deadAfter` seconds at one settlement price, and anyone then settles every seat's position on it at that price, with no fee and no reward. Anyone else may start it too once the feed has been silent for twice `deadAfter`, at exactly the market's last mark, and not while the exchange is paused. `startWindDown(marketId, price, { starter, oraclePrice })` starts it, signed by `starter`, naming as `oraclePrice` the oracle account the market's feed is bound to (`decodePriceFeed(data).binding.account`): the program reads that account's newest observation too, so a feed that still publishes is never wound down, and any other account is refused with `WrongPriceAccount`. The admin's start runs while the exchange is paused, and the market is paused for good. `windDownBand(mark, params)` gives the prices it takes, within the market's `maxMoveBps` of its last mark, and is null for a market with no mark. `settleWoundDown(marketId, seat, accounts)` settles one seat and `settleWoundDownRange(marketId, start, count, accounts)` every seat of a range; `accounts` names the risk pages (the market's own, or every perp market's while `GROUP_CAPS` is on), each writable, since under `PROFIT_WAIT` a settlement may mark a closed market's row on any of them (`DebtMarkUnnamed` for a page named read only), and, once the pool is on, `poolPages`. A seat that holds nothing there is a success that changes nothing. A settlement runs while the exchange is paused, as a liquidation does, and is admitted by the market's own record, not by `WIND_DOWN`, which gates only the start. `decodeMarketExt(data).windDown` reads the record: `price`, 0 on a market that is not wound down, and the `shortLots` not yet settled.

```ts
const band = windDownBand(feed.price, market.params);
startWindDown(marketId, price, {
  starter: admin,
  oraclePrice: feed.binding.account,
});
settleWoundDownRange(marketId, 0, 64, { riskPages, poolPages });
```

## 0.16.0

- `GROUP_WAIT` is gate bit 15, and `decodeRiskPage` reads `wideAt`.
- `startWindDown` takes `starter` in place of `admin`: anyone may start it once the feed has been silent for twice `deadAfter`.
- `settleWoundDown` and `settleWoundDownRange` name the statistics record writable.
- `coverShortfall` and `coverShortfallRange` on the next layout, and `InstructionsV4.clearInsuranceSpent`, name the root record read only.
- `InstructionsV4.setFeatures(admin, gates, riskPages)` names every perp market's risk page when the change opens `GROUP_WAIT`.
- `VaultInstructionsV4.claim(owner, seat, poolOn)` names the root record and the sidecar; pass `poolOn` once the pool is on.
- `isolatedLiquidationPrice` is removed. `bucketEquity`, `isBucketLiquidatable` and `maxRemovable` still value a bucket.

## 0.15.0

- On the next layout every order fills at most 6 resting orders and cancels what it has left, and an order a fired exit places fills at most 5, the rest tried again at a later pass: every fill costs two steps of `NEXT_LAYOUT_MAX_STEPS` (15), whatever the order carries. A large order is split by the caller.
- On a market whose trigger heap the root record publishes, every `placeOrder` and `vaultPlace` names that heap last, with or without exits, since a fill can arm a maker's exits. Pass `withHeap` for those markets (`Root4.heapCapacities[marketId] > 0`); the program refuses the call with `MarketMismatch` otherwise. `TraderClient` passes it from the root record.
- Every deposit claim is an entry of one claim book: `claimBook` is its address, `decodeClaimBook` and `claimOf` read it, and the exchange admin builds it with `addClaimBook`, `growClaimBook` (up to `CLAIM_BOOK_MAX_ENTRIES`) and `closeClaimBook`. `inboxClaim`, `inboxSkip`, `creditClaim` and `refundClaim` name the book writable in place of a per depositor claim account, the rent vault and the magic program, and name the exchange read only. `setInboxMode` names the book read only, and mode 1 is refused without it. `CLAIM_BOOK_ERROR` gives the book's refusals as a failed transaction reports them. `depositClaim` and `decodeDepositClaim` remain only to read the claim accounts of the layout before the book.
- `RiskRow` decodes `owing`, 1 while a takeover or a wind-down's settlement has left a debt on a leg of the market that could still be taken.
- With `PROFIT_WAIT` on, a liquidation or a wind-down's settlement that names a risk page read only is refused `DebtMarkUnnamed` before any seat is valued. The builders name every page writable.
- A close by `setSession` is recorded whatever the market's mark: stale, unhealthy or paused. `startWindDown` is refused with `WindDownEarly` until the market's mark is also older than its `maxPriceAge`.

## 0.14.0

- `rollupBalanceStep` and `rollupBalanceTransaction` say what the owner's token account, which a next-layout withdrawal pays into, still needs before the rollup shows it (`create`, `delegate` or `wait`) and build the Solana transaction for a `create` or `delegate` step. A balance delegated to another rollup throws.
- `TraderClient.setMarginMode(marketId, isolated)` and `moveIsolated(marketId, amount)` put a next-layout market in isolated or cross margin and move collateral into or out of its bucket, valued from the root record like the exit calls.
- On the next layout every call `TraderClient` signs with an order key asks for `MAX_COMPUTE_UNITS` when `computeUnits` is unset, so no call is marked by the compute it asks for; the current layout is unchanged.
- `RiskRow` decodes `debtWaits`, 1 while a takeover or a wind-down's settlement has marked the market's leg in debt while its mark could not act, and `woundDown`, 1 once the market is wound down and its mark is its settlement price.
- `InstructionsV4.withdraw` and `withdrawByKey` no longer take `woundDown`: a position on a wound-down market is valued from its risk row, so neither withdrawal names a market's extension.
- `deadAfter` is now `MIN_DEAD_AFTER` (3,600) to `MAX_DEAD_AFTER` (seven days), never 0, and `lossSettingsInBounds` checks it so.
- `referenceOf` counts only quotes whose source stamps a time (`Quote.timed`), and its highest counted price must be within `SOURCES_AGREE_BPS` of its lowest, not only its middle two. A crypto market's reference is the median of Coinbase and Bitstamp; Kraken's price is read and shown but not counted.

## 0.13.0

The next layout's client surface is documented above and brought up to date with the program: the account-wide liquidation builder and its cursor reader, deposits and withdrawals with `principal`, the claims that close when credited or refunded, isolated margin, exits sent with an order, listed, replaced and cancelled, the compute request, sizing reads, loss settings, the wind-down and the vault.

- `InstructionsV4.liquidateAccounts`, `TraderClient.liquidateAccounts` and `accountsCursor` send and read the account-wide sweep.
- `deposit`, `withdraw`, `withdrawByKey`, `inboxCredit` and `creditClaim` take `principal`, which names the sidecar writable so the seat's principal follows the money. Pass it once the pool is on, whatever `PROFIT_WAIT` says. `InstructionsV4.withdraw` and `withdrawByKey` also take `woundDown`, the ids of the wound-down markets the seat holds a position on, whose extensions they name read only and last, so that while `sessions` is open each is valued at its settlement price.
- `InstructionsV4.listExits`, `replaceTrigger` and `cancelExits` build `list_exits_v4`, `replace_trigger_v4` and `cancel_exits_v4`, with the accounts of `setTrigger`; `exitsOfView` decodes the list a view holds, and `EXIT_RESULT_KIND` gives their result kinds. `TraderClient.listExits`, `replaceExit` and `cancelExits` send all three, valued from the root record; they need no `instructions` option.
- `TraderClient`'s `computeUnits` option asks for the same compute on every call it signs with an order key, exits included, and drops `extend_compute`; it throws when the client is made for a number outside 1 to `MAX_COMPUTE_UNITS`.
- `startWindDown`, `settleWoundDown`, `settleWoundDownRange`, `windDownBand` and `WIND_DOWN` build and check the dead-feed wind-down, and `decodeMarketExt(data).windDown` reads its record. `startWindDown` names the oracle account the feed is bound to. Both settlements name every risk page they are given writable, as the liquidations do; `decodePassedOver` reads the seats a range passed over from its return data.
- `InstructionsV4.closeTrader(owner, principal)` names the sidecar writable with `principal`, which closing a seat needs once the pool is on. A spot withdrawal that empties a seat that lists no exit needs `principal` too once the pool is on.
- On the next layout every order fills at most 8 resting orders and cancels what it has left, and an order a fired exit places fills at most 6, the rest tried again at a later pass: every fill costs a step and a half of `NEXT_LAYOUT_MAX_STEPS` (15), whatever the order carries. A large order is split by the caller.
- `creditClaim` and `refundClaim` close the claim and give its rent back to the exchange, so they name the exchange writable and the rollup's rent vault and magic program.
- `PoolPageSupply` is `{ capacity, low }`: a page is `low` once fewer than `POOL_LOW_PERCENT` of its slots were free above its reserve at the last publish. No count of free slots is public.
- `decodeMarketExt(data)` reads `marginRiseBps` and `marginRiseAt`, the rise of maintenance announced and when, 0 for none, and `pauseChangedAt`, when the market last entered or left paused. On the next layout `updateMarket` raising `mmBps` announces the figure and lands nothing else; the same call sent again a full day later, a day in which neither the exchange nor the market was paused, applies it.
- The operator entry point's `referenceSources(lot, fetcher, market, now)` takes the launch market's symbol (`"SOL"` unless given) and the clock in seconds (`Date.now() / 1000` unless given), and gives every public source that prices that market: three exchanges' USD pairs for a crypto market, three quote services for a stock, the S&P token's exchanges and its fund's quotes, and two spot feeds and a quote service for gold and for silver. A price its source stamps more than `MAX_QUOTE_AGE_S` (120) seconds from `now` is refused, so a closed market's last trade never makes a reference. `EXCHANGES` is gone.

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
