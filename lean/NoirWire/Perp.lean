/-!
# Perpetuals money rules

Stand-alone model, in unbounded `Int`/`Nat`, of these parts of the engine:

* funding settlement of one slot (`settle_slot`), and the zero-sum of funding;
* the margin of a seat with no pending order: equity, initial and maintenance
  requirement, and their comparison;
* the liquidation gate: a nonzero position on the target market, a usable mark on the
  target market and on every market where the seat holds a position, and equity strictly
  below maintenance;
* the liquidation size (`lots_that_restore_margin` and `liquidation_size`) and the
  penalty per lot.

It does not model: the funding index update (premium, volume, fee-based divisor, caps,
carry), settling a whole seat, fees and the exposure of a pending order, position and
open-interest caps, closing to flat, the liquidation price and its worst-price check,
cancelling the target's orders, the liquidator's own margin, the insurance split, or the
payment of a shortfall.

The Rust uses checked `i128`/`u128` and fails on overflow; these definitions describe the
successful, non-overflowing path only. A seat is a list of positions each carrying its
market id; `Seat.Wf` says the list is one the engine can hold.
-/

namespace NoirWire.Perp

/-- One perpetual position slot: signed lots, signed quote atoms, the funding
checkpoint and the open order lots on each side. -/
structure Slot where
  base : Int
  quote : Int
  checkpoint : Int
  openBid : Int
  openAsk : Int
  deriving DecidableEq, Repr

/-- The market figures a slot is valued at: mark, margin rates in basis points and
the cumulative funding index. -/
structure Mkt where
  mark : Int
  imBps : Int
  mmBps : Int
  index : Int
  deriving DecidableEq, Repr

/-- A slot together with the id of the market it sits on and that market's figures. -/
structure Position where
  market : Nat
  slot : Slot
  mkt : Mkt
  deriving DecidableEq, Repr

/-- A cross-margin seat: collateral and its positions. -/
structure Seat where
  collateral : Int
  positions : List Position
  deriving DecidableEq, Repr

/-- The engine's `SEAT_SLOTS`: the most positions a seat holds. -/
def seatSlots : Nat := 4

/-- A seat the engine can hold: its positions are on distinct markets and fit its slots. -/
def Seat.Wf (s : Seat) : Prop :=
  (s.positions.map (·.market)).Nodup ∧ s.positions.length ≤ seatSlots

/-- state.rs: `slot`: the position on a market, found by market id and not by list place. -/
def Seat.find (s : Seat) (market : Nat) : Option Position :=
  s.positions.find? (·.market == market)

/-- Positions on distinct markets are distinct, and a position on a given market is
unique in the list. -/
theorem nodup_unique (l : List Position) (h : (l.map (·.market)).Nodup) (p q : Position)
    (hp : p ∈ l) (hq : q ∈ l) (hm : p.market = q.market) : p = q := by
  induction l with
  | nil => simp at hp
  | cons a t ih =>
    simp only [List.map_cons, List.nodup_cons, List.mem_map] at h
    obtain ⟨h1, h2⟩ := h
    simp only [List.mem_cons] at hp hq
    rcases hp with rfl | hp <;> rcases hq with rfl | hq
    · rfl
    · exact absurd ⟨q, hq, hm.symm⟩ h1
    · exact absurd ⟨p, hp, hm⟩ h1
    · exact ih h2 hp hq

/-- A list whose market ids are distinct has no repeated position. -/
theorem nodup_of_markets (l : List Position) (h : (l.map (·.market)).Nodup) : l.Nodup := by
  induction l with
  | nil => exact List.nodup_nil
  | cons a t ih =>
    simp only [List.map_cons, List.nodup_cons] at h
    refine List.nodup_cons.mpr ⟨fun ha => h.1 (List.mem_map.mpr ⟨a, ha, rfl⟩), ih h.2⟩

/-! ## Funding -/

/-- margin.rs: `pending_funding`: what the slot owes since its checkpoint. -/
def pendingFunding (s : Slot) (index : Int) : Int :=
  s.base * (index - s.checkpoint)

/-- The slot's quote claim at index `F`: quote less unpaid funding. -/
def claim (s : Slot) (index : Int) : Int :=
  s.quote - pendingFunding s index

/-- margin.rs: `settle_slot`: pay the pending funding out of quote and move the
checkpoint to the index. -/
def settle (s : Slot) (index : Int) : Slot :=
  { s with quote := s.quote - pendingFunding s index, checkpoint := index }

/-- Sum of the slots' claims at index `F`. -/
def sumClaims : List Slot → Int → Int
  | [], _ => 0
  | s :: t, index => claim s index + sumClaims t index

/-- Sum of the slots' bases. -/
def sumBase : List Slot → Int
  | [] => 0
  | s :: t => s.base + sumBase t

/-- Settling at `F` leaves the claim at `F` unchanged. -/
theorem settle_claim (s : Slot) (F : Int) : claim (settle s F) F = claim s F := by
  simp [claim, settle, pendingFunding]

/-- Settling sets the checkpoint to `F`. -/
theorem settle_checkpoint (s : Slot) (F : Int) : (settle s F).checkpoint = F := rfl

/-- Settling twice at the same `F` is the same as settling once. -/
theorem settle_idempotent (s : Slot) (F : Int) : settle (settle s F) F = settle s F := by
  simp [settle, pendingFunding]

