import NoirWire.FundingRate

/-!
# The funding clock

Stand-alone model, in unbounded `Int`/`Nat`, of `crates/engine/src/funding_clock.rs`: a
market's funding index moves only when a step ends. Steps end at `due`, `due + interval`,
and so on. A step charges the rate of the users' net position averaged over the seconds of
the step that counted, for exactly those seconds, at the mark, when the mark is usable at
the step's end; a step with no counted second, or with an unusable mark, charges nothing.

A settle up to `now` runs over one span in which every input is constant (the users' net
lots, the mark, its time and health, and whether the seconds count: the session open and
neither the market nor the exchange paused). The engine writes every step that ended in
the span in closed form (`settle`, mirroring `settle_span`, `whole_steps`,
`usable_steps` and `apply_steps`); the reference writes them one interval at a time
(`settleRef`). The promises:

- `settle_eq_ref`: the closed form equals stepping one interval at a time.
- `settle_split`, `settle_many`: settling at any times in between, as often as anyone
  likes, ends in the same clock, index, carry and rate as one settle at the end.
- `settle_closed_fresh`, `count_closed`: a span whose seconds do not count charges
  nothing, and its seconds are never counted later.
- `applySteps_conserves`, `settle_carry_lt`, `settle_payments_zero`: whole atoms times
  65,536 plus the carry move by exactly the units charged, the carry stays below one atom,
  and the payments of positions whose bases sum to zero sum to zero.

The exchange's pause, which changes without a settle, is placed by its record
(`pauseSpans`, mirroring `pause_spans`); `pauseSpans_safe` proves no second the record
marks as counting was paused. With three or more changes between two settles the record
cannot place the earliest ones, and the span before them is not counted, so there the
index does depend on when settles happen (`pause_schedule_counterexample`).

The engine uses checked fixed-width integers and refuses on overflow; these definitions
describe the path where nothing overflows. The rate settings are taken with a scale above
zero, as `check_rate_settings` requires.
-/

namespace NoirWire.FundingClock

open NoirWire.FundingRate

/-- The divisor of a step's units: micro-basis-points in one basis point (10^6), basis
points in one (10^4), and the 28,800 seconds of the eight hours a rate is quoted for. -/
def stepDenominator : Int := 288000000000000

/-- What a step reads besides the clock, constant over the span being settled. -/
structure Inputs where
  interval : Int
  mark : Nat
  publish : Int
  maxAge : Int
  healthy : Bool
  params : Params
  /-- The users' net lots: minus the house seats' net position. -/
  netLots : Int
  deriving DecidableEq, Repr

/-- The market's funding index, its carry in 1/65,536 atom, and the rate of the last step
written (zero when it charged nothing). -/
structure Ledger where
  index : Int
  carry : Int
  rate : Int
  deriving DecidableEq, Repr

/-- The clock and the ledger it writes. -/
structure St where
  due : Int
  touch : Int
  steppedAt : Int
  integral : Int
  openSeconds : Int
  book : Ledger
  deriving DecidableEq, Repr

/-- A mark that may price a step ending at `t`: healthy, positive, and no older than the
price age at `t` (`StepInputs::usable_at`). -/
def usable (c : Inputs) (t : Int) : Bool :=
  c.healthy && decide (0 < c.mark) && decide (c.publish ≤ t) && decide (t - c.publish ≤ c.maxAge)

/-- The units of a step open `secs` seconds, in 1/65,536 atom per lot (`step_units`). -/
def units (mark : Nat) (r secs : Int) : Int :=
  Int.tdiv ((mark : Int) * r * carryScale * secs) stepDenominator

/-- The rate and units of a step with `secs` counted seconds and `integral` lot-seconds;
none when no second counted (`priced_step`). -/
def priced (c : Inputs) (secs integral : Int) : Option (Int × Int) :=
  if secs = 0 then none
  else
    let r := rateValue c.params false (Int.tdiv integral secs * c.mark)
    some (r, units c.mark r secs)

/-- The index and carry after `n` steps of `u` units each, at once (`after_steps`). -/
def applySteps (index carry u : Int) (n : Nat) : Int × Int :=
  let t := u * n + carry
  (index + Int.tdiv t carryScale, t - Int.tdiv t carryScale * carryScale)

/-- Counts the seconds from `touch` to `t`, when they count (`FundingClock::count`). -/
def count (c : Inputs) (o : Bool) (t : Int) (s : St) : St :=
  if o then
    { s with integral := s.integral + c.netLots * (t - s.touch),
             openSeconds := s.openSeconds + (t - s.touch), touch := t }
  else { s with touch := t }

/-- Writes `n` steps of `u` units into the ledger, with `r` as the rate it reports. -/
def write (b : Ledger) (u : Int) (n : Nat) (r : Int) : Ledger :=
  { index := (applySteps b.index b.carry u n).1, carry := (applySteps b.index b.carry u n).2,
    rate := r }

/-- Writes the step ending at `t` from the seconds and lot-seconds counted in it. -/
def charge (c : Inputs) (t : Int) (s : St) : St :=
  match (if usable c t then priced c s.openSeconds s.integral else none) with
  | some (r, u) => { s with book := write s.book u 1 r }
  | none => { s with book := { s.book with rate := 0 } }

/-- The step in progress starts afresh at `t` (`restart_window`), the last step written
having ended at `t`. -/
def restart (c : Inputs) (t : Int) (s : St) : St :=
  { s with touch := t, openSeconds := 0, integral := 0, steppedAt := t, due := t + c.interval }

/-! ## The reference: one interval at a time -/

/-- Counts up to `due`, writes the step that ends there, and starts the next. -/
def stepTo (c : Inputs) (o : Bool) (s : St) : St :=
  restart c s.due (charge c s.due (count c o s.due s))

def loop (c : Inputs) (o : Bool) : Nat → St → St
  | 0, s => s
  | k + 1, s => loop c o k (stepTo c o s)

/-- How many steps end by `t`: those at `due`, `due + interval`, ... up to `t`. -/
def ended (c : Inputs) (t : Int) (s : St) : Nat :=
  if t < s.due then 0 else ((t - s.due) / c.interval).toNat + 1

/-- Settles up to `now` one step at a time. -/
def settleRef (c : Inputs) (o : Bool) (now : Int) (s : St) : St :=
  if now ≤ s.touch then s else count c o now (loop c o (ended c now s) s)

