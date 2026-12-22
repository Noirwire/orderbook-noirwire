/-!
# The funding rate rule

Stand-alone model, in unbounded `Int`/`Nat`, of the rate a perpetual market charges and
of the hourly step that moves the funding index.

The rate per 8 hours, in micro-basis-points (1,000,000 is one basis point), is

    clamp (-cap, cap) (m * (I + S_max * clamp (-1, 1) (skew / scale)))

where `I` is the base rate, `S_max` the largest imbalance term, `scale` the imbalance at
which the term saturates, `m` a multiplier in parts per million and `cap` a limit in
basis points. `skew` is the signed time-averaged net position of users in quote atoms,
positive when users are net long, and a positive rate means longs pay shorts. The whole
expression is evaluated as one fraction and divided once, toward zero, so the rate never
exceeds the exact value in magnitude and the clamp is applied to an integer.

The hourly step moves the index by one eighth of the rate, as quote atoms per lot at the
mark, in units of 1/65,536 atom with a carry that keeps the remainder: the step is
divided toward zero and what is cut off stays in the carry, so nothing is created or lost.

The Rust uses checked `i128` and refuses on overflow in the step; these definitions
describe the path where nothing overflows.
-/

namespace NoirWire.FundingRate

/-- The settings of one market's rate: `base` and `skewMax` in micro-bps per 8 hours,
`scale` in quote atoms, `mult` in parts per million, `cap` in basis points. -/
structure Params where
  base : Nat
  skewMax : Nat
  scale : Nat
  mult : Nat
  cap : Nat
  deriving DecidableEq, Repr

/-- Micro-bps in one basis point, and parts per million in one. -/
def million : Int := 1000000

/-- The hourly steps in one funding period. -/
def stepsPerPeriod : Int := 8

/-- Basis points in one, times micro-bps in a basis point. -/
def bpsDenominator : Int := 10000

/-- The carry's unit: 1/`carryScale` of a quote atom. -/
def carryScale : Int := 65536

def clamp (lo hi x : Int) : Int := max lo (min hi x)

/-- The skew pulled in to `[-scale, scale]`. -/
def saturate (p : Params) (skew : Int) : Int := clamp (-(p.scale : Int)) p.scale skew

/-- The largest rate magnitude, in micro-bps. -/
def capMicro (p : Params) : Int := (p.cap : Int) * million

/-- The rate times `10^6 * scale`: `m * (I * scale + S_max * saturate skew)`, with the
imbalance term dropped when the market is closed and only the base applies. -/
def numer (p : Params) (interestOnly : Bool) (skew : Int) : Int :=
  (p.mult : Int) *
    ((p.base : Int) * p.scale + if interestOnly then 0 else (p.skewMax : Int) * saturate p skew)

/-- The rate per 8 hours when `scale` is not zero. -/
def rateValue (p : Params) (interestOnly : Bool) (skew : Int) : Int :=
  clamp (-capMicro p) (capMicro p) (Int.tdiv (numer p interestOnly skew) (million * p.scale))

/-- The rate per 8 hours, refused when `scale` is zero. -/
def rate (p : Params) (interestOnly : Bool) (skew : Int) : Option Int :=
  if p.scale = 0 then none else some (rateValue p interestOnly skew)

/-- The rate in force for one hour: one eighth, divided toward zero. -/
def hourly (r : Int) : Int := Int.tdiv r stepsPerPeriod

/-- The index movement of one hour in units of 1/65,536 atom per lot, at `mark`, for a
rate per 8 hours of `r` micro-bps: `mark * r / (10^6 * 10^4 * 8)`, divided toward zero. -/
def stepCarry (mark : Nat) (r : Int) : Int :=
  Int.tdiv ((mark : Int) * r * carryScale) (million * bpsDenominator * stepsPerPeriod)

/-- One hourly step: the whole atoms added to the index and the carry left over, from
the old carry. -/
def indexStep (mark : Nat) (r carry : Int) : Int × Int :=
  let total := stepCarry mark r + carry
  (Int.tdiv total carryScale, total - Int.tdiv total carryScale * carryScale)

/-- What a seat holding `base` lots pays when the index moves by `delta`: negative is
paid, positive is received, as in `Perp.settle`. -/
def payment (base delta : Int) : Int := -(base * delta)

theorem clamp_mono_right (lo hi : Int) {a b : Int} (h : a ≤ b) : clamp lo hi a ≤ clamp lo hi b := by
  unfold clamp
  omega

