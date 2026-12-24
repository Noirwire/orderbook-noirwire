/-!
# The move to the next layout

Model of the move as `crates/engine/src/migration.rs` and the program's `v4_migration.rs` make
it. The current layout's accounts (`Old`) are the seats of the ledger (collateral, the
collateral token's spot balance, the overflow count and isolated byte, and the slots: market
tag, base, quote, funding checkpoint, open lots, resting orders), the markets (perp or not,
funding index, open interest), the take profit and stop loss records of the trigger books (one
pair `(market, seat)` per record), custody, and the pause flag.

While the current layout runs (`setup` operations) the old program changes them freely. The
move then runs: `freeze` (paused only) stamps the frozen layout and starts a new record and
census; `clear m` drops the trigger records of the next 32 seats on perp market `m`; `build`
creates one of the accounts the next layout needs; `count n` reads the next `n` seats into the
census, atomically, and ends it at the last seat against every market's open interest;
`meter cap` writes the custody meter at what the census found; `switch` stamps the next layout
when every check passes; `abort` gives the exchange back to the current layout. While frozen
every setup operation is refused, as the program refuses every instruction but the move's.

The next layout reads the same ledger, books and markets in place: a seat of the current
layout is already a seat of the next, so the move converts nothing.
-/

namespace NoirWire.Migration

/-- A market slot of a seat. `market` is the market id plus one, 0 for an unused slot. -/
structure Slot where
  market : Nat
  base : Int
  quote : Int
  checkpoint : Int
  lots : Nat
  orders : Nat
  deriving DecidableEq, Repr

/-- `PerpSlot::zeroed()`: what a spot order leaves on a slot it tags. -/
def Slot.zeroed (t : Slot) : Bool := t.base == 0 && t.quote == 0 && t.checkpoint == 0 && t.lots == 0

structure Seat where
  isOpen : Bool
  collateral : Int
  avail : Int
  locked : Int
  overflow : Nat
  isolated : Nat
  slots : List Slot
  deriving DecidableEq, Repr

structure Market where
  perp : Bool
  funding : Int
  oi : Nat
  deriving DecidableEq, Repr

/-- The current layout's accounts. -/
structure Old where
  seats : List Seat
  markets : List Market
  trig : List (Nat × Nat)
  custody : Nat
  paused : Bool
  deriving DecidableEq, Repr

inductive Layout where
  | current
  | frozen
  | next
  deriving DecidableEq, Repr

def isPerp (ms : List Market) (m : Nat) : Bool := (ms[m]?.map Market.perp).getD false

/-! ## The census of one seat -/

/-- `Census::read`'s refusal: a seat the next layout would read differently, a tag naming no
market, or a slot of a market that is not a perp holding anything a perp slot holds. -/
def slotOk (ms : List Market) (t : Slot) : Bool :=
  t.market == 0 || (match ms[t.market - 1]? with
    | some mk => mk.perp || t.zeroed
    | none => false)

def Seat.ok (ms : List Market) (s : Seat) : Bool :=
  s.overflow == 0 && s.isolated == 0 && s.slots.all (slotOk ms)

/-- What a perp slot holds at the market's funding index: `quote - base * (F - checkpoint)`. -/
def slotOwed (ms : List Market) (t : Slot) : Int :=
  if t.market = 0 then 0
  else match ms[t.market - 1]? with
    | some mk => if mk.perp then t.quote - t.base * (mk.funding - t.checkpoint) else 0
    | none => 0

/-- I1': collateral, the collateral token held available and locked, and every position's
value at the funding index. -/
def seatOwed (ms : List Market) (s : Seat) : Int :=
  s.collateral + s.avail + s.locked + (s.slots.map (slotOwed ms)).sum

def slotLong (ms : List Market) (m : Nat) (t : Slot) : Nat :=
  if t.market = m + 1 ∧ isPerp ms m = true ∧ 0 < t.base then t.base.toNat else 0

def slotShort (ms : List Market) (m : Nat) (t : Slot) : Nat :=
  if t.market = m + 1 ∧ isPerp ms m = true ∧ t.base < 0 then (-t.base).toNat else 0

def seatLong (ms : List Market) (m : Nat) (s : Seat) : Nat := (s.slots.map (slotLong ms m)).sum

def seatShort (ms : List Market) (m : Nat) (s : Seat) : Nat := (s.slots.map (slotShort ms m)).sum

/-- What the census has read: every seat from 0 up to `cursor`. -/
structure Census where
  owed : Int
  collateral : Int
  fees : Int
  insurance : Int
  long : Nat → Nat
  short : Nat → Nat
  cursor : Nat
  finished : Bool

