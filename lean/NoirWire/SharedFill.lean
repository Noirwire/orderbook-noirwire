/-!
# The shared budget clip rule

Model, in unbounded `Int`, of `crates/engine/src/shared_fill.rs`. A shared maker order
locks no margin while it rests; when the matching loop reaches it, it fills the largest
size that leaves the maker meeting initial margin, and nothing when no size does.

`passes` is `shared_fill_passes`: the maker's requirement times 10,000 after a fill of `n`
lots, against its equity times 10,000. `interval` is `max_fill_interval`, the three affine
constraints turned into bounds on `n` with floor and ceiling divisions, and `clip` is
`shared_clip`. The promises: the interval is exactly the passing sizes from 1 to the wanted
size (`interval_exact`); the clip never exceeds the maker's remaining size, the taker's or
the step's (`clip_le`), passes when it is not 0 (`clip_passes`) and is the largest size
that passes (`clip_max`). On a seat with many positions, `passes` on the state the engine
reads is the same as the seat meeting initial margin after the fill
(`stateOf_passes_iff`), so after any sequence of clipped fills on any markets, the seat is
either untouched or meets initial margin (`clip_sequence`).

The marks do not move between fills here, and equity is taken with funding already
settled, as the engine reads it. Freshness of the marks enters as the engine's guard does:
a stale state fills 0, which is the untouched case.
-/

namespace NoirWire.SharedFill

def bps : Int := 10000

/-- One market position of the maker: its lots, quote, the lots its other open orders
lock, the mark and the initial margin in basis points. -/
structure Pos where
  base : Int
  quote : Int
  bids : Int
  asks : Int
  mark : Int
  im : Int
  deriving DecidableEq, Repr

def Pos.value (p : Pos) : Int := p.base * p.mark + p.quote

def Pos.worst (p : Pos) : Int := max 0 (max (p.base + p.bids) (p.asks - p.base))

/-- The initial requirement times 10,000. -/
def Pos.req (p : Pos) : Int := p.worst * (p.mark * p.im)

def sumBy (f : Pos → Int) : List Pos → Int
  | [] => 0
  | p :: rest => f p + sumBy f rest

structure Seat where
  collateral : Int
  pos : List Pos
  deriving DecidableEq, Repr

def equity (s : Seat) : Int := s.collateral + sumBy Pos.value s.pos

def req (s : Seat) : Int := sumBy Pos.req s.pos

def MeetsInitial (s : Seat) : Prop := req s ≤ bps * equity s

/-- +1 when the maker buys, -1 when it sells. -/
def sigma (buy : Bool) : Int := if buy then 1 else -1

def Pos.fill (p : Pos) (buy : Bool) (price n : Int) : Pos :=
  { p with base := p.base + sigma buy * n, quote := p.quote - sigma buy * n * price }

/-- `SharedFillState`: the maker's equity, the other markets' requirement, and this
market's position, mark, order price, side and margin. -/
structure State where
  equity : Int
  other : Int
  base : Int
  bids : Int
  asks : Int
  mark : Int
  price : Int
  buy : Bool
  im : Int
  deriving DecidableEq, Repr

/-- `shared_fill_passes`. -/
def passes (st : State) (n : Int) : Bool :=
  let e := st.equity + sigma st.buy * n * (st.mark - st.price)
  let b := st.base + sigma st.buy * n
  decide (st.other + max 0 (max (b + st.bids) (st.asks - b)) * (st.mark * st.im) ≤ bps * e)

/-! ## One constraint `beta * n ≤ alpha` as bounds on `n` (`allowed`) -/

def allowedLo (alpha beta : Int) : Int := if beta < 0 then max 0 (-(alpha / (-beta))) else 0

def allowedHi (alpha beta : Int) : Option Int :=
  if beta = 0 then (if alpha < 0 then some (-1) else none)
  else if 0 < beta then some (alpha / beta) else none

def under (n : Int) : Option Int → Prop
  | none => True
  | some h => n ≤ h

def cap (h : Int) : Option Int → Int
  | none => h
  | some b => min h b

theorem under_cap (n h : Int) (o : Option Int) : n ≤ cap h o ↔ n ≤ h ∧ under n o := by
  cases o <;> simp only [cap, under, and_true] <;> omega

