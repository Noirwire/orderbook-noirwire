import NoirWire.Loss

/-!
# Principal and the profit wait: the promises

Every reachable state keeps `Inv` (`reachable_inv`): each row's `settledAt` and publish
time are not in the future, a marked row's mark may not act, a wound-down row is open and
unmarked, a closed seat holds no principal and no spot, and each seat's owner has
taken out, plus the principal and spot it still holds, no more than it paid in plus the
profit released to it. From it:

- while profit waits, a seat can withdraw no more than its principal
  (`limit_waiting_le_principal`, `withdraw_waiting_le_principal`), nothing moves from
  collateral to spot (`moveOut_refused_while_waiting`), and `limit` is exactly the largest
  withdrawal the checks pass (`withdrawOk_iff`);
- what an owner takes out never exceeds what it paid in plus the profit it held at a moment
  when nothing waited (`withdrawn_le_paid_and_released`), which only such a moment raises
  (`released_frozen_while_waiting`);
- a seat given back has no principal, and its next owner starts with none
  (`giveBack_no_principal`, `closed_no_principal`, `retake_no_principal`,
  `retake_waiting_limit`);
- a takeover is never refused, whatever the state of the markets it names, and it and a
  settlement mark every one of them whose mark may not act and that is not wound down,
  whether closed, paused, unhealthy or stale (`takeover_marks`, `settle_marks`); a mark is
  set only on such a market (`debt_marked_unpriced`), never on one whose mark may act or
  that is wound down (`markDebts_spares`); it makes profit wait (`marked_waits`), and is
  cleared only by a write after which its mark may act or by the start of its wind-down,
  and the write stamps the moment (`step_clears_debt`), from which profit waits its full
  wait (`wait_runs_from_clear`);
- no mark coexists with a mark that may act or a wound-down market (`live_no_debt`,
  `wound_no_debt`), so a mark is always clearable (`debt_clearable`) and never survives a
  run in which its market's mark keeps coming back able to act or it winds down
  (`debt_not_forever`).
-/

namespace NoirWire.Loss

/-! ## Rows -/

structure RowOk (now : Nat) (r : Row) : Prop where
  settled : r.settledAt ≤ now
  published : r.published ≤ now
  debt : r.debt = true → r.mayAct now = false
  wound : r.wound = true → r.closed = false ∧ r.debt = false

/-- What a write must give a row for the stamped row to keep `RowOk`. -/
structure Shape (now : Nat) (r : Row) : Prop where
  published : r.published ≤ now
  wound : r.wound = true → r.closed = false ∧ r.debt = false

theorem stamped_debt (r s : Row) (now : Nat) :
    (stamped r s now).debt = decide (r.debt = true ∧ r.mayAct now = false) :=
  rfl

theorem stamped_settled (r s : Row) (now : Nat) :
    (stamped r s now).settledAt = now ∨ (stamped r s now).settledAt = s.settledAt := by
  unfold stamped
  dsimp only
  split
  · exact Or.inl rfl
  · exact Or.inr rfl

theorem stamped_settled_of (r s : Row) (now : Nat) (h : s.unsettled = true) :
    (stamped r s now).settledAt = now := by
  unfold stamped
  dsimp only
  rw [ite_eq_left (Or.inl h)]

theorem stamped_mayAct (r s : Row) (now t : Nat) : (stamped r s now).mayAct t = r.mayAct t := rfl

theorem stamped_ok {now : Nat} {r s : Row} (hs : s.settledAt ≤ now) (h : Shape now r) :
    RowOk now (stamped r s now) where
  settled := by
    rcases stamped_settled r s now with e | e <;> rw [e] <;> omega
  published := h.published
  debt := by
    intro hd
    rw [stamped_debt] at hd
    rw [stamped_mayAct]
    exact (of_decide_eq_true hd).2
  wound := by
    intro hp
    have := h.wound hp
    refine ⟨this.1, ?_⟩
    rw [stamped_debt]
    simp [this.2]

theorem fresh_later {r : Row} {now d : Nat} (hp : r.published ≤ now) (hf : r.fresh now = false) :
    r.fresh (now + d) = false := by
  unfold Row.fresh at *
  rw [decide_eq_false_iff_not] at *
  intro ⟨h1, h2, _, h4⟩
  exact hf ⟨h1, h2, hp, by omega⟩

/-- A mark that may not act stays unable to act as time passes, until a write. -/
theorem mayAct_later {r : Row} {now d : Nat} (hp : r.published ≤ now) (ha : r.mayAct now = false) :
    r.mayAct (now + d) = false := by
  unfold Row.mayAct at *
  rw [decide_eq_false_iff_not] at *
  intro ⟨h1, h2, h3, h4, h5⟩
  cases e : r.fresh now
  · rw [fresh_later hp e] at h5; cases h5
  · exact ha ⟨h1, h2, h3, h4, e⟩

theorem rowOk_later {r : Row} {now : Nat} (h : RowOk now r) (d : Nat) : RowOk (now + d) r where
  settled := by have := h.settled; omega
  published := by have := h.published; omega
  debt := fun hd => mayAct_later h.published (h.debt hd)
  wound := h.wound

def RowsOk (st : State) : Prop := ∀ m, RowOk st.now (st.row m)

/-! ## Writes -/

theorem upd_eq {α : Type} (f : Nat → α) (i : Nat) (v : α) : upd f i v i = v := by
  simp [upd]

theorem upd_ne {α : Type} (f : Nat → α) {i j : Nat} (v : α) (h : j ≠ i) : upd f i v j = f j := by
  simp [upd, h]

theorem writeRow_now (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).now = st.now := by
  unfold writeRow; split <;> rfl

theorem writeRow_wait (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).wait = st.wait := by
  unfold writeRow; split <;> rfl

theorem writeRow_nS (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).nS = st.nS := by
  unfold writeRow; split <;> rfl

theorem writeRow_nM (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).nM = st.nM := by
  unfold writeRow; split <;> rfl

theorem writeRow_seat (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).seat = st.seat := by
  unfold writeRow; split <;> rfl

theorem writeRow_free (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).free = st.free := by
  unfold writeRow; split <;> rfl

theorem writeRow_ne (st : State) {m k : Nat} (f : Row → Row) (h : k ≠ m) :
    (writeRow st m f).row k = st.row k := by
  unfold writeRow; split
  · rfl
  · exact upd_ne _ _ h

theorem writeRow_eq (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).row m =
      if f (st.row m) = st.row m then st.row m else stamped (f (st.row m)) (st.row m) st.now := by
  unfold writeRow; split
  · rfl
  · exact upd_eq _ _ _