def Census.new : Census :=
  { owed := 0, collateral := 0, fees := 0, insurance := 0, long := fun _ => 0,
    short := fun _ => 0, cursor := 0, finished := false }

/-- Reads the seat at `cursor`. Seat 0 is the fee seat, seat 1 the insurance seat. -/
def Census.read (ms : List Market) (c : Census) (s : Seat) : Census :=
  { c with owed := c.owed + seatOwed ms s, collateral := c.collateral + s.collateral,
           fees := if c.cursor = 0 then s.collateral else c.fees,
           insurance := if c.cursor = 1 then s.collateral else c.insurance,
           long := fun m => c.long m + seatLong ms m s,
           short := fun m => c.short m + seatShort ms m s,
           cursor := c.cursor + 1 }

/-- `Census::finish`: in every market the long lots equal the short lots and the market's open
interest (none for a market that is not a perp), and the total owed is not negative. -/
def Census.balanced (ms : List Market) (c : Census) : Prop :=
  (∀ m, m < ms.length → c.long m = c.short m ∧
    c.long m = (if isPerp ms m then (ms[m]?.map Market.oi).getD 0 else 0)) ∧ 0 ≤ c.owed

instance (ms : List Market) (c : Census) : Decidable (c.balanced ms) := by
  unfold Census.balanced; exact inferInstance

/-! ## The move -/

/-- The accounts of the next layout other than the meter: the root record and statistics,
the risk pages, the pool pages, the sidecar, the heaps and the market extensions. -/
def parts : Nat := 6

def clearSeats : Nat := 32
def countMax : Nat := 1024

/-- The exchange's layout, the current layout's accounts, and what the move has written. -/
structure Mig where
  old : Old
  layout : Layout
  freezes : Nat
  seats : Nat
  cleared : Nat → Bool
  clearedTo : Nat → Nat
  census : Census
  booked : Nat
  built : List Nat
  meter : Option (Nat × Nat)

inductive Op where
  | addSeat (s : Seat)
  | setSeat (i : Nat) (s : Seat)
  | addMarket (mk : Market)
  | setMarket (i : Nat) (funding : Int) (oi : Nat)
  | addTrigger (m s : Nat)
  | pause (on : Bool)
  | setCustody (c : Nat)
  | freeze
  | clear (m : Nat)
  | build (part : Nat)
  | count (n : Nat)
  | meter (cap : Nat)
  | switch
  | abort

/-- The move's own operations; the rest are the current layout's. -/
def Op.isMove : Op → Bool
  | .freeze | .clear _ | .build _ | .count _ | .meter _ | .switch | .abort => true
  | _ => false

inductive Err where
  | layoutNotActive
  | badSetup
  | notPaused
  | marketMismatch
  | stepOrder
  | countRange
  | unconvertible
  | triggersLive
  | sumMismatch
  | capBelowBooked
  | custodyShort
  | incomplete
  deriving DecidableEq, Repr

inductive Outcome where
  | done
  | refused (e : Err)
  deriving DecidableEq, Repr

def upd {α : Type} (f : Nat → α) (i : Nat) (x : α) : Nat → α := fun j => if j = i then x else f j

def Mig.counted (σ : Mig) : Bool := σ.census.finished && σ.census.cursor == σ.seats

def Mig.allCleared (σ : Mig) : Bool :=
  (List.range σ.old.markets.length).all (fun m => !isPerp σ.old.markets m || σ.cleared m)

/-- The current layout's own change, refused unless the current layout runs. -/
def Mig.setup (σ : Mig) (ok : Bool) (o : Old) : Mig × Outcome :=
  if σ.layout ≠ .current then (σ, .refused .layoutNotActive)
  else if ok then ({ σ with old := o }, .done) else (σ, .refused .badSetup)

/-- `clear_triggers`: the records of market `m` held by the seats from `lo` up to `hi` dropped. -/
def dropWindow (trig : List (Nat × Nat)) (m lo hi : Nat) : List (Nat × Nat) :=
  trig.filter (fun r => !(r.1 == m && lo ≤ r.2 && r.2 < hi))

/-- The census after reading the seats of `w`, the window from its cursor; `none` when one of
them cannot be converted. -/
def readWindow (ms : List Market) (c : Census) (w : List Seat) : Option Census :=
  if w.all (Seat.ok ms) then some (w.foldl (Census.read ms) c) else none