theorem allowed_iff (alpha beta n : Int) (hn : 0 ≤ n) :
    (allowedLo alpha beta ≤ n ∧ under n (allowedHi alpha beta)) ↔ beta * n ≤ alpha := by
  unfold allowedLo allowedHi
  by_cases h0 : beta = 0
  · subst h0
    by_cases ha : alpha < 0
    · simp [ha, under]
      omega
    · simp [ha, under]
      omega
  · by_cases hp : 0 < beta
    · have hnl : ¬ beta < 0 := by omega
      simp only [hnl, ↓reduceIte, h0, hp, under]
      rw [Int.le_ediv_iff_mul_le hp, Int.mul_comm n beta]
      omega
    · have hneg : beta < 0 := by omega
      simp only [hneg, ↓reduceIte, h0, hp, under, and_true]
      have hd : 0 < -beta := by omega
      have key : -n ≤ alpha / (-beta) ↔ -n * (-beta) ≤ alpha := Int.le_ediv_iff_mul_le hd
      have e : -n * (-beta) = beta * n := by grind
      rw [e] at key
      constructor
      · intro h
        exact key.mp (by omega)
      · intro h
        have := key.mpr h
        omega

/-! ## The interval and the clip -/

def kOf (st : State) : Int := st.mark * st.im

def gOf (st : State) : Int := bps * st.equity - st.other

def betaOf (st : State) : Int := bps * (sigma st.buy * (st.price - st.mark))

/-- The three constraints `beta * n ≤ alpha`: no position, the long side, the short side. -/
def c0 (st : State) : Int × Int := (gOf st, betaOf st)

def c1 (st : State) : Int × Int :=
  (gOf st - kOf st * (st.base + st.bids), betaOf st + kOf st * sigma st.buy)

def c2 (st : State) : Int × Int :=
  (gOf st - kOf st * (st.asks - st.base), betaOf st - kOf st * sigma st.buy)

def loOf (st : State) : Int :=
  max 1 (max (allowedLo (c0 st).1 (c0 st).2)
    (max (allowedLo (c1 st).1 (c1 st).2) (allowedLo (c2 st).1 (c2 st).2)))

def hiOf (st : State) (want : Int) : Int :=
  cap (cap (cap want (allowedHi (c0 st).1 (c0 st).2)) (allowedHi (c1 st).1 (c1 st).2))
    (allowedHi (c2 st).1 (c2 st).2)

/-- `max_fill_interval`: the sizes from `lo` to `hi`, or none. -/
def interval (st : State) (want : Int) : Option (Int × Int) :=
  if hiOf st want < loOf st then none else some (loOf st, hiOf st want)

def inInterval (st : State) (want n : Int) : Prop :=
  match interval st want with
  | none => False
  | some (lo, hi) => lo ≤ n ∧ n ≤ hi

theorem max_split (R E A B k : Int) (hk : 0 ≤ k) :
    (R + max 0 (max A B) * k ≤ E) ↔ (R ≤ E ∧ R + A * k ≤ E ∧ R + B * k ≤ E) := by
  constructor
  · intro h
    refine ⟨?_, ?_, ?_⟩
    · have : 0 ≤ max 0 (max A B) * k := Int.mul_nonneg (by omega) hk
      omega
    · have : A * k ≤ max 0 (max A B) * k := Int.mul_le_mul_of_nonneg_right (by omega) hk
      omega
    · have : B * k ≤ max 0 (max A B) * k := Int.mul_le_mul_of_nonneg_right (by omega) hk
      omega
  · intro ⟨h0, h1, h2⟩
    rcases Int.le_total A B with hab | hab
    · rcases Int.le_total 0 B with h0b | h0b
      · have : max 0 (max A B) = B := by omega
        rw [this]; exact h2
      · have : max 0 (max A B) = 0 := by omega
        rw [this]; simpa using h0
    · rcases Int.le_total 0 A with h0a | h0a
      · have : max 0 (max A B) = A := by omega
        rw [this]; exact h1
      · have : max 0 (max A B) = 0 := by omega
        rw [this]; simpa using h0

/-- A fill passes exactly when it meets the three constraints. -/
theorem passes_iff (st : State) (n : Int) (hk : 0 ≤ kOf st) :
    passes st n = true ↔
      ((c0 st).2 * n ≤ (c0 st).1 ∧ (c1 st).2 * n ≤ (c1 st).1 ∧ (c2 st).2 * n ≤ (c2 st).1) := by
  unfold passes
  simp only [decide_eq_true_eq]
  rw [Int.mul_comm (max 0 _) _, ← kOf]
  rw [Int.mul_comm (kOf st) _]
  rw [max_split _ _ _ _ _ hk]
  simp only [c0, c1, c2, gOf, betaOf, kOf, bps]
  constructor
  · intro ⟨h0, h1, h2⟩
    refine ⟨?_, ?_, ?_⟩ <;> grind
  · intro ⟨h0, h1, h2⟩
    refine ⟨?_, ?_, ?_⟩ <;> grind