/-! ## The engine: the steps that ended, at once -/

/-- How many of the `k` steps ending at `first + interval * i`, `i` from 1 to `k`, have a
usable mark, and whether the last does (`usable_steps`). -/
def usableSteps (c : Inputs) (first : Int) (k : Nat) : Nat × Bool :=
  if k = 0 ∨ c.healthy = false ∨ c.mark = 0 then (0, false)
  else
    let low := max 1 (-((first - c.publish) / c.interval))
    let high := min ((c.publish + c.maxAge - first) / c.interval) (k : Int)
    if high < low then (0, false) else ((high - low + 1).toNat, decide (high = k))

/-- The `k` whole steps after the one that ended at `first` (`whole_steps`). -/
def wholeSteps (c : Inputs) (o : Bool) (first : Int) (k : Nat) (b : Ledger) : Ledger :=
  if o = false then { b with rate := 0 }
  else
    match usableSteps c first k with
    | (m, last) =>
      if m = 0 then { b with rate := 0 }
      else
        match priced c c.interval (c.netLots * c.interval) with
        | none => { b with rate := 0 }
        | some (r, u) => write b u m (if last then r else 0)

/-- Settles up to `now` over one span (`settle_span`). -/
def settle (c : Inputs) (o : Bool) (now : Int) (s : St) : St :=
  if now ≤ s.touch then s
  else if now < s.due then count c o now s
  else
    let s1 := charge c s.due (count c o s.due s)
    let rest := (now - s.due) / c.interval
    let b2 := if 0 < rest then wholeSteps c o s.due rest.toNat s1.book else s1.book
    count c o now (restart c (s.due + rest * c.interval) { s1 with book := b2 })

/-! ## Steps in closed form -/

theorem carryScale_pos : (0 : Int) < carryScale := by unfold carryScale; omega

/-- Toward-zero division by the carry scale, as the bounds of its remainder. -/
theorem tdiv_bounds (x : Int) :
    (0 ≤ x → 0 ≤ x - Int.tdiv x carryScale * carryScale ∧
      x - Int.tdiv x carryScale * carryScale < carryScale) ∧
    (x ≤ 0 → -carryScale < x - Int.tdiv x carryScale * carryScale ∧
      x - Int.tdiv x carryScale * carryScale ≤ 0) := by
  have e : x - Int.tdiv x carryScale * carryScale = Int.tmod x carryScale := by
    have := Int.tdiv_mul_add_tmod x carryScale
    omega
  rw [e]
  have hp := carryScale_pos
  refine ⟨fun h => ⟨Int.tmod_nonneg _ h, Int.tmod_lt_of_pos _ hp⟩,
    fun h => ⟨Int.lt_tmod_of_pos _ hp, ?_⟩⟩
  have n : Int.tmod x carryScale = -Int.tmod (-x) carryScale := by
    rw [Int.neg_tmod, Int.neg_neg]
  rw [n]
  have := Int.tmod_nonneg carryScale (show 0 ≤ -x by omega)
  omega

/-- The whole atoms of a running total, one more step at a time: when the steps all have
one sign and the carry started below one atom, the total so far has not crossed zero
against them, so cutting the total toward zero agrees with cutting each step. -/
theorem tdiv_key (x u c : Int) (hc : -carryScale < c ∧ c < carryScale)
    (hx : (0 ≤ u → c ≤ x) ∧ (u ≤ 0 → x ≤ c)) :
    Int.tdiv (x + u) carryScale =
      Int.tdiv x carryScale + Int.tdiv (u + (x - Int.tdiv x carryScale * carryScale)) carryScale := by
  have b1 := tdiv_bounds x
  have b2 := tdiv_bounds (u + (x - Int.tdiv x carryScale * carryScale))
  have b3 := tdiv_bounds (x + u)
  generalize Int.tdiv x carryScale = q1 at *
  generalize Int.tdiv (u + (x - q1 * carryScale)) carryScale = q2 at *
  generalize Int.tdiv (x + u) carryScale = q3 at *
  unfold carryScale at *
  omega

/-- `n + 1` steps at once are `n` steps at once and then one more, from a carry below one
atom: the closed form `apply_steps` uses equals stepping one at a time. -/
theorem applySteps_succ (i c u : Int) (n : Nat) (hc : -carryScale < c ∧ c < carryScale) :
    applySteps i c u (n + 1) = applySteps (applySteps i c u n).1 (applySteps i c u n).2 u 1 := by
  have e : u * ((n + 1 : Nat) : Int) = u * n + u := by simp [Int.mul_add]
  have hk : (0 ≤ u → c ≤ u * n + c) ∧ (u ≤ 0 → u * n + c ≤ c) := by
    constructor
    · intro h
      have := Int.mul_nonneg h (Int.natCast_nonneg n)
      omega
    · intro h
      have := Int.mul_nonneg (Int.neg_nonneg_of_nonpos h) (Int.natCast_nonneg n)
      rw [Int.neg_mul] at this
      omega
  simp only [applySteps, e, Int.mul_one, Int.cast_ofNat_Int, Prod.mk.injEq]
  have key := tdiv_key (u * n + c) u c hc hk
  have r : u * n + u + c = u * n + c + u := by omega
  rw [r, key, Int.add_mul]
  constructor
  · omega
  · omega

theorem applySteps_zero (i c u : Int) (hc : -carryScale < c ∧ c < carryScale) :
    applySteps i c u 0 = (i, c) := by
  have b := tdiv_bounds c
  simp only [applySteps, Int.natCast_zero, Int.mul_zero, Int.zero_add, Prod.mk.injEq]
  generalize Int.tdiv c carryScale = q at *
  unfold carryScale at *
  omega

/-- Nothing is created or lost: whole atoms times 65,536 plus the carry move by exactly the
units of the steps. -/
theorem applySteps_conserves (i c u : Int) (n : Nat) :
    (applySteps i c u n).1 * carryScale + (applySteps i c u n).2 = i * carryScale + c + u * n := by
  simp only [applySteps]
  rw [Int.add_mul]
  omega

