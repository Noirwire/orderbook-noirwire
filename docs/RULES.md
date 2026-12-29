# NoirWire order book: trading rules

The exact rules the program enforces. Every rule here has a test. Where this file and
the code disagree, one of them is a bug.

All quantities are integers. Intermediate products use 128-bit integers. Every
operation is checked, and an overflow fails the instruction and changes nothing, with
these exceptions:

- Where an error would reveal the book or another trader's seat, an overflow is an
  outcome like any other refusal there. A fill that does not fit the maker's balances
  counts as the maker failing its fill check, and one that does not fit the taker's,
  its fee, or the fee or insurance seat's balance as the taker failing (section 4).
  Arithmetic that does not fit on the target's side of a liquidation, once the target
  has been looked at, ends as a "nothing to liquidate" status (section 8). On the
  liquidator's side it fails the call and changes nothing, so a fault of the engine
  never reads as a liquidator short of margin; a ranged sweep passes over that seat
  instead, records nothing for it and goes on (section 8).
- Funding's totals and index skip what does not fit (section 7).
- The public statistics in `Stats` (the order count, the fill count and each market's
  volume) and the filled notional and fee that an order result reports to its sender
  stop at their largest value, because no money depends on them and a report must
  never fail a trade. Open interest is not a statistic and stays checked: the engine
  keeps it in the book, and `Stats` publishes the book's figure.
- A market's recorded uncovered shortfall stops at its largest value, 2^64 - 1 quote
  atoms, rather than fail a liquidation. While it is above zero, withdrawals stay
  stopped (section 6); it could understate a debt only beyond that amount.

## 1. Units

| Name       | Meaning                                                                   |
| ---------- | ------------------------------------------------------------------------- |
| quote atom | smallest unit of the quote token (nUSD has 6 decimals)                    |
| base atom  | smallest unit of the base token                                           |
| lot        | `base_lot` base atoms, set per market                                     |
| size       | a whole number of lots, greater than zero                                 |
| price      | quote atoms per lot, a multiple of the market's `tick`, greater than zero |
| notional   | `price * size`, in quote atoms                                            |
| bps        | one hundredth of one percent; ratios are stored in bps                    |

Fees and penalties round up against the payer, except that a liquidation penalty
capped by what the target can pay rounds down, the atoms that leaves going to the
insurance seat (section 8), and a source price scaled to quote atoms per lot rounds
down (section 9). The insurance seat's share of a perp fee rounds down, and the rest
goes to the fee seat (section 5); its share of a liquidation penalty rounds up, and
the rest goes to the liquidator (section 8), so no liquidator gains by splitting a
liquidation into small calls. Nothing else rounds: every other formula below is
exact in integers.

**USD points.** A mark is the price source's USD price in quote atoms per lot, one
quote atom for each millionth of a dollar at 6 decimals. So a perp pays in USD points
settled one for one in the collateral token, USDC on mainnet, whatever USDC trades
at: a point is a quote atom. Every balance, fee, funding payment and shortfall is in
quote atoms, so the exchange stays solvent in its own token at any USDC price. What
the convention costs a trader is the payoff's distance from SOL priced in USDC, which
is USDC's distance from one dollar; once that exceeds `depeg_bps`, the USDC guard
(section 9a) stops every perp position from growing, by a new order or a resting one.

## 2. Order types

Every order has a side, a size, a price and a 16-byte secret chosen by the client.
A market order's price is its worst acceptable price.

| Type                | Matches                                                                              | Remainder         |
| ------------------- | ------------------------------------------------------------------------------------ | ----------------- |
| Limit               | while the best opposite price is at or better than its price                         | rests on the book |
| Post only           | never; if it would match at all the whole order is refused as an outcome (section 3) | rests on the book |
| Immediate or cancel | as Limit                                                                             | cancelled         |
| Market              | as Limit, against its worst price                                                    | cancelled         |

Flags: `reduce_only` (perps only): the order may only shrink the trader's position; its
size is capped to the position at placement and again at each fill, and it never rests.
So `reduce_only` on a spot market, or together with post only, is refused with an
error (`InvalidOrderFlags`).

## 3. Acceptance checks, in order

A check that depends only on public settings, the mark price and the trader's own state
fails the instruction with an error. A check that depends on the contents of the book
never fails the instruction: the instruction succeeds, changes nothing else, and records
the outcome where only the trader can read it. Otherwise anyone could learn what is in
the book by reading the public error of an order sent, or only simulated. The
book-dependent outcomes are: a post-only order that would match, and an order that
would rest on a full side (checks marked _outcome_ below). A seat that sends real
orders still reads its own outcomes, and from post-only ones it can learn the best
price of each side inside the crossing band (`DESIGN.md` section 1).

An order is refused, changing nothing, if any check fails:

0. The instruction's expiry time has not passed, and is at most 60 seconds ahead of
   the rollup's clock when it executes. Every order-key instruction carries one. The
   program cannot see when an instruction was signed, so the bound is on execution: a
   signed instruction may run at any moment up to the expiry it names. The rollup can
   execute a transaction long after it was sent; an order must not fill at a price its
   sender chose for a moment long past.
1. Exchange and market are not paused, and the order's flags go together (section 2).
   A market in reduce-only status accepts only reduce-only orders, and cancels. A
   market whose price source is dislocated accepts no order at all (section 9).
   While the USDC guard does not pass, a perp accepts only reduce-only orders
   (section 9a).

   1a. Access (section 3a). A blocked seat sends only reduce-only orders
   (`SeatBlocked`). On a market whose maker list is on, an order that could rest
   (limit or post only, not reduce-only) needs its seat listed as a maker on that
   market (`MakerNotListed`). On a market whose taker list is on, an order that could
   match (limit, immediate or cancel, market) and is not reduce-only needs its seat
   listed as a taker there (`TakerNotListed`). These read only the market's public
   switches, the order's type and flags and the sender's own seat, never the book, so
   a refusal is an error.
2. Size is at least the market's minimum; price is on the tick; notional at the order
   price is at least the market's minimum notional. An order that carries an expiry of
   its own (section 4) is refused once that time has passed (`OrderExpired`).
3. Price is within the market's bands around the mark price. Two bands apply to every
   type. The crossing band (`band_bps`): a bid may be at most that far above the mark,
   an ask at most that far below it. It is smaller than the gap between initial and
   maintenance margin, so a fill at the edge cannot consume a trader's margin. The
   outer band (50%): no order may be further from the mark than that in either
   direction. It bounds how far an order may sit; what stops far-away or expired
   orders from holding a full side is the eviction of check 8 (an expired order is
   dead and goes first; one merely far away goes only when it is the worst). A market whose feed
   has never had a price has no mark, and every order on it is refused (section 9).
4. The price feed is fresh, unless the order is reduce-only. A reduce-only order is
   judged as if it filled in full. While that cannot raise the seat's worst-case size
   on the market (section 6), it skips this check and the margin check. It can raise
   it when the seat has resting orders on the order's own side that its position
   covered: once the position is gone they stand alone. Then the order needs a fresh
   feed here and on every market where the seat holds a position, and initial margin
   as in check 6, so a stale feed refuses it. Cancelling those orders first lets it
   through. A seat with a position or an order on a dislocated market is refused here
   on every perp, reduce-only orders included: it cannot be valued (section 9). With
   isolated margin this holds for each account on its own (section 9).
5. The trader has fewer than the per-trader open order limit on this market, if any
   part of the order could rest.
6. Spot: the trader's available balance covers the lock (section 5), and, for a bid
   that is not post-only on a market with a taker fee, one quote atom per step of the
   step limit on top (`MAX_STEPS`, section 4). Each fill rounds its own fee up, so a
   bid that takes in `n` fills can pay up to `n` atoms more than the one rounding in
   its lock. Those atoms are not locked; they only have to be there, so that a
   shortfall never shows up as an error that depends on how the book splits the fills.
   Perps: the margin check passes (section 6), except for a reduce-only order as in
   check 4. Then the position cap: the order's size, plus the trader's open orders on
   the order's side, plus its position if that is on the same side (long for a bid,
   short for an ask), is at most the market's `position_cap`. A position on the
   other side neither counts nor makes room, so a plain ask that would close a long
   and go short counts in full. A reduce-only order skips this check, so a position
   can always be closed. The check depends only on the settings and the trader's own
   seat, so a refusal is an error (`PositionCapExceeded`), and every order it lets
   rest can fill in full (section 6, "Fill checks").
7. _Outcome._ A post-only order that would match at all is refused whole.
8. _Outcome._ If a remainder would rest and that side of the book is full, it evicts
   one order and rests in its place. That is the side's lowest-priority dead order,
   wherever it sits, whatever the new price; with none dead, it is the side's
   lowest-priority order (the worst price, and the newest at that price), and only
   when the new price is strictly better than that order's. A dead order is an
   expired one, or one whose owner may not make on the market at that moment
   (section 3a: the seat is blocked, or the market's maker list is on and does not
   list it). Neither can fill as things stand, so it would otherwise hold its place
   until matching reached it.
   The evicted order is cancelled as in section 5, whoever owns it: what it locked
   returns to `available`, and a perp order's lots stop counting toward initial
   margin. Nothing public records it: no fill, no tape entry, no counter. Its owner
   sees it gone from its own view, as with an order matching cancels. At most one
   order is evicted per order. Otherwise the remainder is cancelled. Fills made
   before that point stand either way. An order resting at the worst price of a full
   side can be evicted again and again by strictly better orders that are then
   cancelled; that is the price of a full side, and no funds are at risk.

An immediate-or-cancel or market order that finds nothing to match succeeds with a
filled size of zero. That is also an outcome, never an error.

## 3a. Access lists

Each perp market has two public switches in its settings, the maker list and the taker
list, both off when the market is created, so every seat may make and take. The admin
sets them with `set_market_access` at any time, whatever the market's status or source
health, effective from that transaction. A spot market's switches are always off.

Each seat holds, sealed in the ledger, a maker list and a taker list (one bit per
market, one byte each, the exchange has at most 8 markets) and a block flag. They are clear when a seat is taken and
cleared when it is released. Only the admin writes them, with `set_seat_access`, which
names the owner and the owner's view (the view records the seat's index, so nothing is
searched), sets all three at once, and names only the exchange, the ledger, that view
and the book of every perp market, the same accounts whoever the seat is. For an owner
whose view holds no seat, setting any bit takes one (refused with `SeatTableFull` when
the table is full), and clearing every bit changes nothing and succeeds. The lists name
perp markets only.
Only the program reads them, and the seat's owner sees its own in its view. The fee
and insurance seats cannot be listed or blocked. A block holds on every market, spot
included. It does not follow its owner to a new seat; the gate's own policy must
refuse that.

The lists stop new resting orders and new exposure from matching only. A liquidator's
takeover is new exposure too, and only the block refuses it (section 8): an unlisted
seat may liquidate, past the position cap as well. A listed, unlisted or blocked
seat can always cancel, send reduce-only orders, move funds between its balances,
deposit, withdraw, sync and close, and it pays and receives funding as before. On
spot, where no order is reduce-only, a blocked seat can cancel and withdraw. A
deposit, `cover_shortfall` and a liquidation's target never read the lists. The lists
never refuse any of these; the pause, price-incident, margin and shortfall rules still
apply to them exactly as they do without the lists.