/-- Moving the index from `F` to `F'` changes the total claim by exactly
`- (sum of bases) * (F' - F)`, settled or not. -/
theorem sumClaims_shift (l : List Slot) (F F' : Int) :
    sumClaims l F' = sumClaims l F - sumBase l * (F' - F) := by
  induction l with
  | nil => simp [sumClaims, sumBase]
  | cons s t ih =>
    simp only [sumClaims, sumBase, ih, claim, pendingFunding]
    grind

/-- Funding is zero-sum: when the bases sum to zero, moving the index leaves the
total claim unchanged. -/
theorem funding_zero_sum (l : List Slot) (F F' : Int) (h : sumBase l = 0) :
    sumClaims l F' = sumClaims l F := by
  rw [sumClaims_shift l F F', h]
  simp

/-- The same, for slots that have each been settled at some index: a settled slot
keeps its claim, so the total is still unchanged by the move. -/
theorem funding_zero_sum_settled (l : List Slot) (G : Int) (F F' : Int)
    (h : sumBase l = 0) :
    sumClaims (l.map (settle · G)) F' = sumClaims (l.map (settle · G)) F := by
  apply funding_zero_sum
  have : ∀ l : List Slot, sumBase (l.map (settle · G)) = sumBase l := by
    intro l
    induction l with
    | nil => rfl
    | cons s t ih => simp [sumBase, settle] at ih ⊢; omega
  rw [this]; exact h

/-! ## Margin -/

/-- margin.rs: `worst_case_lots`: the larger of the long and short exposure if
every open order filled. -/
def worstCase (s : Slot) : Int :=
  max (max 0 (s.base + s.openBid)) (max 0 (s.openAsk - s.base))

/-- Absolute position size in lots. -/
def absLots (s : Slot) : Int := (s.base.natAbs : Int)

/-- margin.rs: `slot_requirement` (initial): worst-case size * mark * im_bps. -/
def initialSlot (p : Position) : Int :=
  worstCase p.slot * p.mkt.mark * p.mkt.imBps

/-- margin.rs: `slot_requirement` (maintenance): |base| * mark * mm_bps. -/
def maintenanceSlot (p : Position) : Int :=
  absLots p.slot * p.mkt.mark * p.mkt.mmBps

/-- Sum of a per-position quantity over a list of positions. -/
def sumOver (f : Position → Int) : List Position → Int
  | [] => 0
  | p :: t => f p + sumOver f t

/-- margin.rs: `margin_times_bps` (initial): initial margin times 10,000. -/
def initialTimesBps (s : Seat) : Int := sumOver initialSlot s.positions

/-- margin.rs: `margin_times_bps` (maintenance): maintenance margin times 10,000. -/
def maintenanceTimesBps (s : Seat) : Int := sumOver maintenanceSlot s.positions

/-- A position's value: `base * mark` plus its funding-adjusted quote claim. -/
def positionValue (p : Position) : Int :=
  p.slot.base * p.mkt.mark + claim p.slot p.mkt.index

/-- margin.rs: `equity_of`: collateral plus every position's value. -/
def equity (s : Seat) : Int := s.collateral + sumOver positionValue s.positions

/-- margin.rs: `meets_initial_margin` (no pending order): equity times
10,000 is at least the initial requirement times 10,000. -/
def meetsInitialMargin (s : Seat) : Bool :=
  decide (initialTimesBps s ≤ equity s * 10000)

/-- margin.rs: `below_maintenance`: equity times 10,000 is below the maintenance
requirement times 10,000. -/
def belowMaintenance (s : Seat) : Bool :=
  decide (equity s * 10000 < maintenanceTimesBps s)

/-! ## The liquidation gate -/

/-- margin.rs: `positions_are_usable_for_liquidation` and the target's own mark: the
market `target` and every market where the seat holds a position are usable. -/
def usableEverywhere (usable : Nat → Bool) (s : Seat) (target : Nat) : Bool :=
  usable target && s.positions.all fun p => decide (p.slot.base = 0) || usable p.market

/-- margin.rs: `is_liquidatable`: every needed mark usable and equity below maintenance. -/
def isLiquidatable (usable : Nat → Bool) (s : Seat) (target : Nat) : Bool :=
  usableEverywhere usable s target && belowMaintenance s

/-- The seat holds a nonzero position on the market. -/
def holdsPosition (s : Seat) (market : Nat) : Bool :=
  match s.find market with
  | some p => decide (p.slot.base ≠ 0)
  | none => false

/-- liquidation.rs: `take_from_target` steps 1 to 3: a target is taken over only if it
holds a position on that market and `is_liquidatable`. -/
def canLiquidate (usable : Nat → Bool) (s : Seat) (market : Nat) : Bool :=
  holdsPosition s market && isLiquidatable usable s market

/-- A seat that passes the maintenance check is never liquidatable, whatever the marks. -/
theorem healthy_not_liquidatable (usable : Nat → Bool) (s : Seat) (target : Nat)
    (h : belowMaintenance s = false) : isLiquidatable usable s target = false := by
  simp [isLiquidatable, h]

/-- A market that is not usable blocks the liquidation of a seat that holds a position
on it. -/
theorem unusable_held_blocks (usable : Nat → Bool) (s : Seat) (target : Nat) (p : Position)
    (hp : p ∈ s.positions) (hb : p.slot.base ≠ 0) (hu : usable p.market = false) :
    isLiquidatable usable s target = false := by
  have h : (s.positions.all fun q => decide (q.slot.base = 0) || usable q.market) = false := by
    rw [List.all_eq_false]
    exact ⟨p, hp, by simp [hb, hu]⟩
  simp [isLiquidatable, usableEverywhere, h]

/-- A target market that is not usable blocks the liquidation. -/
theorem unusable_target_blocks (usable : Nat → Bool) (s : Seat) (target : Nat)
    (hu : usable target = false) : isLiquidatable usable s target = false := by
  simp [isLiquidatable, usableEverywhere, hu]

/-- On a seat the engine can hold, a position on the market is found exactly when some
position there is nonzero. -/
theorem holdsPosition_iff (s : Seat) (hwf : s.Wf) (market : Nat) :
    holdsPosition s market = true ↔ ∃ p ∈ s.positions, p.market = market ∧ p.slot.base ≠ 0 := by
  constructor
  · intro h
    simp only [holdsPosition] at h
    split at h
    · rename_i p hp
      have h1 := List.find?_some hp
      have h2 := List.mem_of_find?_eq_some hp
      exact ⟨p, h2, by simpa using h1, by simpa using h⟩
    · simp at h
  · rintro ⟨p, hp, hm, hb⟩
    simp only [holdsPosition, Seat.find]
    cases hf : s.positions.find? (·.market == market) with
    | none =>
      have := List.find?_eq_none.mp hf p hp
      simp [hm] at this
    | some q =>
      have h1 := List.find?_some hf
      have h2 := List.mem_of_find?_eq_some hf
      have : q = p := nodup_unique s.positions hwf.1 q p h2 hp (by simpa [hm] using h1)
      subst this
      simpa using hb

/-- A seat that can be liquidated on a market holds a nonzero position there, every
market it needs is usable, and its equity is strictly below maintenance. -/
theorem canLiquidate_sound (usable : Nat → Bool) (s : Seat) (market : Nat)
    (h : canLiquidate usable s market = true) :
    (∃ p ∈ s.positions, p.market = market ∧ p.slot.base ≠ 0) ∧ usable market = true ∧
      (∀ p ∈ s.positions, p.slot.base ≠ 0 → usable p.market = true) ∧
      equity s * 10000 < maintenanceTimesBps s := by
  simp only [canLiquidate, isLiquidatable, usableEverywhere, belowMaintenance,
    Bool.and_eq_true, List.all_eq_true, Bool.or_eq_true, decide_eq_true_eq] at h
  obtain ⟨h1, ⟨h2, h3⟩, h4⟩ := h
  refine ⟨?_, h2, fun p hp hb => ?_, h4⟩
  · simp only [holdsPosition, Seat.find] at h1
    split at h1
    · rename_i p hp
      have e1 := List.find?_some hp
      have e2 := List.mem_of_find?_eq_some hp
      exact ⟨p, e2, by simpa using e1, by simpa using h1⟩
    · simp at h1
  · rcases h3 p hp with h | h
    · exact absurd h hb
    · exact h

/-- A position is well formed when marks and rates are not negative, open lots are
not negative and maintenance rate is at most the initial rate. -/
def PosWf (p : Position) : Prop :=
  0 ≤ p.mkt.mark ∧ 0 ≤ p.mkt.mmBps ∧ p.mkt.mmBps ≤ p.mkt.imBps ∧
    0 ≤ p.slot.openBid ∧ 0 ≤ p.slot.openAsk

/-- Initial margin on one well-formed position is at least its maintenance margin. -/
theorem maintenanceSlot_le_initialSlot (p : Position) (h : PosWf p) :
    maintenanceSlot p ≤ initialSlot p := by
  obtain ⟨hm, hmm, hle, hb, ha⟩ := h
  have hw : absLots p.slot ≤ worstCase p.slot := by
    simp only [absLots, worstCase]; omega
  have h0 : 0 ≤ worstCase p.slot := by simp only [worstCase]; omega
  have h1 : absLots p.slot * p.mkt.mark ≤ worstCase p.slot * p.mkt.mark :=
    Int.mul_le_mul_of_nonneg_right hw hm
  exact Int.mul_le_mul h1 hle hmm (Int.mul_nonneg h0 hm)

/-- Sum of a per-position quantity is monotone when each term is. -/
theorem sumOver_le (f g : Position → Int) (l : List Position)
    (h : ∀ p ∈ l, f p ≤ g p) : sumOver f l ≤ sumOver g l := by
  induction l with
  | nil => simp [sumOver]
  | cons p t ih =>
    simp only [sumOver]
    have := h p (by simp)
    have := ih (fun q hq => h q (by simp [hq]))
    omega

/-- Initial margin implies maintenance margin when every position is well formed
(`mm_bps <= im_bps`). -/
theorem initial_implies_maintenance (s : Seat) (h : ∀ p ∈ s.positions, PosWf p)
    (hi : meetsInitialMargin s = true) : belowMaintenance s = false := by
  have hle : maintenanceTimesBps s ≤ initialTimesBps s :=
    sumOver_le _ _ _ (fun p hp => maintenanceSlot_le_initialSlot p (h p hp))
  simp only [meetsInitialMargin, decide_eq_true_eq] at hi
  simp only [belowMaintenance, decide_eq_false_iff_not]
  omega

/-- More collateral never turns a healthy seat unhealthy. -/
theorem collateral_monotone (s : Seat) (c : Int) (hc : s.collateral ≤ c)
    (h : belowMaintenance s = false) :
    belowMaintenance { s with collateral := c } = false := by
  have h' := of_decide_eq_false h
  apply decide_eq_false
  simp only [equity, maintenanceTimesBps] at h' ⊢
  omega

/-- More collateral never turns a seat that meets initial margin into one that
does not. -/
theorem collateral_monotone_initial (s : Seat) (c : Int) (hc : s.collateral ≤ c)
    (h : meetsInitialMargin s = true) :
    meetsInitialMargin { s with collateral := c } = true := by
  have h' := of_decide_eq_true h
  apply decide_eq_true
  simp only [equity, initialTimesBps] at h' ⊢
  omega

/-- One position is a reduction of another: same market, no larger in absolute size. -/
def Reduces (p q : Position) : Prop :=
  q.mkt = p.mkt ∧ q.slot.base.natAbs ≤ p.slot.base.natAbs

/-- Reducing the absolute position at the same mark never raises the maintenance
requirement of one position. -/
theorem maintenanceSlot_reduce (p q : Position) (h : Reduces p q)
    (hm : 0 ≤ p.mkt.mark) (hmm : 0 ≤ p.mkt.mmBps) :
    maintenanceSlot q ≤ maintenanceSlot p := by
  obtain ⟨hmk, hab⟩ := h
  have hab' : absLots q.slot ≤ absLots p.slot := by simp only [absLots]; omega
  simp only [maintenanceSlot, hmk]
  exact Int.mul_le_mul_of_nonneg_right (Int.mul_le_mul_of_nonneg_right hab' hm) hmm

/-- Two position lists, pairwise related by `Reduces`. -/
inductive AllReduce : List Position → List Position → Prop
  | nil : AllReduce [] []
  | cons {p q : Position} {t t' : List Position} :
      Reduces p q → AllReduce t t' → AllReduce (p :: t) (q :: t')

/-- Reducing every position's absolute size at the same marks never raises the
seat's maintenance requirement. -/
theorem maintenance_reduce (l l' : List Position)
    (h : AllReduce l l')
    (hwf : ∀ p ∈ l, 0 ≤ p.mkt.mark ∧ 0 ≤ p.mkt.mmBps) :
    sumOver maintenanceSlot l' ≤ sumOver maintenanceSlot l := by
  induction h with
  | nil => simp [sumOver]
  | @cons p q t t' hr _ ih =>
    simp only [sumOver]
    have h1 := maintenanceSlot_reduce p q hr (hwf p (by simp)).1 (hwf p (by simp)).2
    have h2 := ih (fun r hr' => hwf r (by simp [hr']))
    omega

/-! ## Liquidation sizing -/

/-- liquidation.rs: `bps_ceil` of the mark by `liq_penalty_bps`: the full penalty per
lot, rounded up to a whole atom. -/
def fullPenalty (mark penaltyBps : Nat) : Nat := (mark * penaltyBps + 9999) / 10000

/-- The least whole number of times `b` that reaches `a`, as in `lots_that_restore_margin`. -/
def ceilDiv (a b : Nat) : Nat := a / b + if a % b = 0 then 0 else 1

/-- `ceilDiv a b` times `b` reaches `a`, and no smaller count of `b` does. -/
theorem ceilDiv_spec (a b : Nat) (hb : 0 < b) :
    a ≤ ceilDiv a b * b ∧ ∀ k, a ≤ k * b → ceilDiv a b ≤ k := by
  have hd := Nat.div_add_mod a b
  have hm := Nat.mod_lt a hb
  have h2 : b * (a / b) = a / b * b := Nat.mul_comm _ _
  unfold ceilDiv
  by_cases h : a % b = 0
  · simp only [h, ↓reduceIte, Nat.add_zero]
    refine ⟨by omega, fun k hk => ?_⟩
    have : a / b * b ≤ k * b := by omega
    exact Nat.le_of_mul_le_mul_right this hb
  · simp only [h, ↓reduceIte]
    refine ⟨?_, fun k hk => ?_⟩
    · have : (a / b + 1) * b = a / b * b + b := by rw [Nat.add_mul, Nat.one_mul]
      omega
    · rcases Nat.lt_or_ge (a / b) k with h1 | h1
      · omega
      · have : k * b ≤ a / b * b := Nat.mul_le_mul_right b h1
        omega

/-- liquidation.rs: `lots_that_restore_margin` for the target position `p` of seat `s`:
the fewest lots whose takeover brings the seat back to maintenance plus the buffer,
counting each lot's full penalty. `none` when a lot frees no margin, so no number of
lots restores it. -/
def restoreLots (s : Seat) (p : Position) (bufferBps penaltyBps : Nat) : Option Nat :=
  let mark := p.mkt.mark
  let buffer := absLots p.slot * mark * bufferBps
  let shortage := max (maintenanceTimesBps s + buffer - equity s * 10000) 0
  let freed := mark * (p.mkt.mmBps + bufferBps) - (fullPenalty mark.toNat penaltyBps : Int) * 10000
  if freed ≤ 0 then none else some (ceilDiv shortage.toNat freed.toNat)

/-- liquidation.rs: `liquidation_size` before the minimum-size rule: the smallest of the
requested size, the position and the lots that restore margin. -/
def chosenSize (s : Seat) (p : Position) (bufferBps penaltyBps requested : Nat) : Nat :=
  min (min requested p.slot.base.natAbs)
    ((restoreLots s p bufferBps penaltyBps).getD p.slot.base.natAbs)

/-- liquidation.rs: `liquidation_size`: the chosen size, or the whole position if less than
the minimum size would remain. -/
def liquidationSize (s : Seat) (p : Position) (bufferBps penaltyBps requested minSize : Nat) :
    Nat :=
  let size := chosenSize s p bufferBps penaltyBps requested
  let left := p.slot.base.natAbs - size
  if 0 < left ∧ left < minSize then p.slot.base.natAbs else size

/-- A liquidation never takes more than the position. -/
theorem liquidationSize_le (s : Seat) (p : Position) (bufferBps penaltyBps requested minSize : Nat) :
    liquidationSize s p bufferBps penaltyBps requested minSize ≤ p.slot.base.natAbs := by
  have h : chosenSize s p bufferBps penaltyBps requested ≤ p.slot.base.natAbs :=
    Nat.le_trans (Nat.min_le_left _ _) (Nat.min_le_right _ _)
  unfold liquidationSize
  dsimp only
  split <;> omega

/-- Unless the minimum-size rule applies, a liquidation never takes more than requested. -/
theorem liquidationSize_le_requested (s : Seat) (p : Position)
    (bufferBps penaltyBps requested minSize : Nat)
    (h : ¬ (0 < p.slot.base.natAbs - chosenSize s p bufferBps penaltyBps requested ∧
      p.slot.base.natAbs - chosenSize s p bufferBps penaltyBps requested < minSize)) :
    liquidationSize s p bufferBps penaltyBps requested minSize ≤ requested := by
  have h' : chosenSize s p bufferBps penaltyBps requested ≤ requested :=
    Nat.le_trans (Nat.min_le_left _ _) (Nat.min_le_left _ _)
  unfold liquidationSize
  dsimp only
  simp only [h, ↓reduceIte]
  exact h'

/-- liquidation.rs: `liquidation_price`'s side: `1` for a long target, which sells at mark
less the penalty, and `-1` for a short one, which buys at mark plus it. -/
def direction (p : Position) : Int := if 0 < p.slot.base then 1 else -1

/-- The target's position after `n` lots are taken at `pen` per lot: its base shrinks by
`n` towards zero and its quote moves by the lots times the liquidation price. -/
def takeLots (p : Position) (n pen : Int) : Position :=
  { p with slot :=
    { p.slot with
      base := p.slot.base - direction p * n
      quote := p.slot.quote + direction p * n * (p.mkt.mark - direction p * pen) } }

/-- The seat after `n` lots of its position on `market` are taken at `pen` per lot. -/
def afterTakeover (s : Seat) (market : Nat) (n pen : Int) : Seat :=
  { s with positions := s.positions.map fun q =>
      if q.market = market then takeLots q n pen else q }

/-- Changing one position of a list in which it occurs once changes a sum by the change
in that position's term. -/
theorem sumOver_map_one (f : Position → Int) (g : Position → Position) (l : List Position)
    (hnd : l.Nodup) (p : Position) (hp : p ∈ l) (hg : ∀ q ∈ l, q ≠ p → g q = q) :
    sumOver f (l.map g) = sumOver f l + (f (g p) - f p) := by
  induction l with
  | nil => simp at hp
  | cons a t ih =>
    rw [List.nodup_cons] at hnd
    simp only [List.map_cons, sumOver]
    by_cases hap : a = p
    · subst hap
      have : t.map g = t :=
        (List.map_congr_left (g := id)
          (fun q hq => hg q (by simp [hq]) (fun e => hnd.1 (e ▸ hq)))).trans (List.map_id _)
      rw [this]; omega
    · have hpt : p ∈ t := by simpa [Ne.symm hap] using hp
      rw [hg a (by simp) hap]
      have := ih hnd.2 hpt (fun q hq => hg q (by simp [hq]))
      omega

/-- Taking `n` lots of a settled position at `pen` per lot costs the seat exactly `n * pen`
of equity: the trade is at the mark less the penalty. -/
theorem equity_afterTakeover (s : Seat) (hwf : s.Wf) (p : Position) (hp : p ∈ s.positions)
    (hsettled : p.slot.checkpoint = p.mkt.index) (n pen : Int) :
    equity (afterTakeover s p.market n pen) = equity s - n * pen := by
  have key : sumOver positionValue (s.positions.map fun q =>
        if q.market = p.market then takeLots q n pen else q) =
      sumOver positionValue s.positions + (positionValue (takeLots p n pen) - positionValue p) := by
    have := sumOver_map_one positionValue
      (fun q => if q.market = p.market then takeLots q n pen else q) s.positions
      (nodup_of_markets _ hwf.1) p hp (fun q hq hne => by
        have : q.market ≠ p.market := fun e => hne (nodup_unique _ hwf.1 q p hq hp e)
        simp [this])
    simpa using this
  have hv : positionValue (takeLots p n pen) = positionValue p - n * pen := by
    simp only [positionValue, claim, pendingFunding, takeLots, hsettled, direction]
    split <;> grind
  simp only [equity, afterTakeover, key, hv]
  omega

/-- Taking `n` lots of a position, no more than it holds, lowers the maintenance
requirement by `n * mark * mm_bps`. -/
theorem maintenance_afterTakeover (s : Seat) (hwf : s.Wf) (p : Position) (hp : p ∈ s.positions)
    (n pen : Nat) (hn : n ≤ p.slot.base.natAbs) :
    maintenanceTimesBps (afterTakeover s p.market n pen) =
      maintenanceTimesBps s - n * p.mkt.mark * p.mkt.mmBps := by
  have key : sumOver maintenanceSlot (s.positions.map fun q =>
        if q.market = p.market then takeLots q n pen else q) =
      sumOver maintenanceSlot s.positions +
        (maintenanceSlot (takeLots p n pen) - maintenanceSlot p) := by
    have := sumOver_map_one maintenanceSlot
      (fun q => if q.market = p.market then takeLots q n pen else q) s.positions
      (nodup_of_markets _ hwf.1) p hp (fun q hq hne => by
        have : q.market ≠ p.market := fun e => hne (nodup_unique _ hwf.1 q p hq hp e)
        simp [this])
    simpa using this
  have hv : maintenanceSlot (takeLots p n pen) = maintenanceSlot p - n * p.mkt.mark * p.mkt.mmBps := by
    have habs : absLots (takeLots p n pen).slot = absLots p.slot - n := by
      simp only [absLots, takeLots, direction]
      split <;> omega
    simp only [maintenanceSlot, takeLots] at habs ⊢
    rw [habs]
    grind
  simp only [maintenanceTimesBps, afterTakeover, key, hv]
  omega

/-- When `restoreLots` gives `n`, a lot frees margin, `n` lots cover the shortage and no
fewer do. -/
theorem restoreLots_spec (s : Seat) (p : Position) (bufferBps penaltyBps n : Nat)
    (h : restoreLots s p bufferBps penaltyBps = some n) :
    0 < p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000 ∧
    max (maintenanceTimesBps s + absLots p.slot * p.mkt.mark * bufferBps -
        equity s * 10000) 0 ≤
      n * (p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000) ∧
    ∀ k : Nat, max (maintenanceTimesBps s + absLots p.slot * p.mkt.mark * bufferBps -
        equity s * 10000) 0 ≤
      k * (p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000) → n ≤ k := by
  simp only [restoreLots] at h
  split at h
  · simp at h
  · rename_i hf
    have hfr : 0 < p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000 := by omega
    generalize p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000 = F at *
    have hS : 0 ≤ max (maintenanceTimesBps s + absLots p.slot * p.mkt.mark * bufferBps -
        equity s * 10000) 0 := by omega
    generalize max (maintenanceTimesBps s + absLots p.slot * p.mkt.mark * bufferBps -
        equity s * 10000) 0 = S at *
    have hspec := ceilDiv_spec S.toNat F.toNat (by omega)
    have hn := Option.some.inj h
    rw [hn] at hspec
    have hF : (F.toNat : Int) = F := Int.toNat_of_nonneg (by omega)
    have hS' : (S.toNat : Int) = S := Int.toNat_of_nonneg hS
    refine ⟨hfr, ?_, fun k hk => ?_⟩
    · have := Int.ofNat_le.mpr hspec.1
      rw [← hF, ← hS']
      exact_mod_cast this
    · apply hspec.2
      have : (S.toNat : Int) ≤ k * (F.toNat : Int) := by rw [hF, hS']; exact hk
      exact_mod_cast this

/-- The seat is back at maintenance plus the buffer after `n` of the target's lots are taken,
each at its full penalty: the buffer is on the lots that remain. -/
def Restored (s : Seat) (p : Position) (bufferBps penaltyBps n : Nat) : Prop :=
  let s' := afterTakeover s p.market n (fullPenalty p.mkt.mark.toNat penaltyBps)
  maintenanceTimesBps s' + (absLots p.slot - n) * p.mkt.mark * bufferBps ≤ equity s' * 10000

/-- RULES 8: when the lots that restore margin are the size taken (not cut by the request,
the position or the minimum-size rule), taking them at the full penalty brings the target
back to maintenance plus the buffer, and taking any fewer would not. -/
theorem liquidationSize_restores (s : Seat) (hwf : s.Wf) (p : Position) (hp : p ∈ s.positions)
    (hsettled : p.slot.checkpoint = p.mkt.index)
    (bufferBps penaltyBps requested minSize n : Nat)
    (hn : restoreLots s p bufferBps penaltyBps = some n) (hreq : n ≤ requested)
    (hpos : n ≤ p.slot.base.natAbs)
    (hdust : ¬ (0 < p.slot.base.natAbs - n ∧ p.slot.base.natAbs - n < minSize)) :
    liquidationSize s p bufferBps penaltyBps requested minSize = n ∧
      Restored s p bufferBps penaltyBps n ∧
      ∀ k, k < n → ¬ Restored s p bufferBps penaltyBps k := by
  have hchosen : chosenSize s p bufferBps penaltyBps requested = n := by
    simp only [chosenSize, hn, Option.getD_some]
    omega
  obtain ⟨hfr, hle, hmin⟩ := restoreLots_spec s p bufferBps penaltyBps n hn
  have restored : ∀ k : Nat, k ≤ p.slot.base.natAbs →
      (Restored s p bufferBps penaltyBps k ↔
        maintenanceTimesBps s + absLots p.slot * p.mkt.mark * bufferBps - equity s * 10000 ≤
          k * (p.mkt.mark * (p.mkt.mmBps + bufferBps) -
            (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000)) := by
    intro k hk
    simp only [Restored]
    rw [maintenance_afterTakeover s hwf p hp _ _ hk,
      equity_afterTakeover s hwf p hp hsettled]
    constructor <;> intro h <;> grind
  refine ⟨?_, ?_, ?_⟩
  · simp only [liquidationSize, hchosen]
    simp only [hdust, ite_false]
  · rw [restored n hpos]
    omega
  · intro k hk hr
    rw [restored k (by omega)] at hr
    have h0 : 0 ≤ (k : Int) * (p.mkt.mark * (p.mkt.mmBps + bufferBps) -
        (fullPenalty p.mkt.mark.toNat penaltyBps : Int) * 10000) :=
      Int.mul_nonneg (Int.natCast_nonneg k) (by omega)
    have := hmin k (by omega)
    omega

/-! ## Penalty -/

/-- liquidation.rs: `penalty_per_lot`: the full penalty, but no more than the target's
positive equity shared over the lots taken, rounded down. `lots` is at least one on the
Rust path, which refuses zero lots. -/
def penaltyPerLot (equity : Int) (mark penaltyBps lots : Nat) : Nat :=
  min (fullPenalty mark penaltyBps) (equity.toNat / lots)

/-- The per-lot penalty never exceeds the full penalty of RULES 8. -/
theorem penalty_le_full (equity : Int) (mark penaltyBps lots : Nat) :
    penaltyPerLot equity mark penaltyBps lots ≤ fullPenalty mark penaltyBps :=
  Nat.min_le_left _ _

/-- The target never pays more than its positive equity over the lots taken. -/
theorem penalty_total_le_equity (equity : Int) (mark penaltyBps lots : Nat) :
    penaltyPerLot equity mark penaltyBps lots * lots ≤ equity.toNat := by
  have h : penaltyPerLot equity mark penaltyBps lots ≤ equity.toNat / lots :=
    Nat.min_le_right _ _
  exact Nat.le_trans (Nat.mul_le_mul_right lots h) (Nat.div_mul_le_self _ _)

/-- A target with no positive equity pays no penalty. -/
theorem penalty_zero_of_nonpositive (equity : Int) (mark penaltyBps lots : Nat)
    (h : equity ≤ 0) : penaltyPerLot equity mark penaltyBps lots = 0 := by
  have : equity.toNat = 0 := by omega
  simp [penaltyPerLot, this]

/-- A target that can afford the full penalty on every lot taken pays exactly it. -/
theorem penalty_full_of_affordable (equity : Int) (mark penaltyBps lots : Nat) (hl : 0 < lots)
    (h : fullPenalty mark penaltyBps * lots ≤ equity.toNat) :
    penaltyPerLot equity mark penaltyBps lots = fullPenalty mark penaltyBps :=
  Nat.min_eq_left ((Nat.le_div_iff_mul_le hl).mpr h)

/-- A sum of nonnegative terms is nonnegative. -/
theorem sumOver_nonneg (f : Position → Int) (l : List Position) (h : ∀ p ∈ l, 0 ≤ f p) :
    0 ≤ sumOver f l := by
  induction l with
  | nil => simp [sumOver]
  | cons p t ih =>
    simp only [sumOver]
    have := h p (by simp)
    have := ih (fun q hq => h q (by simp [hq]))
    omega

/-- A position with a nonnegative mark and maintenance rate has a nonnegative requirement. -/
theorem maintenanceSlot_nonneg (q : Position) (hm : 0 ≤ q.mkt.mark) (hmm : 0 ≤ q.mkt.mmBps) :
    0 ≤ maintenanceSlot q :=
  Int.mul_nonneg (Int.mul_nonneg (Int.natCast_nonneg _) hm) hmm

/-- When every mark and maintenance rate is nonnegative, the seat's requirement is at least
that of any one of its positions. -/
theorem maintenance_ge_position (s : Seat) (hwf : s.Wf) (p : Position) (hp : p ∈ s.positions)
    (hnn : ∀ q ∈ s.positions, 0 ≤ q.mkt.mark ∧ 0 ≤ q.mkt.mmBps) :
    (p.slot.base.natAbs : Int) * p.mkt.mark * p.mkt.mmBps ≤ maintenanceTimesBps s := by
  have h := maintenance_afterTakeover s hwf p hp p.slot.base.natAbs 0 (Nat.le_refl _)
  have h0 : 0 ≤ maintenanceTimesBps
      (afterTakeover s p.market p.slot.base.natAbs ((0 : Nat) : Int)) := by
    apply sumOver_nonneg
    intro q hq
    simp only [afterTakeover, List.mem_map] at hq
    obtain ⟨r, hr, hrq⟩ := hq
    have hr' := hnn r hr
    subst hrq
    split
    · exact maintenanceSlot_nonneg _ hr'.1 hr'.2
    · exact maintenanceSlot_nonneg _ hr'.1 hr'.2
  omega

/-- RULES 8: at the size that restores margin, the target can pay the full penalty on every
lot, so the cap on the penalty does not bind there. -/
theorem penalty_uncapped_at_restore (s : Seat) (hwf : s.Wf) (p : Position)
    (hp : p ∈ s.positions) (hnn : ∀ q ∈ s.positions, 0 ≤ q.mkt.mark ∧ 0 ≤ q.mkt.mmBps)
    (bufferBps penaltyBps n : Nat) (hn : restoreLots s p bufferBps penaltyBps = some n)
    (hpos : n ≤ p.slot.base.natAbs) (hl : 0 < n) :
    penaltyPerLot (equity s) p.mkt.mark.toNat penaltyBps n =
      fullPenalty p.mkt.mark.toNat penaltyBps := by
  obtain ⟨hfr, hle, _⟩ := restoreLots_spec s p bufferBps penaltyBps n hn
  have hM := maintenance_ge_position s hwf p hp hnn
  have hmk := (hnn p hp).1
  have hmm := (hnn p hp).2
  have e : absLots p.slot = (p.slot.base.natAbs : Int) := rfl
  have hprod : 0 ≤ ((p.slot.base.natAbs : Int) - n) * (p.mkt.mark * (p.mkt.mmBps + bufferBps)) :=
    Int.mul_nonneg (by omega) (Int.mul_nonneg hmk (by omega))
  have hcap : ((fullPenalty p.mkt.mark.toNat penaltyBps * n : Nat) : Int) ≤ equity s := by
    push_cast
    generalize (fullPenalty p.mkt.mark.toNat penaltyBps : Int) = pen at *
    grind
  apply penalty_full_of_affordable _ _ _ _ hl
  omega

/-! ## Sanity cases, computed by hand from the Rust formulas -/

/-- 5 lots at quote -500, checkpoint 10: at index 12 the claim is -500 - 5 * 2. -/
example : claim ⟨5, -500, 10, 0, 0⟩ 12 = -510 := by decide

/-- Settling pays 10 out of quote and moves the checkpoint. -/
example : settle ⟨5, -500, 10, 0, 0⟩ 12 = ⟨5, -510, 12, 0, 0⟩ := by decide

/-- A long and a short of equal size: the total claim does not move with the index. -/
example : sumClaims [⟨3, -300, 0, 0, 0⟩, ⟨-3, 300, 0, 0, 0⟩] 7 =
    sumClaims [⟨3, -300, 0, 0, 0⟩, ⟨-3, 300, 0, 0, 0⟩] 2 := by decide

/-- Two lots long, one bid resting: worst case 3 lots. -/
example : worstCase ⟨2, -200, 0, 1, 0⟩ = 3 := by decide

private def demo (collateral : Int) : Seat :=
  ⟨collateral, [⟨0, ⟨2, -200, 0, 1, 0⟩, ⟨100, 1000, 500, 3⟩⟩]⟩

/-- Equity 50 + (200 - 206) = 44; maintenance 2*100*500 = 100000. -/
example : equity (demo 50) = 44 ∧ maintenanceTimesBps (demo 50) = 100000 := by decide

/-- Initial requirement 3*100*1000 = 300000. -/
example : initialTimesBps (demo 50) = 300000 := by decide

/-- 440000 clears both requirements. -/
example : meetsInitialMargin (demo 50) = true ∧ belowMaintenance (demo 50) = false := by
  decide

/-- Collateral 5 gives equity -1: below maintenance, so liquidatable on market 0. -/
example : canLiquidate (fun _ => true) (demo 5) 0 = true := by decide

/-- An unusable mark blocks liquidation, and a market with no position is never a target. -/
example : canLiquidate (fun _ => false) (demo 5) 0 = false ∧
    canLiquidate (fun _ => true) (demo 5) 1 = false := by
  decide

/-- The position is found by its market id, wherever it sits in the list. -/
example : holdsPosition ⟨0, [⟨0, ⟨0, 0, 0, 0, 0⟩, ⟨1, 1, 1, 0⟩⟩, ⟨7, ⟨2, 0, 0, 0, 0⟩, ⟨1, 1, 1, 0⟩⟩]⟩ 7 =
    true := by decide

/-- A stale market the seat holds a position on blocks liquidating it on another market. -/
example : isLiquidatable (fun m => decide (m = 0))
    ⟨-1, [⟨0, ⟨1, 0, 0, 0, 0⟩, ⟨1, 1, 1, 0⟩⟩, ⟨1, ⟨1, 0, 0, 0, 0⟩, ⟨1, 1, 1, 0⟩⟩]⟩ 0 = false := by
  decide

/-- A seat long 100 lots bought at 100 on market 0, at mark 100 with 5% maintenance. -/
private def sizingSeat (collateral : Int) : Seat :=
  ⟨collateral, [⟨0, ⟨100, -10000, 0, 0, 0⟩, ⟨100, 1000, 500, 0⟩⟩]⟩

/-- Equity 400 against maintenance 500, buffer 2% and penalty 0.5% of the mark: the
shortage is 3,000,000 over 60,000 freed per lot, so 50 lots restore it. -/
example : restoreLots (sizingSeat 400) ⟨0, ⟨100, -10000, 0, 0, 0⟩, ⟨100, 1000, 500, 0⟩⟩ 200 50 =
    some 50 := by decide

/-- Asking for 20 lots takes 20; asking for 200 is cut to the 50 that restore margin; a
50-lot minimum with 50 left is no dust, but a 60-lot minimum takes the whole 100. -/
example :
    liquidationSize (sizingSeat 400) ⟨0, ⟨100, -10000, 0, 0, 0⟩, ⟨100, 1000, 500, 0⟩⟩ 200 50 20 2
        = 20 ∧
    liquidationSize (sizingSeat 400) ⟨0, ⟨100, -10000, 0, 0, 0⟩, ⟨100, 1000, 500, 0⟩⟩ 200 50 200 2
        = 50 ∧
    liquidationSize (sizingSeat 400) ⟨0, ⟨100, -10000, 0, 0, 0⟩, ⟨100, 1000, 500, 0⟩⟩ 200 50 200 60
        = 100 := by
  decide

/-- Full penalty at mark 1000, 50 bps is ceil(5.0) = 5; equity 12 over 3 lots caps it
at 4; equity 100 does not; negative equity pays 0. -/
example : penaltyPerLot 12 1000 50 3 = 4 ∧ penaltyPerLot 100 1000 50 3 = 5 ∧
    penaltyPerLot (-5) 1000 50 3 = 0 := by decide

end NoirWire.Perp