/-- The carry left by any number of steps is below one atom. -/
theorem applySteps_carry_lt (i c u : Int) (n : Nat) :
    -carryScale < (applySteps i c u n).2 ∧ (applySteps i c u n).2 < carryScale := by
  have b := tdiv_bounds (u * n + c)
  simp only [applySteps]
  generalize Int.tdiv (u * n + c) carryScale = q at *
  unfold carryScale at *
  omega

/-! ## The reference settles the same however often it is called -/

theorem count_count (c : Inputs) (o : Bool) (a b : Int) (s : St) :
    count c o b (count c o a s) = count c o b s := by
  cases o
  · simp [count]
  · simp only [count, ↓reduceIte, St.mk.injEq, and_true, true_and]
    rw [Int.mul_sub, Int.mul_sub, Int.mul_sub]
    omega

theorem count_due (c : Inputs) (o : Bool) (t : Int) (s : St) : (count c o t s).due = s.due := by
  cases o <;> simp [count]

theorem count_book (c : Inputs) (o : Bool) (t : Int) (s : St) : (count c o t s).book = s.book := by
  cases o <;> simp [count]

theorem stepTo_count (c : Inputs) (o : Bool) (a : Int) (s : St) :
    stepTo c o (count c o a s) = stepTo c o s := by
  unfold stepTo
  rw [count_due, count_count]

theorem loop_succ' (c : Inputs) (o : Bool) (k : Nat) (s : St) :
    loop c o (k + 1) s = stepTo c o (loop c o k s) := by
  induction k generalizing s with
  | zero => rfl
  | succ k ih =>
    show loop c o (k + 1) (stepTo c o s) = _
    rw [ih]
    rfl

theorem loop_add (c : Inputs) (o : Bool) (j k : Nat) (s : St) :
    loop c o (j + k) s = loop c o k (loop c o j s) := by
  induction j generalizing s with
  | zero => simp [loop]
  | succ j ih =>
    rw [Nat.succ_add]
    show loop c o (j + k) (stepTo c o s) = loop c o k (loop c o j (stepTo c o s))
    exact ih _

theorem loop_count (c : Inputs) (o : Bool) (k : Nat) (a : Int) (s : St) (hk : 0 < k) :
    loop c o k (count c o a s) = loop c o k s := by
  obtain ⟨j, rfl⟩ : ∃ j, k = j + 1 := ⟨k - 1, by omega⟩
  show loop c o j (stepTo c o (count c o a s)) = loop c o j (stepTo c o s)
  rw [stepTo_count]

theorem stepTo_due (c : Inputs) (o : Bool) (s : St) : (stepTo c o s).due = s.due + c.interval := by
  simp only [stepTo, restart]

theorem loop_due (c : Inputs) (o : Bool) (k : Nat) (s : St) :
    (loop c o k s).due = s.due + k * c.interval := by
  induction k generalizing s with
  | zero => simp [loop]
  | succ k ih =>
    show (loop c o k (stepTo c o s)).due = _
    rw [ih, stepTo_due]
    push_cast
    rw [Int.add_mul, Int.one_mul]
    omega

theorem count_touch (c : Inputs) (o : Bool) (t : Int) (s : St) : (count c o t s).touch = t := by
  cases o <;> simp [count]

/-- `ended` is the number `k` of steps with `due + (k - 1) * interval <= t < due + k *
interval`. -/
theorem ended_spec (c : Inputs) (t : Int) (s : St) (hi : 0 < c.interval) :
    t < s.due + (ended c t s : Int) * c.interval ∧
      (ended c t s = 0 ∨ s.due + ((ended c t s : Int) - 1) * c.interval ≤ t) ∧
      (ended c t s = 0 → t < s.due) := by
  unfold ended
  split
  · simp
    omega
  · rename_i h
    have hq := Int.ediv_nonneg (show 0 ≤ t - s.due by omega) (Int.le_of_lt hi)
    have e : (((t - s.due) / c.interval).toNat : Int) = (t - s.due) / c.interval :=
      Int.toNat_of_nonneg hq
    have lo := Int.ediv_mul_le (t - s.due) (Int.ne_of_gt hi)
    have hi' := Int.lt_ediv_add_one_mul_self (t - s.due) hi
    refine ⟨?_, Or.inr ?_, by omega⟩
    · push_cast
      rw [e]
      omega
    · push_cast
      rw [e, Int.add_sub_cancel]
      omega

theorem ended_unique (c : Inputs) (t : Int) (s : St) (hi : 0 < c.interval) (k : Nat)
    (h1 : t < s.due + (k : Int) * c.interval)
    (h2 : k = 0 ∨ s.due + ((k : Int) - 1) * c.interval ≤ t) : ended c t s = k := by
  obtain ⟨a1, a2, _⟩ := ended_spec c t s hi
  generalize ended c t s = e at *
  rcases Nat.lt_trichotomy e k with hlt | heq | hgt
  · rcases h2 with h2 | h2
    · omega
    · have : (e : Int) * c.interval ≤ ((k : Int) - 1) * c.interval :=
        Int.mul_le_mul_of_nonneg_right (by omega) (Int.le_of_lt hi)
      omega
  · exact heq
  · rcases a2 with a2 | a2
    · omega
    · have : (k : Int) * c.interval ≤ ((e : Int) - 1) * c.interval :=
        Int.mul_le_mul_of_nonneg_right (by omega) (Int.le_of_lt hi)
      omega

/-- The steps that end by `t2` are those that end by `t1`, then those that end after. -/
theorem ended_after (c : Inputs) (t1 t2 : Int) (s : St) (hi : 0 < c.interval) (h : t1 ≤ t2) :
    ended c t2 s =
      ended c t1 s + ended c t2 (count c true t1 (loop c true (ended c t1 s) s)) := by
  have hd : ∀ (o : Bool) (s' : St), (count c o t1 s').due = s'.due := fun o s' => count_due c o t1 s'
  obtain ⟨a1, a2, a3⟩ := ended_spec c t1 s hi
  obtain ⟨b1, b2, b3⟩ := ended_spec c t2 (count c true t1 (loop c true (ended c t1 s) s)) hi
  rw [hd, loop_due] at b1 b2 b3
  generalize ended c t1 s = k1 at *
  generalize ended c t2 (count c true t1 (loop c true k1 s)) = k2 at *
  apply ended_unique c t2 s hi
  · push_cast
    rw [Int.add_mul]
    omega
  · rcases Nat.eq_zero_or_pos k2 with h0 | hp
    · subst h0
      rcases a2 with a2 | a2
      · left; omega
      · right; simp only [Nat.add_zero]; omega
    · right
      rcases b2 with b2 | b2
      · omega
      · push_cast
        have : ((k1 : Int) + k2 - 1) * c.interval = k1 * c.interval + ((k2 : Int) - 1) * c.interval := by
          rw [show (k1 : Int) + k2 - 1 = k1 + (k2 - 1) by omega, Int.add_mul]
        rw [this]
        omega