Clearing a seat's maker bit for a market cancels that seat's resting orders on that
market in the same instruction, whether or not the market's maker list is on, as
`cancel_all` would: what they locked returns, no fill, no tape entry, no counter. An
order cancelled this way is gone for good, whatever is set later. Setting a bit,
changing the taker list, switching a list on or off and blocking a seat cancel nothing.
A resting order whose owner may no longer make on its market, because the owner is
blocked or because the maker list was switched on over a live book, cannot fill; it is
cancelled when matching reaches it (section 4), or evicted first by any order that
would rest on its full side (section 3, check 8), and until then it stays on the book,
still locking what it locked. If its owner may make there again before matching or an
eviction reaches it, it is an ordinary resting order again and can fill at its old
price. That happens when:

- the seat is unblocked, and the market's maker list is off or lists it;
- the market's maker list is switched off, and the seat is not blocked;
- the seat is listed as a maker on that market, after its order was left on the book
  when the maker list was switched on, and it is not blocked.

Only the seat's own cancel or a cleared maker bit removes such an order at once. A
blocked seat cannot liquidate (section 8).

## 4. Matching

- Priority is best price first, then lowest sequence number. The program assigns the
  sequence number when it accepts an order. Sequence follows the order in which the
  rollup executed transactions; the rollup's operator decides that order.
- A fill executes at the resting order's price. Any improvement goes to the taker.
- If the next resting order belongs to the taker, that resting order is cancelled and
  matching continues. This counts as one step toward the step limit.
- One `place_order` performs at most `MAX_STEPS` fills and self-cancels. If the limit
  is reached while the order could still match, the remainder is cancelled, whatever
  the order type, and the result says so. It never rests a crossing order.
- Before each perp fill the engine checks both sides as they would be after it, at the
  current mark (section 6, "Fill checks"). A resting order that fails is cancelled and
  matching continues; this counts as one step. If the taker fails, matching stops and
  the remainder is cancelled. Both are outcomes, never errors.
- A resting order that now breaches the crossing band around the current mark is
  cancelled when matching reaches it, not filled. So is a resting order whose own
  expiry time has passed, and one whose owner is blocked or, on a market whose maker
  list is on, is not listed as a maker there (section 3a). Each counts as one step.
- A resting order may carry an expiry time of its own (optional, set at placement). A
  market maker that loses its connection cannot cancel, and nobody else can see its
  quotes; the expiry removes them.
- Each fill gets the market's next fill sequence number and is appended to the tape.

## 5. Spot money

A seat holds, per token, two disjoint amounts: `available` and `locked`.

- Bid: lock `price * size` plus the taker fee on that amount, rounded up. Ask: lock
  `size` lots. A bid that can take must also hold, unlocked, one atom per step for the
  rounding of each fill's fee (section 3, check 6).
- Fill, buyer side: `locked` quote falls by the amount reserved for the filled size;
  the buyer pays `fill_price * fill_size`; the difference returns to `available`; base
  `available` rises by the filled lots.
- Fill, seller side: `locked` base falls by the filled lots; quote `available` rises by
  `fill_price * fill_size`.
- The taker pays `taker_fee_bps` of the fill's notional in quote, rounded up. Makers
  pay nothing. A spot fee goes wholly to the fee seat, whatever the market's
  `fee_insurance_share_bps`: the insurance seat pays only from collateral (section 8),
  so a spot token balance in it could never cover anything.
- A perp fee is taken from collateral. Of each, `fee_insurance_share_bps`, rounded
  down, goes to the insurance seat and the rest to the fee seat, so insurance grows
  with trading and does not wait for an admin.
- Cancel or end of an order: whatever it still has locked returns to `available`.

## 6. Perpetuals money

One cross-margin account per trader. Per market a seat holds `base` (signed lots),
`quote` (signed quote atoms) and `funding_checkpoint`, in one of its four market
slots (below). A fill of `s` lots at price `p`:
buyer `base += s`, `quote -= p*s`; seller `base -= s`, `quote += p*s`. The taker's fee
is taken from collateral. When `base` returns to zero, `quote` is added to collateral
and reset to zero. There is no division anywhere in this accounting.

Collateral for perpetuals and the quote balance used for spot trading are two separate
balances of the same token, as on other venues that keep a spot wallet beside a
perpetuals account. A trader moves funds between them with one instruction, which
applies the withdrawal checks to the side being debited. No token leaves custody.

**Market slots.** A seat holds positions and resting orders on at most four markets at
once, in four slots. A slot belongs to a market by a tag, not by what it holds: the
first order that needs a market claims the first untagged slot, or failing that a
tagged slot that has gone empty (no position, no open lots, no resting order), which
is zeroed in full before it is retagged, its funding checkpoint included. When all four
slots hold something for other markets, the order is refused with `SlotsFull` (engine
code 93: "the seat already holds positions or orders on 4 other markets") before
anything matches, and the seat is left byte for byte as it was. The claim is part of
the order: a refusal anywhere undoes it. A perp order claims its slot at placement,
unless it is reduce-only and the seat has no slot for the market (no position, so it
is refused or cancelled as before, without claiming). A spot order claims one only
when an unfilled remainder will rest, so a spot limit that fills in full succeeds on a
fifth market, and one that would rest is refused. A liquidator's takeover claims a slot
too; when its own four are taken the liquidation ends with the status
`LiquidatorSlotsFull`, a fact about the liquidator's seat, not the target's, and a
ranged sweep stops on it like `LiquidatorMarginInsufficient`. Equity and margin are
sums over the seat's slots (an empty tagged slot adds zero), plus the market of the
order being checked when it has no slot yet. Flatten a market and cancel its orders
and its slot is free for another.

- **Equity** = collateral + sum over the seat's slots of (`base * mark + quote`), after
  funding is settled.
- **Worst-case size** on a market = max(`max(0, base + open bids)`,
  `max(0, -base + open asks)`), in lots.
- **Initial margin** = sum over the seat's slots of worst-case size `* mark * im_bps`.
- **Maintenance margin** = sum over the seat's slots of `|base| * mark * mm_bps`.
- An order is accepted only if, counting it as resting in full and reserving its
  taker fee, equity is at least initial margin.
- A withdrawal is accepted only if collateral covers it and equity after it is at
  least initial margin.
- While any market has a recorded uncovered shortfall, collateral withdrawals are
  refused for everyone, and the admin cannot collect the fee seat's collateral
  (section 12a). Otherwise the first to withdraw would be paid in full and the last
  would carry the whole loss. Spot balances, the collateral token's included, stay
  withdrawable: they are not claims on the perp pool, and collateral cannot move into
  them while the shortfall is recorded.
- In the same way, while any perp market's price source is dislocated or settling
  (section 9), collateral withdrawals, transfers out of collateral and the fee seat's
  collateral payout are refused for everyone. A known gap is about to be realised, or
  is being realised, and the first to leave would leave the loss to the rest.
- A seat with a position on a dislocated market cannot be valued, so every decision
  that depends on its equity is refused, a spot withdrawal included, as for a stale
  feed (section 9).

**Fill checks.** A fill happens at the resting order's price, which can differ from the
mark by up to the band. So acceptance at the mark is not enough. For each side of a
proposed fill, with that side's equity and margins recomputed as if the fill had
happened:

- if the fill increases that side's position size: equity must be at least initial
  margin for the taker, and at least the midpoint of initial and maintenance margin
  for the maker, the position afterwards must be at most the market's
  `position_cap` lots, long or short, and the USDC guard must pass (section 9a);
- if it does not increase it: either initial margin holds afterwards, or the fill must
  not make the account riskier: maintenance margin must not rise and the ratio of
  equity to maintenance margin must not fall (compared by cross-multiplication); an
  account left with no position on any market needs only equity that is not negative,
  so a trader can always close completely;
- in every case: equity must not be negative.

A fill increases a position when the position does not end flat and does not end
smaller on the same side; a change of side increases it. So while the USDC guard does
not pass, a resting order whose fill would open or grow its owner's position, or take
it past flat to the other side, fails its check and is cancelled; a taker can only be
reduce-only then, and never grows. The position cap is checked
here too, on the position a fill leaves, but for an order accepted under the current
cap it never fails: section 3, check 6 counted the order together with the position
and the open orders on its side, and no fill, close, cancel or eviction raises that
sum afterwards. It fails only for a resting order placed before the admin lowered
the cap, or whose owner has since taken over a position in a liquidation, and that is
an outcome like any failed fill check: the resting order is cancelled and matching
continues. A taker's order was counted at acceptance in the same instruction, so the
taker never fails it; if it did, matching would stop with the remainder cancelled.
A fill that does not increase a position is never refused by it,
so a reduce-only order, a close and a partial close always pass it, and a position
above the cap, after the admin lowered it or after a liquidation, can always shrink.
Liquidation does not check it
(section 8): a liquidator may take a position past the cap, since refusing would
leave a bankrupt position without a taker. The cap bounds what one seat builds; one
owner with several seats is bounded only by the gate's limit per person
(`SECURITY.md`, "Running a small mainnet market").

A market also has an open interest cap. A fill that would raise total long size above
it is treated like a failed taker check: matching stops and the remainder is cancelled.

No fill can therefore leave a seat owing more than it has. Only a move of the mark can
do that, and that is what liquidation and the insurance seat are for.

## 7. Funding

Each perp market has a cumulative index `F` (signed quote atoms per lot), a carry (a
fraction of one atom per lot, kept in 1/65536 units, below one atom in magnitude), a
last update time, and two totals since that time: the premium sum `P` and the counted
size `V`.

**Rate.**

- Funding is quoted per `FUNDING_PERIOD` = 8 hours (28,800 s), a program constant.
- `funding_cap_bps` is the most funding can charge in one period.
- One interval charges `funding_interval / FUNDING_PERIOD` of the period's rate. So a
  market's interval changes how often funding is paid, not how much.

**What a fill records.**

- A fill made by `place_order` on a perp market while the market's price feed is fresh
  and its source healthy (section 9) adds `size` to `V` and
  `size * clamp(price - mark, -c, +c)` to `P`.
  - `mark` is the mark in force when it filled.
  - `c = price * funding_cap_bps / 10000`, rounded down.
- A fill at its own mark records zero premium, whatever the mark does afterwards.
- Fills at a stale mark or while the source is settling, liquidation takeovers and
  resting quotes record nothing.
- If adding a fill's totals would not fit, the order's fills record nothing; `P` and
  `V` always move together.

**When `update_funding` acts.**

- Anyone may call `update_funding`. It fails only when the market is not a perp or
  when the exchange or the market is paused.
- It does nothing and succeeds in these cases:
  - `funding_interval` has not passed since the last update;
  - the market's source is dislocated or settling (section 9);
  - the mark is 0;
  - the mark is stale.
- An interval in which the market's source was dislocated or settling at any time is
  discarded by the first update once the source is healthy again: `P` and `V` are
  cleared and the last update time set to now, and `F` does not move. Neither a mark
  that stopped short of the source, nor the jump that settles it, nor premium measured
  before either, pays anyone funding. The last update time moves only while the source
  is healthy, so the update reads this from the market's last incident, which is kept
  after it ends: the interval is discarded when that incident opened at or after the
  last update.
- Otherwise it applies exactly one interval, clears `P` and `V`, and sets the last
  update time to now. Missed intervals are not caught up.