/-- The written row is `f` of the old one up to its mark and `settledAt`. -/
structure Like (r r' : Row) : Prop where
  mark : r'.mark = r.mark
  published : r'.published = r.published
  maxAge : r'.maxAge = r.maxAge
  imBps : r'.imBps = r.imBps
  health : r'.health = r.health
  shortfall : r'.shortfall = r.shortfall
  closed : r'.closed = r.closed
  halted : r'.halted = r.halted
  wound : r'.wound = r.wound

theorem Like.fresh {r r' : Row} (h : Like r r') (t : Nat) : r'.fresh t = r.fresh t := by
  unfold Row.fresh; rw [h.mark, h.health, h.published, h.maxAge]

theorem Like.mayAct {r r' : Row} (h : Like r r') (t : Nat) : r'.mayAct t = r.mayAct t := by
  unfold Row.mayAct; rw [h.closed, h.halted, h.wound, h.health, h.fresh]

theorem writeRow_like (st : State) (m : Nat) (f : Row → Row) :
    Like (f (st.row m)) ((writeRow st m f).row m) := by
  rw [writeRow_eq]
  split
  · rename_i e; rw [e]; exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  · exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem writeRow_rowsOk {st : State} {m : Nat} {f : Row → Row} (h : RowsOk st)
    (hf : Shape st.now (f (st.row m))) : RowsOk (writeRow st m f) := by
  intro k
  rw [writeRow_now]
  by_cases hk : k = m
  · subst hk
    rw [writeRow_eq]
    split
    · exact h k
    · exact stamped_ok (h k).settled hf
  · rw [writeRow_ne _ _ hk]; exact h k

theorem writeRow_settled {st : State} {m : Nat} (f : Row → Row) (h : RowsOk st) (k : Nat) :
    (st.row k).settledAt ≤ ((writeRow st m f).row k).settledAt := by
  by_cases hk : k = m
  · subst hk
    rw [writeRow_eq]
    split
    · exact Nat.le_refl _
    · rcases stamped_settled (f (st.row k)) (st.row k) st.now with e | e <;> rw [e]
      · exact (h k).settled
      · exact Nat.le_refl _
  · rw [writeRow_ne _ _ hk]; exact Nat.le_refl _

/-- A write that keeps every mark clears one only at a row whose mark may act, and stamps
the moment. -/
theorem writeRow_clear {st : State} {m k : Nat} {f : Row → Row}
    (hk : ∀ r, r.debt = true → (f r).debt = true) (hd : (st.row k).debt = true)
    (hd' : ((writeRow st m f).row k).debt = false) :
    k = m ∧ ((writeRow st m f).row k).mayAct st.now = true ∧
      ((writeRow st m f).row k).settledAt = st.now := by
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq] at *
    split at hd'
    · rw [hd] at hd'; cases hd'
    · rename_i hne
      rw [ite_eq_right hne]
      rw [stamped_debt] at hd'
      have hd' := of_decide_eq_false hd'
      have hfd := hk _ hd
      refine ⟨rfl, ?_, ?_⟩
      · rw [stamped_mayAct]
        cases e : (f (st.row k)).mayAct st.now
        · exact absurd ⟨hfd, e⟩ hd'
        · rfl
      · apply stamped_settled_of
        unfold Row.unsettled
        exact decide_eq_true (Or.inr (Or.inr hd))
  · rw [writeRow_ne _ _ hkm, hd] at hd'; cases hd'

theorem markDebts_fields (st : State) (ms : List Nat) :
    (markDebts st ms).now = st.now ∧ (markDebts st ms).wait = st.wait ∧
      (markDebts st ms).nS = st.nS ∧ (markDebts st ms).nM = st.nM ∧
      (markDebts st ms).seat = st.seat := by
  induction ms generalizing st with
  | nil => exact ⟨rfl, rfl, rfl, rfl, rfl⟩
  | cons m ms ih =>
    unfold markDebts
    obtain ⟨h1, h2, h3, h4, h5⟩ := ih (if m < st.nM ∧ (st.row m).wound = false ∧
        (st.row m).mayAct st.now = false then
      writeRow st m (fun r => { r with debt := true }) else st)
    rw [h1, h2, h3, h4, h5]
    split
    · exact ⟨writeRow_now .., writeRow_wait .., writeRow_nS .., writeRow_nM .., writeRow_seat ..⟩
    · exact ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem markDebts_rowsOk {st : State} (ms : List Nat) (h : RowsOk st) :
    RowsOk (markDebts st ms) := by
  induction ms generalizing st with
  | nil => exact h
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      apply writeRow_rowsOk h
      exact ⟨(h m).published, fun hp => by
        have : (st.row m).wound = true := hp
        rw [hc.2.1] at this; cases this⟩
    · exact h

theorem markDebts_settled {st : State} (ms : List Nat) (h : RowsOk st) (k : Nat) :
    (st.row k).settledAt ≤ ((markDebts st ms).row k).settledAt := by
  induction ms generalizing st with
  | nil => exact Nat.le_refl _
  | cons m ms ih =>
    unfold markDebts
    split
    · exact Nat.le_trans (writeRow_settled _ h k)
        (ih (writeRow_rowsOk h ⟨(h m).published, fun hp => by
          rename_i hc
          have : (st.row m).wound = true := hp
          rw [hc.2.1] at this; cases this⟩))
    · exact ih h

/-- `markDebts` never clears a mark. -/
theorem markDebts_keeps {st : State} (ms : List Nat) {k : Nat} (hd : (st.row k).debt = true) :
    ((markDebts st ms).row k).debt = true := by
  induction ms generalizing st with
  | nil => exact hd
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      by_cases hkm : k = m
      · subst hkm
        rw [writeRow_eq]
        split
        · exact hd
        · rw [stamped_debt]
          exact decide_eq_true ⟨rfl, hc.2.2⟩
      · rw [writeRow_ne _ _ hkm]; exact hd
    · exact hd

/-- `markDebts` leaves a row whose mark may act, or that is wound down, as it was. -/
theorem markDebts_spares {st : State} (ms : List Nat) {k : Nat}
    (hc : (st.row k).wound = true ∨ (st.row k).mayAct st.now = true) :
    (markDebts st ms).row k = st.row k := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    split
    · rename_i hm
      have hkm : k ≠ m := by
        intro e; subst e
        rcases hc with e | e
        · rw [hm.2.1] at e; cases e
        · rw [hm.2.2] at e; cases e
      rw [ih (by rw [writeRow_ne _ _ hkm, writeRow_now]; exact hc), writeRow_ne _ _ hkm]
    · exact ih hc

/-- `markDebts` marks only a row whose mark may not act and that is not wound down. -/
theorem markDebts_marks_unpriced {st : State} (ms : List Nat) {k : Nat}
    (hd : (st.row k).debt = false) (hd' : ((markDebts st ms).row k).debt = true) :
    (st.row k).wound = false ∧ (st.row k).mayAct st.now = false := by
  cases hw : (st.row k).wound
  · cases ha : (st.row k).mayAct st.now
    · exact ⟨rfl, rfl⟩
    · rw [markDebts_spares ms (Or.inr ha), hd] at hd'; cases hd'
  · rw [markDebts_spares ms (Or.inl hw), hd] at hd'; cases hd'

/-- `markDebts` marks every row named whose mark may not act and that is not wound down,
whatever else its state. -/
theorem markDebts_marks {st : State} {ms : List Nat} {k : Nat} (hm : k ∈ ms) (hn : k < st.nM)
    (hw : (st.row k).wound = false) (ha : (st.row k).mayAct st.now = false) :
    ((markDebts st ms).row k).debt = true := by
  induction ms generalizing st with
  | nil => cases hm
  | cons m ms ih =>
    unfold markDebts
    by_cases hkm : k = m
    · subst hkm
      rw [ite_eq_left ⟨hn, hw, ha⟩]
      apply markDebts_keeps
      rw [writeRow_eq]
      split
      · rename_i e
        rw [← e]
      · rw [stamped_debt]
        exact decide_eq_true ⟨rfl, ha⟩
    · have hm' : k ∈ ms := by
        cases hm with
        | head => exact absurd rfl hkm
        | tail _ h => exact h
      split
      · exact ih hm' (by rw [writeRow_nM]; exact hn) (by rw [writeRow_ne _ _ hkm]; exact hw)
          (by rw [writeRow_ne _ _ hkm, writeRow_now]; exact ha)
      · exact ih hm' hn hw ha

/-! ## Seats -/

/-- What the owner took out, with the principal and spot it still holds, is covered by what
it paid in and the profit released to it. -/
def Ledger (x : Seat) : Prop :=
  (x.withdrawn : Int) + x.principal + x.spot ≤ x.paidIn + x.released

def ClosedOk (x : Seat) : Prop := x.isOpen = false → x.principal = 0 ∧ x.spot = 0

structure Inv (st : State) : Prop where
  rows : RowsOk st
  closed : ∀ s, ClosedOk (st.seat s)
  ledger : ∀ s, Ledger (st.seat s)
  wait : MIN_WAIT ≤ st.wait

/-- Before `observe`: a seat's ledger holds, or nothing waits and the seat's wealth covers
its principal and spot, which `observe` then releases. -/
def Pending (st : State) (x : Seat) : Prop :=
  Ledger x ∨ (waiting st = false ∧ (x.principal : Int) + x.spot ≤ wealth st x)

structure Inv0 (st : State) : Prop where
  rows : RowsOk st
  closed : ∀ s, ClosedOk (st.seat s)
  ledger : ∀ s, Pending st (st.seat s)
  wait : MIN_WAIT ≤ st.wait

theorem Inv.inv0 {st : State} (h : Inv st) : Inv0 st :=
  ⟨h.rows, h.closed, fun s => Or.inl (h.ledger s), h.wait⟩

theorem observe_row (st : State) : (observe st).row = st.row := by
  unfold observe; split <;> rfl

theorem observe_now (st : State) : (observe st).now = st.now := by
  unfold observe; split <;> rfl

theorem observe_wait (st : State) : (observe st).wait = st.wait := by
  unfold observe; split <;> rfl

theorem observe_nM (st : State) : (observe st).nM = st.nM := by
  unfold observe; split <;> rfl

theorem observe_nS (st : State) : (observe st).nS = st.nS := by
  unfold observe; split <;> rfl

theorem observe_free (st : State) : (observe st).free = st.free := by
  unfold observe; split <;> rfl

theorem waiting_eq {st st' : State} (hr : st'.row = st.row) (hn : st'.now = st.now)
    (hm : st'.nM = st.nM) (hw : st'.wait = st.wait) : waiting st' = waiting st := by
  unfold waiting; rw [hr, hn, hm, hw]

theorem observe_waiting (st : State) : waiting (observe st) = waiting st :=
  waiting_eq (observe_row st) (observe_now st) (observe_nM st) (observe_wait st)

theorem observe_inv {st : State} (h : Inv0 st) : Inv (observe st) := by
  unfold observe
  split
  · rename_i hw
    refine ⟨h.rows, h.closed, fun s => ?_, h.wait⟩
    rcases h.ledger s with hl | ⟨hw', _⟩
    · exact hl
    · rw [hw] at hw'; cases hw'
  · refine ⟨h.rows, fun s => h.closed s, fun s => ?_, h.wait⟩
    show Ledger ((st.seat s).observed _)
    unfold Ledger Seat.observed
    dsimp only
    rcases h.ledger s with hl | ⟨_, hp⟩
    · unfold Ledger at hl; omega
    · omega

theorem setSeat_eq (st : State) (s : Nat) (x : Seat) : (setSeat st s x).seat s = x := upd_eq _ _ _

theorem setSeat_ne (st : State) {s k : Nat} (x : Seat) (h : k ≠ s) :
    (setSeat st s x).seat k = st.seat k := upd_ne _ _ h

theorem req_nonneg (st : State) (x : Seat) : 0 ≤ req st x := by
  unfold req; split <;> omega

theorem seat_inv0 {st : State} {s : Nat} {x : Seat} (h : Inv st) (hcl : ClosedOk x)
    (hp : Pending (setSeat st s x) x) : Inv0 (setSeat st s x) where
  rows := h.rows
  closed := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hcl
    · rw [setSeat_ne _ _ hk]; exact h.closed k
  ledger := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hp
    · rw [setSeat_ne _ _ hk]; exact Or.inl (h.ledger k)
  wait := h.wait

theorem seat_inv {st : State} {s : Nat} {x : Seat} (h : Inv st) (hcl : ClosedOk x)
    (hl : Ledger x) : Inv (setSeat st s x) where
  rows := h.rows
  closed := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hcl
    · rw [setSeat_ne _ _ hk]; exact h.closed k
  ledger := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hl
    · rw [setSeat_ne _ _ hk]; exact h.ledger k
  wait := h.wait

theorem rows_inv {st st' : State} (h : Inv st) (hr : RowsOk st') (hs : st'.seat = st.seat)
    (hw : st'.wait = st.wait) : Inv st' where
  rows := hr
  closed := fun k => by rw [hs]; exact h.closed k
  ledger := fun k => by rw [hs]; exact h.ledger k
  wait := by rw [hw]; exact h.wait

theorem open_closedOk {x : Seat} (h : x.isOpen = true) : ClosedOk x := by
  intro h'; rw [h] at h'; cases h'

theorem traded_fields (x : Seat) (m : Nat) (q : Int) (p : Nat) :
    (traded x m q p).isOpen = x.isOpen ∧ (traded x m q p).principal = x.principal ∧
      (traded x m q p).spot = x.spot ∧ (traded x m q p).paidIn = x.paidIn ∧
      (traded x m q p).withdrawn = x.withdrawn ∧ (traded x m q p).released = x.released := by
  unfold traded; split <;> exact ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩

/-- A write of a row through `f` keeps `Inv` when `f` gives the row a `Shape`. -/
theorem writeRow_inv {st : State} {m : Nat} {f : Row → Row} (h : Inv st)
    (hf : Shape st.now (f (st.row m))) : Inv (writeRow st m f) :=
  rows_inv h (writeRow_rowsOk h.rows hf) (writeRow_seat ..) (writeRow_wait ..)

theorem markDebts_inv {st : State} (ms : List Nat) (h : Inv st) : Inv (markDebts st ms) :=
  rows_inv h (markDebts_rowsOk ms h.rows) (markDebts_fields st ms).2.2.2.2
    (markDebts_fields st ms).2.1

theorem shape_kept {now : Nat} {r : Row} (h : RowOk now r) (f : Row → Row)
    (hp : (f r).published = r.published) (hpa : (f r).wound = r.wound)
    (hc : (f r).closed = r.closed) (hd : (f r).debt = r.debt) : Shape now (f r) :=
  ⟨by rw [hp]; exact h.published, fun e => by
    rw [hpa] at e; rw [hc, hd]; exact h.wound e⟩

theorem shape_unwound {now : Nat} {r : Row} (hp : r.published ≤ now) (hu : r.wound = false) :
    Shape now r :=
  ⟨hp, fun e => by rw [hu] at e; cases e⟩

theorem shape_health {now : Nat} {r : Row} (h : RowOk now r) (hh : Health) :
    Shape now { r with health := hh } :=
  ⟨h.published, fun e => h.wound e⟩

theorem inv_free {st : State} (h : Inv st) (l : List Nat) : Inv { st with free := l } :=
  ⟨h.rows, h.closed, h.ledger, h.wait⟩

theorem core_inv0 {st st1 : State} {op : Op} (h : Inv st) (hc : core st op = some st1) :
    Inv0 st1 := by
  cases op with
  | deposit s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).paid a) hg.2.1) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.paid, afterDeposit]
      omega
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).paidSpot a) hg.2.1) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.paidSpot]
      omega
    · cases hc
  | withdraw s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨ha, ho, hcap, _, hm1, hm2⟩ := hg.2
      refine seat_inv0 h (open_closedOk (x := (st.seat s).took a) ho) ?_
      have hl := h.ledger s
      unfold Ledger at hl
      by_cases hle : a ≤ cap (st.seat s)
      · left
        unfold Ledger cap at *
        simp only [Seat.took, afterWithdrawal]
        omega
      · right
        have hw : waiting st = false := by
          cases e : waiting st
          · rfl
          · exact absurd (hcap e) hle
        refine ⟨hw, ?_⟩
        have hr := req_nonneg st (st.seat s)
        show ((afterWithdrawal (st.seat s).principal (st.seat s).collateral a : Nat) : Int) +
            (st.seat s).spot ≤ ((st.seat s).collateral - a) + value st (st.seat s) + (st.seat s).spot
        unfold cap at hle
        unfold afterWithdrawal
        omega
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨_, ho, _, hs⟩ := hg.2
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).tookSpot a) ho) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.tookSpot]
      omega
    · cases hc
  | moveOut s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨ha, ho, hw, _, hm1, hm2⟩ := hg.2
      refine seat_inv0 h (open_closedOk (x := (st.seat s).movedOut a) ho) ?_
      have hl := h.ledger s
      unfold Ledger at hl
      by_cases hle : a ≤ cap (st.seat s)
      · left
        unfold Ledger cap at *
        simp only [Seat.movedOut, afterWithdrawal]
        omega
      · right
        refine ⟨hw, ?_⟩
        have hr := req_nonneg st (st.seat s)
        show ((afterWithdrawal (st.seat s).principal (st.seat s).collateral a : Nat) : Int) +
            ((st.seat s).spot + a : Nat) ≤
              ((st.seat s).collateral - a) + value st (st.seat s) + ((st.seat s).spot + a : Nat)
        unfold cap at hle
        unfold afterWithdrawal
        omega
    · cases hc
  | moveIn s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨_, ho, _, hs⟩ := hg.2
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).movedIn a) ho) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.movedIn, afterDeposit]
      omega
    · cases hc
  | gain s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (seat_inv (x := (st.seat s).credited a) h (open_closedOk hg.2) (h.ledger s)).inv0
    · cases hc
  | lose s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (seat_inv (x := (st.seat s).credited (-(a : Int))) h (open_closedOk hg.2)
        (h.ledger s)).inv0
    · cases hc
  | trade s m q p =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨e1, e2, e3, e4, e5, e6⟩ := traded_fields (st.seat s) m q p
      refine Inv.inv0 (seat_inv (x := traded (st.seat s) m q p) h ?_ ?_)
      · intro e; rw [e1] at e; rw [e2, e3]; exact h.closed s e
      · have := h.ledger s
        unfold Ledger at *
        rw [e2, e3, e4, e5, e6]
        exact this
    · cases hc
  | giveBack s =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      have hl := h.ledger s
      unfold Ledger at hl
      exact (inv_free (seat_inv (s := s) (x := (st.seat s).givenBack) h
        (fun _ => ⟨rfl, hg.2.2.2.1⟩)
        (by unfold Ledger Seat.givenBack; dsimp only; omega)) _).inv0
    · cases hc
  | retake =>
    simp only [core] at hc
    split at hc
    · cases hc
    · rename_i hd rest _
      split at hc
      · rename_i ho
        cases hc
        have hz := h.closed hd ho
        exact (inv_free (seat_inv (s := hd) (x := (st.seat hd).retaken) h (fun e => by cases e)
          (by unfold Ledger Seat.retaken; dsimp only; rw [hz.1, hz.2]; omega)) _).inv0
      · cases hc
  | tick d =>
    simp only [core] at hc
    cases hc
    exact ⟨fun m => rowOk_later (h.rows m) d, h.closed, fun s => Or.inl (h.ledger s), h.wait⟩
  | closeMarket m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (h.rows m).published hg.2)).inv0
    · cases hc
  | openMarket m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (h.rows m).published hg.2)).inv0
    · cases hc
  | halt m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (h.rows m).published hg.2)).inv0
    · cases hc
  | resume m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (h.rows m).published hg.2)).inv0
    · cases hc
  | price m x =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (Nat.le_refl _) hg.2.1)).inv0
    · cases hc
  | health m hh =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h (shape_unwound (h.rows m).published hg.2)).inv0
    · cases hc
  | record m x =>
    simp only [core] at hc
    split at hc
    · cases hc
      exact (writeRow_inv h (shape_kept (h.rows m) _ rfl rfl rfl rfl)).inv0
    · cases hc
  | takeover ms =>
    simp only [core] at hc
    cases hc
    exact (markDebts_inv ms h).inv0
  | windDown m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h ⟨(h.rows m).published, fun _ => ⟨hg.2.2, rfl⟩⟩).inv0
    · cases hc
  | settle s ms =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      have h1 := seat_inv (s := s) (x := (st.seat s).closedOut (value st (st.seat s))) h
        (open_closedOk hg.2.1) (h.ledger s)
      apply Inv.inv0
      apply markDebts_inv
      apply writeRow_inv h1
      exact shape_health (h1.rows _) _
    · cases hc

