/-!
# Principal and the profit wait

Model of the profit wait of `docs/next-layout/08-loss-bounds.md`, section 4, as the engine
builds it: the principal a seat has paid in (`principal_after_deposit`,
`principal_after_withdrawal` in `crates/engine/src/loss.rs`), the risk row's `settled_at`
and debt mark (`RiskRow::stamped`, `RiskRow::is_unsettled` in
`crates/engine/src/risk_page.rs`), the collateral withdrawal under the wait
(`withdraw_held`, then the seat's own checks of `withdraw_unheld` in
`crates/engine/src/seats.rs`), and a seat given back with its principal set to zero
(`close_seat_pooled`).

A state holds the clock, the wait (the setting, never below `MIN_WAIT`), the risk row of
each perp market, each seat, gate bit 15 (`group_wait`) and the `wide_at` of each risk
page. A row carries what the wait reads of it: the mark, when it was published and how old
it may be, the health, the recorded shortfall, the session, the operator's pause (`halted`,
the row's status), the wind-down (`wound`, the row's `wound_down` byte), the debt mark, the
owing mark, the market's group (`group_of` of its asset class), `settledAt`, and `wideAt`,
the last write that stamped the row's page. A wound-down row's mark is its settlement
price, so it is never fresh. Every write of a row goes through `writeRow`, which, as the
program's `refresh_row` does, writes only a row that changed, and then stamps it
(`stamped`): the debt mark goes when the row's mark may act (`mayAct`: open, not paused,
healthy, not wound down and fresh) and becomes an owing mark; the owing mark lapses at a
write that finds the stored row's mark acting `OWING_LAPSE` seconds after its `settledAt`;
`settledAt` becomes the time of the write when the row was unsettled at that moment before
or after it (`unsettledAt`: an incident open, a shortfall recorded, a debt marked, or an
owing mark while the mark may not act). While bit 15 is open, a write stamps its page's
`wide_at` (page header bytes 18 to 21) with its time when the stored row, or the row it
writes once stamped, holds a record at that moment (`recordAt`: a shortfall, a debt mark, or
an owing mark while the mark may not act), or when the row it writes carries an owing mark
stamped at that moment, as the arming and every write in its second do (`stampsWide`, the
engine's `RiskRow::stamps_page`). Each of these writes leaves `settledAt` at the moment, so
a page stamp is never later than the `settledAt` of the row that made it; a pausing write
past the lapse holds a record before the stamp and none after, since the stamp ends the
mark, and so does not stamp. With bit 15 closed no page byte moves.
The engine keeps no per-row stamp; the row's `wideAt` is stamped here with its page, only to
state that the page stamp is the latest of its rows'.

A seat carries its collateral, one spot balance, its principal, one position (`lots` lots
on market `pm` with its `quote`), which is its unrealized profit, and its wait bits, the
groups its profit is bound to (sidecar row flags, bits 5 to 7). Three figures are kept for
the promises only and never read by an operation: what the owner paid in, what it took out
of custody, and `released`, the most profit (what it holds and took out, less what it paid
in) seen at a moment when the seat's profit did not wait. `observe` updates `released`
after every operation; a retake starts the three again from zero for the new owner.

Today's exchange-wide wait (`waiting`): any row is unsettled at the moment, or `wait`
seconds have not passed since the latest `settledAt`, as `withdraw_loss` reads the rows.
With bit 15 open the wait is scoped by group (`seatWaits`): every seat waits while any row
has an incident or a record at the moment, or within `wait` of a page's `wide_at`
(`waitAll`); a seat also waits while a group it is bound to waits (`waitG`: a row of the
group has an incident or a record at the moment, or `wait` has not passed since its
`settledAt`). Every reader evaluates at the moment of the call, since a feed that stops
writes nothing. A trade result, a settlement and a vault claim bind the seat to every group
then waiting (a claim to every group), whatever market they are on; a collateral withdrawal
or a move to spot that succeeds while bit 15 is open keeps only the bits of groups still
waiting; a seat given back, by itself or by the withdrawal that empties it, holds no bits.
The bits are written whatever bit 15 holds. With bit 15 closed every seat waits on
`waiting`, as before. Bit 15 opens only while `waiting` does not hold
(`require_group_wait_may_open`; setting it while open changes nothing), and a market
changes group only while its row is settled, carries no owing mark and is outside its
trailing wait (`check_group_move`; a move to its own group changes nothing).

While a seat's profit waits a collateral withdrawal above the smaller of the principal and
the collateral is refused; at or below it, and always when the seat does not wait, the
withdrawal needs a fresh mark on the position's market, collateral that covers it, and
equity after it of at least initial margin, the requirement compared multiplied by 10,000
as the engine compares it. `limit` is the largest amount that passes (`withdrawOk_iff`).

A takeover or a settlement names the markets it leaves a debt on, and every one of them
that is a market of the book, not wound down and whose mark may not act takes the mark,
whatever its state: a closed, paused, stale, settling or dislocated row is marked, and no
row's state refuses the call. That covers all the `debt_waits` that `debt_marks_on` ever
returns: it marks only legs that are not wound down and whose mark may not act. An arming
(`owe`) names the markets on which a takeover or a settlement left a debt on a leg that may
still act, and every one of them that is a market of the book and not wound down takes the
owing mark (`RiskRow::owed`), whatever its state, which stamps `settledAt`. That covers all
the `owing` that `debt_marks_on` ever returns, which names only legs that are not wound
down; the model may arm any such market.

The start of a wind-down is two writes, as the program makes it: the market paused with the
health its open interest calls for, then wound down with both marks cleared.

Left out: margin from orders, funding, fees, more than one position a seat, the overflow
pool and isolated buckets, the frozen-mark and edge valuations of a leg whose mark may not
act (every position here needs a fresh mark to withdraw), the insurance and fee seats, the
wind-down's own settlement price (here a leg settles at the row's mark, which no price moves
once the market is wound down), the choice of markets a takeover or a settlement names
(`debt_marks_on` reads the seat's other legs, which the model does not hold), the seats a
takeover moves (each is a trade result here), a call that cannot read every perp row (here
every call reads them all, so no trade binds a seat to every group for want of a row), the
sizing checks, and any refusal of a session change, a price, a health change, a pause or a
resume that the program makes on its own: here each is refused only on a wound-down market,
and a trade only on a paused one. The counterparty of every trade result and position is
outside the model. The pool is on and the profit wait applies.
-/

namespace NoirWire.Loss

/-- The shortest wait that applies, `MIN_PROFIT_WAIT`. -/
def MIN_WAIT : Nat := 3600

/-- `OWING_LAPSE`: how long, in one stretch, a market's mark must act before its owing mark
lapses. -/
def OWING_LAPSE : Nat := 900

/-- Rows a risk page holds: market `m` is row `m % 8` of page `m / 8`. -/
def ROWS_PER_PAGE : Nat := 8

inductive Health where
  | healthy
  | settling
  | dislocated
  deriving DecidableEq, Repr

/-- What the wait reads of one perp market's risk row. -/
structure Row where
  mark : Nat
  published : Nat
  maxAge : Nat
  imBps : Nat
  health : Health
  shortfall : Nat
  closed : Bool
  halted : Bool
  wound : Bool
  debt : Bool
  owing : Bool
  group : Nat
  settledAt : Nat
  wideAt : Nat
  deriving DecidableEq, Repr

/-- `MarketRisk::is_fresh`: not wound down (a wound-down market's mark is its settlement
price, never a live mark), a mark, not dislocated, published no later than `now` and no
longer than `maxAge` before it. -/
def Row.fresh (r : Row) (now : Nat) : Bool :=
  decide (r.wound = false ∧ 0 < r.mark ∧ r.health ≠ .dislocated ∧ r.published ≤ now ∧
    now - r.published ≤ r.maxAge)

/-- The row's mark may act at `now`, as `RiskRow::stamped` tests it: the session open, the
market not paused, healthy, not wound down, and the mark fresh. -/
def Row.mayAct (r : Row) (now : Nat) : Bool :=
  decide (r.closed = false ∧ r.halted = false ∧ r.wound = false ∧ r.health = .healthy ∧
    r.fresh now = true)

/-- `RiskRow::is_unsettled`: an incident open, a shortfall recorded or a debt marked. -/
def Row.unsettled (r : Row) : Bool :=
  decide (r.health ≠ .healthy ∨ r.shortfall ≠ 0 ∨ r.debt = true)

/-- `RiskRow::is_unsettled_at`: unsettled, or an owing mark while the mark may not act, read
at `now`, since a feed that stops writes nothing. -/
def Row.unsettledAt (r : Row) (now : Nat) : Bool :=
  decide (r.unsettled = true ∨ (r.owing = true ∧ r.mayAct now = false))

/-- An incident open: dislocated or settling (a wind-down settles). -/
def Row.incident (r : Row) : Bool := decide (r.health ≠ .healthy)

/-- `RiskRow::has_record_at`: a shortfall recorded, a debt marked, or an owing mark while the
mark may not act, read at `now`: a debt nobody has booked, which can back a winner in any
group. -/
def Row.recordAt (r : Row) (now : Nat) : Bool :=
  decide (r.shortfall ≠ 0 ∨ r.debt = true ∨ (r.owing = true ∧ r.mayAct now = false))

/-- `RiskRow::owed`: the owing mark armed at `now`, which stamps `settledAt`. -/
def Row.owed (r : Row) (now : Nat) : Row :=
  { r with owing := true, settledAt := max r.settledAt now }

/-- Whether the owing mark lapses at a write at `now`: `stored`'s mark may act and
`OWING_LAPSE` has passed since `since`. -/
def lapses (stored : Row) (since now : Nat) : Bool :=
  decide (stored.mayAct now = true ∧ OWING_LAPSE ≤ now - since)

/-- `RiskRow::stamped`: `r`, about to replace `stored` at `now`, loses its debt mark when its
mark may act, which turns it into an owing mark; the owing mark lapses when `stored`'s mark
may act and `OWING_LAPSE` has passed since the later of the two `settledAt`; and its
`settledAt` is `now` when the market is unsettled at `now` in either, else that later one. -/
def stamped (r stored : Row) (now : Nat) : Row :=
  let since := max stored.settledAt r.settledAt
  let r1 := { r with
    debt := decide (r.debt = true ∧ r.mayAct now = false)
    owing := decide ((r.owing = true ∨ (r.debt = true ∧ r.mayAct now = true)) ∧
      lapses stored since now = false) }
  { r1 with
    settledAt := if stored.unsettledAt now = true ∨ r1.unsettledAt now = true then now else since }

/-- `RiskRow::stamps_page`: the write of `r` over `stored` at `now` stamps its page's
`wide_at`: `stored` holds a record at `now`, or `r` does once stamped, or `r`, read before
the stamp, carries an owing mark stamped at `now` (`RiskRow::owed`). -/
def stampsWide (r stored : Row) (now : Nat) : Bool :=
  stored.recordAt now || (stamped r stored now).recordAt now ||
    (r.owing && decide (now ≤ r.settledAt))

/-- The row a write leaves: `stamped`, its `wideAt` the moment of the write when it stamps the
page (`stampsWide` while bit 15 is open, `on`), else as it was. -/
def written (on : Bool) (r stored : Row) (now : Nat) : Row :=
  { stamped r stored now with
    wideAt := if on = true ∧ stampsWide r stored now = true then now else stored.wideAt }

structure Seat where
  isOpen : Bool
  collateral : Int
  spot : Nat
  principal : Nat
  pm : Nat
  lots : Int
  quote : Int
  bits : Nat → Bool
  paidIn : Nat
  withdrawn : Nat
  released : Int

def Seat.blank : Seat :=
  { isOpen := true, collateral := 0, spot := 0, principal := 0, pm := 0, lots := 0, quote := 0,
    bits := fun _ => false, paidIn := 0, withdrawn := 0, released := 0 }

structure State where
  now : Nat
  wait : Nat
  nS : Nat
  nM : Nat
  row : Nat → Row
  seat : Nat → Seat
  /-- The free list, the seat given back last first. -/
  free : List Nat
  /-- Gate bit 15, `group_wait`. -/
  groupWait : Bool
  /-- Each risk page's `wide_at`. -/
  wide : Nat → Nat

structure MarketConfig where
  maxAge : Nat
  imBps : Nat
  mark : Nat
  group : Nat

def initRow (now : Nat) (c : MarketConfig) : Row :=
  { mark := c.mark, published := now, maxAge := c.maxAge, imBps := c.imBps, health := .healthy,
    shortfall := 0, closed := false, halted := false, wound := false, debt := false,
    owing := false, group := c.group, settledAt := 0, wideAt := 0 }

/-- `nS` seats, each just taken by an owner, and `nM` open, healthy markets priced at `now`,
bit 15 closed and every page as created. -/
def init (nS nM setting now : Nat) (cfg : Nat → MarketConfig) : State :=
  { now, wait := max setting MIN_WAIT, nS, nM, row := fun m => initRow now (cfg m),
    seat := fun _ => Seat.blank, free := [], groupWait := false, wide := fun _ => 0 }

/-! ## The wait -/

def lastSettled (row : Nat → Row) : Nat → Nat
  | 0 => 0
  | k + 1 => max (lastSettled row k) (row k).settledAt

def anyUnsettled (row : Nat → Row) (now : Nat) : Nat → Bool
  | 0 => false
  | k + 1 => anyUnsettled row now k || (row k).unsettledAt now

/-- Today's exchange-wide wait: a row is unsettled at the moment, or `wait` has not passed
since the latest `settledAt` (`withdraw_loss`, `require_transfer_free`). -/
def waiting (st : State) : Bool :=
  anyUnsettled st.row st.now st.nM || decide (st.now < lastSettled st.row st.nM + st.wait)

/-- The page of market `m`. -/
def page (m : Nat) : Nat := m / ROWS_PER_PAGE

/-- `p` holds for one of the first `k` markets. -/
def anyM (p : Nat → Bool) : Nat → Bool
  | 0 => false
  | k + 1 => anyM p k || p k

/-- `wait` has not passed since `t`. -/
def within (st : State) (t : Nat) : Bool := decide (st.now < t + st.wait)

/-- Every seat waits: a row has an incident or a record at the moment, or `wait` has not
passed since the `wide_at` of a page that holds a market. -/
def waitAll (st : State) : Bool :=
  anyM (fun m => (st.row m).incident || (st.row m).recordAt st.now ||
    within st (st.wide (page m))) st.nM

/-- Group `g` waits: a row of the group has an incident or a record at the moment, or `wait`
has not passed since its `settledAt`. This is the mask a trade result writes into the
seat's bits. -/
def waitG (st : State) (g : Nat) : Bool :=
  anyM (fun m => decide ((st.row m).group = g) &&
    ((st.row m).incident || (st.row m).recordAt st.now || within st (st.row m).settledAt)) st.nM

/-- A group seat `x` is bound to waits. -/
def bound (st : State) (x : Seat) : Bool :=
  anyM (fun m => x.bits (st.row m).group &&
    ((st.row m).incident || (st.row m).recordAt st.now || within st (st.row m).settledAt)) st.nM

/-- Seat `s`'s profit waits: with bit 15 open, while every seat waits or a group it is
bound to waits; with bit 15 closed, while profit waits exchange-wide. -/
def seatWaits (st : State) (s : Nat) : Bool :=
  match st.groupWait with
  | true => waitAll st || bound st (st.seat s)
  | false => waiting st

/-! ## A seat's withdrawal -/

/-- The position's value at its market's mark, `lots * mark + quote`. -/
def value (st : State) (x : Seat) : Int :=
  if x.lots = 0 then 0 else x.lots * ((st.row x.pm).mark : Int) + x.quote

/-- The position's initial margin times 10,000: `|lots| * mark * im_bps`. -/
def req (st : State) (x : Seat) : Int :=
  if x.lots = 0 then 0 else ((x.lots.natAbs * (st.row x.pm).mark * (st.row x.pm).imBps : Nat) : Int)

/-- Every position of the seat has a fresh mark (`require_fresh_positions`). -/
def valued (st : State) (x : Seat) : Bool := decide (x.lots = 0) || (st.row x.pm).fresh st.now

def wealth (st : State) (x : Seat) : Int := x.collateral + value st x + x.spot

/-- What the wait lets out: the smaller of the principal and the collateral. -/
def cap (x : Seat) : Nat := min x.principal x.collateral.toNat

/-- The largest collateral withdrawal the seat's own checks pass: covered by collateral, and
equity after it at least initial margin. -/
def marginFree (st : State) (x : Seat) : Int :=
  min x.collateral ((10000 * (x.collateral + value st x) - req st x) / 10000)

/-- Collateral covers `a`, and equity after it is at least initial margin. -/
def marginOk (st : State) (x : Seat) (a : Nat) : Prop :=
  (a : Int) ≤ x.collateral ∧ req st x ≤ 10000 * (x.collateral - a + value st x)

instance (st : State) (x : Seat) (a : Nat) : Decidable (marginOk st x a) := by
  unfold marginOk; exact inferInstance

/-- The engine's allowed collateral withdrawal for seat `s`. -/
def limit (st : State) (s : Nat) : Nat :=
  let x := st.seat s
  if x.isOpen = true ∧ valued st x = true then
    if seatWaits st s = true then min (marginFree st x).toNat (cap x) else (marginFree st x).toNat
  else 0

/-- `withdraw_held` of collateral: the wait's cap, then the seat's own checks. -/
def withdrawOk (st : State) (s a : Nat) : Prop :=
  0 < a ∧ (st.seat s).isOpen = true ∧ (seatWaits st s = true → a ≤ cap (st.seat s)) ∧
    valued st (st.seat s) = true ∧ marginOk st (st.seat s) a

instance (st : State) (s a : Nat) : Decidable (withdrawOk st s a) := by
  unfold withdrawOk; exact inferInstance

/-- A move from collateral to spot: refused while the seat's profit waits, then checked as
a collateral withdrawal (`seats::withdraw`). -/
def moveOutOk (st : State) (s a : Nat) : Prop :=
  0 < a ∧ (st.seat s).isOpen = true ∧ seatWaits st s = false ∧ valued st (st.seat s) = true ∧
    marginOk st (st.seat s) a

instance (st : State) (s a : Nat) : Decidable (moveOutOk st s a) := by
  unfold moveOutOk; exact inferInstance

/-- A spot withdrawal, or a move from spot to collateral: never held, but every position
needs a fresh mark. -/
def spotOk (st : State) (s a : Nat) : Prop :=
  0 < a ∧ (st.seat s).isOpen = true ∧ valued st (st.seat s) = true ∧ a ≤ (st.seat s).spot

instance (st : State) (s a : Nat) : Decidable (spotOk st s a) := by
  unfold spotOk; exact inferInstance

/-- The collateral withdrawal that empties its seat: it takes all the collateral, and the
seat holds no spot and no position. -/
def emptiesOk (st : State) (s a : Nat) : Prop :=
  withdrawOk st s a ∧ (a : Int) = (st.seat s).collateral ∧ (st.seat s).spot = 0 ∧
    (st.seat s).lots = 0 ∧ (st.seat s).quote = 0

instance (st : State) (s a : Nat) : Decidable (emptiesOk st s a) := by
  unfold emptiesOk; exact inferInstance

/-! ## Principal -/

/-- `principal_after_deposit`: never more than the collateral held before the payment,
plus the payment. -/
def afterDeposit (p : Nat) (before : Int) (a : Nat) : Nat := min p before.toNat + a

/-- `principal_after_withdrawal`: never below zero. -/
def afterWithdrawal (p : Nat) (before : Int) (a : Nat) : Nat := min p before.toNat - a

/-! ## Operations -/

def upd {α : Type} (f : Nat → α) (i : Nat) (v : α) : Nat → α := fun j => if j = i then v else f j

def setSeat (st : State) (s : Nat) (x : Seat) : State := { st with seat := upd st.seat s x }

/-- `refresh_row`: a row that changed is stamped and written; one that did not is left.
While bit 15 is open, a write that stamps (`stampsWide`) stamps its page's `wide_at`
(`PageStamp::apply`), and the row's own `wideAt` with it. -/
def writeRow (st : State) (m : Nat) (f : Row → Row) : State :=
  if f (st.row m) = st.row m then st
  else
    { st with
      row := upd st.row m (written st.groupWait (f (st.row m)) (st.row m) st.now)
      wide :=
        if st.groupWait = true ∧ stampsWide (f (st.row m)) (st.row m) st.now = true then
          upd st.wide (page m) st.now
        else st.wide }

/-- `mark_debts`: each market named that is a market of the book, not wound down and whose
mark may not act takes the mark. -/
def markDebts (st : State) : List Nat → State
  | [] => st
  | m :: ms =>
    markDebts (if m < st.nM ∧ (st.row m).wound = false ∧ (st.row m).mayAct st.now = false then
      writeRow st m (fun r => { r with debt := true }) else st) ms

/-- `mark_debts` for an owing mark: each market named that is a market of the book and not
wound down is armed (`RiskRow::owed`). -/
def armOwing (st : State) : List Nat → State
  | [] => st
  | m :: ms =>
    armOwing (if m < st.nM ∧ (st.row m).wound = false then
      writeRow st m (fun r => r.owed st.now) else st) ms

/-- Whether an open seat among the first `k` holds lots on market `m`. -/
def holds (st : State) (m : Nat) : Nat → Bool
  | 0 => false
  | k + 1 => holds st m k ||
    decide ((st.seat k).isOpen = true ∧ (st.seat k).lots ≠ 0 ∧ (st.seat k).pm = m)

def held (st : State) (m : Nat) : Bool := holds st m st.nS

inductive Op where
  | deposit (s a : Nat)
  | depositSpot (s a : Nat)
  | withdraw (s a : Nat)
  | withdrawSpot (s a : Nat)
  | moveOut (s a : Nat)
  | moveIn (s a : Nat)
  | gain (s a : Nat)
  | lose (s a : Nat)
  | trade (s m : Nat) (q : Int) (p : Nat)
  | giveBack (s : Nat)
  | retake
  | tick (d : Nat)
  | closeMarket (m : Nat)
  | openMarket (m : Nat)
  | halt (m : Nat)
  | resume (m : Nat)
  | price (m x : Nat)
  | health (m : Nat) (h : Health)
  | record (m x : Nat)
  | takeover (ms : List Nat)
  | owe (ms : List Nat)
  | windDown (m : Nat)
  | settle (s : Nat) (ms : List Nat)
  | claim (s a : Nat)
  | leave (s a : Nat)
  | regroup (m g : Nat)
  | gate (on : Bool)
  deriving Repr

/-- A trade result of `q` lots at `p` on seat `x`'s position: the position closes into
collateral when it returns to flat (`apply_trade`). -/
def traded (x : Seat) (m : Nat) (q : Int) (p : Nat) : Seat :=
  if x.lots + q = 0 then
    { x with lots := 0, quote := 0, collateral := x.collateral + (x.quote - q * p), pm := m }
  else { x with lots := x.lots + q, quote := x.quote - q * p, pm := m }

/-- A collateral deposit of `a`: the principal rises by it (`after_deposit`). -/
def Seat.paid (x : Seat) (a : Nat) : Seat :=
  { x with
    collateral := x.collateral + a
    principal := afterDeposit x.principal x.collateral a
    paidIn := x.paidIn + a }

def Seat.paidSpot (x : Seat) (a : Nat) : Seat :=
  { x with
    spot := x.spot + a
    paidIn := x.paidIn + a }

/-- A collateral withdrawal of `a`: the principal falls by it (`after_withdrawal`). -/
def Seat.took (x : Seat) (a : Nat) : Seat :=
  { x with
    collateral := x.collateral - a
    principal := afterWithdrawal x.principal x.collateral a
    withdrawn := x.withdrawn + a }

def Seat.tookSpot (x : Seat) (a : Nat) : Seat :=
  { x with
    spot := x.spot - a
    withdrawn := x.withdrawn + a }

/-- A move of `a` from collateral to spot: the principal falls as a withdrawal's does. -/
def Seat.movedOut (x : Seat) (a : Nat) : Seat :=
  { x with
    collateral := x.collateral - a
    spot := x.spot + a
    principal := afterWithdrawal x.principal x.collateral a }

/-- A move of `a` from spot to collateral: the principal rises as a deposit's does. -/
def Seat.movedIn (x : Seat) (a : Nat) : Seat :=
  { x with
    collateral := x.collateral + a
    spot := x.spot - a
    principal := afterDeposit x.principal x.collateral a }

def Seat.credited (x : Seat) (a : Int) : Seat := { x with collateral := x.collateral + a }

/-- The seat bound to the groups `mask` names: a trade result, a settlement or a claim. -/
def Seat.boundTo (x : Seat) (mask : Nat → Bool) : Seat := { x with bits := mask }

/-- After a collateral withdrawal or a move to spot that succeeds: with bit 15 open, the
seat keeps only the bits of groups still waiting. -/
def keepWaiting (st : State) (x : Seat) : Seat :=
  match st.groupWait with
  | true => { x with bits := fun g => x.bits g && waitG st g }
  | false => x

/-- A seat given back: closed, its principal zero and its bits clear (`close_seat_pooled`). -/
def Seat.givenBack (x : Seat) : Seat :=
  { x with
    isOpen := false
    principal := 0
    bits := fun _ => false }

/-- A seat taken by a new owner: the engine leaves the principal and the bits as the
sidecar holds them; the promise figures start again. -/
def Seat.retaken (x : Seat) : Seat :=
  { x with
    isOpen := true
    paidIn := 0
    withdrawn := 0
    released := 0 }

/-- The position settled into collateral at its value. -/
def Seat.closedOut (x : Seat) (v : Int) : Seat :=
  { x with
    collateral := x.collateral + v
    lots := 0
    quote := 0 }

/-- Every group: a call that reads no row (a vault claim) binds the seat to all of them. -/
def everyGroup : Nat → Bool := fun _ => true

/-- One operation; `none` is a refusal, which changes nothing. -/
def core (st : State) : Op → Option State
  | .deposit s a =>
    if s < st.nS ∧ (st.seat s).isOpen = true ∧ 0 < a then
      some (setSeat st s ((st.seat s).paid a))
    else none
  | .depositSpot s a =>
    if s < st.nS ∧ (st.seat s).isOpen = true ∧ 0 < a then
      some (setSeat st s ((st.seat s).paidSpot a))
    else none
  | .withdraw s a =>
    if s < st.nS ∧ withdrawOk st s a then
      some (setSeat st s (keepWaiting st ((st.seat s).took a)))
    else none
  | .withdrawSpot s a =>
    if s < st.nS ∧ spotOk st s a then some (setSeat st s ((st.seat s).tookSpot a)) else none
  | .moveOut s a =>
    if s < st.nS ∧ moveOutOk st s a then
      some (setSeat st s (keepWaiting st ((st.seat s).movedOut a)))
    else none
  | .moveIn s a =>
    if s < st.nS ∧ spotOk st s a then some (setSeat st s ((st.seat s).movedIn a)) else none
  | .gain s a =>
    if s < st.nS ∧ (st.seat s).isOpen = true then
      some (setSeat st s (((st.seat s).credited a).boundTo (waitG st)))
    else none
  | .lose s a =>
    if s < st.nS ∧ (st.seat s).isOpen = true then
      some (setSeat st s (((st.seat s).credited (-(a : Int))).boundTo (waitG st)))
    else none
  | .trade s m q p =>
    if s < st.nS ∧ (st.seat s).isOpen = true ∧ m < st.nM ∧ (st.row m).halted = false ∧ q ≠ 0 ∧
        0 < p ∧ ((st.seat s).lots = 0 ∨ (st.seat s).pm = m) then
      some (setSeat st s ((traded (st.seat s) m q p).boundTo (waitG st)))
    else none
  | .giveBack s =>
    if s < st.nS ∧ (st.seat s).isOpen = true ∧ (st.seat s).collateral = 0 ∧
        (st.seat s).spot = 0 ∧ (st.seat s).lots = 0 ∧ (st.seat s).quote = 0 then
      some { (setSeat st s (st.seat s).givenBack) with free := s :: st.free }
    else none
  | .retake =>
    match st.free with
    | [] => none
    | h :: rest =>
      if (st.seat h).isOpen = false then
        some { (setSeat st h (st.seat h).retaken) with free := rest }
      else none
  | .tick d => some { st with now := st.now + d }
  | .closeMarket m =>
    if m < st.nM ∧ (st.row m).wound = false then
      some (writeRow st m (fun r => { r with closed := true }))
    else none
  | .openMarket m =>
    if m < st.nM ∧ (st.row m).wound = false then
      some (writeRow st m (fun r => { r with closed := false }))
    else none
  | .halt m =>
    if m < st.nM ∧ (st.row m).wound = false then
      some (writeRow st m (fun r => { r with halted := true }))
    else none
  | .resume m =>
    if m < st.nM ∧ (st.row m).wound = false then
      some (writeRow st m (fun r => { r with halted := false }))
    else none
  | .price m x =>
    if m < st.nM ∧ (st.row m).wound = false ∧ 0 < x then
      some (writeRow st m (fun r => { r with mark := x, published := st.now }))
    else none
  | .health m h =>
    if m < st.nM ∧ (st.row m).wound = false then
      some (writeRow st m (fun r => { r with health := h }))
    else none
  | .record m x =>
    if m < st.nM then some (writeRow st m (fun r => { r with shortfall := x })) else none
  | .takeover ms => some (markDebts st ms)
  | .owe ms => some (armOwing st ms)
  | .windDown m =>
    if m < st.nM ∧ (st.row m).wound = false ∧ (st.row m).closed = false then
      let h := if held st m = true then Health.settling else Health.healthy
      let paused := writeRow st m (fun r => { r with halted := true, health := h })
      some (writeRow paused m (fun r => { r with wound := true, debt := false, owing := false }))
    else none
  | .settle s ms =>
    let x := st.seat s
    if s < st.nS ∧ x.isOpen = true ∧ x.lots ≠ 0 ∧ x.pm < st.nM ∧ (st.row x.pm).wound = true then
      let st1 := setSeat st s ((x.closedOut (value st x)).boundTo (waitG st))
      let h := if held st1 x.pm = true then Health.settling else Health.healthy
      some (markDebts (writeRow st1 x.pm (fun r => { r with health := h })) ms)
    else none
  | .claim s a =>
    if s < st.nS ∧ (st.seat s).isOpen = true ∧ 0 < a then
      some (setSeat st s (((st.seat s).credited a).boundTo everyGroup))
    else none
  | .leave s a =>
    if s < st.nS ∧ emptiesOk st s a then
      some { (setSeat st s ((st.seat s).took a).givenBack) with free := s :: st.free }
    else none
  | .regroup m g =>
    if m < st.nM ∧ ((st.row m).group = g ∨ ((st.row m).unsettled = false ∧
        (st.row m).owing = false ∧ within st (st.row m).settledAt = false)) then
      some (writeRow st m (fun r => { r with group := g }))
    else none
  | .gate on =>
    if on = true ∧ st.groupWait = false ∧ waiting st = true then none
    else some { st with groupWait := on }

/-- The seat with `released` raised to the profit it holds and took out, `gain`. -/
def Seat.observed (x : Seat) (gain : Int) : Seat := { x with released := max x.released gain }

/-- `released` of each seat takes the profit it holds and took out at a moment when the
seat's profit does not wait. -/
def observe (st : State) : State :=
  { st with
    seat := fun i =>
      if seatWaits st i = true then st.seat i
      else (st.seat i).observed (wealth st (st.seat i) + (st.seat i).withdrawn - (st.seat i).paidIn) }

def step (st : State) (op : Op) : Option State := (core st op).map observe

inductive Reachable : State → Prop where
  | init (nS nM setting now : Nat) (cfg : Nat → MarketConfig) :
      Reachable (init nS nM setting now cfg)
  | step {st st' : State} (op : Op) : Reachable st → step st op = some st' → Reachable st'

/-- Any number of steps. -/
inductive Steps : State → State → Prop where
  | refl (st : State) : Steps st st
  | cons {st st' st'' : State} (op : Op) : step st op = some st' → Steps st' st'' → Steps st st''

/-- The steps in order, from `st`; `none` at the first refusal. -/
def runOps (st : State) : List Op → Option State
  | [] => some st
  | op :: ops => (step st op).bind (fun st' => runOps st' ops)

end NoirWire.Loss