theorem ended_count (c : Inputs) (o o' : Bool) (t a : Int) (s : St) :
    ended c t (count c o a s) = ended c t (count c o' a s) := by
  unfold ended
  rw [count_due, count_due]

theorem loop_due' (c : Inputs) (o o' : Bool) (k : Nat) (s : St) :
    (loop c o k s).due = (loop c o' k s).due := by
  rw [loop_due, loop_due]

/-- Settling at `t1` and then at `t2` is settling at `t2`: the reference does not depend on
when or how often it is called. -/
theorem settleRef_split (c : Inputs) (o : Bool) (t1 t2 : Int) (s : St) (hi : 0 < c.interval)
    (h : t1 ≤ t2) : settleRef c o t2 (settleRef c o t1 s) = settleRef c o t2 s := by
  unfold settleRef
  by_cases h1 : t1 ≤ s.touch
  · simp only [h1, ↓reduceIte]
  · simp only [h1, ↓reduceIte, count_touch]
    by_cases h2 : t2 ≤ t1
    · have : t2 = t1 := by omega
      subst this
      simp only [Int.le_refl, ↓reduceIte, h1]
    · have h2' : ¬ t2 ≤ s.touch := by omega
      simp only [h2, h2', ↓reduceIte]
      have e := ended_after c t1 t2 s hi h
      have e1 : ended c t2 (count c o t1 (loop c o (ended c t1 s) s)) =
          ended c t2 (count c true t1 (loop c true (ended c t1 s) s)) := by
        rw [ended_count c o true]
        unfold ended
        rw [count_due, count_due, loop_due' c o true]
      rw [e, ← e1]
      generalize ended c t2 (count c o t1 (loop c o (ended c t1 s) s)) = k2
      rcases Nat.eq_zero_or_pos k2 with h0 | hp
      · subst h0
        simp [loop, count_count]
      · rw [loop_count c o k2 t1 _ hp, ← loop_add]

/-! ## The closed form equals the reference -/

/-- The rate and units of a whole step: a full interval at the users' net lots. -/
def wholeRate (c : Inputs) : Int := rateValue c.params false (c.netLots * c.mark)

def wholeUnits (c : Inputs) : Int := units c.mark (wholeRate c) c.interval

/-- One whole step ending at `t`, on the ledger. -/
def wstep (c : Inputs) (o : Bool) (t : Int) (b : Ledger) : Ledger :=
  if o && usable c t then write b (wholeUnits c) 1 (wholeRate c) else { b with rate := 0 }

/-- The whole steps ending at `first + interval`, `first + 2 * interval`, and so on. -/
def wsteps (c : Inputs) (o : Bool) (first : Int) : Nat → Ledger → Ledger
  | 0, b => b
  | k + 1, b => wstep c o (first + ((k + 1 : Nat) : Int) * c.interval) (wsteps c o first k b)

/-- How many of those steps have a usable mark. -/
def countUsable (c : Inputs) (first : Int) : Nat → Nat
  | 0 => 0
  | k + 1 => countUsable c first k + if usable c (first + ((k + 1 : Nat) : Int) * c.interval) then 1 else 0

/-- A clock whose step in progress has just started, a full interval before it ends. -/
def Fresh (c : Inputs) (s : St) : Prop :=
  s.touch = s.due - c.interval ∧ s.steppedAt = s.due - c.interval ∧ s.openSeconds = 0 ∧
    s.integral = 0

def CarryLt (b : Ledger) : Prop := -carryScale < b.carry ∧ b.carry < carryScale

theorem priced_whole (c : Inputs) (hi : 0 < c.interval) :
    priced c c.interval (c.netLots * c.interval) = some (wholeRate c, wholeUnits c) := by
  have h0 : c.interval ≠ 0 := by omega
  simp [priced, h0, Int.mul_tdiv_cancel _ h0, wholeRate, wholeUnits]

theorem fresh_restart (c : Inputs) (t : Int) (s : St) : Fresh c (restart c t s) := by
  simp [Fresh, restart]

theorem stepTo_fresh (c : Inputs) (o : Bool) (s : St) (hi : 0 < c.interval) (hf : Fresh c s) :
    stepTo c o s =
      { due := s.due + c.interval, touch := s.due, steppedAt := s.due, integral := 0,
        openSeconds := 0, book := wstep c o s.due s.book } := by
  obtain ⟨h1, _, h3, h4⟩ := hf
  have hp := priced_whole c hi
  have e : s.due - s.touch = c.interval := by omega
  cases o
  · simp [stepTo, count, charge, restart, wstep, priced, h3]
  · by_cases hu : usable c s.due = true
    · simp [stepTo, count, charge, restart, wstep, h3, h4, e, hu, hp]
    · simp [stepTo, count, charge, restart, wstep, hu]

theorem wsteps_shift (c : Inputs) (o : Bool) (t : Int) (k : Nat) (b : Ledger) :
    wsteps c o t k (wstep c o t b) = wsteps c o (t - c.interval) (k + 1) b := by
  induction k with
  | zero =>
    show wstep c o t b = wstep c o (t - c.interval + ((0 + 1 : Nat) : Int) * c.interval) b
    congr 1
    simp
  | succ k ih =>
    show wstep c o (t + ((k + 1 : Nat) : Int) * c.interval) (wsteps c o t k (wstep c o t b)) =
      wstep c o (t - c.interval + ((k + 1 + 1 : Nat) : Int) * c.interval)
        (wsteps c o (t - c.interval) (k + 1) b)
    rw [ih]
    congr 1
    have e1 : ((k : Int) + 1) * c.interval = k * c.interval + c.interval := by
      rw [Int.add_mul, Int.one_mul]
    have e2 : ((k : Int) + 1 + 1) * c.interval = k * c.interval + c.interval + c.interval := by
      rw [Int.add_mul, e1, Int.one_mul]
    push_cast
    rw [e1, e2]
    omega

theorem loop_fresh (c : Inputs) (o : Bool) (k : Nat) (s : St) (hi : 0 < c.interval)
    (hf : Fresh c s) :
    loop c o k s =
      { due := s.due + k * c.interval, touch := s.due + k * c.interval - c.interval,
        steppedAt := s.due + k * c.interval - c.interval, integral := 0, openSeconds := 0,
        book := wsteps c o (s.due - c.interval) k s.book } := by
  induction k generalizing s with
  | zero =>
    obtain ⟨h1, h2, h3, h4⟩ := hf
    simp only [loop, Int.natCast_zero, Int.zero_mul, Int.add_zero, wsteps]
    cases s
    simp_all
  | succ k ih =>
    show loop c o k (stepTo c o s) = _
    have hf' : Fresh c (stepTo c o s) := fresh_restart c _ _
    rw [ih _ hf', stepTo_fresh c o s hi hf]
    simp only [St.mk.injEq]
    refine ⟨?_, ?_, ?_, trivial, trivial, ?_⟩
    · push_cast; rw [Int.add_mul, Int.one_mul]; omega
    · push_cast; rw [Int.add_mul, Int.one_mul]; omega
    · push_cast; rw [Int.add_mul, Int.one_mul]; omega
    · rw [Int.add_sub_cancel, wsteps_shift]

theorem wsteps_closed (c : Inputs) (t : Int) (k : Nat) (b : Ledger) (hk : 0 < k) :
    wsteps c false t k b = { b with rate := 0 } := by
  induction k with
  | zero => omega
  | succ k ih =>
    show wstep c false _ (wsteps c false t k b) = _
    rcases Nat.eq_zero_or_pos k with h0 | hp
    · subst h0
      simp [wsteps, wstep]
    · rw [ih hp]
      simp [wstep]

theorem write_zero (b : Ledger) (u r : Int) (hb : CarryLt b) :
    write b u 0 r = { b with rate := r } := by
  simp [write, applySteps_zero _ _ _ hb]

theorem write_succ (b : Ledger) (u r r' : Int) (n : Nat) (hb : CarryLt b) :
    write (write b u n r) u 1 r' = write b u (n + 1) r' := by
  simp only [write, applySteps_succ _ _ _ n hb]

theorem wsteps_open (c : Inputs) (t : Int) (k : Nat) (b : Ledger) (hb : CarryLt b) (hk : 0 < k) :
    wsteps c true t k b = write b (wholeUnits c) (countUsable c t k)
      (if usable c (t + (k : Int) * c.interval) then wholeRate c else 0) := by
  induction k with
  | zero => omega
  | succ k ih =>
    show wstep c true _ (wsteps c true t k b) = _
    rcases Nat.eq_zero_or_pos k with h0 | hp
    · subst h0
      by_cases hu : usable c (t + ((0 + 1 : Nat) : Int) * c.interval) = true
      · simp only [wsteps, wstep, Bool.true_and, hu, ↓reduceIte, countUsable]
      · simp only [wsteps, wstep, Bool.true_and, hu, countUsable]
        simp only [Bool.false_eq_true, ↓reduceIte, Nat.add_zero]
        rw [write_zero b _ _ hb]
    · rw [ih hp]
      by_cases hu : usable c (t + ((k + 1 : Nat) : Int) * c.interval) = true
      · simp only [wstep, Bool.true_and, hu, ↓reduceIte, countUsable]
        rw [write_succ _ _ _ _ _ hb]
      · simp only [wstep, Bool.true_and, hu, ↓reduceIte, countUsable, Bool.false_eq_true,
          Nat.add_zero]
        simp [write]

/-- A step ending `i` intervals after `t` has a usable mark exactly when `i` lies between
the two bounds `usable_steps` computes. -/
theorem usable_iff (c : Inputs) (t i : Int) (hi : 0 < c.interval) :
    usable c (t + i * c.interval) = true ↔
      (c.healthy = true ∧ 0 < c.mark ∧ -((t - c.publish) / c.interval) ≤ i ∧
        i ≤ (c.publish + c.maxAge - t) / c.interval) := by
  have a := Int.le_ediv_iff_mul_le (a := -i) (b := t - c.publish) hi
  have b := Int.le_ediv_iff_mul_le (a := i) (b := c.publish + c.maxAge - t) hi
  rw [Int.neg_mul] at a
  simp only [usable, Bool.and_eq_true, decide_eq_true_eq]
  constructor
  · rintro ⟨⟨⟨h1, h2⟩, h3⟩, h4⟩
    exact ⟨h1, h2, by have := a.mpr (by omega); omega, b.mpr (by omega)⟩
  · rintro ⟨h1, h2, h3, h4⟩
    have := a.mp (by omega)
    have := b.mp h4
    exact ⟨⟨⟨h1, h2⟩, by omega⟩, by omega⟩

theorem countUsable_eq (c : Inputs) (t : Int) (k : Nat) (hi : 0 < c.interval) :
    (countUsable c t k : Int) =
      if c.healthy = true ∧ 0 < c.mark then
        max 0 (min ((c.publish + c.maxAge - t) / c.interval) (k : Int) -
          max 1 (-((t - c.publish) / c.interval)) + 1)
      else 0 := by
  induction k with
  | zero =>
    simp only [countUsable, Int.natCast_zero]
    split <;> omega
  | succ k ih =>
    simp only [countUsable]
    have hu := usable_iff c t ((k + 1 : Nat) : Int) hi
    push_cast at ih hu ⊢
    generalize (c.publish + c.maxAge - t) / c.interval = B at *
    generalize -((t - c.publish) / c.interval) = A at *
    by_cases h : c.healthy = true ∧ 0 < c.mark
    · simp only [h, and_self, ↓reduceIte] at ih ⊢
      split
      · rename_i hx
        have := hu.mp hx
        push_cast
        omega
      · rename_i hx
        have : ¬ (A ≤ (k : Int) + 1 ∧ (k : Int) + 1 ≤ B) := fun q => hx (hu.mpr ⟨h.1, h.2, q⟩)
        push_cast
        omega
    · simp only [h, ↓reduceIte] at ih ⊢
      split
      · rename_i hx
        exact absurd ⟨(hu.mp hx).1, (hu.mp hx).2.1⟩ h
      · push_cast
        omega

/-- `usable_steps` counts the whole steps with a usable mark, and says whether the last
has one. -/
theorem usableSteps_eq (c : Inputs) (t : Int) (k : Nat) (hi : 0 < c.interval) (hk : 0 < k) :
    usableSteps c t k = (countUsable c t k, usable c (t + (k : Int) * c.interval)) := by
  have hc := countUsable_eq c t k hi
  have hu := usable_iff c t (k : Int) hi
  unfold usableSteps
  by_cases h : c.healthy = true ∧ 0 < c.mark
  · have hz : ¬ (k = 0 ∨ c.healthy = false ∨ c.mark = 0) := by
      intro q
      rcases q with q | q | q
      · omega
      · rw [h.1] at q; exact Bool.noConfusion q
      · have := h.2; omega
    simp only [hz, ↓reduceIte]
    simp only [h, and_self, ↓reduceIte] at hc
    generalize (c.publish + c.maxAge - t) / c.interval = B at *
    generalize -((t - c.publish) / c.interval) = A at *
    by_cases hlt : min B (k : Int) < max 1 A
    · simp only [hlt, ↓reduceIte]
      have hcu : usable c (t + (k : Int) * c.interval) = false := by
        cases hx : usable c (t + (k : Int) * c.interval)
        · rfl
        · have := hu.mp hx; omega
      rw [hcu, Prod.mk.injEq]
      exact ⟨by omega, rfl⟩
    · simp only [hlt, ↓reduceIte]
      rw [Prod.mk.injEq]
      refine ⟨by omega, ?_⟩
      cases hx : usable c (t + (k : Int) * c.interval)
      · have : ¬ (A ≤ (k : Int) ∧ (k : Int) ≤ B) := fun q => by
          have := hu.mpr ⟨h.1, h.2, q⟩
          rw [hx] at this
          exact Bool.noConfusion this
        simp only [decide_eq_false_iff_not]
        omega
      · have := hu.mp hx
        simp only [decide_eq_true_eq]
        omega
  · have hz : (k = 0 ∨ c.healthy = false ∨ c.mark = 0) := by
      by_cases h1 : c.healthy = true
      · right; right
        have : ¬ 0 < c.mark := fun q => h ⟨h1, q⟩
        omega
      · right; left
        cases hh : c.healthy
        · rfl
        · exact absurd hh h1
    simp only [hz, ↓reduceIte]
    simp only [h, ↓reduceIte] at hc
    rw [Prod.mk.injEq]
    refine ⟨by omega, ?_⟩
    cases hx : usable c (t + (k : Int) * c.interval)
    · rfl
    · exact absurd ⟨(hu.mp hx).1, (hu.mp hx).2.1⟩ h

/-- The engine's whole steps, written at once, equal writing them one interval at a time. -/
theorem wholeSteps_eq (c : Inputs) (o : Bool) (t : Int) (k : Nat) (b : Ledger)
    (hi : 0 < c.interval) (hb : CarryLt b) (hk : 0 < k) :
    wholeSteps c o t k b = wsteps c o t k b := by
  cases o
  · rw [wsteps_closed c t k b hk]
    simp [wholeSteps]
  · rw [wsteps_open c t k b hb hk]
    simp only [wholeSteps, Bool.true_eq_false, ↓reduceIte, usableSteps_eq c t k hi hk,
      priced_whole c hi]
    split
    · rename_i h0
      rw [h0, write_zero b _ _ hb]
      have hu : usable c (t + (k : Int) * c.interval) = false := by
        cases hx : usable c (t + (k : Int) * c.interval)
        · rfl
        · have := countUsable_eq c t k hi
          have hh := (usable_iff c t (k : Int) hi).mp hx
          simp only [hh.1, hh.2.1, and_self, ↓reduceIte, h0, Int.natCast_zero] at this
          omega
      simp [hu]
    · rfl

theorem charge_carry (c : Inputs) (t : Int) (s : St) (hb : CarryLt s.book) :
    CarryLt (charge c t s).book := by
  unfold charge
  split
  · simp only [CarryLt, write]
    exact applySteps_carry_lt _ _ _ _
  · exact hb

/-- The engine's closed form settles exactly as stepping one interval at a time. -/
theorem settle_eq_ref (c : Inputs) (o : Bool) (now : Int) (s : St) (hi : 0 < c.interval)
    (hb : CarryLt s.book) : settle c o now s = settleRef c o now s := by
  unfold settle settleRef
  by_cases h1 : now ≤ s.touch
  · simp [h1]
  · simp only [h1, ↓reduceIte]
    by_cases h2 : now < s.due
    · simp [h2, ended, loop]
    · simp only [h2, ↓reduceIte, ended]
      have hq := Int.ediv_nonneg (show 0 ≤ now - s.due by omega) (Int.le_of_lt hi)
      generalize hr : (now - s.due) / c.interval = rest at *
      obtain ⟨n, rfl⟩ : ∃ n : Nat, rest = n := ⟨rest.toNat, (Int.toNat_of_nonneg hq).symm⟩
      simp only [Int.toNat_natCast]
      show _ = count c o now (loop c o n (stepTo c o s))
      have hf : Fresh c (stepTo c o s) := fresh_restart c _ _
      rw [loop_fresh c o n _ hi hf]
      have e : stepTo c o s = restart c s.due (charge c s.due (count c o s.due s)) := rfl
      rw [e]
      simp only [restart, Int.add_sub_cancel]
      congr 1
      simp only [St.mk.injEq]
      refine ⟨by omega, by omega, by omega, trivial, trivial, ?_⟩
      split
      · rename_i hn
        exact wholeSteps_eq c o _ _ _ hi (charge_carry c _ _ (by rw [count_book]; exact hb))
          (by omega)
      · rename_i hn
        have : n = 0 := by omega
        subst this
        rfl

theorem loop_carry (c : Inputs) (o : Bool) (k : Nat) (s : St) (hb : CarryLt s.book) :
    CarryLt (loop c o k s).book := by
  induction k generalizing s with
  | zero => exact hb
  | succ k ih =>
    show CarryLt (loop c o k (stepTo c o s)).book
    apply ih
    exact charge_carry c _ _ (by cases o <;> exact hb)

/-- The carry stays below one atom across any settle. -/
theorem settle_carry_lt (c : Inputs) (o : Bool) (now : Int) (s : St) (hi : 0 < c.interval)
    (hb : CarryLt s.book) : CarryLt (settle c o now s).book := by
  rw [settle_eq_ref c o now s hi hb]
  unfold settleRef
  split
  · exact hb
  · rw [count_book]
    exact loop_carry c o _ s hb

/-- Settling at `t1` and then at `t2` is settling at `t2`: between two changes of an input,
no caller moves the clock, the index, the carry or the rate by the time it settles. -/
theorem settle_split (c : Inputs) (o : Bool) (t1 t2 : Int) (s : St) (hi : 0 < c.interval)
    (hb : CarryLt s.book) (h : t1 ≤ t2) :
    settle c o t2 (settle c o t1 s) = settle c o t2 s := by
  rw [settle_eq_ref c o t2 _ hi (settle_carry_lt c o t1 s hi hb), settle_eq_ref c o t1 s hi hb,
    settle_eq_ref c o t2 s hi hb, settleRef_split c o t1 t2 s hi h]

/-- However many settles anyone sends, at any times up to `t`, in any order, the settle at
`t` ends in the same state as if none had been sent. -/
theorem settle_many (c : Inputs) (o : Bool) (ts : List Int) (t : Int) (s : St)
    (hi : 0 < c.interval) (hb : CarryLt s.book) (h : ∀ x ∈ ts, x ≤ t) :
    settle c o t (ts.foldl (fun s x => settle c o x s) s) = settle c o t s := by
  induction ts generalizing s with
  | nil => rfl
  | cons x ts ih =>
    simp only [List.foldl_cons]
    rw [ih _ (settle_carry_lt c o x s hi hb) (fun y hy => h y (List.mem_cons_of_mem _ hy))]
    exact settle_split c o x t s hi hb (h x List.mem_cons_self)

/-- A span whose seconds do not count adds nothing to the step in progress, so they are
never charged later either. -/
theorem count_closed (c : Inputs) (t : Int) (s : St) :
    (count c false t s).integral = s.integral ∧ (count c false t s).openSeconds = s.openSeconds := by
  simp [count]

/-- A span whose seconds do not count, settled from a step with nothing counted yet,
moves neither the index nor the carry. -/
theorem settle_closed_fresh (c : Inputs) (now : Int) (s : St) (h0 : s.openSeconds = 0) :
    (settle c false now s).book.index = s.book.index ∧
      (settle c false now s).book.carry = s.book.carry := by
  unfold settle
  split
  · exact ⟨rfl, rfl⟩
  · split
    · simp [count]
    · have hc : charge c s.due (count c false s.due s) =
          { count c false s.due s with book := { s.book with rate := 0 } } := by
        simp [charge, count, priced, h0]
      simp only [hc, count_book, restart]
      split <;> simp [wholeSteps]

/-- Funding is zero-sum through the clock: whatever a settle moves the index by, positions
whose bases sum to zero (every user against the house seats) pay and receive in total
exactly zero; what was cut off stays in the carry, below one atom. -/
theorem settle_payments_zero (c : Inputs) (o : Bool) (now : Int) (s : St) (bases : List Int)
    (h : bases.foldl (· + ·) 0 = 0) :
    totalPayment bases ((settle c o now s).book.index - s.book.index) = 0 :=
  totalPayment_zero bases _ h

/-! ## The exchange's pause, placed by its record -/

/-- The exchange's record of its pause changes: the last two change times. -/
structure PauseRecord where
  last : Int
  previous : Int
  deriving DecidableEq, Repr

def clampTo (lo hi t : Int) : Int := max lo (min hi t)

/-- The spans from `touch` to `now`, each with whether it is taken as paused, from `n`, the
changes since the last settle, the pause at that settle (`before`) and now (`paused`), and
the record (`pause_spans`). With three or more changes, the span before the last two is
taken as paused. -/
def pauseSpans (n : Nat) (before paused : Bool) (r : PauseRecord) (touch now : Int) :
    List (Int × Bool) :=
  let first := clampTo touch now r.previous
  let last := max (clampTo touch now r.last) first
  match n with
  | 0 => [(now, paused || before), (now, paused || before), (now, paused || before)]
  | 1 => [(last, !paused || before), (now, paused), (now, paused)]
  | 2 => [(first, paused || before), (last, !paused), (now, paused)]
  | _ => [(first, true), (last, !paused), (now, paused)]

/-- Whether the second ending at `t` falls in a span taken as paused, the spans being
settled in order from `a`, each from where the last ended up to its own end. -/
def flagAt : List (Int × Bool) → Int → Int → Bool
  | [], _, _ => true
  | (e, f) :: rest, a, t => if t ≤ max a e then f else flagAt rest (max a e) t

/-- Whether the exchange was paused in the second ending at `t`, from its pause `before`
at the last settle and the times `ts` of its changes since, in order. -/
def pausedAt (before : Bool) (ts : List Int) (t : Int) : Bool :=
  before ^^ decide ((ts.filter (fun x => decide (x < t))).length % 2 = 1)

/-- A record that tells the truth about the changes `ts` since the last settle: they lie
between that settle and now, the record holds the last two in order, and the pause now is
the pause then flipped once per change. -/
def Truthful (ts : List Int) (before paused : Bool) (r : PauseRecord) (touch now : Int) : Prop :=
  (∀ x ∈ ts, touch ≤ x ∧ x ≤ now) ∧ r.previous ≤ r.last ∧
    paused = (before ^^ decide (ts.length % 2 = 1)) ∧
    (ts = [] ∨ ts = [r.last] ∨
      ∃ pre, ts = pre ++ [r.previous, r.last] ∧ ∀ x ∈ pre, x ≤ r.previous)

theorem filter_lt_all (pre : List Int) (t : Int) (h : ∀ x ∈ pre, x < t) :
    (pre.filter (fun x => decide (x < t))).length = pre.length := by
  rw [List.filter_eq_self.mpr]
  intro x hx
  simpa using h x hx

/-- No second the record leaves counted was paused: whatever the schedule of settles, the
funding clock never counts a second while the exchange is paused. -/
theorem pauseSpans_safe (ts : List Int) (before paused : Bool) (r : PauseRecord)
    (touch now t : Int) (hn : touch ≤ now) (hr : Truthful ts before paused r touch now)
    (ht2 : t ≤ now)
    (hf : flagAt (pauseSpans ts.length before paused r touch now) touch t = false) :
    pausedAt before ts t = false := by
  obtain ⟨hin, hpl, hp, hshape⟩ := hr
  rcases hshape with h0 | h1 | ⟨pre, h2, hpre⟩
  · subst h0
    subst hp
    simp only [pauseSpans, flagAt, List.length_nil] at hf
    have : t ≤ max touch now := by omega
    cases before <;> simp_all [pausedAt]
  · subst h1
    have hl := hin r.last (by simp)
    have e1 : clampTo touch now r.last = r.last := by unfold clampTo; omega
    have e2 : max r.last (clampTo touch now r.previous) = r.last := by unfold clampTo; omega
    have mx1 : max touch r.last = r.last := by omega
    have mx2 : max r.last now = now := by omega
    simp only [pauseSpans, flagAt, List.length_singleton, e1, e2, mx1, mx2] at hf
    subst hp
    by_cases hc : t ≤ r.last
    · have hz : ¬ r.last < t := by omega
      simp only [hc, ↓reduceIte] at hf
      cases before <;> simp_all [pausedAt]
    · have hz : r.last < t := by omega
      simp only [hc, ht2, ↓reduceIte] at hf
      cases before <;> simp_all [pausedAt]
  · subst h2
    have hl := hin r.last (by simp)
    have hq := hin r.previous (by simp)
    have e1 : clampTo touch now r.last = r.last := by unfold clampTo; omega
    have e0 : clampTo touch now r.previous = r.previous := by unfold clampTo; omega
    have e2 : max r.last r.previous = r.last := by omega
    have mx1 : max touch r.previous = r.previous := by omega
    have mx2 : max r.previous r.last = r.last := by omega
    have mx3 : max r.last now = now := by omega
    have hlen : (pre ++ [r.previous, r.last]).length = pre.length + 2 := by simp
    rw [hlen] at hp hf
    have hspans : flagAt (pauseSpans (pre.length + 2) before paused r touch now) touch t =
        if t ≤ r.previous then (if pre.length = 0 then paused || before else true)
        else if t ≤ r.last then !paused else paused := by
      rcases Nat.eq_zero_or_pos pre.length with hz | hz
      · rw [hz]
        simp only [pauseSpans, flagAt, e0, e1, e2, mx1, mx2, mx3, ht2, ↓reduceIte, Nat.zero_add]
      · obtain ⟨m, hm⟩ : ∃ m, pre.length + 2 = m + 3 := ⟨pre.length - 1, by omega⟩
        have hne : pre.length ≠ 0 := by omega
        rw [hm]
        simp only [pauseSpans, flagAt, e0, e1, e2, mx1, mx2, mx3, ht2, ↓reduceIte, hne]
    rw [hspans] at hf
    simp only [List.filter_append, List.length_append, pausedAt]
    by_cases ha : t ≤ r.previous
    · simp only [ha, ↓reduceIte] at hf
      by_cases hz : pre.length = 0
      · rw [List.length_eq_zero_iff.mp hz] at hp hf ⊢
        have h1 : ¬ r.previous < t := by omega
        have h2 : ¬ r.last < t := by omega
        subst hp
        cases before <;> simp_all
      · simp [hz] at hf
    · have hall := filter_lt_all pre t (fun x hx => by have := hpre x hx; omega)
      rw [hall]
      have h1 : r.previous < t := by omega
      simp only [ha, ↓reduceIte] at hf
      by_cases hb : t ≤ r.last
      · have h2 : ¬ r.last < t := by omega
        simp only [hb, ↓reduceIte] at hf
        subst hp
        simp only [h1, h2, decide_true, decide_false, List.filter_cons, List.filter_nil,
          ↓reduceIte, List.length_cons]
        cases before <;> cases hpp : decide ((pre.length + 2) % 2 = 1) <;>
          simp_all <;> omega
      · have h2 : r.last < t := by omega
        simp only [hb, ↓reduceIte] at hf
        subst hp
        simp only [h1, h2, decide_true, List.filter_cons, List.filter_nil, ↓reduceIte,
          List.length_cons, List.length_nil]
        simpa using hf

/-- A whole settle (`settle_clock`): the spans the record places, each settled in turn,
its seconds counting while the session is open and the span is not taken as paused. -/
def settleClock (c : Inputs) (sessionOpen : Bool) (n : Nat) (before paused : Bool)
    (r : PauseRecord) (now : Int) (s : St) : St :=
  if now ≤ s.touch then s
  else (pauseSpans n before paused r s.touch now).foldl
    (fun s span => settle c (sessionOpen && !span.2) span.1 s) s

/-- A market at one basis point per eight hours, its step due at 100. -/
def pauseExample : Inputs :=
  { interval := 100, mark := 1000000000, publish := 100, maxAge := 60, healthy := true,
    params := { base := 1000000, skewMax := 0, scale := 1, mult := 1000000, cap := 100 },
    netLots := 0 }

def pauseExampleStart : St :=
  { due := 100, touch := 0, steppedAt := 0, integral := 0, openSeconds := 0,
    book := { index := 0, carry := 0, rate := 0 } }

/-- The exchange is paused at 90, resumed at 91 and paused at 92. Settled at 95 and 100,
the record holds three changes at 95 and places only the last two, so the 90 unpaused
seconds before 90 are not counted and the step charges one second: index 3. Settled at
89 as well, those seconds were counted before the changes and the step charges 90 seconds:
index 312. Both records tell the truth; the index depends on when settles happened. -/
theorem pause_schedule_counterexample :
    (settleClock pauseExample true 0 true true ⟨92, 91⟩ 100
        (settleClock pauseExample true 3 false true ⟨92, 91⟩ 95 pauseExampleStart)).book.index = 3 ∧
    (settleClock pauseExample true 0 true true ⟨92, 91⟩ 100
        (settleClock pauseExample true 3 false true ⟨92, 91⟩ 95
          (settleClock pauseExample true 0 false false ⟨0, 0⟩ 89 pauseExampleStart))).book.index = 312 := by
  decide

end NoirWire.FundingClock