theorem step_inv {st st' : State} {op : Op} (h : Inv st) (hs : step st op = some st') :
    Inv st' := by
  unfold step at hs
  cases hc : core st op with
  | none => rw [hc] at hs; cases hs
  | some st1 =>
    rw [hc] at hs
    cases hs
    exact observe_inv (core_inv0 h hc)

theorem init_inv (nS nM setting now : Nat) (cfg : Nat → MarketConfig) :
    Inv (init nS nM setting now cfg) where
  rows := fun _ => ⟨Nat.zero_le _, Nat.le_refl _, (fun e => by simp [init, initRow] at e),
    (fun e => by simp [init, initRow] at e)⟩
  closed := fun _ e => by cases e
  ledger := fun _ => by unfold Ledger; simp [init, Seat.blank]
  wait := Nat.le_max_right _ _

theorem reachable_inv {st : State} (h : Reachable st) : Inv st := by
  induction h with
  | init nS nM setting now cfg => exact init_inv nS nM setting now cfg
  | step op _ hs ih => exact step_inv ih hs

theorem step_core {st st' : State} {op : Op} (h : step st op = some st') :
    ∃ st1, core st op = some st1 ∧ st' = observe st1 := by
  unfold step at h
  cases hc : core st op with
  | none => rw [hc] at h; cases h
  | some st1 => rw [hc] at h; cases h; exact ⟨st1, rfl, rfl⟩