theorem clamp_bounds {lo hi : Int} (h : lo ≤ hi) (x : Int) : lo ≤ clamp lo hi x ∧ clamp lo hi x ≤ hi := by
  unfold clamp
  omega

/-- The rate is always within the cap, whatever the skew and the session. -/
theorem rateValue_bounded (p : Params) (io : Bool) (skew : Int) :
    -(capMicro p) ≤ rateValue p io skew ∧ rateValue p io skew ≤ capMicro p := by
  have hc : -(capMicro p) ≤ capMicro p := by
    unfold capMicro million
    omega
  exact clamp_bounds hc _

theorem rate_bounded {p : Params} {io : Bool} {skew r : Int} (h : rate p io skew = some r) :
    -(capMicro p) ≤ r ∧ r ≤ capMicro p := by
  unfold rate at h
  split at h
  · simp at h
  · simp only [Option.some.injEq] at h
    subst h
    exact rateValue_bounded p io skew

/-- A zero scale is refused. -/
theorem rate_zero_scale (p : Params) (io : Bool) (skew : Int) (h : p.scale = 0) :
    rate p io skew = none := by
  simp [rate, h]

theorem saturate_mono (p : Params) {a b : Int} (h : a ≤ b) : saturate p a ≤ saturate p b :=
  clamp_mono_right _ _ h

theorem numer_mono (p : Params) (io : Bool) {a b : Int} (h : a ≤ b) :
    numer p io a ≤ numer p io b := by
  unfold numer
  have hs := saturate_mono p h
  apply Int.mul_le_mul_of_nonneg_left _ (by omega)
  cases io
  · simp only [Bool.false_eq_true, ↓reduceIte]
    have := Int.mul_le_mul_of_nonneg_left hs (Int.natCast_nonneg p.skewMax)
    omega
  · simp

/-- The rate never falls when users' net long position rises. -/
theorem rateValue_mono (p : Params) (io : Bool) (hs : 0 < p.scale) {a b : Int} (h : a ≤ b) :
    rateValue p io a ≤ rateValue p io b := by
  unfold rateValue
  apply clamp_mono_right
  apply Int.tdiv_le_tdiv
  · unfold million
    have : (0 : Int) < p.scale := by exact_mod_cast hs
    omega
  · exact numer_mono p io h

/-- With a balanced book the rate is the scaled base alone, clamped to the cap. -/
theorem rateValue_zero_skew (p : Params) (io : Bool) (hs : 0 < p.scale) :
    rateValue p io 0 =
      clamp (-capMicro p) (capMicro p) (Int.tdiv ((p.mult : Int) * p.base) million) := by
  unfold rateValue
  congr 1
  have hsat : saturate p 0 = 0 := by
    unfold saturate clamp
    omega
  have hn : numer p io 0 = (p.scale : Int) * ((p.mult : Int) * p.base) := by
    unfold numer
    rw [hsat]
    cases io <;> simp [Int.mul_comm, Int.mul_left_comm, Int.mul_assoc]
  rw [hn]
  have : million * (p.scale : Int) = (p.scale : Int) * million := Int.mul_comm _ _
  rw [this]
  exact Int.mul_tdiv_mul_of_pos _ _ (by exact_mod_cast hs)

/-- While the session is closed the rate does not depend on the skew at all, and is the
balanced-book rate. -/
theorem rateValue_closed (p : Params) (skew : Int) :
    rateValue p true skew = rateValue p true 0 := by
  unfold rateValue numer
  simp

/-- A closed market with a skew pays the same as an open market at zero skew. -/
theorem rateValue_closed_eq_open_zero (p : Params) (hs : 0 < p.scale) (skew : Int) :
    rateValue p true skew = rateValue p false 0 := by
  rw [rateValue_closed p,rateValue_zero_skew p true hs, rateValue_zero_skew p false hs]

/-- Inside the scale the skew is used as it is. -/
theorem saturate_inside (p : Params) {skew : Int} (h1 : -(p.scale : Int) ≤ skew)
    (h2 : skew ≤ p.scale) : saturate p skew = skew := by
  unfold saturate clamp
  omega

/-- At or above the scale the term is at its largest; at or below minus the scale, at
its smallest. -/
theorem saturate_high (p : Params) {skew : Int} (h : (p.scale : Int) ≤ skew) :
    saturate p skew = p.scale := by
  unfold saturate clamp
  have : (0 : Int) ≤ p.scale := Int.natCast_nonneg _
  omega