def Mig.apply (σ : Mig) : Op → Mig × Outcome
  | .addSeat s => σ.setup true { σ.old with seats := σ.old.seats ++ [s] }
  | .setSeat i s => σ.setup (i < σ.old.seats.length) { σ.old with seats := σ.old.seats.set i s }
  | .addMarket k => σ.setup true { σ.old with markets := σ.old.markets ++ [k] }
  | .setMarket i f oi =>
    σ.setup (i < σ.old.markets.length)
      { σ.old with markets := σ.old.markets.modify i (fun k => { k with funding := f, oi }) }
  | .addTrigger m s =>
    σ.setup (isPerp σ.old.markets m && s < σ.old.seats.length)
      { σ.old with trig := (m, s) :: σ.old.trig }
  | .pause on => σ.setup true { σ.old with paused := on }
  | .setCustody c => σ.setup true { σ.old with custody := c }
  | .freeze =>
    if σ.layout ≠ .current then (σ, .refused .layoutNotActive)
    else if !σ.old.paused then (σ, .refused .notPaused)
    else ({ σ with layout := .frozen, freezes := σ.freezes + 1, seats := σ.old.seats.length,
                   cleared := fun _ => false, clearedTo := fun _ => 0, census := Census.new,
                   booked := 0, built := [], meter := none }, .done)
  | .clear m =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else if !isPerp σ.old.markets m then (σ, .refused .marketMismatch)
    else if σ.cleared m then (σ, .done)
    else
      let lo := σ.clearedTo m
      let hi := min (lo + clearSeats) σ.seats
      ({ σ with old := { σ.old with trig := dropWindow σ.old.trig m lo hi },
                clearedTo := upd σ.clearedTo m hi,
                cleared := upd σ.cleared m (decide (σ.seats ≤ hi)) }, .done)
  | .build p =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else if parts ≤ p then (σ, .refused .stepOrder)
    else ({ σ with built := p :: σ.built }, .done)
  | .count n =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else if n = 0 ∨ countMax < n then (σ, .refused .countRange)
    else if !σ.allCleared then (σ, .refused .stepOrder)
    else if σ.census.finished ∨ σ.seats ≤ σ.census.cursor then (σ, .refused .stepOrder)
    else
      let w := (σ.old.seats.drop σ.census.cursor).take n
      match readWindow σ.old.markets σ.census w with
      | none => (σ, .refused .unconvertible)
      | some c =>
        if σ.old.trig.any (fun r => isPerp σ.old.markets r.1 && σ.census.cursor ≤ r.2 &&
            r.2 < c.cursor) then (σ, .refused .triggersLive)
        else if c.cursor = σ.seats then
          if c.balanced σ.old.markets then
            ({ σ with census := { c with finished := true }, booked := c.owed.toNat }, .done)
          else (σ, .refused .sumMismatch)
        else ({ σ with census := c }, .done)
  | .meter cap =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else if !σ.counted then (σ, .refused .stepOrder)
    else if cap < σ.booked then (σ, .refused .capBelowBooked)
    else if σ.old.custody < σ.booked then (σ, .refused .custodyShort)
    else ({ σ with meter := some (σ.booked, cap) }, .done)
  | .switch =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else if !σ.old.paused then (σ, .refused .notPaused)
    else if σ.seats ≠ σ.old.seats.length then (σ, .refused .marketMismatch)
    else if !(σ.allCleared && σ.counted && (List.range parts).all (· ∈ σ.built) &&
        σ.meter.isSome) then (σ, .refused .incomplete)
    else match σ.meter with
      | some (b, cap) =>
        if b ≠ σ.booked ∨ cap < σ.booked then (σ, .refused .sumMismatch)
        else if σ.old.custody < σ.booked then (σ, .refused .custodyShort)
        else ({ σ with layout := .next }, .done)
      | none => (σ, .refused .incomplete)
  | .abort =>
    if σ.layout ≠ .frozen then (σ, .refused .layoutNotActive)
    else ({ σ with layout := .current }, .done)

/-- The exchange before any move: no seat, no market, the current layout running. -/
def Old.empty : Old := { seats := [], markets := [], trig := [], custody := 0, paused := false }

def Mig.init : Mig :=
  { old := Old.empty, layout := .current, freezes := 0, seats := 0, cleared := fun _ => false,
    clearedTo := fun _ => 0, census := Census.new, booked := 0, built := [], meter := none }

inductive Reachable : Mig → Prop where
  | init : Reachable Mig.init
  | step {σ : Mig} (op : Op) : Reachable σ → Reachable (σ.apply op).1

def Mig.run (σ : Mig) : List Op → Mig
  | [] => σ
  | op :: ops => (σ.apply op).1.run ops

end NoirWire.Migration