theorem observe_seat (st : State) (i : Nat) :
    ((observe st).seat i).isOpen = (st.seat i).isOpen ∧
      ((observe st).seat i).principal = (st.seat i).principal ∧
      ((observe st).seat i).collateral = (st.seat i).collateral ∧
      ((observe st).seat i).spot = (st.seat i).spot ∧
      ((observe st).seat i).paidIn = (st.seat i).paidIn ∧
      ((observe st).seat i).withdrawn = (st.seat i).withdrawn := by
  unfold observe; split <;> exact ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem observe_isOpen (st : State) (i : Nat) :
    ((observe st).seat i).isOpen = (st.seat i).isOpen := (observe_seat st i).1

theorem observe_principal (st : State) (i : Nat) :
    ((observe st).seat i).principal = (st.seat i).principal := (observe_seat st i).2.1

theorem observe_paidIn (st : State) (i : Nat) :
    ((observe st).seat i).paidIn = (st.seat i).paidIn := (observe_seat st i).2.2.2.2.1

theorem observe_withdrawn (st : State) (i : Nat) :
    ((observe st).seat i).withdrawn = (st.seat i).withdrawn := (observe_seat st i).2.2.2.2.2

/-! ## 1. What a seat can withdraw while profit waits -/

/-- While profit waits, the largest withdrawal is at most the principal. -/
theorem limit_waiting_le_principal (st : State) (s : Nat) (hw : waiting st = true) :
    limit st s ≤ (st.seat s).principal := by
  unfold limit
  dsimp only
  split
  · first
      | (unfold cap; omega)
      | (rw [ite_eq_left hw]; unfold cap; omega)
  · exact Nat.zero_le _