/-- The interval is exact: a size lies in it if and only if it is from 1 to the wanted
size and passes. -/
theorem interval_exact (st : State) (want n : Int) (hk : 0 ≤ kOf st) :
    inInterval st want n ↔ (1 ≤ n ∧ n ≤ want ∧ passes st n = true) := by
  have hbounds : (loOf st ≤ n ∧ n ≤ hiOf st want) ↔ (1 ≤ n ∧ n ≤ want ∧ passes st n = true) := by
    unfold loOf hiOf
    rw [under_cap, under_cap, under_cap, passes_iff st n hk]
    constructor
    · intro ⟨hlo, ⟨⟨⟨hw, u0⟩, u1⟩, u2⟩⟩
      have hn : 0 ≤ n := by omega
      refine ⟨by omega, hw, ?_, ?_, ?_⟩
      · exact (allowed_iff _ _ n hn).mp ⟨by omega, u0⟩
      · exact (allowed_iff _ _ n hn).mp ⟨by omega, u1⟩
      · exact (allowed_iff _ _ n hn).mp ⟨by omega, u2⟩
    · intro ⟨h1, hw, p0, p1, p2⟩
      have hn : 0 ≤ n := by omega
      have a0 := (allowed_iff _ _ n hn).mpr p0
      have a1 := (allowed_iff _ _ n hn).mpr p1
      have a2 := (allowed_iff _ _ n hn).mpr p2
      exact ⟨by omega, ⟨⟨⟨hw, a0.2⟩, a1.2⟩, a2.2⟩⟩
  rw [← hbounds]
  unfold inInterval interval
  by_cases h : hiOf st want < loOf st
  · simp only [h, ↓reduceIte, false_iff]
    omega
  · simp only [h, ↓reduceIte]

/-- `shared_clip`: the upper end of the interval cut by the maker's remaining size, the
taker's and the step's, or 0. -/
def clip (st : State) (maker taker step : Int) : Int :=
  match interval st (min maker (min taker step)) with
  | none => 0
  | some (_, hi) => hi

theorem clip_cases (st : State) (maker taker step : Int) :
    clip st maker taker step = 0 ∨
      (interval st (min maker (min taker step)) =
        some (loOf st, clip st maker taker step)) := by
  unfold clip interval
  by_cases h : hiOf st (min maker (min taker step)) < loOf st
  · simp [h]
  · simp [h]

theorem hiOf_le (st : State) (want : Int) : hiOf st want ≤ want := by
  unfold hiOf
  have := (under_cap (hiOf st want) _ _).mp (Int.le_refl _)
  unfold hiOf at this
  rw [under_cap, under_cap] at this
  exact this.1.1.1

theorem loOf_ge (st : State) : 1 ≤ loOf st := by
  unfold loOf
  omega

/-- A clipped fill is never negative and never exceeds the maker's remaining size, the
taker's or the step's. -/
theorem clip_le (st : State) (maker taker step : Int) (hm : 0 ≤ maker) (ht : 0 ≤ taker)
    (hs : 0 ≤ step) :
    0 ≤ clip st maker taker step ∧ clip st maker taker step ≤ maker ∧
      clip st maker taker step ≤ taker ∧ clip st maker taker step ≤ step := by
  unfold clip interval
  by_cases h : hiOf st (min maker (min taker step)) < loOf st
  · simp only [h, ↓reduceIte]
    have := hiOf_le st (min maker (min taker step))
    have := loOf_ge st
    omega
  · simp only [h, ↓reduceIte]
    have := hiOf_le st (min maker (min taker step))
    have := loOf_ge st
    omega

/-- A clip that is not 0 passes. -/
theorem clip_passes (st : State) (maker taker step : Int) (hk : 0 ≤ kOf st)
    (h : clip st maker taker step ≠ 0) : passes st (clip st maker taker step) = true := by
  rcases clip_cases st maker taker step with h0 | hs
  · exact absurd h0 h
  · have hin : inInterval st (min maker (min taker step)) (clip st maker taker step) := by
      unfold inInterval
      rw [hs]
      have : 1 ≤ loOf st := loOf_ge st
      have hsome := hs
      unfold interval at hsome
      by_cases hc : hiOf st (min maker (min taker step)) < loOf st
      · simp [hc] at hsome
      · simp only [hc, ↓reduceIte, Option.some.injEq, Prod.mk.injEq] at hsome
        omega
    exact ((interval_exact _ _ _ hk).mp hin).2.2

/-- The clip is the largest size up to the wanted one that passes. -/
theorem clip_max (st : State) (maker taker step n : Int) (hk : 0 ≤ kOf st) (h1 : 1 ≤ n)
    (hw : n ≤ min maker (min taker step)) (hp : passes st n = true) :
    n ≤ clip st maker taker step := by
  have hin := (interval_exact st _ n hk).mpr ⟨h1, hw, hp⟩
  unfold inInterval at hin
  unfold clip
  split at hin
  · exact hin.elim
  · exact hin.2

/-! ## The seat -/