- Rebinding a market to another feed (section 9) also clears `P` and `V` and sets the
  last update time to then, so no premium measured under one feed is charged under
  another.
- Because a stale price no longer makes it fail, the built-in scheduler can call it.

**Step.**

- With `OI` the open interest at the update and `K = FUNDING_FEE_MARGIN = 4`, the step
  per lot is

  `P * funding_interval * taker_fee_bps / max(V * taker_fee_bps * FUNDING_PERIOD, K * OI * funding_cap_bps * funding_interval)`

  rounded toward zero in 1/65536 of an atom. It is 0 when both terms of the `max` are 0.
- It is then clamped to `+-mark * funding_cap_bps * funding_interval / (10000 *
  FUNDING_PERIOD)` at the current mark.
- Read plainly: the step is the size-weighted premium of the interval's fills, scaled
  to one interval. It is scaled down further when fewer than `K * OI * funding_cap_bps
  * funding_interval / (taker_fee_bps * FUNDING_PERIOD)` lots traded. The scaling is
  proportional, with no threshold to step over.

**Carry.**

- The carry is added to the step.
- `F` moves by the whole atoms, rounded toward zero, and the remainder becomes the new
  carry.
- An interval whose arithmetic does not fit moves neither `F` nor the carry, but still
  clears `P` and `V`.

**What moving funding costs.**

- In any interval, the clamped step before rounding, times `OI`, is at most one
  quarter of the taker fees paid on that interval's fills.
- Adding fills to an interval, including fills that dilute someone else's premium,
  changes the step times `OI` by at most `(1 + r) / 4` of the taker fees on the added
  fills, where `r` is the highest fill price in the interval over the lowest added one.
  When the fills are priced alike that is one half; fills sit within the crossing band
  of the mark, so `r` stays close to 1.
- Whoever receives funding holds at most `OI` lots. So trading to move funding loses
  about half of what it costs or more, whatever the open interest, band, cap, honest
  volume or number of seats.
- This requires `taker_fee_bps > 0` on every perp market and no maker rebate. A rebate
  or fee discount must be subtracted from `taker_fee_bps` in this rule and in section
  12.

**Settlement.**

- Whenever a seat's position on a market is touched (fill, liquidation, withdrawal,
  margin check), it first pays `base * (F - funding_checkpoint)` out of `quote` and
  sets its checkpoint to `F`. Longs pay when `F` rose.
- Because total long equals total short and `F` is an integer, funding sums to zero
  exactly. The carry belongs to no seat.

## 8. Liquidation

A trader is liquidatable when their equity is below maintenance margin and the mark of
every market being valued is usable. A mark is **usable for a liquidation** when its
market is healthy (section 9), neither dislocated nor settling, and the mark's publish
time is no older than that market's `max_price_age`, the age that blocks orders. A
liquidation, a sweep, and the draws on the insurance and fee seats that a liquidation
makes toward a bankrupt target all settle money at a mark, and nothing but the one
oracle stands behind a mark that has just jumped, so none of them runs on a mark that
is not usable.

The rule covers every market the liquidation values: the market being liquidated, every
market where the liquidator holds a position, and every market where the target holds
one. Otherwise the attempt ends before anything is settled. On the market being
liquidated, or a market where the liquidator holds a position, it ends as "stale
price", decided before the target is looked at; a price that stopped could otherwise
hide that the liquidator cannot carry what it takes over. The liquidator's markets
include those where it holds only resting orders, since its margin after the takeover
prices them too. A market where the target
holds a position ends it as "nothing to liquidate", like any other target that is not
taken over, so the status does not show whether the target holds that position.

So there is no liquidation while a market is dislocated or settling: a gap that settles
(section 9) becomes liquidatable again once its window has passed and a later
observation has returned the market to healthy. From then liquidation runs at the mark
by the steps below, unchanged: a target bankrupt at that mark is taken over at the
mark with no bonus, insurance pays its deficit as far as it reaches, and the rest is
recorded as a shortfall that stops withdrawals until it is covered. Ordinary and
reduce-only orders, including the orders that stops and take-profits fire, are not held
to this: they trade at their own prices, move no insurance, and never settle a debt at
the mark. Covering a flat seat's debt (section 8.6) reads no mark and is not held to it
either. Funding keeps its own checks (section 7).

No trader can read the ledger, so a liquidator cannot see who is unhealthy. `liquidate`
names a seat by number and is tried blind. Whether the target existed, had a position
or was healthy must not be visible to the public: those cases succeed, change nothing,
and the result is written where only the liquidator can read it. That includes the
liquidator lacking the margin to take the position, which only happens when the target
was liquidatable. An error can come only from who the caller is, a pause, invalid
arguments, or a takeover that fails inside the engine on the liquidator's side
(section 0), which a ranged sweep passes over, going on to the next seat. A blocked liquidator is refused with `SeatBlocked`, decided before the
target is looked at, because a takeover grows the liquidator's position. The lists
play no other part: any seat that is not blocked may liquidate, and any seat may be
liquidated (section 3a).

1. If the target holds no position on that market, or its equity is at least
   maintenance margin, it stops. Open orders weigh only on initial margin, so this test
   does not depend on them.
2. If the liquidation price of step 3 is worse for the liquidator than the worst
   acceptable price it states, it stops, and that is recorded like any other "nothing
   to liquidate" case.
3. Otherwise `liquidate` cancels every open order of the target on that market, and
   the liquidator takes over part of the position at the liquidation price:
   mark less the penalty when the target is long, mark plus the penalty when the
   target is short. The size is the smallest of: the requested size, the position, and
   the size that brings the target back to maintenance margin plus a buffer
   (`liq_buffer_bps`), counting each lot's full penalty, `liq_penalty_bps` of the mark
   rounded up to a whole atom. If what would remain is below the market's minimum
   size, the whole position is taken. The penalty per lot is that full penalty, but
   never more than the target can pay: its equity at the mark before the takeover,
   divided by its whole position on the market and rounded down, and zero when that
   equity is not positive. When this cap binds, what the rounding leaves of that
   equity, less than one atom per lot of the position, goes from the target to the
   insurance seat in the same takeover, so a later liquidation of the rest finds the
   same penalty per lot and no way of splitting the position into calls pays a
   liquidator more. A target bankrupt at those prices is therefore taken over at the
   mark and earns its liquidator nothing; a target that keeps part of its position can
   always pay the full penalty on its whole position, so the cap changes only a
   takeover of the whole position or of less than the size that restores margin.
3a. The penalty is split: `liq_insurance_share_bps` of it, rounded up, goes to the
   insurance seat, the rest to the liquidator, so a liquidation split into one-lot
   calls still pays the insurance seat its share. When the insurance seat is not open
   or could not take the credit, the liquidator keeps all of the penalty, and the
   target what step 3 would have sent the insurance seat.
4. The liquidator must meet initial margin afterwards, or it stops as "liquidator
   margin insufficient". Whenever `liquidate` stops, at this step or an earlier one,
   nothing changes: the cancellations of step 3 happen only together with the
   takeover.
5. If the target ends with no position and negative equity, the shortfall is paid from
   the insurance seat's collateral, and what insurance cannot cover from the fee
   seat's collateral, each as far as its collateral above zero reaches. Only if both
   together cannot cover it does the market go to reduce-only status, with the
   uncovered amount recorded on the market. The fee seat pays before anything is
   recorded so that a deficit smaller than the collected fees never stops every
   trader's withdrawals (section 6); its spot fees are token balances and pay
   nothing. Because of the cap in step 3, a target with a shortfall paid no penalty in
   this liquidation, so insurance and the fee seat pay the target's deficit at the
   mark and not a liquidator's bonus.
   Otherwise a seat of the same owner could take a position that went bankrupt after a
   price gap and be paid a bonus out of insurance. The cap does not stop the deficit
   itself: a position left unliquidated past bankruptcy costs insurance its deficit,
   and whoever held the other side of the losing trades, a second seat of the same
   owner included, keeps the matching gain. How far that can go is bounded by the move
   limit of sections 9 and 12, the open interest and position caps, and the insurance
   and fee seat balances (`SECURITY.md`; section 12 says how to size the open interest
   cap from them), except across a settled gap (section 9), which is realised at once
   and bounded by the open interest cap times the mark times the gap, less what
   margin covers, and by those balances. The cap is also computed at the prices this
   liquidation uses, with
   other markets at their last price, fresh or stale: a target that pays a full
   penalty here and later goes bankrupt on another market, for example when a stale
   feed catches up, leaves insurance a deficit that penalty made larger.
6. `cover_shortfall` may be called by anyone for a seat that has no position on any
   market and negative collateral, naming a market: the insurance seat pays what it
   can, then the fee seat from its collateral, together never more than that market
   has recorded, and that market's recorded amount falls by the same. A change in a
   market's recorded amount is public.
7. `reconcile_shortfall(count)` may be called by anyone: if debtors have repaid by
   deposit, the recorded amounts are lowered, market 0 first, until together they
   equal what flat seats still owe. It never raises one. It reads the next `count`
   seats of the table (`count` of zero is refused), from where the last call stopped,
   so a table too large for one transaction is read over several. The ledger header
   holds the sweep: the next seat to read (zero when none is under way), the
   `debt_epoch` it started at, and the sum of what the flat debtors read so far owe.
   The records change on the call that reads the last seat, and only if `debt_epoch`
   has not moved since the sweep started; that call then clears the sweep, and a sweep
   cannot be restarted or rewound, only advanced. `debt_epoch` rises, wrapping, on
   every liquidation that raises a recorded amount. Why a sweep never lowers a record
   below what flat seats truly owe, though its sum is taken over several transactions:
   it can only be short if debt moved to a seat already read. A repayment by deposit,
   or a cover, leaves a read seat over-counted (the records fall less) and an unread
   seat is read at its new value, and a cover lowers the record by the debt it
   removed; a seat released or taken holds no debt. A liquidation that leaves a read
   seat in debt is the one event that does, and it raises a record, so it moves
   `debt_epoch` and the sweep it falls in applies nothing. A sum that would overflow
   a `u64` stays at its maximum and the sweep applies nothing, since a clamped sum
   would be less than what is owed. `RECONCILE_SEATS_PER_CALL` = 8,192 is the batch
   the keeper sends, measured to fit the compute of one transaction even when every
   seat is a debtor. The program accepts any nonzero `count`; a larger one only risks
   the call running out of compute and changing nothing.
8. A recorded amount says on which market a debt was recorded, not whose debt it is:
   a cover may name any market that has a record, and a reconcile lowers whichever
   comes first. Only their sum is a fact about what flat seats owe (section 13.9b),
   so every rule reads the sum. Withdrawals stop while any market has a record
   (section 6), and the admin may return a market to normal status, which is
   possible only through `resume_market`, only while no market has one. So no
   market is resumed while any debtor still owes, and once every debtor has repaid
   and a reconcile has run, every market can be resumed.

## 9. Price source

