/-!
# Deposit inbox and rollup cursor

Model of `crates/engine/src/inbox.rs` on unbounded `Nat`, with the ring unbounded: record
`j` (0-based here, `j + 1` in the engine) keeps its amount and mark for ever. The base chain
side takes deposits, marks each record once (`acknowledge`, one record at a time, bound for
credit or refundable), sweeps the records bound for credit to custody (`sweep`), releases
resolved records (`advance_released`, any amount it may legally release) and refunds
refundable records (`refund`). The rollup side is the cursor: it decides each record once,
in order, crediting a record bound for credit to a seat (`credit`), passing a refundable or
refunded one (`parked`), or skipping a record bound for credit that cannot be credited into
custody (`skip`).

Every operation of either side may come in any order, so any interleaving of marks,
credits, sweeps, refunds and skips is a sequence of `step`s. The promises, under `Inv`,
which every step keeps (`step_inv`, `run_inv`): a mark, once given, never changes except
refundable to refunded (`marks_stable`); a cursor decision is never changed or taken back
(`disp_stable`); a record credited to a seat or skipped into custody is bound for credit,
so it is never refunded (`credited_never_refunded`), and a parked one is never credited to
a seat (`parked_not_credited`); the base totals are exactly the sums of their records
(`Inv`), so swept and refunded together never exceed what was deposited
(`paid_le_deposited`), nothing is swept that was not marked for credit
(`swept_le_credited`), and the cursor never passes more than the base marked
(`cursor_le_base`); and `booked` is exactly the sum credited to seats (`booked_eq`), part of
what the cursor passed (`booked_le_cursor`).

Left out: the ring's window (a cursor behind it, `Gap`, and the skip that moves it to the
window's start), finality on the rollup clock, call sizes, and the custody coverage check
of `acknowledge_sweep`. A cursor's stale view of the inbox is a cursor step taken before
later base steps, which the interleaving covers.
-/

namespace NoirWire.Inbox

inductive Mark where
  | pending
  | credited
  | refundable
  | refunded
  deriving DecidableEq, Repr

inductive Disp where
  | none
  | credited
  | parked
  | skipped
  deriving DecidableEq, Repr

def sumTo (f : Nat → Nat) : Nat → Nat
  | 0 => 0
  | n + 1 => sumTo f n + f n

def upd {α : Type} (f : Nat → α) (i : Nat) (v : α) : Nat → α := fun j => if j = i then v else f j

structure Box where
  count : Nat
  amount : Nat → Nat
  mark : Nat → Mark
  ack : Nat
  swept : Nat
  released : Nat
  deposited : Nat
  creditedTotal : Nat
  refundedTotal : Nat
  sweptTotal : Nat
  next : Nat
  disp : Nat → Disp
  cursorCredited : Nat
  booked : Nat

def creditedAmt (b : Box) (j : Nat) : Nat := if b.mark j = .credited then b.amount j else 0

def refundedAmt (b : Box) (j : Nat) : Nat := if b.mark j = .refunded then b.amount j else 0

def seatAmt (b : Box) (j : Nat) : Nat := if b.disp j = .credited then b.amount j else 0

inductive Op where
  | deposit (amount : Nat)
  /-- Marks the next unmarked record bound for credit (`true`) or refundable. -/
  | ack (credit : Bool)
  | sweep (upto : Nat)
  | release (upto : Nat)
  | refund (j : Nat)
  /-- The cursor's next record, `creditable` being the seat lookup's and the cap's answer. -/
  | credit (creditable : Bool)
  | skip (creditable : Bool)

def resolved (b : Box) (j : Nat) : Prop :=
  b.mark j = .refunded ∨ (b.mark j = .credited ∧ j < b.swept)

instance (b : Box) (j : Nat) : Decidable (resolved b j) := by
  unfold resolved; exact inferInstance

/-- Every record from `released` up to `r` is resolved. -/
def allResolved (b : Box) (r : Nat) : Bool :=
  (List.range r).all fun j => !(decide (b.released ≤ j)) || decide (resolved b j)