/-- The state the engine reads for a fill of the maker on market `i`. -/
def stateOf (s : Seat) (i : Nat) (price : Int) (buy : Bool) : Option State :=
  match s.pos[i]? with
  | none => none
  | some p =>
    some { equity := equity s, other := req s - p.req, base := p.base, bids := p.bids,
           asks := p.asks, mark := p.mark, price := price, buy := buy, im := p.im }

def fillAt (s : Seat) (i : Nat) (buy : Bool) (price n : Int) : Seat :=
  match s.pos[i]? with
  | none => s
  | some p => { s with pos := s.pos.set i (p.fill buy price n) }

theorem sumBy_set (f : Pos → Int) (l : List Pos) (i : Nat) (p x : Pos) (h : l[i]? = some p) :
    sumBy f (l.set i x) = sumBy f l - f p + f x := by
  induction l generalizing i with
  | nil => simp at h
  | cons q rest ih =>
    cases i with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      subst h
      simp only [List.set_cons_zero, sumBy]
      omega
    | succ j =>
      simp only [List.getElem?_cons_succ] at h
      simp only [List.set_cons_succ, sumBy]
      rw [ih j h]
      omega

/-- `passes` on the state the engine reads is the seat meeting initial margin after the
fill. -/
theorem stateOf_passes_iff (s : Seat) (i : Nat) (price : Int) (buy : Bool) (st : State)
    (n : Int) (h : stateOf s i price buy = some st) :
    passes st n = true ↔ MeetsInitial (fillAt s i buy price n) := by
  unfold stateOf at h
  unfold fillAt
  split at h
  · simp at h
  · rename_i p hp
    simp only [Option.some.injEq] at h
    subst h
    unfold passes MeetsInitial equity req
    simp only [decide_eq_true_eq]
    rw [sumBy_set _ _ _ _ _ hp, sumBy_set _ _ _ _ _ hp]
    simp only [Pos.value, Pos.req, Pos.worst, Pos.fill]
    constructor <;> intro hh <;> grind

/-- One step of the matching loop on the maker's shared order on market `i`. -/
structure Fill where
  market : Nat
  buy : Bool
  price : Int
  maker : Int
  taker : Int
  step : Int
  deriving DecidableEq, Repr

def clipFill (s : Seat) (f : Fill) : Seat :=
  match stateOf s f.market f.price f.buy with
  | none => s
  | some st =>
    let n := clip st f.maker f.taker f.step
    if n = 0 then s else fillAt s f.market f.buy f.price n

def run (s : Seat) (fs : List Fill) : Seat := fs.foldl clipFill s

/-- Every position has a mark and a margin that are not negative. -/
def Sane (s : Seat) : Prop := ∀ p ∈ s.pos, 0 ≤ p.mark * p.im

theorem fill_sane (s : Seat) (i : Nat) (buy : Bool) (price n : Int) (h : Sane s) :
    Sane (fillAt s i buy price n) := by
  unfold fillAt
  split
  · exact h
  · rename_i p hp
    intro q hq
    simp only at hq
    rcases List.mem_or_eq_of_mem_set hq with hq | hq
    · exact h q hq
    · subst hq
      exact h p (List.mem_of_getElem? hp)

theorem clipFill_sane (s : Seat) (f : Fill) (h : Sane s) : Sane (clipFill s f) := by
  unfold clipFill
  split
  · exact h
  · dsimp only
    split
    · exact h
    · exact fill_sane _ _ _ _ _ h

theorem clipFill_meets (s : Seat) (f : Fill) (h : Sane s) :
    clipFill s f = s ∨ MeetsInitial (clipFill s f) := by
  unfold clipFill
  split
  · left; rfl
  · rename_i st hst
    dsimp only
    split
    · left; rfl
    · rename_i hn
      right
      have hk : 0 ≤ kOf st := by
        unfold stateOf at hst
        split at hst
        · simp at hst
        · rename_i p hp
          simp only [Option.some.injEq] at hst
          subst hst
          exact h p (List.mem_of_getElem? hp)
      exact (stateOf_passes_iff s _ _ _ st _ hst).mp (clip_passes st _ _ _ hk hn)

/-- After any sequence of clipped fills on any markets, the seat is either untouched or
meets initial margin. -/
theorem clip_sequence (s : Seat) (fs : List Fill) (h : Sane s) :
    run s fs = s ∨ MeetsInitial (run s fs) := by
  induction fs generalizing s with
  | nil => left; rfl
  | cons f fs ih =>
    simp only [run, List.foldl_cons] at ih ⊢
    rcases ih (clipFill s f) (clipFill_sane s f h) with he | hm
    · rw [he]
      exact clipFill_meets s f h
    · right; exact hm

end NoirWire.SharedFill