**Binding.** Every market is bound to one price account and reads it alone, so the
exchange trusts one oracle, MagicBlock's price oracle, which keeps one account per feed
inside the rollup. The binding is fixed when the market is created: the feed number
(SOL/USD is 6, USDC/USD is 7), which the program turns into the oracle program's
address for the seeds `price_feed`, the provider's name and the number in decimal. The
account is owned by the oracle program. The market also records the exponent, one of
-8, -5 or -3, which is how many decimals the oracle stores that feed's price with
(crypto and the S&P token 8, stocks and silver 5, gold 3), and the decimals of its base
asset and its quote token. No other exponent is admitted, and the USDC guard's stays
-8 (section 9a). The oracle gives no confidence interval, so none is checked. A
market's mark starts at zero, so it takes no
order until its first `sync_price` (section 3, check 3); nobody chooses an initial
mark. That first mark has no earlier one to bound it: a decimal slip in the binding
or a wrong first print could put it anywhere up to `MAX_PRICE`. So it puts the market
in reduce-only status, and a paused market, such as one just rebound, stays paused.
The market opens only when the admin returns it to normal with `resume_market`
(section 8, step 8), on a mark the admin has seen and did not choose.

**Scaling.** An observation of `price * 10^expo` USD per whole base token is
`price * base_lot * 10^e` quote atoms per lot, with `e = expo + quote_decimals -
base_decimals`, rounded down when `e` is negative, so less than one atom low. A market
whose `|e|` would exceed 30 is refused, and a scaled price must lie in
`1..=MAX_PRICE` (section 12). SOL at $103.85, `10385000000 * 10^-8`, in 0.001 SOL
lots of a 6-decimal token is `e = -11` and 103,850 atoms; $150 is 150,000. The same
rule reads a stock or metal feed at its own exponent: NVDA at $134.20 is stored as
13,420,000 with `expo = -5`, and in 0.005-share lots (`base_lot` 5,000 of a 6-decimal
token) is `e = -5` and 671,000 atoms; gold at $3,575.20 is stored as 3,575,200 with
`expo = -3`, and in 0.0002-ounce lots (`base_lot` 200) is `e = -3` and 715,040 atoms.

**`sync_price`.** Anyone may call it with the market, its price feed and the oracle
account the market is bound to, in that order. It is sent on its own, never as part of
an order-key transaction, whose accounts stay as `DESIGN.md` section 1 lists them. The
account is refused, writing nothing, unless each of these holds, in this order and each
with its own error. So no account but the right one, with a newer and sound
observation, can change what the market records or open an incident.

1. It is the bound account, which refuses a lookalike the oracle program also owns.
2. The oracle program owns it.
3. It is exactly 134 bytes long, or exactly 144 (the size MagicBlock grew every price
   account to on 17 December 2026, adding a millisecond publish time that is not read).
   Any other length is refused. Byte 133 and every byte from 134 on are unused and may
   hold anything.
4. Its first eight bytes are `PriceUpdateV3`'s discriminator.
5. It is fully verified.
6. Its feed id is its own address.
7. Its exponent is stored as +8, +5 or +3, and is the negation of the market's
   exponent. Any other stored value, or a stored value that is not the market's, is
   refused with `WrongPriceExponent`.
8. Its price is above zero.
9. Its publish time is at most `MAX_CLOCK_LEAD` (2 s) later than the rollup's
   clock. The mark takes the earlier of the two as its publish time, so it is never
   dated after its acceptance, and the source record keeps the stamp as published for
   check 11.
10. It is at most `max_price_age` old.
11. Its publish time is later than the last observation taken from the source, so a
    repeat can neither renew freshness nor end an incident.

The program checks the account's address, its owner and its bytes, not who signed the
update that wrote them. A market bound to an account the oracle does not own, as a
mainnet market made for another price source is until the admin rebinds it with
`set_price_source_v2`, refuses every `sync_price`.

The observation is then recorded with its target, its price in quote atoms per lot,
and the rollup time. A market's first observation becomes its mark, and the market
turns reduce-only, or stays paused (**Binding**). Every later one
must meet the gap rule, or it is refused: its publish time at least `min_publish_gap`
seconds after the mark's, and the rollup clock at least `min_publish_gap` seconds
after the mark was accepted, so stamps in the past cannot be stacked into one
transaction or one slot. It is within the move limit when
`|target - mark| * 10000 <= mark * max_move_bps`. Then, by the market's health:

| Health     | Observation                                            | Result                                                                                         |
| ---------- | ------------------------------------------------------ | ---------------------------------------------------------------------------------------------- |
| healthy    | within the limit                                       | the target becomes the mark                                                                    |
| healthy    | beyond the limit                                       | the mark stays; the market is dislocated, recording when and how far (`gap_bps`)               |
| dislocated | within the limit of the mark that stayed               | the target becomes the mark and the market is healthy, or settling while a window still runs   |
| dislocated | beyond it, on the same side of the mark as the print that began the incident, `min_publish_gap` seconds after it began | settle (below)                                    |
| dislocated | beyond it, on the other side of the mark               | the incident begins again from this print, now; the mark stays                                 |
| dislocated | beyond it, on the same side, sooner                    | refused                                                                                        |
| settling   | within the limit                                       | the target becomes the mark; healthy once `settle_window` has passed since the settlement      |
| settling   | beyond the limit                                       | the mark stays; the market is dislocated again, and the settlement's window still runs         |

Each of these results is written by a successful instruction, so an incident is
recorded as soon as it is seen and survives the transaction.

**Settle** is the one change of the mark beyond the move limit. It needs a
dislocation confirmed by a second, newer observation on the same side of the mark
as the print that began the incident (above it for both, or below it for both), and
chooses no price: the mark becomes that observation's target. A beyond-limit print on
the other side confirms nothing: it restarts the incident, with its own time and
side, so a source that swings from one side of the mark to the other never settles
and the market stays dislocated until a print comes back within the limit or two in
a row agree on a side. This stops a two-print whipsaw from settling a gap; it does
not stop one oracle account that is consistently wrong in one direction
(`SECURITY.md`, "The price source"). The market turns settling for `settle_window`
seconds (a stored value below 60 s is read as 60 s), or until a window still running from an earlier settlement ends if that is
later, and goes to reduce-only status; a paused market stays paused. A settlement
realises the whole gap at once, which the move limit's bound on bad debt then does not
cover (section 8, step 5; `SECURITY.md`).

**What each state blocks.**

| Instruction                                                         | Market dislocated                          | Market settling        | Any perp not healthy  |
| ------------------------------------------------------------------- | ------------------------------------------ | ---------------------- | --------------------- |
| `place_order` on it, with any flag, so no matching either           | refused (`OracleDislocated`)               | reduce-only status     |                       |
| valuing a seat with a position or an order on it, anywhere          | refused (`OracleDislocated`)               | at the settled mark    |                       |
| `liquidate` on it                                                   | "stale price", before the target is read   | "stale price", before the target is read |                       |
| a liquidator with a position on it                                  | "stale price"                              | "stale price"          |                       |
| a target with a position on it, liquidated on another market        | "nothing to liquidate"                     | "nothing to liquidate" |                       |
| collateral withdrawal, transfer out of collateral, fee seat payout  |                                            |                        | refused for everyone (`OracleIncident`) |
| funding                                                             | waits; the interval is discarded once healthy (section 7) | waits; the interval is discarded once healthy |                       |

A seat with a position or an order on a dislocated market cannot be valued, so a
resting perp order of that seat on any other market fails its fill check when matching
reaches it and is cancelled (section 4), like any maker that fails its check. With
isolated margin the cross account and each bucket are valued apart, so a dislocated
market holds back only the account that has a position or an order on it
(`docs/next-layout/02-money-margin-and-liquidation.md`, 4.3).

Cancels, deposits, `sync_view`, spot withdrawals by a seat with no position on a
dislocated market, `cover_shortfall`, `reconcile_shortfall` and moving fees to
insurance are never blocked by the source. A spot market runs the same machine, and a
settled spot market takes no order until `resume_market`, since a spot market takes
no reduce-only order.

**Recovery.** A dislocation ends at the next observation within the limit of the mark
that stayed. A settlement ends at the first observation within the limit once
`settle_window` has passed, which opens withdrawals again. A dislocation during a
settlement does not shorten it: within the limit again before the window ends, the
market is settling, not healthy. Reduce-only status ends
only with `resume_market`, which needs a healthy source and no recorded shortfall on
any market (section 8, step 8).
`update_market_v2` is refused while the source is not healthy, so no limit an incident
is judged by changes under it.

**Rebinding.** `set_price_source_v2` (the admin) changes a market's feed, and so its
account, only while the market is paused. It clears the source record and clears the
funding totals and restarts the funding clock (section 7), so no premium measured
under the old feed is charged under the new one. A market with no open interest and no
resting order also loses its mark and its incident and is healthy: with nothing to
reprice, the next `sync_price` sets the mark and no price is chosen for anyone, and
once no perp is unhealthy, collateral withdrawals and the fee seat's collateral payout
open again. A market that holds either keeps its mark, so its positions stay valued,
and is left settling from the moment of the rebind, with a settlement window that ends
no earlier than one already running, whatever its health was: a rebind never shortens a
window and never lifts a hold. So collateral cannot leave, the fee seat's collateral
payout is refused, no liquidation runs and `resume_market` is refused until one
observation of the new feed has been accepted after the window. That `sync_price` is
bound by the gap rule and the move limit like any other: within the limit it makes the
market healthy once the window has passed; beyond it, it opens a dislocation and the
mark does not jump. This is also how a market made for another price source moves to
the oracle. A market's decimals never change.

A rebind also zeroes the market's reserved parameter bytes, which held a liquidation
age an earlier build read and this one does not. While they are not zero the market
has not been rebound since the earlier build, and `resume_market` is refused with
`MarketNotRebound`, so a market the earlier build ran cannot open on a binding nobody
has renewed. A market created by this build has them zero from the start.

**Freshness.**

- A feed whose mark's publish time is older than the market's `max_age` is stale, and
  so is a dislocated one. Staleness blocks orders that
  increase exposure and withdrawals by a trader who has a perp position. A transfer
  between a trader's spot and collateral balances debits like a withdrawal (section
  6), so it is blocked the same way, in either direction. It never blocks cancels,
  deposits, or a reduce-only order that cannot raise the seat's worst-case size
  (section 3, check 4): a trader on a stale feed adds collateral by depositing it, and
  closes a position whose resting orders on the same side would outlast it by
  cancelling those first.
- Liquidation uses the same limit, and also needs the market healthy: a mark that is
  stale, dislocated or settling settles no liquidation (section 8).
- The oracle publishes about once a second, so `max_price_age` must allow more than
  a few updates plus the time the rollup takes to see them.

**Test networks.** The program built with its `test-oracle` feature, the one the
local network and devnet load, also creates markets bound to nothing, and adds two
instructions that only such a market takes; a bound market refuses both.

- `publish_price` is signed by the exchange's oracle key. The price is checked like an
  observation's target: not zero, not above `MAX_PRICE`, its publish time later than
  the previous one, not in the future, the gap rule and the move limit. Together the
  gap and the limit bound how fast the mark can move: at most one `max_move_bps` step
  per `min_publish_gap` seconds of rollup time. After an outage the oracle needs
  several gaps to catch the mark up with the market; the admin's reset is the fast
  path.
- A feed that has never had a price takes none from `publish_price`, since there is
  no previous price to bound it by: a first price could be anything up to `MAX_PRICE`,
  a decimal slip a thousand times off included. Its first price is the admin's reset,
  below, which leaves the market in reduce-only status, so a market opens only when
  the admin resumes it on a price the admin set. Before that first price the market
  has no mark and accepts no order (section 3, check 3). From then on every price the
  oracle publishes is within the move limit of the one before.