theorem allResolved_spec (b : Box) (r : Nat) (h : allResolved b r = true) :
    ∀ j, b.released ≤ j → j < r → resolved b j := by
  intro j h1 h2
  have := List.all_eq_true.mp h j (List.mem_range.mpr h2)
  simp only [Bool.or_eq_true, Bool.not_eq_true', decide_eq_false_iff_not, decide_eq_true_eq] at this
  rcases this with h3 | h3
  · exact absurd h1 h3
  · exact h3

def step (b : Box) : Op → Option Box
  | .deposit a =>
    some { b with amount := upd b.amount b.count a, count := b.count + 1,
                  deposited := b.deposited + a }
  | .ack c =>
    if b.ack < b.count then
      some { b with mark := upd b.mark b.ack (if c then .credited else .refundable),
                    ack := b.ack + 1,
                    creditedTotal := b.creditedTotal + (if c then b.amount b.ack else 0) }
    else none
  | .sweep upto =>
    if b.swept < upto ∧ upto ≤ b.ack then
      some { b with swept := upto,
                    sweptTotal := b.sweptTotal + (sumTo (creditedAmt b) upto -
                      sumTo (creditedAmt b) b.swept) }
    else none
  | .release r =>
    if b.released ≤ r ∧ r ≤ b.ack ∧ allResolved b r = true then
      some { b with released := r, swept := max b.swept r }
    else none
  | .refund j =>
    if b.mark j = .refundable then
      some { b with mark := upd b.mark j .refunded,
                    refundedTotal := b.refundedTotal + b.amount j }
    else none
  | .credit ok =>
    if b.next < b.ack then
      match b.mark b.next with
      | .credited =>
        if ok then
          some { b with disp := upd b.disp b.next .credited, next := b.next + 1,
                        cursorCredited := b.cursorCredited + b.amount b.next,
                        booked := b.booked + b.amount b.next }
        else none
      | .refundable | .refunded =>
        some { b with disp := upd b.disp b.next .parked, next := b.next + 1 }
      | .pending => none
    else none
  | .skip ok =>
    if b.next < b.ack ∧ b.mark b.next = .credited ∧ ok = false then
      some { b with disp := upd b.disp b.next .skipped, next := b.next + 1,
                    cursorCredited := b.cursorCredited + b.amount b.next }
    else none

structure Inv (b : Box) : Prop where
  ackLe : b.ack ≤ b.count
  marked : ∀ j, j < b.ack → b.mark j ≠ .pending
  unmarked : ∀ j, b.ack ≤ j → b.mark j = .pending
  relLe : b.released ≤ b.swept
  sweptLe : b.swept ≤ b.ack
  nextLe : b.next ≤ b.ack
  undecided : ∀ j, b.next ≤ j → b.disp j = .none
  decided : ∀ j, j < b.next →
    (b.mark j = .credited ∧ (b.disp j = .credited ∨ b.disp j = .skipped)) ∨
      ((b.mark j = .refundable ∨ b.mark j = .refunded) ∧ b.disp j = .parked)
  deposited : b.deposited = sumTo b.amount b.count
  creditedTotal : b.creditedTotal = sumTo (creditedAmt b) b.count
  refundedTotal : b.refundedTotal = sumTo (refundedAmt b) b.count
  sweptTotal : b.sweptTotal = sumTo (creditedAmt b) b.swept
  cursorCredited : b.cursorCredited = sumTo (creditedAmt b) b.next
  booked : b.booked = sumTo (seatAmt b) b.next

/-! ## Sums -/

theorem sumTo_congr (f g : Nat → Nat) (n : Nat) (h : ∀ j, j < n → f j = g j) :
    sumTo f n = sumTo g n := by
  induction n with
  | zero => rfl
  | succ n ih =>
    simp only [sumTo]
    rw [ih (fun j hj => h j (by omega)), h n (by omega)]

theorem sumTo_mono (f : Nat → Nat) (a c : Nat) (h : a ≤ c) : sumTo f a ≤ sumTo f c := by
  induction c with
  | zero => simp at h; subst h; exact Nat.le_refl _
  | succ c ih =>
    rcases Nat.lt_or_ge a (c + 1) with hl | hl
    · have := ih (by omega); simp only [sumTo]; omega
    · have : a = c + 1 := by omega
      subst this; exact Nat.le_refl _

theorem sumTo_le (f g : Nat → Nat) (n : Nat) (h : ∀ j, j < n → f j ≤ g j) :
    sumTo f n ≤ sumTo g n := by
  induction n with
  | zero => exact Nat.le_refl _
  | succ n ih =>
    simp only [sumTo]
    have := ih (fun j hj => h j (by omega))
    have := h n (by omega)
    omega

theorem sumTo_add (f g : Nat → Nat) (n : Nat) :
    sumTo (fun j => f j + g j) n = sumTo f n + sumTo g n := by
  induction n with
  | zero => rfl
  | succ n ih => simp only [sumTo, ih]; omega

/-- Changing one point inside the range changes the sum by the difference. -/
theorem sumTo_point (f g : Nat → Nat) (n i : Nat) (hi : i < n)
    (h : ∀ j, j ≠ i → f j = g j) : sumTo g n + f i = sumTo f n + g i := by
  induction n with
  | zero => omega
  | succ n ih =>
    simp only [sumTo]
    by_cases e : i = n
    · subst e
      rw [sumTo_congr f g i (fun j hj => h j (by omega))]
      omega
    · have := ih (by omega)
      rw [h n (Ne.symm e)]
      omega

theorem sumTo_flat (f : Nat → Nat) (a c : Nat) (hac : a ≤ c)
    (h : ∀ j, a ≤ j → j < c → f j = 0) : sumTo f c = sumTo f a := by
  induction c with
  | zero => simp at hac; subst hac; rfl
  | succ c ih =>
    rcases Nat.lt_or_ge a (c + 1) with hl | hl
    · simp only [sumTo]
      rw [ih (by omega) (fun j h1 h2 => h j h1 (by omega)), h c (by omega) (by omega)]
      rfl
    · have : a = c + 1 := by omega
      subst this; rfl

/-! ## The invariant is kept -/

theorem upd_self {α : Type} (f : Nat → α) (i : Nat) (v : α) : upd f i v i = v := by
  simp [upd]

theorem upd_other {α : Type} (f : Nat → α) (i j : Nat) (v : α) (h : j ≠ i) : upd f i v j = f j := by
  simp [upd, h]

theorem cursor_inv (b : Box) (d : Disp) (add : Nat) (hi : Inv b) (hlt : b.next < b.ack)
    (hm : (b.mark b.next = .credited ∧ (d = .credited ∨ d = .skipped)) ∨
      ((b.mark b.next = .refundable ∨ b.mark b.next = .refunded) ∧ d = .parked))
    (hadd : add = creditedAmt b b.next) :
    Inv { b with disp := upd b.disp b.next d, next := b.next + 1,
                 cursorCredited := b.cursorCredited + add,
                 booked := b.booked + (if d = .credited then b.amount b.next else 0) } := by
  refine ⟨hi.ackLe, hi.marked, hi.unmarked, hi.relLe, hi.sweptLe, by simp; omega, ?_,
    ?_, hi.deposited, hi.creditedTotal, hi.refundedTotal, hi.sweptTotal, ?_, ?_⟩
  · intro j hj
    simp only at hj ⊢
    rw [upd_other _ _ _ _ (by omega)]
    exact hi.undecided j (by omega)
  · intro j hj
    simp only at hj ⊢
    by_cases e : j = b.next
    · subst e; rw [upd_self]; exact hm
    · rw [upd_other _ _ _ _ e]; exact hi.decided j (by omega)
  · show b.cursorCredited + add = sumTo (creditedAmt b) b.next + creditedAmt b b.next
    rw [hi.cursorCredited, hadd]
  · show b.booked + (if d = .credited then b.amount b.next else 0) =
      sumTo (fun j => if upd b.disp b.next d j = .credited then b.amount j else 0) b.next +
        (if upd b.disp b.next d b.next = .credited then b.amount b.next else 0)
    rw [upd_self, hi.booked]
    congr 1
    exact sumTo_congr _ _ _ (fun j hj => by simp [seatAmt, upd_other _ _ _ _ (Nat.ne_of_lt hj)])

theorem step_inv (b b' : Box) (o : Op) (hi : Inv b) (hs : step b o = some b') : Inv b' := by
  cases o with
  | deposit a =>
    simp only [step, Option.some.injEq] at hs
    subst hs
    have same : ∀ j, j < b.count → upd b.amount b.count a j = b.amount j :=
      fun j hj => upd_other _ _ _ _ (by omega)
    have pend := hi.unmarked b.count hi.ackLe
    refine ⟨by simp; have := hi.ackLe; omega, hi.marked, hi.unmarked, hi.relLe, hi.sweptLe,
      hi.nextLe, hi.undecided, hi.decided, ?_, ?_, ?_, ?_, ?_, ?_⟩
    · simp only [sumTo, upd_self]
      rw [sumTo_congr _ _ _ same, hi.deposited]
    · simp only [sumTo, creditedAmt, pend]
      rw [hi.creditedTotal]
      simp only [reduceCtorEq, ↓reduceIte, Nat.add_zero]
      exact sumTo_congr _ _ _ (fun j hj => by simp [creditedAmt, same j hj])
    · simp only [sumTo, refundedAmt, pend]
      rw [hi.refundedTotal]
      simp only [reduceCtorEq, ↓reduceIte, Nat.add_zero]
      exact sumTo_congr _ _ _ (fun j hj => by simp [refundedAmt, same j hj])
    · rw [hi.sweptTotal]
      exact sumTo_congr _ _ _ (fun j hj => by
        have := hi.sweptLe; have := hi.ackLe
        simp [creditedAmt, same j (by omega)])
    · rw [hi.cursorCredited]
      exact sumTo_congr _ _ _ (fun j hj => by
        have := hi.nextLe; have := hi.ackLe
        simp [creditedAmt, same j (by omega)])
    · rw [hi.booked]
      exact sumTo_congr _ _ _ (fun j hj => by
        have := hi.nextLe; have := hi.ackLe
        simp [seatAmt, same j (by omega)])
  | ack c =>
    simp only [step] at hs
    split at hs
    · rename_i hlt
      simp only [Option.some.injEq] at hs
      subst hs
      have pend := hi.unmarked b.ack (Nat.le_refl _)
      have same : ∀ j, j ≠ b.ack →
          upd b.mark b.ack (if c then .credited else .refundable) j = b.mark j :=
        fun j hj => upd_other _ _ _ _ hj
      have hnew : upd b.mark b.ack (if c then .credited else .refundable) b.ack ≠ .pending := by
        rw [upd_self]; cases c <;> simp
      refine ⟨by simp; omega, ?_, ?_, hi.relLe, by simp; have := hi.sweptLe; omega,
        by simp; have := hi.nextLe; omega, hi.undecided, ?_, hi.deposited, ?_, ?_, ?_, ?_, ?_⟩
      · intro j hj
        by_cases e : j = b.ack
        · subst e; exact hnew
        · simp only at hj ⊢; rw [same j e]; exact hi.marked j (by omega)
      · intro j hj
        simp only at hj ⊢
        rw [same j (by omega)]; exact hi.unmarked j (by omega)
      · intro j hj
        simp only at hj ⊢
        have := hi.nextLe
        rw [same j (by omega)]; exact hi.decided j hj
      · show b.creditedTotal + (if c then b.amount b.ack else 0) =
            sumTo (fun j => if upd b.mark b.ack (if c then Mark.credited else Mark.refundable) j =
              .credited then b.amount j else 0) b.count
        rw [hi.creditedTotal]
        have p := sumTo_point (creditedAmt b)
          (fun j => if upd b.mark b.ack (if c then Mark.credited else Mark.refundable) j =
            .credited then b.amount j else 0)
          b.count b.ack hlt (fun j hj => by simp [creditedAmt, same j hj])
        simp only [creditedAmt, pend, upd_self] at p
        cases c <;> simp at p ⊢ <;> omega
      · simp only
        rw [hi.refundedTotal]
        exact sumTo_congr _ _ _ (fun j hj => by
          by_cases e : j = b.ack
          · subst e; simp only [refundedAmt, upd_self, pend]; cases c <;> simp
          · simp [refundedAmt, same j e])
      · simp only
        rw [hi.sweptTotal]
        exact sumTo_congr _ _ _ (fun j hj => by
          have := hi.sweptLe
          simp [creditedAmt, same j (by omega)])
      · simp only
        rw [hi.cursorCredited]
        exact sumTo_congr _ _ _ (fun j hj => by
          have := hi.nextLe
          simp [creditedAmt, same j (by omega)])
      · simp only
        rw [hi.booked]
        rfl
    · simp at hs
  | sweep upto =>
    simp only [step] at hs
    split at hs
    · rename_i hc
      simp only [Option.some.injEq] at hs
      subst hs
      have m := sumTo_mono (creditedAmt b) b.swept upto (by omega)
      refine ⟨hi.ackLe, hi.marked, hi.unmarked, by simp; have := hi.relLe; omega, by simp; omega,
        hi.nextLe, hi.undecided, hi.decided, hi.deposited, hi.creditedTotal, hi.refundedTotal,
        ?_, hi.cursorCredited, hi.booked⟩
      show b.sweptTotal + (sumTo (creditedAmt b) upto - sumTo (creditedAmt b) b.swept) =
        sumTo (creditedAmt b) upto
      rw [hi.sweptTotal]
      omega
    · simp at hs
  | release r =>
    simp only [step] at hs
    split at hs
    · rename_i hc
      obtain ⟨h1, h2, h3⟩ := hc
      simp only [Option.some.injEq] at hs
      subst hs
      refine ⟨hi.ackLe, hi.marked, hi.unmarked, by simp; omega,
        by simp; have := hi.sweptLe; omega, hi.nextLe, hi.undecided, hi.decided, hi.deposited,
        hi.creditedTotal, hi.refundedTotal, ?_, hi.cursorCredited, hi.booked⟩
      simp only
      have e : creditedAmt { b with released := r, swept := max b.swept r } = creditedAmt b := rfl
      rw [e, hi.sweptTotal]
      rcases Nat.le_total r b.swept with hr | hr
      · rw [Nat.max_eq_left hr]
      · rw [Nat.max_eq_right hr]
        refine (sumTo_flat _ _ _ hr (fun j hj1 hj2 => ?_)).symm
        have := hi.relLe
        rcases allResolved_spec b r h3 j (by omega) hj2 with hres | ⟨_, hlt⟩
        · simp [creditedAmt, hres]
        · omega
    · simp at hs
  | refund j =>
    simp only [step] at hs
    split at hs
    · rename_i hm
      simp only [Option.some.injEq] at hs
      subst hs
      have hj : j < b.ack := by
        rcases Nat.lt_or_ge j b.ack with h | h
        · exact h
        · rw [hi.unmarked j h] at hm; simp at hm
      have same : ∀ k, k ≠ j → upd b.mark j .refunded k = b.mark k := fun k hk => upd_other _ _ _ _ hk
      have cs : ∀ k, (if upd b.mark j .refunded k = .credited then b.amount k else 0) =
          creditedAmt b k := by
        intro k
        by_cases e : k = j
        · subst e; simp [creditedAmt, upd_self, hm]
        · simp [creditedAmt, same k e]
      refine ⟨hi.ackLe, ?_, ?_, hi.relLe, hi.sweptLe, hi.nextLe, hi.undecided, ?_, hi.deposited,
        ?_, ?_, ?_, ?_, hi.booked⟩
      · intro k hk
        by_cases e : k = j
        · subst e; simp [upd_self]
        · simp only; rw [same k e]; exact hi.marked k hk
      · intro k hk
        simp only at hk ⊢
        rw [same k (by omega)]; exact hi.unmarked k hk
      · intro k hk
        simp only at hk ⊢
        by_cases e : k = j
        · subst e
          rw [upd_self]
          rcases hi.decided k hk with ⟨hc, _⟩ | ⟨_, hd⟩
          · rw [hm] at hc; simp at hc
          · exact Or.inr ⟨Or.inr rfl, hd⟩
        · rw [same k e]; exact hi.decided k hk
      · simp only; rw [hi.creditedTotal]; exact sumTo_congr _ _ _ (fun k _ => (cs k).symm)
      · show b.refundedTotal + b.amount j =
            sumTo (fun k => if upd b.mark j .refunded k = .refunded then b.amount k else 0) b.count
        rw [hi.refundedTotal]
        have p := sumTo_point (refundedAmt b)
          (fun k => if upd b.mark j .refunded k = .refunded then b.amount k else 0)
          b.count j (by have := hi.ackLe; omega) (fun k hk => by simp [refundedAmt, same k hk])
        simp [refundedAmt, upd_self, hm] at p
        omega
      · simp only; rw [hi.sweptTotal]; exact sumTo_congr _ _ _ (fun k _ => (cs k).symm)
      · simp only; rw [hi.cursorCredited]; exact sumTo_congr _ _ _ (fun k _ => (cs k).symm)
    · simp at hs
  | credit ok =>
    simp only [step] at hs
    by_cases hlt : b.next < b.ack
    · simp only [hlt, ↓reduceIte] at hs
      cases hm : b.mark b.next with
      | pending => simp [hm] at hs
      | credited =>
        cases ok with
        | false => simp [hm] at hs
        | true =>
          simp only [hm, ↓reduceIte, Option.some.injEq] at hs
          subst hs
          have := cursor_inv b .credited (b.amount b.next) hi hlt
            (Or.inl ⟨hm, Or.inl rfl⟩) (by simp [creditedAmt, hm])
          simpa using this
      | refundable =>
        simp only [hm, Option.some.injEq] at hs
        subst hs
        have := cursor_inv b .parked 0 hi hlt (Or.inr ⟨Or.inl hm, rfl⟩)
          (by simp [creditedAmt, hm])
        simpa using this
      | refunded =>
        simp only [hm, Option.some.injEq] at hs
        subst hs
        have := cursor_inv b .parked 0 hi hlt (Or.inr ⟨Or.inr hm, rfl⟩)
          (by simp [creditedAmt, hm])
        simpa using this
    · simp [hlt] at hs
  | skip ok =>
    simp only [step] at hs
    split at hs
    · rename_i hc
      obtain ⟨hlt, hm, _⟩ := hc
      simp only [Option.some.injEq] at hs
      subst hs
      have := cursor_inv b .skipped (b.amount b.next) hi hlt
        (Or.inl ⟨hm, Or.inr rfl⟩) (by simp [creditedAmt, hm])
      simpa using this
    · simp at hs

/-! ## Promises -/

def empty : Box :=
  { count := 0, amount := fun _ => 0, mark := fun _ => .pending, ack := 0, swept := 0,
    released := 0, deposited := 0, creditedTotal := 0, refundedTotal := 0, sweptTotal := 0,
    next := 0, disp := fun _ => .none, cursorCredited := 0, booked := 0 }

theorem empty_inv : Inv empty :=
  ⟨Nat.le_refl _, fun _ h => absurd h (Nat.not_lt_zero _), fun _ _ => rfl, Nat.le_refl _,
    Nat.le_refl _, Nat.le_refl _, fun _ _ => rfl, fun _ h => absurd h (Nat.not_lt_zero _), rfl,
    rfl, rfl, rfl, rfl, rfl⟩

/-- The box after a sequence of operations; a refused one changes nothing. -/
def run (b : Box) : List Op → Box
  | [] => b
  | o :: os => run ((step b o).getD b) os

theorem run_inv (b : Box) (os : List Op) (hi : Inv b) : Inv (run b os) := by
  induction os generalizing b with
  | nil => exact hi
  | cons o os ih =>
    apply ih
    cases h : step b o with
    | none => exact hi
    | some b' => exact step_inv b b' o hi h

/-- A mark, once given, never changes, except refundable to refunded. -/
theorem marks_stable (b b' : Box) (o : Op) (j : Nat) (hi : Inv b) (hs : step b o = some b')
    (hj : b.mark j ≠ .pending) :
    b'.mark j = b.mark j ∨ (b.mark j = .refundable ∧ b'.mark j = .refunded) := by
  have hlt : j < b.ack := by
    rcases Nat.lt_or_ge j b.ack with h | h
    · exact h
    · exact absurd (hi.unmarked j h) hj
  cases o <;> simp only [step] at hs <;> (repeat' split at hs) <;>
    first
    | (subst hs; left; rfl)
    | (simp only [Option.some.injEq] at hs; subst hs; left; rfl)
    | (simp at hs; done)
    | (simp only [Option.some.injEq] at hs; subst hs; left
       exact upd_other _ _ _ _ (by omega))
    | (rename_i j' hm
       simp only [Option.some.injEq] at hs; subst hs
       by_cases e : j = j'
       · subst e; right; exact ⟨hm, upd_self _ _ _⟩
       · left; exact upd_other _ _ _ _ e)

/-- A cursor decision is never changed, nor taken back. -/
theorem disp_stable (b b' : Box) (o : Op) (j : Nat) (hs : step b o = some b') (hj : j < b.next) :
    b'.disp j = b.disp j ∧ j < b'.next := by
  cases o <;> simp only [step] at hs <;> (repeat' split at hs) <;>
    first
    | (subst hs; exact ⟨rfl, hj⟩)
    | (simp only [Option.some.injEq] at hs; subst hs; exact ⟨rfl, hj⟩)
    | (simp at hs; done)
    | (simp only [Option.some.injEq] at hs; subst hs
       exact ⟨upd_other _ _ _ _ (by omega), by simp only; omega⟩)

/-- A record credited to a seat or skipped into custody is bound for credit: never
refundable, so never refunded. -/
theorem credited_never_refunded (b : Box) (j : Nat) (hi : Inv b)
    (hd : b.disp j = .credited ∨ b.disp j = .skipped) : b.mark j = .credited := by
  rcases Nat.lt_or_ge j b.next with h | h
  · rcases hi.decided j h with ⟨hm, _⟩ | ⟨_, hp⟩
    · exact hm
    · rcases hd with hd | hd <;> rw [hd] at hp <;> simp at hp
  · rw [hi.undecided j h] at hd; simp at hd

/-- A parked record is never credited to a seat. -/
theorem parked_not_credited (b : Box) (j : Nat) (hi : Inv b) (hd : b.disp j = .parked) :
    b.mark j = .refundable ∨ b.mark j = .refunded := by
  rcases Nat.lt_or_ge j b.next with h | h
  · rcases hi.decided j h with ⟨_, hc⟩ | ⟨hm, _⟩
    · rcases hc with hc | hc <;> rw [hc] at hd <;> simp at hd
    · exact hm
  · rw [hi.undecided j h] at hd; simp at hd

/-- What the base chain swept and refunded together never exceeds what was deposited. -/
theorem paid_le_deposited (b : Box) (hi : Inv b) : b.sweptTotal + b.refundedTotal ≤ b.deposited := by
  rw [hi.sweptTotal, hi.refundedTotal, hi.deposited]
  have m := sumTo_mono (creditedAmt b) b.swept b.count (by have := hi.sweptLe; have := hi.ackLe; omega)
  have p : sumTo (fun j => creditedAmt b j + refundedAmt b j) b.count ≤ sumTo b.amount b.count :=
    sumTo_le _ _ _ (fun j _ => by
      unfold creditedAmt refundedAmt
      cases b.mark j <;> simp)
  rw [sumTo_add] at p
  omega

/-- The base chain never swept more than it marked for credit. -/
theorem swept_le_credited (b : Box) (hi : Inv b) : b.sweptTotal ≤ b.creditedTotal := by
  rw [hi.sweptTotal, hi.creditedTotal]
  exact sumTo_mono _ _ _ (by have := hi.sweptLe; have := hi.ackLe; omega)

/-- The cursor never passes more than the base chain marked for credit. -/
theorem cursor_le_base (b : Box) (hi : Inv b) : b.cursorCredited ≤ b.creditedTotal := by
  rw [hi.cursorCredited, hi.creditedTotal]
  exact sumTo_mono _ _ _ (by have := hi.nextLe; have := hi.ackLe; omega)

/-- What is booked to seats is part of what the cursor passed bound for credit. -/
theorem booked_le_cursor (b : Box) (hi : Inv b) : b.booked ≤ b.cursorCredited := by
  rw [hi.booked, hi.cursorCredited]
  exact sumTo_le _ _ _ (fun j hj => by
    unfold seatAmt creditedAmt
    by_cases hd : b.disp j = .credited
    · rw [credited_never_refunded b j hi (Or.inl hd)]; simp [hd]
    · simp [hd])

/-- `booked` is exactly the sum of the records credited to seats. -/
theorem booked_eq (b : Box) (hi : Inv b) :
    b.booked = sumTo (fun j => if b.disp j = .credited then b.amount j else 0) b.next :=
  hi.booked

end NoirWire.Inbox