theorem saturate_low (p : Params) {skew : Int} (h : skew ≤ -(p.scale : Int)) :
    saturate p skew = -(p.scale : Int) := by
  unfold saturate clamp
  have : (0 : Int) ≤ p.scale := Int.natCast_nonneg _
  omega

/-- The imbalance term moves with the skew only strictly inside the scale: it equals
the skew exactly there, and is flat from the scale outwards. -/
theorem saturate_iff (p : Params) (skew : Int) :
    saturate p skew = skew ↔ (-(p.scale : Int) ≤ skew ∧ skew ≤ p.scale) := by
  unfold saturate clamp
  have : (0 : Int) ≤ p.scale := Int.natCast_nonneg _
  omega

theorem rateValue_saturates_high (p : Params) (io : Bool) {skew : Int}
    (h : (p.scale : Int) ≤ skew) : rateValue p io skew = rateValue p io p.scale := by
  unfold rateValue numer
  rw [saturate_high p h, saturate_high p (Int.le_refl _)]

theorem rateValue_saturates_low (p : Params) (io : Bool) {skew : Int}
    (h : skew ≤ -(p.scale : Int)) : rateValue p io skew = rateValue p io (-(p.scale : Int)) := by
  unfold rateValue numer
  rw [saturate_low p h, saturate_low p (Int.le_refl _)]

/-- The hourly rate times 8 never exceeds the rate per 8 hours in magnitude. -/
theorem hourly_times_eight_le (r : Int) : ((hourly r) * stepsPerPeriod).natAbs ≤ r.natAbs := by
  unfold hourly stepsPerPeriod
  rw [Int.natAbs_mul, Int.natAbs_tdiv]
  show (r.natAbs.div 8) * 8 ≤ r.natAbs
  exact Nat.div_mul_le_self _ _

/-- The hourly rate keeps the sign of the rate, or is zero. -/
theorem hourly_sign (r : Int) : 0 ≤ r → 0 ≤ hourly r :=
  fun h => Int.tdiv_nonneg h (by unfold stepsPerPeriod; omega)

theorem hourly_sign_neg (r : Int) : r ≤ 0 → hourly r ≤ 0 := by
  intro h
  unfold hourly
  have e : Int.tdiv r stepsPerPeriod = -(Int.tdiv (-r) stepsPerPeriod) := by
    rw [← Int.neg_tdiv, Int.neg_neg]
  rw [e]
  have := Int.tdiv_nonneg (a := -r) (b := stepsPerPeriod) (by omega) (by unfold stepsPerPeriod; omega)
  omega

/-- The hourly rate stays within the cap too. -/
theorem hourly_bounded {p : Params} (r : Int) (h : -(capMicro p) ≤ r ∧ r ≤ capMicro p) :
    -(capMicro p) ≤ hourly r ∧ hourly r ≤ capMicro p := by
  have hc : 0 ≤ capMicro p := by
    unfold capMicro million
    omega
  have a := hourly_times_eight_le r
  unfold stepsPerPeriod at a
  by_cases h0 : 0 ≤ r
  · have := hourly_sign r h0
    omega
  · have := hourly_sign_neg r (by omega)
    omega

/-- Dividing toward zero and multiplying back never gains: the quotient times the
divisor is at most the dividend in magnitude. -/
theorem tdiv_mul_natAbs_le (a d : Int) : (Int.tdiv a d * d).natAbs ≤ a.natAbs := by
  rw [Int.natAbs_mul, Int.natAbs_tdiv]
  exact Nat.div_mul_le_self _ _

/-- One hour's index movement, times 8, never exceeds the 8-hour figure: `stepCarry` is
`mark * r * 65536 / (10^10 * 8)` divided toward zero, so `stepCarry * (10^10 * 8)` is at
most `mark * r * 65536` in magnitude. -/
theorem stepCarry_le (mark : Nat) (r : Int) :
    (stepCarry mark r * (million * bpsDenominator * stepsPerPeriod)).natAbs ≤
      ((mark : Int) * r * carryScale).natAbs :=
  tdiv_mul_natAbs_le _ _

