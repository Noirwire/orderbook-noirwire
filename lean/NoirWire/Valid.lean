import NoirWire.Settlement

/-!
# The states the system can reach

`Valid` is the invariant every state the system can be in satisfies: the book is
ordered and uncrossed, every resting order has a positive size and a sequence number
already issued, no two resting orders share one, and the accounts sum to zero. The empty
state is valid, `place` and a successful `cancel` keep it valid, so every reachable state
is. The promises below are stated for reachable states and need no further conditions.
-/

namespace NoirWire

/-- Every resting order has a positive size and a sequence number below `n`. -/
def Book.Live (n : Nat) (b : Book) : Prop := ∀ s, ∀ o ∈ b.own s, 0 < o.size ∧ o.seq < n

/-- No two resting orders share a sequence number. -/
def Book.Unique (b : Book) : Prop :=
  Distinct b.bids ∧ Distinct b.asks ∧ ∀ x ∈ b.bids, ∀ y ∈ b.asks, x.seq ≠ y.seq

structure Valid (st : State) : Prop where
  ordered : st.book.Ordered
  uncrossed : Uncrossed st.book
  live : st.book.Live st.next
  unique : st.book.Unique
  cash : totalCash st.ledger = 0
  base : totalBase st.ledger = 0

/-- The empty state, and whatever `place` and a successful `cancel` lead to from a
reachable state. -/
inductive Reachable : State → Prop
  | empty : Reachable State.empty
  | placed {st : State} (s : Side) (limit size seat : Nat) (tif : Tif) :
      Reachable st → Reachable (place st s limit size seat tif).1
  | cancelled {st st' : State} (seat n : Nat) :
      Reachable st → cancel st seat n = some st' → Reachable st'

theorem Book.Unique.split {b : Book} (h : b.Unique) (s : Side) :
    Distinct (b.own s) ∧ Distinct (b.opp s) ∧ ∀ x ∈ b.own s, ∀ y ∈ b.opp s, x.seq ≠ y.seq := by
  cases s
  · exact h
  · exact ⟨h.2.1, h.1, fun x hx y hy => (h.2.2 y hy x hx).symm⟩

theorem live_assemble {s : Side} {n : Nat} {own opp : List Order}
    (h1 : ∀ o ∈ own, 0 < o.size ∧ o.seq < n) (h2 : ∀ o ∈ opp, 0 < o.size ∧ o.seq < n) :
    (Book.assemble s own opp).Live n := by
  intro t
  cases s <;> cases t <;> first | exact h1 | exact h2

theorem unique_assemble {s : Side} {own opp : List Order} (h1 : Distinct own) (h2 : Distinct opp)
    (h3 : ∀ x ∈ own, ∀ y ∈ opp, x.seq ≠ y.seq) : (Book.assemble s own opp).Unique := by
  cases s
  · exact ⟨h1, h2, h3⟩
  · exact ⟨h2, h1, fun x hx y hy => (h3 y hy x hx).symm⟩

theorem valid_empty : Valid State.empty :=
  ⟨⟨List.Pairwise.nil, List.Pairwise.nil⟩, fun _ hx => by simp [State.empty] at hx,
    fun s o ho => by cases s <;> simp [State.empty, Book.own] at ho,
    ⟨List.Pairwise.nil, List.Pairwise.nil, fun _ hx => by simp [State.empty] at hx⟩,
    rfl, rfl⟩

theorem Valid.place {st : State} (h : Valid st) (s : Side) (limit size seat : Nat) (tif : Tif) :
    Valid (place st s limit size seat tif).1 := by
  have hw := walk_book_from s limit seat (st.book.opp s) size st.ledger
  have hwl : ∀ y ∈ (walk s limit seat (st.book.opp s) size st.ledger).book,
      0 < y.size ∧ y.seq < st.next := by
    intro y hy
    obtain ⟨x, hx, -, e, hsz⟩ := hw y hy
    have := h.live s.opp x hx
    exact ⟨hsz this.1, e ▸ this.2⟩
  have hwd := walk_distinct s limit seat (st.book.opp s) size st.ledger (h.unique.split s).2.1
  obtain ⟨hown, -, hcross⟩ := h.unique.split s
  have hcross' : ∀ x ∈ st.book.own s,
      ∀ y ∈ (walk s limit seat (st.book.opp s) size st.ledger).book, x.seq ≠ y.seq := by
    intro x hx y hy
    obtain ⟨z, hz, -, e, -⟩ := hw y hy
    exact e ▸ hcross x hx z hz
  refine ⟨place_ordered _ _ _ _ _ _ h.ordered, place_uncrossed _ _ _ _ _ _ h.ordered h.uncrossed,
    ?_, ?_, by rw [place_cash]; exact h.cash, by rw [place_base]; exact h.base⟩
  · unfold NoirWire.place; dsimp only; split
    · rename_i hc
      refine live_assemble (fun o ho => ?_) (fun y hy => ?_)
      · rcases mem_insertOrder s _ o _ ho with rfl | ho
        · exact ⟨hc.2, Nat.lt_succ_self _⟩
        · have := h.live s o ho
          exact ⟨this.1, Nat.lt_succ_of_lt this.2⟩
      · have := hwl y hy
        exact ⟨this.1, Nat.lt_succ_of_lt this.2⟩
    · refine live_assemble (fun o ho => ?_) (fun y hy => ?_)
      · have := h.live s o ho
        exact ⟨this.1, Nat.lt_succ_of_lt this.2⟩
      · have := hwl y hy
        exact ⟨this.1, Nat.lt_succ_of_lt this.2⟩
  · unfold NoirWire.place; dsimp only; split
    · refine unique_assemble ?_ hwd ?_
      · exact ((insertOrder_perm s _ _).pairwise_iff (fun h => Ne.symm h)).mpr
          (List.pairwise_cons.mpr ⟨fun a ha => Nat.ne_of_gt (h.live s a ha).2, hown⟩)
      · intro x hx y hy
        rcases mem_insertOrder s _ x _ hx with rfl | hx
        · exact Nat.ne_of_gt (hwl y hy).2
        · exact hcross' x hx y hy
    · exact unique_assemble hown hwd hcross'

theorem Valid.cancel {st st' : State} {seat n : Nat} (h : Valid st)
    (hc : cancel st seat n = some st') : Valid st' := by
  have ho := cancel_ordered st st' seat n h.ordered hc
  have hu := cancel_uncrossed st st' seat n h.uncrossed hc
  have hl := cancel_ledger st st' seat n hc
  obtain ⟨-, rfl⟩ := cancel_some hc
  refine ⟨ho, hu, fun t o hmem => ?_, ⟨?_, ?_, fun x hx y hy => ?_⟩, by rw [hl]; exact h.cash,
    by rw [hl]; exact h.base⟩
  · cases t
    · exact h.live .bid o (List.mem_filter.mp hmem).1
    · exact h.live .ask o (List.mem_filter.mp hmem).1
  · exact List.Pairwise.sublist (List.filter_sublist ..) h.unique.1
  · exact List.Pairwise.sublist (List.filter_sublist ..) h.unique.2.1
  · exact h.unique.2.2 x (List.mem_filter.mp hx).1 y (List.mem_filter.mp hy).1

theorem Reachable.valid {st : State} (h : Reachable st) : Valid st := by
  induction h with
  | empty => exact valid_empty
  | placed s limit size seat tif _ ih => exact ih.place s limit size seat tif
  | cancelled seat n _ hc ih => exact ih.cancel hc

/-- In every reachable state each side of the book is best price first, then lowest
sequence number. -/
theorem reachable_ordered {st : State} (h : Reachable st) : st.book.Ordered := h.valid.ordered

/-- In every reachable state no bid is priced at or above any ask. -/
theorem reachable_uncrossed {st : State} (h : Reachable st) : Uncrossed st.book :=
  h.valid.uncrossed

/-- In every reachable state the cash of all seats sums to zero. -/
theorem reachable_cash {st : State} (h : Reachable st) : totalCash st.ledger = 0 := h.valid.cash

/-- In every reachable state total long equals total short. -/
theorem reachable_base {st : State} (h : Reachable st) : totalBase st.ledger = 0 := h.valid.base

/-- In every reachable state every resting order has a positive size and a sequence
number below the counter, and no two share one. -/
theorem reachable_sequences {st : State} (h : Reachable st) :
    st.book.Live st.next ∧ st.book.Unique := ⟨h.valid.live, h.valid.unique⟩

/-- Cancel never moves the sequence counter. -/
theorem cancel_next {st st' : State} {seat n : Nat} (hc : cancel st seat n = some st') :
    st'.next = st.next := by
  obtain ⟨-, rfl⟩ := cancel_some hc
  rfl

/-- Price-time priority: every maker that was hit is served no later than every other
order on the opposite side that is not the taker's own and was not hit. -/
theorem place_priority {st : State} (hr : Reachable st) (s : Side) (limit size seat : Nat)
    (tif : Tif) :
    ∀ f ∈ (place st s limit size seat tif).2.fills, ∀ y ∈ st.book.opp s, y.seat ≠ seat →
      (∀ g ∈ (place st s limit size seat tif).2.fills, g.makerSeq ≠ y.seq) →
      ∃ x ∈ st.book.opp s, x.seq = f.makerSeq ∧ prio s.opp x y = true := by
  rw [place_fills]
  exact walk_best s limit seat _ _ _ (hr.valid.ordered.opp s)

/-- Best execution: if any of the order is left over, resting or cancelled, no order
remaining on the opposite side of the new book is at the taker's limit or better. -/
theorem place_best_execution {st : State} (hr : Reachable st) (s : Side)
    (limit size seat : Nat) (tif : Tif)
    (h : 0 < (place st s limit size seat tif).2.rested
      + (place st s limit size seat tif).2.cancelled) :
    ∀ o ∈ (place st s limit size seat tif).1.book.opp s, atLimit s limit o.price = false := by
  rw [place_rested_cancelled] at h
  rw [place_opp]
  exact walk_uncrossed s limit seat _ _ _ (hr.valid.ordered.opp s) h

/-- No maker disappears or shrinks except by being filled: for a resting order of
another seat, the size filled against it plus the size left under its sequence number
is its size. -/
theorem place_makers {st : State} (hr : Reachable st) (s : Side) (limit size seat : Nat)
    (tif : Tif) {m : Order} (hm : m ∈ st.book.opp s) (hseat : m.seat ≠ seat) :
    filledBy m.seq (place st s limit size seat tif).2.fills
      + restingSize m.seq ((place st s limit size seat tif).1.book.opp s) = m.size := by
  have hd := (hr.valid.unique.split s).2.1
  have hf := walk_frame s limit seat m.seq (st.book.opp s) size st.ledger
  have hcan : restingSize m.seq (walk s limit seat (st.book.opp s) size st.ledger).selfCancelled
      = 0 := by
    refine restingSize_zero (fun o ho e => ?_)
    obtain ⟨h1, h2⟩ := (walk_self s limit seat (st.book.opp s) size st.ledger).1 o ho
    exact hseat (hd.eq h2 hm e ▸ h1)
  rw [place_fills, place_opp]
  have := restingSize_mem hd hm
  omega

end NoirWire