/-- `limit` is exactly the largest collateral withdrawal the checks pass. -/
theorem withdrawOk_iff (st : State) (s a : Nat) :
    withdrawOk st s a ↔ 0 < a ∧ a ≤ limit st s := by
  unfold withdrawOk limit marginOk marginFree cap
  dsimp only
  constructor
  · rintro ⟨ha, ho, hcap, hv, hm1, hm2⟩
    refine ⟨ha, ?_⟩
    rw [ite_eq_left ⟨ho, hv⟩]
    cases hw : waiting st
    · rw [ite_eq_right (by simp)]; omega
    · have := hcap hw; rw [ite_eq_left rfl]; omega
  · rintro ⟨ha, hl⟩
    by_cases hc : (st.seat s).isOpen = true ∧ valued st (st.seat s) = true
    · rw [ite_eq_left hc] at hl
      refine ⟨ha, hc.1, ?_, hc.2, ?_⟩
      · intro hw; rw [ite_eq_left hw] at hl; omega
      · cases hw : waiting st
        · rw [hw, ite_eq_right (by simp)] at hl; omega
        · rw [hw, ite_eq_left rfl] at hl; omega
    · rw [ite_eq_right hc] at hl; omega

/-- A collateral withdrawal made while profit waits is at most the seat's principal. -/
theorem withdraw_waiting_le_principal {st st' : State} {s a : Nat}
    (h : step st (.withdraw s a) = some st') (hw : waiting st = true) :
    a ≤ (st.seat s).principal := by
  obtain ⟨st1, hc, _⟩ := step_core h
  simp only [core] at hc
  split at hc
  · rename_i hg
    have := hg.2.2.2.1 hw
    unfold cap at this; omega
  · cases hc

/-! ## 2. What leaves never exceeds what was paid in and profit that finished waiting -/

/-- Over any run, what a seat's owner has taken out of custody, by collateral or spot
withdrawals, never exceeds what it paid in plus `released`, the most profit it held at a
moment when nothing waited. -/
theorem withdrawn_le_paid_and_released {st : State} (h : Reachable st) (s : Nat) :
    ((st.seat s).withdrawn : Int) ≤ (st.seat s).paidIn + (st.seat s).released := by
  have := (reachable_inv h).ledger s
  unfold Ledger at this
  omega

theorem setSeat_released {st : State} {s : Nat} {x : Seat} (hx : x.released = (st.seat s).released)
    (i : Nat) : ((setSeat st s x).seat i).released = (st.seat i).released := by
  by_cases hi : i = s
  · subst hi; rw [setSeat_eq]; exact hx
  · rw [setSeat_ne _ _ hi]

/-- No operation raises `released`; a retake resets the retaken seat's to zero. -/
theorem core_released {st st1 : State} {op : Op} (hc : core st op = some st1) (i : Nat) :
    (st1.seat i).released = (st.seat i).released ∨
      (op = .retake ∧ (st1.seat i).released = 0) := by
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (traded_fields ..).2.2.2.2.2 i)
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · rename_i k rest _
      split at hc
      · cases hc
        by_cases hi : i = k
        · subst hi
          right
          refine ⟨rfl, ?_⟩
          show ((setSeat st i (st.seat i).retaken).seat i).released = 0
          rw [setSeat_eq]; rfl
        · left
          show ((setSeat st k (st.seat k).retaken).seat i).released = _
          rw [setSeat_ne _ _ hi]
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc; exact Or.inl rfl
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact Or.inl (by rw [(markDebts_fields st ms).2.2.2.2])
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      left
      rw [(markDebts_fields _ ms).2.2.2.2, writeRow_seat]
      exact setSeat_released (by rfl) i
    · cases hc

/-- `released` rises only at a moment when nothing waits: across a step that leaves profit
waiting, every seat keeps its `released`, except that a retake resets the retaken seat's to
zero. -/
theorem released_frozen_while_waiting {st st' : State} {op : Op} (h : step st op = some st')
    (hw : waiting st' = true) (i : Nat) :
    (st'.seat i).released = (st.seat i).released ∨
      (op = .retake ∧ (st'.seat i).released = 0) := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  rw [observe_waiting] at hw
  unfold observe
  rw [ite_eq_left hw]
  exact core_released hc i

/-- While profit waits, nothing moves from collateral to spot. -/
theorem moveOut_refused_while_waiting (st : State) (s a : Nat) (hw : waiting st = true) :
    step st (.moveOut s a) = none := by
  unfold step
  simp only [core]
  rw [ite_eq_right (fun hg => by have := hg.2.2.2.1; rw [hw] at this; cases this)]
  rfl

/-! ## 3. A seat given back carries no principal into its next owner -/

theorem giveBack_no_principal {st st' : State} {s : Nat} (h : step st (.giveBack s) = some st') :
    (st'.seat s).isOpen = false ∧ (st'.seat s).principal = 0 := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
    rw [observe_isOpen, observe_principal]
    dsimp only
    rw [setSeat_eq]
    exact ⟨rfl, rfl⟩
  · cases hc

theorem closed_no_principal {st : State} (h : Reachable st) {s : Nat}
    (hc : (st.seat s).isOpen = false) : (st.seat s).principal = 0 :=
  ((reachable_inv h).closed s hc).1

/-- A retake opens the seat given back last for a new owner, with no principal and nothing
paid in or taken out yet. -/
theorem retake_no_principal {st st' : State} (h : Reachable st) (hs : step st .retake = some st') :
    ∃ k rest, st.free = k :: rest ∧ st'.free = rest ∧ (st.seat k).isOpen = false ∧
      (st'.seat k).isOpen = true ∧ (st'.seat k).principal = 0 ∧ (st'.seat k).paidIn = 0 ∧
      (st'.seat k).withdrawn = 0 := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
  · rename_i k rest hf
    split at hc
    · rename_i ho
      cases hc
      have hz := closed_no_principal h ho
      refine ⟨k, rest, hf, by rw [observe_free], ho, ?_, ?_, ?_, ?_⟩
      · rw [observe_isOpen]; dsimp only; rw [setSeat_eq]; rfl
      · rw [observe_principal]; dsimp only; rw [setSeat_eq]; exact hz
      · rw [observe_paidIn]; dsimp only; rw [setSeat_eq]; rfl
      · rw [observe_withdrawn]; dsimp only; rw [setSeat_eq]; rfl
    · cases hc

/-- The new owner of a seat can withdraw nothing while profit waits until it pays in. -/
theorem retake_waiting_limit {st st' : State} (h : Reachable st) (hs : step st .retake = some st')
    {k : Nat} (hk : st.free.head? = some k) (hw : waiting st' = true) : limit st' k = 0 := by
  obtain ⟨k', rest, hf, _, _, _, hp, _⟩ := retake_no_principal h hs
  rw [hf] at hk
  have e : k' = k := Option.some.inj hk
  rw [← e]
  have := limit_waiting_le_principal st' k' hw
  omega

/-! ## 4. Debt marks -/

theorem anyUnsettled_of (row : Nat → Row) {m k : Nat} (hm : m < k) (hu : (row m).unsettled = true) :
    anyUnsettled row k = true := by
  induction k with
  | zero => omega
  | succ k ih =>
    unfold anyUnsettled
    by_cases e : m = k
    · subst e; rw [hu, Bool.or_true]
    · rw [ih (by omega), Bool.true_or]

theorem le_lastSettled (row : Nat → Row) {m k : Nat} (hm : m < k) :
    (row m).settledAt ≤ lastSettled row k := by
  induction k with
  | zero => omega
  | succ k ih =>
    unfold lastSettled
    by_cases e : m = k
    · subst e; omega
    · have := ih (by omega); omega

/-- While a market of the book carries a mark, profit waits. -/
theorem marked_waits (st : State) {m : Nat} (hm : m < st.nM) (hd : (st.row m).debt = true) :
    waiting st = true := by
  unfold waiting
  rw [anyUnsettled_of st.row hm (by unfold Row.unsettled; exact decide_eq_true (Or.inr (Or.inr hd))),
    Bool.true_or]

theorem waiting_of_settled (st : State) {m : Nat} (hm : m < st.nM)
    (ht : st.now < (st.row m).settledAt + st.wait) : waiting st = true := by
  unfold waiting
  have := le_lastSettled st.row hm
  rw [decide_eq_true (by omega : st.now < lastSettled st.row st.nM + st.wait), Bool.or_true]

theorem keeps_closed (r : Row) : r.debt = true → ({ r with closed := true }).debt = true := id
theorem keeps_open (r : Row) : r.debt = true → ({ r with closed := false }).debt = true := id

theorem writeRow_clear_at {st : State} {k m : Nat} {f : Row → Row}
    (hd' : ((writeRow st k f).row m).debt = false) (hd : (st.row m).debt = true) :
    m = k ∧ ((writeRow st k f).row m).settledAt = st.now := by
  by_cases hkm : m = k
  · subst hkm
    refine ⟨rfl, ?_⟩
    rw [writeRow_eq] at hd' ⊢
    by_cases hne : f (st.row m) = st.row m
    · rw [ite_eq_left hne, hd] at hd'; cases hd'
    · rw [ite_eq_right hne]
      apply stamped_settled_of
      unfold Row.unsettled
      exact decide_eq_true (Or.inr (Or.inr hd))
  · rw [writeRow_ne _ _ hkm, hd] at hd'; cases hd'

theorem markDebts_write_clear {st : State} {k m : Nat} {f : Row → Row} {ms : List Nat}
    (hd' : ((markDebts (writeRow st k f) ms).row m).debt = false) (hd : (st.row m).debt = true) :
    m = k := by
  cases hw : ((writeRow st k f).row m).debt
  · exact (writeRow_clear_at hw hd).1
  · rw [markDebts_keeps ms hw] at hd'; cases hd'

/-- A mark is cleared only by a write after which its market's mark may act, or by the start
of the market's wind-down; either way the write stamps `settledAt` at that moment. -/
theorem step_clears_debt {st st' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (hd : (st.row m).debt = true) (hd' : (st'.row m).debt = false) :
    (op = .windDown m ∨ (st'.row m).mayAct st'.now = true) ∧
      (st'.row m).settledAt = st'.now := by
  have hi := reachable_inv h
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row] at hd' ⊢
  rw [observe_now]
  have seat_case : ∀ {st0 : State}, (st0.row m).debt = false → st0.row = st.row → False := by
    intro st0 e r
    rw [r, hd] at e; cases e
  have write_case : ∀ {k : Nat} {f : Row → Row}, st1 = writeRow st k f →
      (∀ r, r.debt = true → (f r).debt = true) →
      (st1.row m).mayAct st1.now = true ∧ (st1.row m).settledAt = st1.now := by
    intro k f e hk
    subst e
    rw [writeRow_now]
    obtain ⟨_, h2, h3⟩ := writeRow_clear hk hd hd'
    exact ⟨h2, h3⟩
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact (seat_case hd' rfl).elim
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc
    change (st.row m).debt = false at hd'
    rw [hd] at hd'; cases hd'
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl keeps_closed
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl keeps_open
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl (fun r e => e)
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl (fun r e => e)
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl (fun r e => e)
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl (fun r e => e)
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc
      have := write_case rfl (fun r e => e)
      exact ⟨Or.inr this.1, this.2⟩
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    rw [markDebts_keeps ms hd] at hd'; cases hd'
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      obtain ⟨hk, hs⟩ := writeRow_clear_at hd' hd
      subst hk
      exact ⟨Or.inl rfl, by rw [writeRow_now]; exact hs⟩
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exfalso
      have hk := markDebts_write_clear hd' hd
      subst hk
      have := ((hi.rows (st.seat s).pm).wound hg.2.2.2.2).2
      rw [hd] at this; cases this
    · cases hc

theorem writeRow_no_mark {st : State} {m k : Nat} {f : Row → Row}
    (hk : ∀ r, r.debt = false → (f r).debt = false) (hd : (st.row k).debt = false) :
    ((writeRow st m f).row k).debt = false := by
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq]
    split
    · exact hd
    · rw [stamped_debt, hk _ hd]; rfl
  · rw [writeRow_ne _ _ hkm]; exact hd

/-- A write of a wound-down row `k` followed by marks marks only a row that, before the
write, was not wound down and whose mark could not act. -/
theorem markDebts_write_marks {st0 st : State} {k m : Nat} {f : Row → Row} {ms : List Nat}
    (hd' : ((markDebts (writeRow st0 k f) ms).row m).debt = true) (hr : st0.row = st.row)
    (hn : st0.now = st.now) (hd : (st.row m).debt = false) (hkw : (st.row k).wound = true)
    (hk : ∀ r, (f r).debt = r.debt ∧ (f r).wound = r.wound := by intro r; exact ⟨rfl, rfl⟩) :
    (st.row m).wound = false ∧ (st.row m).mayAct st.now = false := by
  have hd0 : (st0.row m).debt = false := by rw [hr]; exact hd
  have h1 := markDebts_marks_unpriced ms (writeRow_no_mark (fun r e => (hk r).1.trans e) hd0) hd'
  by_cases hkm : m = k
  · subst hkm
    have e := (writeRow_like st0 m f).wound
    rw [(hk _).2, hr, hkw] at e
    rw [e] at h1; cases h1.1
  · rw [writeRow_ne _ _ hkm, writeRow_now, hr, hn] at h1
    exact h1

/-- A mark appears only on a market that is not wound down and whose mark may not act. -/
theorem debt_marked_unpriced {st st' : State} {op : Op} {m : Nat}
    (hs : step st op = some st') (hd : (st.row m).debt = false) (hd' : (st'.row m).debt = true) :
    (st.row m).wound = false ∧ (st.row m).mayAct st.now = false := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row] at hd'
  have seat_case : ∀ {st0 : State}, (st0.row m).debt = true → st0.row = st.row → False := by
    intro st0 e r
    rw [r, hd] at e; cases e
  have keep : ∀ {k : Nat} {f : Row → Row}, ((writeRow st k f).row m).debt = true →
      (∀ r, r.debt = false → (f r).debt = false) → False := by
    intro k f e hk
    rw [writeRow_no_mark hk hd] at e; cases e
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact (seat_case hd' rfl).elim
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc
    change (st.row m).debt = true at hd'
    rw [hd] at hd'; cases hd'
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact markDebts_marks_unpriced ms hd hd'
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun _ _ => rfl)).elim
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exact markDebts_write_marks hd' rfl rfl hd hg.2.2.2.2
    · cases hc

/-- A takeover is never refused, whatever the state of the markets it names, and marks every
one of them that is a market of the book, not wound down and whose mark may not act. -/
theorem takeover_marks (st : State) (ms : List Nat) :
    ∃ st', step st (.takeover ms) = some st' ∧
      ∀ k ∈ ms, k < st.nM → (st.row k).wound = false → (st.row k).mayAct st.now = false →
        (st'.row k).debt = true :=
  ⟨observe (markDebts st ms), rfl, fun _ hk hn hw ha => by
    rw [observe_row]; exact markDebts_marks hk hn hw ha⟩

/-- A settlement marks the markets it names the same way: its own guard reads none of them. -/
theorem settle_marks {st st' : State} {s : Nat} {ms : List Nat}
    (hs : step st (.settle s ms) = some st') {k : Nat} (hk : k ∈ ms) (hn : k < st.nM)
    (hw : (st.row k).wound = false) (ha : (st.row k).mayAct st.now = false) :
    (st'.row k).debt = true := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row]
  simp only [core] at hc
  split at hc
  · rename_i hg
    cases hc
    have hkp : k ≠ (st.seat s).pm := by
      intro e; rw [e, hg.2.2.2.2] at hw; cases hw
    exact markDebts_marks hk (by rw [writeRow_nM]; exact hn)
      (by rw [writeRow_ne _ _ hkp]; exact hw)
      (by rw [writeRow_ne _ _ hkp, writeRow_now]; exact ha)
  · cases hc

/-- How a step moves the clock and the stamps: the book's size and the wait never change,
time never goes back, and no `settledAt` ever decreases. -/
structure Grows (st st' : State) : Prop where
  nM : st'.nM = st.nM
  wait : st'.wait = st.wait
  now : st.now ≤ st'.now
  settled : ∀ k, (st.row k).settledAt ≤ (st'.row k).settledAt

theorem Grows.refl (st : State) : Grows st st :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩

theorem Grows.trans {a b c : State} (h1 : Grows a b) (h2 : Grows b c) : Grows a c :=
  ⟨by rw [h2.nM, h1.nM], by rw [h2.wait, h1.wait], Nat.le_trans h1.now h2.now,
    fun k => Nat.le_trans (h1.settled k) (h2.settled k)⟩

theorem writeRow_grows {st : State} (m : Nat) (f : Row → Row) (h : RowsOk st) :
    Grows st (writeRow st m f) :=
  ⟨writeRow_nM .., writeRow_wait .., by rw [writeRow_now]; exact Nat.le_refl _,
    writeRow_settled f h⟩

theorem markDebts_grows {st : State} (ms : List Nat) (h : RowsOk st) : Grows st (markDebts st ms) :=
  ⟨(markDebts_fields st ms).2.2.2.1, (markDebts_fields st ms).2.1,
    by rw [(markDebts_fields st ms).1]; exact Nat.le_refl _, markDebts_settled ms h⟩

theorem write_marks_grows {st st0 : State} {k : Nat} {hh : Health} (ms : List Nat) (h : RowsOk st)
    (hr : st0.row = st.row) (hn : st0.now = st.now) (hm : st0.nM = st.nM)
    (hw : st0.wait = st.wait) :
    Grows st (markDebts (writeRow st0 k (fun r => { r with health := hh })) ms) := by
  have h0 : RowsOk st0 := by intro j; rw [hr, hn]; exact h j
  have g0 : Grows st st0 := ⟨hm, hw, by rw [hn]; exact Nat.le_refl _,
    fun j => by rw [hr]; exact Nat.le_refl _⟩
  exact Grows.trans (Grows.trans g0 (writeRow_grows k _ h0))
    (markDebts_grows ms (writeRow_rowsOk h0 (shape_health (h0 k) hh)))

theorem core_grows {st st1 : State} {op : Op} (h : Inv st) (hc : core st op = some st1) :
    Grows st st1 := by
  cases op with
  | tick d =>
    simp only [core] at hc; cases hc
    exact ⟨rfl, rfl, Nat.le_add_right _ _, fun _ => Nat.le_refl _⟩
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact markDebts_grows ms h.rows
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_marks_grows ms h.rows rfl rfl rfl rfl
    · cases hc
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩
      · cases hc

theorem step_grows {st st' : State} {op : Op} (h : Inv st) (hs : step st op = some st') :
    Grows st st' := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  have g := core_grows h hc
  exact ⟨by rw [observe_nM]; exact g.nM, by rw [observe_wait]; exact g.wait,
    by rw [observe_now]; exact g.now, fun k => by rw [observe_row]; exact g.settled k⟩

theorem steps_grows {st st' : State} (h : Inv st) (hs : Steps st st') : Grows st st' ∧ Inv st' := by
  induction hs with
  | refl => exact ⟨Grows.refl _, h⟩
  | cons op hs1 _ ih =>
    have h1 := step_inv h hs1
    obtain ⟨g, hi⟩ := ih h1
    exact ⟨Grows.trans (step_grows h hs1) g, hi⟩

/-- Once a step clears a mark at time `t`, profit waits at every later state before
`t + wait`, whatever happens in between. -/
theorem wait_runs_from_clear {st st' st'' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (hm : m < st.nM) (hd : (st.row m).debt = true)
    (hd' : (st'.row m).debt = false) (hss : Steps st' st'') (ht : st''.now < st'.now + st'.wait) :
    waiting st'' = true := by
  have hi := reachable_inv h
  have hstamp := (step_clears_debt h hs hd hd').2
  have g1 := step_grows hi hs
  obtain ⟨g2, _⟩ := steps_grows (step_inv hi hs) hss
  apply waiting_of_settled st'' (m := m)
  · rw [g2.nM, g1.nM]; exact hm
  · have := g2.settled m
    rw [g2.wait]
    omega

/-! ## 5. No mark survives forever -/

/-- No reachable state has a mark on a market whose mark may act. -/
theorem live_no_debt {st : State} (h : Reachable st) {m : Nat}
    (ha : (st.row m).mayAct st.now = true) : (st.row m).debt = false := by
  cases hd : (st.row m).debt
  · rfl
  · have e := ((reachable_inv h).rows m).debt hd
    rw [ha] at e; cases e

/-- No reachable state has a mark on a wound-down market. -/
theorem wound_no_debt {st : State} (h : Reachable st) {m : Nat} (hp : (st.row m).wound = true) :
    (st.row m).debt = false :=
  (((reachable_inv h).rows m).wound hp).2

theorem steps_reachable {st st' : State} (h : Reachable st) (hs : Steps st st') : Reachable st' := by
  induction hs with
  | refl => exact h
  | cons op hs1 _ ih => exact ih (Reachable.step op h hs1)

theorem step_write {st : State} {op : Op} {m : Nat} {f : Row → Row}
    (hc : core st op = some (writeRow st m f)) :
    ∃ st', step st op = some st' ∧ Like (f (st.row m)) (st'.row m) ∧ st'.nM = st.nM ∧
      st'.now = st.now := by
  refine ⟨observe (writeRow st m f), ?_, ?_, ?_, ?_⟩
  · unfold step; rw [hc]; rfl
  · rw [observe_row]; exact writeRow_like st m f
  · rw [observe_nM, writeRow_nM]
  · rw [observe_now, writeRow_now]

/-- Every mark can be cleared: a healthy feed, the resume, the open and a fresh price clear
it, and a wound-down market carries none. -/
theorem debt_clearable {st : State} (h : Reachable st) {m : Nat} (hm : m < st.nM) :
    ∃ st', Steps st st' ∧ (st'.row m).debt = false := by
  cases hp : (st.row m).wound
  · have c1 : core st (.health m .healthy) =
        some (writeRow st m (fun r => { r with health := .healthy })) := by
      simp only [core]; rw [ite_eq_left ⟨hm, hp⟩]
    obtain ⟨s1, e1, l1, n1, _⟩ := step_write c1
    have p1 : (s1.row m).wound = false := l1.wound.trans hp
    have m1 : m < s1.nM := by rw [n1]; exact hm
    have c2 : core s1 (.resume m) =
        some (writeRow s1 m (fun r => { r with halted := false })) := by
      simp only [core]; rw [ite_eq_left ⟨m1, p1⟩]
    obtain ⟨s2, e2, l2, n2, _⟩ := step_write c2
    have p2 : (s2.row m).wound = false := l2.wound.trans p1
    have m2 : m < s2.nM := by rw [n2]; exact m1
    have c3 : core s2 (.openMarket m) =
        some (writeRow s2 m (fun r => { r with closed := false })) := by
      simp only [core]; rw [ite_eq_left ⟨m2, p2⟩]
    obtain ⟨s3, e3, l3, n3, _⟩ := step_write c3
    have p3 : (s3.row m).wound = false := l3.wound.trans p2
    have m3 : m < s3.nM := by rw [n3]; exact m2
    have c4 : core s3 (.price m 1) =
        some (writeRow s3 m (fun r => { r with mark := 1, published := s3.now })) := by
      simp only [core]; rw [ite_eq_left ⟨m3, p3, Nat.one_pos⟩]
    obtain ⟨s4, e4, l4, _, t4⟩ := step_write c4
    have hr4 : Reachable s4 :=
      Reachable.step _ (Reachable.step _ (Reachable.step _ (Reachable.step _ h e1) e2) e3) e4
    refine ⟨s4, Steps.cons _ e1 (Steps.cons _ e2 (Steps.cons _ e3 (Steps.cons _ e4
      (Steps.refl _)))), ?_⟩
    have hh4 : (s4.row m).health = .healthy :=
      l4.health.trans (l3.health.trans (l2.health.trans l1.health))
    have mk4 : (s4.row m).mark = 1 := l4.mark
    have pb4 : (s4.row m).published = s4.now := l4.published.trans t4.symm
    have cl4 : (s4.row m).closed = false := l4.closed.trans l3.closed
    have hl4 : (s4.row m).halted = false := l4.halted.trans (l3.halted.trans l2.halted)
    have w4 : (s4.row m).wound = false := l4.wound.trans p3
    apply live_no_debt hr4
    unfold Row.mayAct Row.fresh
    rw [mk4, hh4, pb4, cl4, hl4, w4]
    apply decide_eq_true
    refine ⟨rfl, rfl, rfl, rfl, ?_⟩
    apply decide_eq_true
    exact ⟨Nat.one_pos, by decide, Nat.le_refl _, by omega⟩
  · exact ⟨st, Steps.refl _, wound_no_debt h hp⟩

theorem run_reachable (f : Nat → State) (h0 : Reachable (f 0))
    (hstep : ∀ k, ∃ op, step (f k) op = some (f (k + 1))) (k : Nat) : Reachable (f k) := by
  induction k with
  | zero => exact h0
  | succ k ih =>
    obtain ⟨op, e⟩ := hstep k
    exact Reachable.step op ih e

/-- The liveness form: in an endless run where market `m`'s mark keeps coming back able to
act, or the market is wound down, its mark never survives, since from any moment a later one
carries none. -/
theorem debt_not_forever (f : Nat → State) (m : Nat) (h0 : Reachable (f 0))
    (hstep : ∀ k, ∃ op, step (f k) op = some (f (k + 1)))
    (hfair : ∀ k, ∃ j, k ≤ j ∧ (((f j).row m).wound = true ∨
      ((f j).row m).mayAct (f j).now = true)) :
    ∀ k, ∃ j, k ≤ j ∧ ((f j).row m).debt = false := by
  intro k
  obtain ⟨j, hj, hc⟩ := hfair k
  refine ⟨j, hj, ?_⟩
  have hr := run_reachable f h0 hstep j
  rcases hc with hp | ha
  · exact wound_no_debt hr hp
  · exact live_no_debt hr ha

end NoirWire.Loss