/-- A positive rate moves the index up or not at all, a negative one down or not at all. -/
theorem stepCarry_sign (mark : Nat) (r : Int) :
    (0 ≤ r → 0 ≤ stepCarry mark r) ∧ (r ≤ 0 → stepCarry mark r ≤ 0) := by
  have hd : 0 ≤ million * bpsDenominator * stepsPerPeriod := by
    unfold million bpsDenominator stepsPerPeriod
    omega
  have hm : (0 : Int) ≤ mark := Int.natCast_nonneg _
  have hc : (0 : Int) ≤ carryScale := by unfold carryScale; omega
  constructor
  · intro h
    unfold stepCarry
    exact Int.tdiv_nonneg (Int.mul_nonneg (Int.mul_nonneg hm h) hc) hd
  · intro h
    unfold stepCarry
    have e : Int.tdiv ((mark : Int) * r * carryScale) (million * bpsDenominator * stepsPerPeriod)
        = -(Int.tdiv (-((mark : Int) * r * carryScale)) (million * bpsDenominator * stepsPerPeriod)) := by
      rw [← Int.neg_tdiv, Int.neg_neg]
    rw [e]
    have h1 : 0 ≤ -((mark : Int) * r * carryScale) := by
      have := Int.mul_nonneg (Int.mul_nonneg hm (Int.neg_nonneg_of_nonpos h)) hc
      rw [Int.mul_neg, Int.neg_mul] at this
      exact this
    have := Int.tdiv_nonneg h1 hd
    omega

/-- Nothing is created or lost in a step: the whole atoms moved plus the new carry equal
the exact step plus the old carry. -/
theorem indexStep_conserves (mark : Nat) (r carry : Int) :
    (indexStep mark r carry).1 * carryScale + (indexStep mark r carry).2 =
      stepCarry mark r + carry := by
  unfold indexStep
  simp only
  omega

/-- The carry left over is below one atom in magnitude, whatever the old carry was. -/
theorem indexStep_carry_lt (mark : Nat) (r carry : Int) :
    -carryScale < (indexStep mark r carry).2 ∧ (indexStep mark r carry).2 < carryScale := by
  unfold indexStep
  simp only
  have hp : (0 : Int) < carryScale := by unfold carryScale; omega
  have e : stepCarry mark r + carry - Int.tdiv (stepCarry mark r + carry) carryScale * carryScale
      = Int.tmod (stepCarry mark r + carry) carryScale := by
    have := Int.tdiv_mul_add_tmod (stepCarry mark r + carry) carryScale
    omega
  rw [e]
  exact ⟨Int.lt_tmod_of_pos _ hp, Int.tmod_lt_of_pos _ hp⟩

/-- A step started from an empty carry moves the index by at most the exact step, in
magnitude: the part cut off stays in the carry, and is not paid by anyone. -/
theorem indexStep_le (mark : Nat) (r : Int) :
    ((indexStep mark r 0).1 * carryScale).natAbs ≤ (stepCarry mark r).natAbs := by
  unfold indexStep
  simp only [Int.add_zero]
  exact tdiv_mul_natAbs_le _ _

/-- The sum, over a list of positions, of what each pays when the index moves by `delta`. -/
def totalPayment (bases : List Int) (delta : Int) : Int :=
  (bases.map fun b => payment b delta).foldl (· + ·) 0

theorem totalPayment_eq (bases : List Int) (delta : Int) :
    totalPayment bases delta = -(bases.foldl (· + ·) 0 * delta) := by
  unfold totalPayment payment
  have gen : ∀ (l : List Int) (acc acc' : Int), acc = -(acc' * delta) →
      (l.map fun b => -(b * delta)).foldl (· + ·) acc = -(l.foldl (· + ·) acc' * delta) := by
    intro l
    induction l with
    | nil => intro acc acc' h; simpa using h
    | cons b t ih =>
      intro acc acc' h
      simp only [List.map_cons, List.foldl_cons]
      apply ih
      rw [h, Int.add_mul, Int.neg_add]
  exact gen bases 0 0 (by simp)

/-- Funding is zero-sum: when the bases of all positions in a market sum to zero, as they
do when every long has a short (users and house seats together), the payments over all
positions sum to zero for any index movement, so the market as a whole pays out exactly
what it collects. In particular for users alone with no house position. -/
theorem totalPayment_zero (bases : List Int) (delta : Int)
    (h : bases.foldl (· + ·) 0 = 0) : totalPayment bases delta = 0 := by
  rw [totalPayment_eq, h]
  simp

end NoirWire.FundingRate