- `reset_price` (the admin) skips the move limit and the gap, but not `MAX_PRICE`. Its
  publish time must not be in the future, and it counts as an accepted price for the
  next gap. A publish time in the past is allowed, so the admin can make a feed stale
  on purpose. It puts the market in reduce-only status until the admin returns it to
  normal with `resume_market` (section 8, step 8); a paused market stays paused.
- Neither instruction touches the market's source health, and a market bound to nothing
  has no source to sync, so one that a rebind left settling (`set_price_source_v2`
  while it held positions or orders, which keeps its mark and sets it settling)
  stays settling and cannot be resumed: `resume_market` needs a healthy source
  (section 8). It leaves settling only by a rebind with no open interest and no order
  (the market comes back healthy with no mark, and the admin's reset gives it one), or by
  a rebind onto a feed that has an account to read, which a `sync_price` then settles.
  So on a test network, rebind a market bound to nothing only while it is empty, and
  rebind one that holds positions onto a live feed.

The default build, which mainnet deploys, has neither instruction:
`make check-mainnet` builds it apart from the test networks' program and refuses it
if its interface file names either or its binary holds either's discriminator. In it,
only `sync_price` writes a mark.

## 9a. USDC guard

The exchange keeps one guard over the collateral token's dollar price. The admin
binds it with `set_quote_source_v2`, at any time, to the oracle's USDC/USD account (feed 7,
derived from the feed number as in section 9) with its `depeg_bps` and `max_age`; the
exponent is the oracle's, always -8: a USDC feed stored with 5 or 3 decimals is refused
by check 7. Anyone may call `sync_quote` with the exchange and the
account, which is checked as in section 9, checks 1 to 11, with the guard's `max_age` in
check 10 and its last observation in check 11. Then:

- an observation more than `depeg_bps` from one dollar, `|price - 10^-expo| * 10000 >
  10^-expo * depeg_bps`, trips the guard at once;
- any other passes it until its publish time plus `max_age`, so a guard nobody
  updates fails closed. A stamp ahead of the rollup's clock (check 9 allows up to
  `MAX_CLOCK_LEAD`) counts from the clock, never from the later stamp.

While the guard does not pass, tripped, stale, or not read since its source was set,
every perp takes reduce-only orders only (`QuoteGuardTripped`), and no fill grows a
perp position: a resting order whose fill would grow its owner's position fails its
fill check and is cancelled when matching reaches it (section 6), like any maker that
fails it. Liquidation, funding and withdrawals go on: they are all in quote atoms
(section 1), and blocking exits would trap the traders a depeg hurts. A liquidation
takeover is the one way a perp position still grows while the guard fails: the
liquidator takes on what the target can no longer carry, by its own choice and under
the initial-margin check of section 8. The guard recovers by itself on the next
observation within the band. `set_quote_source_v2` leaves the guard unread, so a wrong
source can block increases, never move money. A test network has no USDC feed, so the
`test-oracle` build lets a guard that was never bound pass; the default build fails
closed until its first healthy observation.

## 10. Fill receipts

A fill on the public tape carries a maker receipt and a taker receipt, each 8 bytes:
the first 8 bytes of `sha256(order secret || fill sequence || role byte)`. A client
recomputes them for its own open orders to recognise its fills. Two fills of the same
order carry unrelated receipts, so the tape does not link them.

The tape still shows each fill's price, size and time. Unusual sizes and timing can be
correlated by an observer. Read against the public open interest, which moves once per
order by the net of that order's fills, an order with one fill also shows whether its
two anonymous counterparties were opening or closing, and a lower bound on what they
held (`SECURITY.md`, open interest). The claim this design supports is: resting
orders, depth, balances and positions are private, in the sense that no one can read
who holds what. It does not claim that trades are invisible.

Funding (section 7) reveals only a statistic of fills, which already appear on the
tape, and the open interest, which is public. It reads no resting order, so it reveals
no depth.

## 11. Custody

Deposits and withdrawals move tokens and change seat balances in the same instruction,
so a credit without a transfer is impossible.

**A deposit takes the seat.** `open_trader` creates the owner's view only, and no seat.
Money never lives in a view. The first deposit into a view that holds no seat takes
one: it must be collateral (a spot first deposit is refused with `SeatDepositTooSmall`,
156) and at least the exchange's `min_seat_deposit`, a setting the admin changes with
`update_exchange`, 0 by default, so any positive collateral deposit takes a seat (below
the minimum it is refused with the same code, and no token moves). A deposit into a
view that holds its seat credits it as always, for any amount, from anyone. When the
table has no free seat the deposit that would take one is refused with `SeatTableFull`;
no withdrawal, no deposit into a seated view and no order is ever refused for that.
`set_seat_access` takes a seat in the same way for an owner who has none (section 3a).
Anyone may still deposit for any view, and a view whose recorded seat was released and
perhaps taken by someone else is treated as having none: the deposit takes a new seat
and never credits the other owner.

**A seat is released when it is empty.** A withdrawal that leaves the seat holding
nothing (zero collateral, zero spot available and locked, every slot empty, no resting
order) gives the seat back in the same instruction, and the view then records no seat
and shows zero balances, which is the truth. So does `close_trader`, which the owner
alone may call, and which refuses with `SeatNotEmpty` while the seat holds anything.
Anyone may also send `release_empty_seats(start, count)`, a blind ranged sweep that
gives back every seat in the range that is empty and unpinned: no maker bit, no taker
bit, not blocked. It reports nothing about which seats it released. A seat with negative
collateral is never empty, so `reconcile_shortfall` still sees every debt, and a pinned
seat is released only by its owner's `close_trader`. Releasing costs its owner an index,
never money: the next collateral deposit takes another seat.

A withdrawal, and every order-key call except `sync_view`, on a view that holds no seat
is refused with `NotSeated` (155): "deposit to trade". `sync_view` repairs such a view
(it records no seat, with zero balances) and succeeds. `close_unused_trader`, the
admin's rent reclaim, refuses a view that holds a seat or ever took one (`SeatUsed`).

`withdraw_by_key` accepts a live order key, checks its expiry, and replaces it
before withdrawing. It pays only the associated token account of the view's
owner for the registered mint. The owner comes from the view, so a key cannot
name another recipient. An order key already controls trades on that seat;
letting it return funds only to the owner's account does not give it a way to
redirect the owner's tokens. A refused call leaves the key live. It writes no
result in the view: a client learns that it ran from the key swap, the slot
holding the replacement, and reads the seat's balances after it from the same
view. An exchange has at most six perp markets (section 12), and with all six named
its transaction fits the 1,232-byte limit (`DESIGN.md` section 8).

`open_trader_signed` and `set_order_keys_signed` take the owner's consent as an
Ed25519 proof in the instruction immediately before them: one signature, the
owner's key, and a message that is exactly the action's text (`SECURITY.md`), or
exactly that text wrapped in the Solana off-chain message format, version 0, in
the limited UTF-8 format, in either header: the one Ledger and the Solana SDK
write (domain `\xffsolana offchain`, version byte 0, format byte 1, the text's
length as two little-endian bytes, the text), or the Anza specification's
(domain, version byte 0, the program's id as the 32-byte application domain,
format byte 1, signer count 1, the owner as the signer, the length as two
little-endian bytes, the text). Any other bytes are `InvalidOwnerProof`. The
text is `NoirWire: open trading account` or `NoirWire: replace order keys`, then
the lines `program <id>`, `owner <key>`, `keys <four keys, space separated>`,
for a replacement `nonce <counter>`, and `expires <unix time>`, joined by line
feeds with none at the end. It names no website. The expiry is at most 120 seconds ahead
(`OwnerExpiryTooFar`), the counter of a key replacement must equal the view's
(`WrongOwnerNonce`). The counter starts at zero when the view opens and goes up by
one on every replacement of the four keys by the owner, `set_order_keys` as well
as `set_order_keys_signed` (`MathOverflow` at the top), so a signed action
prepared before an unsigned reset is refused as stale.

For every custody account, at all times, summing over every seat, the fee and
insurance seats included:

`custody balance = spot + perp + outside`

- `spot`: `available + locked` of every token kept in that account. A mint registered
  at several indices keeps one custody account (`DESIGN.md` section 6), so its
  balances at each index add up here.
- `perp`: for the collateral's custody account only, collateral plus, for every perp
  position, `quote` less the funding it has not settled yet, `base * (F -
  funding_checkpoint)` (section 7). Zero for every other account. Stored `quote`
  alone does not add up while some seats have settled funding and others have not.
- `outside`: tokens that reached the account other than through this program: a plain
  token transfer into it, which the token program allows anyone, or a balance it held
  before its token was first registered, which registration does not check. They
  belong to no seat and no instruction pays them out.

Whether a token's custody balance is sealed or public is fixed when it is registered and
changes nothing in this rule.

**Deposits are uncapped.** There is no deposit cap to configure, per token or per
seat, and a registered token takes deposits at once. The only ceiling is a fixed
technical maximum: a `deposit` is refused with `CustodyCapReached` ("the exchange
cannot hold more of this token") when the token's custody account would hold more
than `BALANCE_CAP` (section 12) once the tokens have moved, an amount unreachable for
USDC or SOL. To keep that ceiling out of reach, `register_token` accepts only a token
whose total supply in atoms is below `BALANCE_CAP`. The ceiling is on the custody
account's whole balance, every seat's holdings and `outside` included; a mint
registered at several indices keeps one custody account. It is never a limit on a
seat: anyone may deposit for anyone, so a refusal that depended on one seat's balance
would tell a stranger that balance (`SECURITY.md`). For the same reason a deposit
reads the seat last. The tokens move first, so a depositor who does not hold the
amount is refused by the token program; custody is then checked against the ceiling;
only then is the seat credited. The open interest cap and the position cap (sections 3
and 12) stay: they bound exposure, not deposits.

## 12. Limits and settings

Per market: `min_size`, `min_notional`, `band_bps`, book capacity per side, open orders
per trader, `open_interest_cap`, `position_cap`, and on a perp the maker and taker
list switches (section 3a), which `update_market_v2` never changes. Per token: no deposit cap (section 11).
Global: seat count, `MAX_STEPS`, `min_seat_deposit` (section 11) and `max_seats_per_day`.

**Seats.** The table starts at 2,048 seats, seats 0 and 1 being the fee and insurance
seats, and grows in place: `extend_ledger` (admin) adds up to 33 seats per call, zeroed
and put on the free list, never shrinks, and moves nothing. The layout holds 34,492
seats, and `extend_ledger` grows it to all 34,492 with no further upgrade; past that it
refuses with `LedgerTooLarge`. `reconcile_shortfall` reads the table a range at a time
(section 8, step 7), so the size of the table does not bound it. The exchange records the table's `seat_capacity`. A seat is taken from the front of the free
list and released onto it, both in constant time; which index a trader gets carries no
meaning, and the last one freed is handed out first. A seat's `version` rises at every
take and release. There is one seat per owner by construction: a seat is taken only
through the owner's single view, and only when that view records no seat of the owner's.
A full table refuses only the deposit (or `set_seat_access`) that would take a seat, with
`SeatTableFull`; it never evicts. `max_seats_per_day` and its counters count views
opened, not seats, since a view is what needs the gate. A full side of a book evicts a dead order (expired, or its owner may not make
there, section 3a) for any order that would rest,
and otherwise rejects an order unless its price is strictly better than the side's
worst resting order, which it then evicts (section 3, check 8).
A seat's balance of any token is capped well below the integer limit, at
`BALANCE_CAP` (below), so a credit can never overflow. A deposit is checked against
the same `BALANCE_CAP` ceiling on its token's custody account before the seat is read
(section 11). So a deposit that passed it reaches this limit only for a seat that
already holds more than everything its token's custody account held, which needs
other seats to owe that much in the same account, and only for a depositor who holds
the amount.

A market's settings are refused unless all of these hold: `0 < mm_bps < im_bps <=
10000`; `liq_penalty_bps + taker_fee_bps < mm_bps`; `0 < band_bps <= im_bps - mm_bps`;
`max_move_bps < mm_bps - liq_penalty_bps`, and for a perp the stricter rule below, so
one price update cannot take a healthy account past insolvency, and since updates are
at least `min_publish_gap` seconds of rollup time apart, a liquidator can act between
any two of them (a settled gap, section 9, is the one update this does not bound);
`funding_cap_bps <= im_bps - mm_bps`; `taker_fee_bps <= 100`;
both insurance shares at most 10000; tick, lot, minimum size, funding interval,
publish gap, open interest cap and the price age greater than zero; `open_interest_cap <= MAX_OPEN_INTEREST_CAP`; `0 < position_cap <=
MAX_OPEN_INTEREST_CAP`. A position cap at or above the open interest cap is allowed;
it then bounds only what one seat's orders on a side may add up to (section 3, check
6), since no fill builds a position larger than the open interest cap. A spot market
keeps one too and never reads it. The access byte holds the two list switches and
nothing else, and on a spot market it is zero (section 3a).

**Price and size bounds.** No feed accepts a price above `MAX_PRICE` = 2^35 quote atoms
per lot, about 34,000 nUSD at 6 decimals (section 9; an asset dearer than that per lot
takes a smaller lot), and no market an `open_interest_cap` above
`MAX_OPEN_INTEREST_CAP` = 2^24 lots, about 16.8 million. A position is at most its
market's open interest, so a seat holding the cap on all four of its slots, valued at
`MAX_PRICE`, holds 4 * 2^24 * 2^35 = 2^61 of notional, within `BALANCE_CAP` = 2^62, the
most a token balance may hold. Deposits, fees, penalties, insurance and realised
profit and loss keep collateral within `BALANCE_CAP` in either direction: a fill whose
closed position would book its quote past the cap fails that side's fill check (a
maker's order is released, a taker's remainder cancelled, section 4), a target's
takeover that would do so is "nothing to liquidate", and a liquidator's fails the call
(section 0). From that, the widest arithmetic fits with room:

- Maintenance margin times 10,000 (sections 6 and 8) is below 2^62 * 10,000 < 2^76.
- Initial margin times 10,000 also counts resting orders, which the open interest
  cap does not bound. The position cap of section 3, check 6 bounds what may rest,
  but the bound here does not rely on it, and the order being checked is counted
  for margin before that check. The position is below 2^63 lots and the open orders and the order being
  checked are each below 2^64, so the worst-case size is below 2^66 and the total
  below 2^66 * 2^35 * 2^14 * 8 = 2^118, 2^9 inside the signed 128-bit limit (the sum has
  at most five terms: the four slots and the checked order's own market).
- Equity counts `base * mark` below 2^59 per market, and the liquidation size of
  section 8.3 works on margins and equity of that size.
- The liquidation price, the mark plus at most a whole mark of penalty
  (`liq_penalty_bps < mm_bps <= 10000`), is below 2^36.
- Funding's clamp, `mark * funding_cap_bps * funding_interval * 65536`, is below 2^35 *
  2^14 * 2^15 * 2^16 = 2^80.

One product is outside these bounds: the cross-multiplication of equity and
maintenance margin that compares an account's ratios (section 6, "Fill checks") for a
fill that reduces a position held below initial margin. It fits whenever equity is
below 2^51 atoms, about 2.2 billion nUSD. Above that the fill can be refused as a
failed check, never wrongly passed; a fill that leaves the account with no position
on any market and liquidation do not use it.

These bounds hold each product at one moment, not sums that grow over time. Funding
settled into a position's `quote` grows for as long as the position stays open: at
`MAX_PRICE`, the full cap and the program's highest funding cap of 100 bps paid in one
direction, it outgrows 64 bits after roughly a year and a half without a close, and
every instruction that settles that seat's funding then fails. At the settings in
`ops/deployment.ts` the same takes about 100,000 years.

A perp market must also satisfy:

- `taker_fee_bps >= 1` when `funding_cap_bps > 0`, since the fee is what moving
  funding costs (section 7);
- `funding_interval <= FUNDING_PERIOD`;
- with `f = funding_cap_bps * funding_interval`, `m = max_move_bps` and `p =
  liq_penalty_bps`: `f * (10000 + m) + m * FUNDING_PERIOD * (10000 + p) < (mm_bps -
  p) * FUNDING_PERIOD * 10000`. So one price update and one interval's funding at
  the cap leave a seat that was at maintenance with more than the penalty, both
  measured at the moved mark, on either side (to within the one atom per lot by which
  section 8.3 rounds the penalty up). A short is the side that needs the factors: a
  rise of `m` costs it `m` of its old notional while its penalty and funding grow
  with the mark, so the plain `m < mm_bps - p` would let a short at 500 bps
  maintenance and a 200 bps penalty keep less than the penalty after a 299 bps rise.
  With a cap of 0 the rule is `m * (10000 + p) < (mm_bps - p) * 10000`, a little
  stricter than the one above; at maintenance 500 and penalty 200 it allows up to
  294 bps.

`funding_cap_bps` is per `FUNDING_PERIOD`, so `funding_cap_bps <= im_bps - mm_bps`
means that at the cap funding needs at least one full period to move a position from
initial to maintenance margin.

On top of these, the program refuses a market whose `funding_cap_bps` is above 100
(per period), whose `max_age` is above one day, whose
`settle_window` is not between `MIN_SETTLE_WINDOW` (60 s) and one day, or whose funding interval is
above seven days, so no clock setting can be set to never or forever. It also
refuses a `band_bps` above 5,000 (`MAX_BAND_BPS`), a `max_move_bps` of 0 and a
per-trader open order limit of 0.

An exchange holds at most six perp markets (`MAX_PERP_MARKETS`): a seventh is refused
with `TooManyPerpMarkets`, so the accounts one valuation names, and with them the
transactions of section 11 and `DESIGN.md` section 8, stay within the packet limit. The
exchange's market table is still 8 wide, and the others are spot. A perp market counts
against that cap only once it is finalised, so a perp market is created and finalised
before the next one is created, and the SDK's market set-up refuses to create a perp
market while another is created but not finalised.

A market's price source (section 9) is refused unless `|expo + quote_decimals -
base_decimals| <= 30`, with the exponent one of -8, -5 or -3; the feed number is zero only on a
test network's build. The source's account and feed change only through
`set_price_source_v2`, on a paused market; its decimals never change. The USDC guard
(section 9a) is refused unless its feed number is above zero, `depeg_bps` is between 1
and 10000 and `max_age` is between one second and one day.

Mainnet's settings in `ops/deployment.ts`: `max_age` 90 seconds; `settle_window` 900
seconds, one sweep of the liquidation keeper; and the USDC guard at `depeg_bps` 100
with a `max_age` of 180 seconds. The ages are final only after a soak that measures
the rollup's clock against publish times and the delay before the rollup sees an
update.

**Sizing `open_interest_cap` from insurance.** This is a rule for the admin, not a
check the program makes. A price gap that lands before any liquidation takes a
position to a loss of the gap on its notional. A position waiting to be liquidated
may already sit below maintenance margin, but the perp rule above guarantees that the
price update and the interval of funding that put it there left it at least the
penalty of its notional at the mark it then stood at, on either side. Its target is
then bankrupt and taken over at the mark (section 8.3), so what insurance pays for it
is the loss beyond that equity, at most `notional * max(0, g - penalty)`, with `g` the
gap and `penalty = liq_penalty_bps / 10000`, both from the mark the gap starts from.
A gap moves one side's positions against them, and either side holds at most the
open interest, so the most a gap can leave unpaid on a market is

`open_interest_cap * mark * max(0, g - penalty)`

in quote atoms, with `mark` the mark the gap starts from, in quote atoms per lot. The
admin keeps that below the insurance balance, and so sets

`open_interest_cap <= insurance / (mark * (g - penalty))`

for the largest gap `g` it plans for. A gap here is any move no liquidation landed
inside, measured from the first mark at which the position was liquidatable: a
settled dislocation of the price source (section 9), the mark catching up over
several updates while no keeper acts, or a test network's admin `reset_price`, which
has no move limit. The fee seat's collateral pays after
insurance (section 8.5), but the admin may collect it, so the bound counts insurance
alone. The cap is checked again whenever insurance falls, and whenever the mark moves
far from the price it was sized at.

Worked example, the NSOL-PERP lot of 0.001 SOL at a mark of 150 nUSD per SOL, so
`mark` = 150,000 quote atoms per lot: insurance funded with 3,000 nUSD
(3,000,000,000 atoms), a planned gap of 20% and a penalty of 2% give
`3,000,000,000 / (150,000 * 0.18)` = 111,111 lots, about 111 SOL or 16,700 nUSD of
long notional. That is the cap such a market should run with, against the 10,000,000
lots of the test network's settings in `ops/deployment.ts`. Until insurance reaches a
stated multiple of the loss it is sized for, every perp fee goes to it
(`fee_insurance_share_bps` = 10,000, section 5). `position_cap` then keeps one seat
from holding the whole of it; a fifth of the open interest cap is a starting point.

## 12a. The fee seat and the insurance seat

No trader instruction acts for them. They sit at indices 0 and 1, which no view ever
holds, and every instruction that acts for a seat refuses those indices, so they
cannot place orders, be liquidators, withdraw, be closed or take a deposit. They are
never on the free list and no sweep releases them. Their
recorded owner, the program's id, plays no part: it is a key the deploy keypair can
sign for, and a seat it opens is an ordinary one at another index. Fees leave
through an admin instruction that moves an amount from the fee seat to the insurance
seat or pays it out of custody, and the fee seat's collateral also pays a flat seat's
deficit after insurance, in a liquidation and in `cover_shortfall` (section 8, steps
5 and 6). That is a move between seats and changes no custody balance. The payout
names every perp market, and while any of them has a recorded uncovered shortfall, or
a source that is not healthy (section 9), it refuses collateral: the fee seat's
collateral can then only move to the insurance seat or toward the deficit. Spot fees stay collectable. The insurance seat pays only through liquidation and `cover_shortfall`, and is funded only by its share of fees and penalties and by the admin's `fund_insurance`. Ordinary deposits into either seat are refused.

## 12b. Known gaps before real money

Not built, on purpose, and stated so nobody assumes otherwise:

- A last step for bad debt that insurance and the fee seat cannot cover (established venues either
  spread it over all positions through the funding index or close opposite positions
  at the bankruptcy price). Here the amount is recorded, the market goes reduce-only
  and withdrawals stop until it is covered.
- A backstop for bankrupt positions. Their liquidator gets the position at the mark
  and no bonus (section 8), so nothing but a free fill at the mark pays anyone to take
  one, and the deficit grows while the mark keeps moving. Established venues hand such
  positions to the insurance fund or a liquidity pool of their own. Until one exists,
  the stand-in is a liquidator the operator runs itself (`SECURITY.md`, "Running a
  small mainnet market").
- A limit on how fast profit from a moving mark can be withdrawn.
- Margin that grows with position size.
- Funding has residual limits (section 7):
  - it is weak in thin markets, where the crossing band does the anchoring;
  - it can be pushed toward zero by inflating open interest with a hedged pair, bounded
    by `open_interest_cap`, and that never flips its sign;
  - it has no external index premium yet;
  - a nudge into liquidation is still possible, at about twice the cost of its effect.
- A settlement realises a gap at once (section 9). The loss beyond margin is bounded
  by the open interest cap times the mark times the gap, and is met by insurance and
  then recorded; the move limit's per-update bound does not hold across it.
- No catch-up: a dislocated or settling market's positions cannot be liquidated until
  the market is healthy again (section 8), and a seat holding one cannot reduce
  elsewhere meanwhile.
- Withdrawals stop for every trader while any perp is dislocated or settling, for
  longer if the feed stops, and nothing winds a dead feed's positions down: they close
  reduce-only at the last mark, and a program upgrade is the remedy.
- A crank, a keeper or the rollup can delay a newer observation up to `max_age`; a
  fresh mark lags the oracle by up to that delay.
- The USD points of section 1 differ from SOL priced in USDC by up to `depeg_bps`.

## 12c. Take-profit and stop-loss triggers

A trigger is one reduce-only market order that the engine places for a seat when the
mark reaches a price. A seat holds at most one take-profit and one stop-loss per
market, in a trigger book of 192 bytes a seat plus 16 bytes of heap entries and a
40-byte header, in an account of 16 bytes more: 7,174,392 bytes for the 34,492 seats
the largest ledger holds (about 0.23 SOL of rent at the rollup's rate).

**Which position.** A trigger belongs to one position of one seat: the seat's owner,
the position slot of the market, the side, the seat's epoch and the slot's generation
when it was set. Each of the seat's four slots carries a 24-bit generation, and the
seat carries one 32-bit epoch, both kept in the seat's own bytes (`DESIGN.md` section
2) and carried through release and take of the seat like `version`. A generation rises
by one each time a nonzero position of its slot ends or flips, on every path that
changes a position (an order, a passive fill, a liquidation), inside the one engine
function that applies a trade, so no path can change a position without it. A record's
identity is the market, the seat index, the owner, the epoch, the physical slot, the
generation and the side; set, fire, status and sweep compare all of it. A trigger that
finds any of them changed is dropped and fires nothing, so it cannot act on a later
position however many positions the slot has held and whether or not a sweep ran. A
record whose generation is above 16,777,215 (`0x00FF_FFFF`) is corrupt, which no seat
could have written (see "Trigger books fail closed" below).

**Rollover.** When a slot's generation is already at 16,777,215 and its position ends
or flips, the seat's epoch rises by one instead and all four generations return to
zero. Every record of the seat, in every market, carries the old epoch and is dead,
whichever slot it was set on; that costs the seat its stops, on every slot at once,
and a trader has to set them again. It takes 2^24 position changes on one slot, so
it is rare, and no slot ever stops taking triggers: the pair (epoch, generation)
never repeats on a seat. An epoch that is already at `u32::MAX` cannot rise, so the
trade or reset that needed it is refused with `SeatEpochExhausted` and changes nothing.

**Order key reset.** A trigger is set under an order key, and a leaked key could set a
stop that outlives a reset of that key. Both key-reset instructions (`set_order_keys`
and `set_order_keys_signed`) therefore validate the owner, the keys and (signed) the
nonce first, and then, if the view still owns the seat it records, raise the seat's
epoch by one (checked, refused at `u32::MAX` with `SeatEpochExhausted`), raise the
seat's `version`, clear the view's cached trigger status and replace the keys, in one
transaction. The epoch kills every record the seat holds in every perp market at once,
and no trigger book is loaded or named, so the account list does not grow with the
number of markets. A view that holds no seat, or whose seat was released and taken by
another owner, rotates only its own keys and never writes that seat, since its index
may name a stranger's. The routine rotation every order-key instruction performs
(`replacement`) does not raise the epoch and leaves triggers armed.

**The program's triggers.** Each market has a sealed trigger book at
`["trigger", market_id]` (tag `nwtrig`, book version 2), created by the admin with
`create_trigger_book`, grown with `grow_account` kind 3 and finalised with
`finalize_trigger_book`. A perp's book is always sized for the largest seat table,
34,492 seats, whatever the ledger holds when it is created, so extending the ledger
never touches a book and the order of the two steps does not matter. Its length, its
version and its recorded capacity are checked against the constants, exactly, every
time it is opened, and any other value, an earlier build's book included, is refused
(`TriggerBookInvalid`). Every cursor over seats stops at the ledger's current seat
count. A spot market's book is a header and holds nothing, and exists so that every
order-key instruction names the same accounts.

**The record.** One record is 80 bytes, two to a seat's slot: `trigger_price`,
`worst_price` and `size` (u64), `expiry` and `next_attempt` (i64), the seat's epoch and
the position generation (u32), a record version, the record's place in its heap, a
sequence number, the flags (active, below, whole position, long, unfillable, blocked),
the perp slot and the heap it is in, and the 16-byte receipt secret. It holds no client
order id: a refusal's outcome carries the id the caller sent, and nothing else ever
reads it back.

`set_trigger` and `cancel_trigger` are order-key instructions with the accounts of
`place_order`. `set_trigger` sets a trigger only on a usable mark, the one test of a
mark (healthy source and fresh) that `fire_triggers`, the view's status and a
liquidation use too (section 8). It is allowed while the market or the exchange is
paused, since a pause stops trading and not the trader's protection; `fire_triggers` is
not (below), so a stop set during a pause waits for the resume. Every refusal that
depends on the seat's position, side, slot or other trigger is an outcome written to
the view (`status` 100, with the program error number as `code`), never a transaction
error; only a malformed or corrupt book, market settings the engine cannot run on and
an unknown trigger kind fail the transaction. `client_order_id` only names the result
the call writes to the view.
`set_trigger` also takes a 16-byte secret the trader draws at random, as for
`place_order` (section 2), and stores it in the record; like `place_order`, it does not
refuse an all-zero secret. Setting a trigger again replaces the stored secret with the
one in the new call. The secret is cleared with the rest of the record when the record
is dropped or cancelled.

`fire_triggers(market_id, max_fires)` is permissionless and has no signer. It places the
reduce-only market order of each due trigger through the matching engine, writes each
fill to the tape and the counters, and publishes the open interest. A paused exchange or
market (firing is refused while paused, though setting is not), a mark that is not
usable (an unhealthy source or an old mark) and nothing due all succeed and change
nothing (the book's own fairness cursor aside), so a scheduler is never killed by an
idle pass. A failure to record a fill fails the transaction, which rolls back the fills
it belongs to. `max_fires` is 1 to 4, the most a pass fires; a value outside that range
is refused (`InvalidSettings`). The order a trigger places makes at most
16 fills, whatever the exchange's `max_steps` is (the smaller of the two applies); the
rest of a trigger whose order was only partly filled is tried again after the delay
below. The pass writes nothing to the program log. The order a trigger places carries the secret the trader drew
when setting it, exactly as `place_order` uses the secret it is given, so its fill
receipts are `sha256(secret || fill sequence || role byte)[..8]` (section 10) and the
trader recognises the fill on the tape as for any other order. The secret is not
derived from any public value. A trigger whose order filled part or none of its size is
tried again after 10 seconds, with the same secret; each fill still gets its own
receipt, because the fill sequence differs.

`sweep_triggers(market_id, count)` is permissionless upkeep, 1 to 2,048 seats a call
from a cursor kept in the book. It returns nothing. A call is bounded by two budgets,
whichever runs out first: the `count` seats it examines, and 64 heap changes (a record
leaving a heap or entering one; a seat costs at most two). A window of dead records
that exhausts the second stops early and saves the cursor on the first seat it did not
handle, so the next call resumes there; no call can be too large to finish. The cursor
wraps at the ledger's current seat count, not the book's capacity.

**Trigger books fail closed.** Every record state change (arming, dropping, retrying,
marking unfillable or blocked) goes through one function, so a record's flags, its heap
membership and its retry time cannot disagree. If any heap invariant fails (a heap
entry that names no seat or record, a record whose place does not match its heap, a
generation above the maximum), the instruction fails with `TriggerBookCorrupt`, a public
market-level error that names no seat and logs nothing about one. A pass never commits
records it took off a heap and did not settle. A corrupt book is repaired only by the
operator (a forward fix), never by the program continuing on it.

**How much.** A whole-position trigger closes the live position, so it follows the
position up and down. A fixed-size trigger closes at most its remaining size, which
shrinks with every fill and with the position, and is spent at zero. An order is never
made larger than that size to meet the market's minimum size or minimum notional. The
one exception is a size that is the whole live position: the order may then carry the
minimum, and the engine's reduce-only cap closes the position and no more.

A fixed size that no order could carry is refused when it is set
(`SizeBelowMinimum`): its size is below `min_size`, or below the lots that reach
`min_notional` at the trigger price or at the worst price (the larger of the two, since
the price the order meets is not known until it fires), and it is less than the live
position. A size equal to the whole position is always accepted. The refusal is
conservative: a fixed size just above these lines can still meet a worse price later.
At fire time the same rule is the backstop, since a market's minimums or the position
can change after the set: such a record places nothing and stays armed
(`Unfillable`, counted in the pass) and is marked `is_unfillable()` on the record, a
durable flag the owner's view must show ("this stop cannot fire at its size"). The
flag clears when a later attempt places an order or the position shrinks to the
record's size. It does not drop the record on its own: the owner decides, and the
flag, with `next_attempt`, tells how long it has been waiting. A fill reported for more
lots than a fixed record has left is an error (`FillExceedsSize`), never a clamp.

**The view's trigger status.** `sync_view` on a perp market lays the status of the
trader's take-profit and stop-loss on that market at the start of the snapshot's reserve
(24 bytes: a tag byte, the market id, one status byte for each record, and a retry time
for each). A status is `gone` (no record, or one that no longer belongs to the position
by the identity rules of reconciliation, or an expired one), `armed`, `unfillable`
with its `next_attempt`, or `blocked by resting orders` with its `next_attempt`. A
record is `unfillable` when it could not place an order now. It is blocked by resting
orders when its last attempt to close was refused for want of margin that the seat's
own resting orders on the closing side hold (their initial margin counts against the
position the stop would close): the orders are never cancelled for the owner, so the
owner reads the state, cancels one, and the next attempt, at `next_attempt`, closes the
position. When the market's usable mark (healthy source, fresh: the test a set, a fire
and a liquidation use too) has crossed the trigger, that is the question a
fire asks at that mark: the worst price clipped inside the bands around it, and the
minimum order at that price, against the seat's live position (one function serves the
fire and the status, so they cannot disagree; a short record whose mark has fallen
below one tick has no on-tick bid inside the band, so it reads `unfillable` and a fire
rearms it without counting a failure). Otherwise it is the rule `set_trigger`
applies at the trigger and worst prices. A size equal to the whole live position, and
a whole-position record, are always fillable. So raising `min_size` or `min_notional`
shows at the next sync, before any fire is tried, and lowering it, or a position that
shrank to the record's size, reads `armed` at once. The durable flag does not decide
the state; it only supplies `next_attempt` when the state is `unfillable`, which is
zero when no attempt found the record unfillable. The status is as
of the last `sync_view` and reads only the trader's own seat. A successful
`set_trigger` or `cancel_trigger` zeroes the tag when the status block is for that
market, since the book changed after the sync. Any other call that writes the snapshot
zeroes the reserve, and a zero tag means the status is unknown, never gone: sync again.

**The owner's own resting orders.** Two different things can happen to them, and they
are opposite. Resting orders on the closing side (asks for a long, bids for a short)
can block a trigger: when their open lots would raise the seat's worst-case size once
the position is gone (section 3, check 4) and the seat's equity does not cover initial
margin for that size, the fired order is refused with `InsufficientMargin`, the record
is kept and read as blocked by resting orders, and nothing is cancelled for the owner.
Resting orders on the other side (bids for a long, asks for a short) never block a
trigger. They are cancelled when the fired order meets them: the order walks that side
of the book best price first, and the engine never fills a seat against itself, so a
resting order of the same seat that the walk reaches is released, not filled, exactly as
for any other order (section 4), and counts as one of the order's 16 steps. Only the
orders the walk reaches go: an own order behind the fills that closed the position, or
beyond the record's worst price (clipped into the bands around the mark), stays
resting. An owner who works a bid below the mark and also holds a stop should expect
the stop to cancel that bid when it fires.

**Order of firing.** A pass takes at most `max_fires` due records (1 to 4), and only on
a usable mark (a fresh mark from a healthy source). Three quarters of the pass (at least) goes deepest crossing first.
The rest, and whatever the deepest leave, goes to the crossed records found on the next
64 seats from a cursor that moves round the book. A record whose order filled part or
none waits a delay and returns, so a stuck record never blocks the rest.

The bound on waiting holds only under these conditions: the record is crossed at every
pass, it sits in a price heap (not waiting out a retry delay, and not taken by a pass
and left unsettled, which only a sweep puts back), `max >= 4` (below that the cursor
has no share), the passes counted are those that ran on a healthy market and a fresh
mark (a paused market or an old mark makes no progress at all), and the retry
promotion backlog has cleared (a pass promotes at most `max` waiting records back to
their heap, so a record that returns late is not yet in the cursor's reach). Then the
record is taken within `ceil(seat_capacity / 64) + ceil(crossed_ahead / floor(max / 4))`
passes, where `crossed_ahead` counts the crossed records on the seats before it
(from the cursor). At 34,492 seats, `max = 4` and every other seat crossed ahead of it
(34,490 of them): `ceil(34,492 / 64) + ceil(34,490 / 1) = 539 + 34,490 = 35,029`
passes. Being taken is not being filled: deeper orders in the same pass may use the
book's liquidity first, and elapsed time depends on how often a pass runs.

**Upkeep.** A sweep reads seats from a cursor, within the two budgets above, and drops
records that are dead. Nothing depends on a sweep running for a trigger to be safe.

## 12d. Layout phases and renamed instructions

The exchange records the layout of the data the program keeps (`Exchange.layout`).
Every instruction names its exchange and refuses unless the layout is one it runs
under, and the ledger loader takes the exchange and refuses to open the ledger unless
the layout is active, so no seat can be read or written under the wrong one.

- **`NWX2`, before activation.** The data is what the earlier build wrote: seats hold
  no trigger identity, and some of their bytes mean something else in this build
  (`DESIGN.md` section 2). Only these run: pause and resume of the exchange and of
  markets, the admin role's two steps, `restrict_market`, `extend_compute`, the
  exchange's delegation, `create_trigger_book` and `finalize_trigger_book` (they write
  only accounts that did not exist), growing a trigger book, `scan_seat_layout` and
  `activate_layout`. Every other instruction refuses with `LayoutNotActive`.
- **The scan.** `scan_seat_layout(count)` is the admin's, needs the exchange paused,
  and reads the next `count` seats of the ledger from a cursor kept in its own account
  (created by the first call). It requires the bytes this build reuses (113 to 119,
  121 to 127, 298, 299, 302 and 303 of every seat, reserved and free seats included)
  to be zero, which the earlier build always wrote, and refuses with
  `SeatLayoutUnexpected` on the first nonzero byte without advancing. It never
  rewrites a byte it did not expect, and the error and the logs name no seat and no
  owner.
- **`NWX3`, after activation.** `activate_layout` is the admin's, needs the exchange
  paused and the scan to have read exactly as many seats as the ledger now holds
  (`LayoutScanIncomplete` otherwise), and stamps `NWX3`. It does not require a bound
  oracle or a trigger book. Every instruction runs except the two migration ones,
  which refuse with `LayoutAlreadyActive`. A table in the program lists the phase of
  every instruction, and a test fails the build if an instruction is missing from it.
  Activation is the point of no return (`LAUNCH.md`, "Upgrading from the deployed
  build").

A changed instruction takes a new name, because the framework decodes arguments by
position and accepts trailing bytes, so a changed shape under an old name could be
misread. The old handler is removed, and a call to the old name fails loudly.

| Earlier name | Name now | What changed |
| --- | --- | --- |
| `set_price_source` | `set_price_source_v2` | takes the feed number only, not a 32-byte id and an exponent |
| `set_quote_source` | `set_quote_source_v2` | its settings carry the feed number, not a feed id, exponent and confidence limit |
| `update_market` | `update_market_v2` | the limits no longer carry a liquidation age, so the bytes shift |
| `create_market` | `create_market_v2` | its settings contain the limits and the price source, both of which changed shape; it also refuses a seventh perp market (`TooManyPerpMarkets`) before creating anything |

No other instruction's arguments changed shape. `resume_market` keeps its name and its
data, and refuses with `MarketNotRebound`, before and after activation, while the
market's reserved parameter bytes (the earlier build's liquidation age) are not zero.
Only `set_price_source_v2` clears them, so a market the earlier build ran does not
resume until it has been rebound, even when it already reads as bound to the right feed.

`set_order_keys` and `set_order_keys_signed` keep their names and their data, and now
name the exchange and a writable ledger, so a call built for the earlier build, with
two accounts, fails on the missing one. Their effect is only stronger (section 12c), so
an old signed message that executes under this build is safe, and its nonce and expiry
still stop a replay.

## 13. Invariants the test suite asserts after every instruction

1. Custody equals `spot + perp` of section 11, per token. The suite moves tokens only
   through instructions, so nothing arrives from outside.
2. A failed instruction changes no balance, lock, order or counter.
3. A seat's owner can withdraw from it or close it. A live order key can also
   withdraw to the owner's associated token account, and one of the four order
   keys the owner set on its view can trade, cancel, liquidate, sync or move
   funds between its balances. The program recovers the owner from the view
   the signing key belongs to, and the engine refuses any seat that owner does
   not own.
4. Every fill respects price and time priority, tick, lot, limit price and the step limit.
5. Spot: no fill, cancel or fee creates or destroys tokens; every lock is released once.
6. Perps: total long equals total short on every market.
7. Perps: the sum over seats of collateral plus every position's `quote` less its
   unsettled funding, `base * (F - funding_checkpoint)`, changes only by deposits,
   withdrawals and transfers between balances, and by nothing else (fees, penalties
   and funding move between seats).
8. Funding is applied once per interval and once per seat checkpoint.
8a. Funding's two cost bounds (section 7) hold for every interval: the clamped step
   times open interest is at most a quarter of the interval's taker fees, and added
   fills change it by at most `(1 + r) / 4` of their own fees. The carry is exact:
   `F * 65536 + carry` equals the sum of the clamped steps since the market began.
9. Liquidation happens only below maintenance margin with a fresh price, by a
   liquidator whose own positions are all on feeds fresh enough to liquidate, moves the
   right side and size, and follows the shortfall order above. Its price is at most
   the full penalty from the mark, and is the mark whenever insurance or the fee seat
   pays or a shortfall is recorded.
9a. No fill makes a seat's equity negative, and no fill that grows a position leaves
   its side below the margin section 6 requires or above the market's `position_cap`,
   or happens while the USDC guard does not pass.
9b. Solvency: what seats with no position owe (negative collateral) never exceeds
   the recorded shortfall. A seat with an open position can be under water only
   because the mark moved, and liquidation is the remedy.
9c. The fee seat and the insurance seat never have negative collateral, a position,
   an open order or a lock (section 12a), and their access bytes stay zero.
9d. No fill has a maker that, at that fill, is blocked or is unlisted on a
   maker-listed market, and no order comes to rest for a seat that may not make
   there. After `set_seat_access` clears a maker bit, the seat has no resting order on
   that market (section 3a).
9f. Seats: every index from 2 to the capacity whose seat is released is on the free
   list exactly once, and no open or reserved seat is; its length is the capacity less
   the open seats. Each open trader seat is recorded by exactly one view, or by none
   after the view lost it, and no call acts on a seat whose owner differs from the
   view's. Seats are taken only by a deposit of collateral and by `set_seat_access`
   with a bit set, and released only by the withdrawal that empties them,
   `close_trader` and `release_empty_seats`; a pinned seat only by `close_trader`, and
   a seat with negative collateral never. A seat's `version` rises at every take and
   release.
9g. Slots: a market has at most one tagged slot per seat; every slot holding a position
   or a resting order is tagged; a resting order's slot counts it and its open lots
   match the order's remaining size; an untagged slot is zero. A refused call leaves
   every seat byte identical, slot claims and list pops included (invariant 2).
9e. No fill of an order that is not reduce-only has a taker that is blocked or is
   unlisted on a taker-listed market. The lists never refuse a cancel, a reduce-only
   order, a transfer, a deposit, a withdrawal or a close, and never change a
   liquidation's target outcome.
10. A caller who is not a member cannot read the ledger, a book, or another trader's view.

The price source (section 9), asserted by the engine's own tests of it, a property
test over random observation sequences among them:

- I1. While healthy, every change of the mark is within `max_move_bps` and at least
  `min_publish_gap` seconds after the last in both clocks.
- I2. A change beyond the limit happens only by settling a confirmed dislocation, and
  leaves the market settling and reduce-only, or paused.
- I3. The source's publish time only rises; the mark's publish time is at most the
  source's, which is at most the rollup's clock; a mark that is set lies in
  `(0, MAX_PRICE]`.
- I4. No fill, liquidation or funding step happens on a dislocated market, and no
  funding step moves `F` for an interval in which the source was dislocated or
  settling.
- I5. No collateral is withdrawn, moved to a spot balance or paid out of the fee seat
  while any perp is not healthy. Collateral still moves between seats inside the
  exchange meanwhile: liquidation, `cover_shortfall` and moving fees to insurance.
- I6. In the mainnet build only `sync_price` writes a mark, and no market with a
  position or an order is rebound.
- I7. `resume_market` needs a healthy source and no recorded shortfall on any market.
- I8. A market's first mark, its first `sync_price` or on a test network the admin's
  reset, leaves it reduce-only, or paused, so only `resume_market` opens it.
