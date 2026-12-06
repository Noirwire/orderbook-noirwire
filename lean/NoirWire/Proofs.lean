import NoirWire.Book

/-!
# Proofs about the matching core

Each theorem states one promise a trader relies on, for every book and every order.
-/

namespace NoirWire

theorem prio_trans (s : Side) (a b c : Order)
    (h1 : prio s a b = true) (h2 : prio s b c = true) : prio s a c = true := by
  cases s <;> simp only [prio, decide_eq_true_eq] at * <;> omega

theorem prio_total (s : Side) (a b : Order) : prio s a b = true ∨ prio s b a = true := by
  cases s <;> simp only [prio, decide_eq_true_eq] <;> omega

theorem insertOrder_perm (s : Side) (o : Order) :
    ∀ l : List Order, (insertOrder s o l).Perm (o :: l)
  | [] => List.Perm.refl _
  | x :: xs => by
    unfold insertOrder
    split
    · exact List.Perm.refl _
    · exact ((insertOrder_perm s o xs).cons x).trans (List.Perm.swap o x xs)

theorem mem_insertOrder (s : Side) (o y : Order) (l : List Order) (h : y ∈ insertOrder s o l) :
    y = o ∨ y ∈ l :=
  List.mem_cons.mp ((insertOrder_perm s o l).subset h)

theorem sorted_insertOrder (s : Side) (o : Order) :
    ∀ l : List Order, Sorted s l → Sorted s (insertOrder s o l)
  | [], _ => by simp [insertOrder, Sorted]
  | x :: xs, h => by
    unfold Sorted at h
    rw [List.pairwise_cons] at h
    unfold insertOrder
    split
    · rename_i hox
      unfold Sorted
      rw [List.pairwise_cons]
      refine ⟨?_, List.pairwise_cons.mpr h⟩
      intro y hy
      simp at hy
      rcases hy with rfl | hy
      · exact hox
      · exact prio_trans s o x y hox (h.1 y hy)
    · rename_i hox
      have hxo : prio s x o = true := by
        rcases prio_total s o x with h' | h'
        · simp [h'] at hox
        · exact h'
      unfold Sorted
      rw [List.pairwise_cons]
      refine ⟨?_, sorted_insertOrder s o xs h.2⟩
      intro y hy
      rcases mem_insertOrder s o y xs hy with rfl | hy
      · exact hxo
      · exact h.1 y hy

/-- Cash cannot be created or destroyed by crediting a seat other than by the credit. -/
theorem totalCash_credit (k : Nat) (dc db : Int) :
    ∀ l : Ledger, totalCash (credit k dc db l) = totalCash l + dc
  | [] => by simp [credit, totalCash]
  | (j, a) :: rest => by
    unfold credit
    split
    · simp [totalCash]; omega
    · simp [totalCash, totalCash_credit k dc db rest]; omega

theorem totalBase_credit (k : Nat) (dc db : Int) :
    ∀ l : Ledger, totalBase (credit k dc db l) = totalBase l + db
  | [] => by simp [credit, totalBase]
  | (j, a) :: rest => by
    unfold credit
    split
    · simp [totalBase]; omega
    · simp [totalBase, totalBase_credit k dc db rest]; omega

theorem totalCash_settle (s : Side) (taker : Nat) (m : Order) (size : Nat) (led : Ledger) :
    totalCash (settle s taker m size led) = totalCash led := by
  cases s <;> simp [settle, totalCash_credit] <;> omega

theorem totalBase_settle (s : Side) (taker : Nat) (m : Order) (size : Nat) (led : Ledger) :
    totalBase (settle s taker m size led) = totalBase led := by
  cases s <;> simp [settle, totalBase_credit] <;> omega

theorem walk_cash (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      totalCash (walk s limit taker ms left led).ledger = totalCash led
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · rfl
    · split
      · simpa using walk_cash s limit taker ms left led
      · split
        · simpa [totalCash_settle] using
            walk_cash s limit taker ms (left - m.size) (settle s taker m m.size led)
        · simp [totalCash_settle]

theorem walk_base (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      totalBase (walk s limit taker ms left led).ledger = totalBase led
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · rfl
    · split
      · simpa using walk_base s limit taker ms left led
      · split
        · simpa [totalBase_settle] using
            walk_base s limit taker ms (left - m.size) (settle s taker m m.size led)
        · simp [totalBase_settle]

theorem walk_size (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      totalSize (walk s limit taker ms left led).fills + (walk s limit taker ms left led).left
        = left
  | [], left, led => by simp [walk, totalSize]
  | m :: ms, left, led => by
    unfold walk
    split
    · simp [totalSize]
    · split
      · simpa using walk_size s limit taker ms left led
      · split
        · have := walk_size s limit taker ms (left - m.size) (settle s taker m m.size led)
          simp only [totalSize]
          omega
        · simp [totalSize]

theorem walk_price_limit (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      ∀ f ∈ (walk s limit taker ms left led).fills, atLimit s limit f.price = true
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · simp
    · rename_i hc
      have hat : atLimit s limit m.price = true := by
        simp only [not_or] at hc
        simpa using hc.2
      split
      · simpa using walk_price_limit s limit taker ms left led
      · split
        · intro f hf
          simp at hf
          rcases hf with rfl | hf
          · exact hat
          · exact walk_price_limit s limit taker ms _ _ f hf
        · intro f hf
          simp at hf
          rcases hf with rfl
          exact hat

theorem walk_sorted (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      Sorted s.opp ms → Sorted s.opp (walk s limit taker ms left led).book
  | [], left, led, _ => by simp [walk, Sorted]
  | m :: ms, left, led, h => by
    have h' := List.pairwise_cons.mp h
    unfold walk
    split
    · exact h
    · split
      · simpa using walk_sorted s limit taker ms left led h'.2
      · split
        · simpa using walk_sorted s limit taker ms _ _ h'.2
        · show Sorted _ ({ m with size := m.size - left } :: ms)
          unfold Sorted
          rw [List.pairwise_cons]
          refine ⟨fun y hy => ?_, h'.2⟩
          have := h'.1 y hy
          cases s <;> simpa [Side.opp, prio] using this

/-- Every order left on the maker side is an original one, with the same price and
sequence number, and a positive size if the original had one. -/
theorem walk_book_from (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      ∀ y ∈ (walk s limit taker ms left led).book,
        ∃ x ∈ ms, y.price = x.price ∧ y.seq = x.seq ∧ (0 < x.size → 0 < y.size)
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · intro y hy; exact ⟨y, hy, rfl, rfl, id⟩
    · split
      · intro y hy
        obtain ⟨x, hx, h⟩ := walk_book_from s limit taker ms left led y (by simpa using hy)
        exact ⟨x, List.mem_cons_of_mem _ hx, h⟩
      · split
        · intro y hy
          obtain ⟨x, hx, h⟩ := walk_book_from s limit taker ms _ _ y (by simpa using hy)
          exact ⟨x, List.mem_cons_of_mem _ hx, h⟩
        · rename_i hle
          intro y hy
          simp at hy
          rcases hy with rfl | hy
          · exact ⟨m, List.mem_cons_self .., rfl, rfl, fun _ => by show 0 < m.size - left; omega⟩
          · exact ⟨y, List.mem_cons_of_mem _ hy, rfl, rfl, id⟩

/-- No two orders in the list share a sequence number. -/
abbrev Distinct (l : List Order) : Prop := List.Pairwise (fun x y : Order => x.seq ≠ y.seq) l

theorem walk_distinct (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger), Distinct ms →
      Distinct (walk s limit taker ms left led).book
  | [], left, led, _ => by simp [walk]
  | m :: ms, left, led, h => by
    have h' := List.pairwise_cons.mp h
    unfold walk
    split
    · exact h
    · split
      · simpa using walk_distinct s limit taker ms left led h'.2
      · split
        · simpa using walk_distinct s limit taker ms _ _ h'.2
        · exact List.pairwise_cons.mpr ⟨h'.1, h'.2⟩

/-- Every maker that was hit is served no later than every other order that is not
the taker's own and was not hit. -/
theorem walk_best (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger), Sorted s.opp ms →
      ∀ f ∈ (walk s limit taker ms left led).fills, ∀ y ∈ ms, y.seat ≠ taker →
        (∀ g ∈ (walk s limit taker ms left led).fills, g.makerSeq ≠ y.seq) →
        ∃ x ∈ ms, x.seq = f.makerSeq ∧ prio s.opp x y = true
  | [], left, led, _ => by simp [walk]
  | m :: ms, left, led, h => by
    have h' := List.pairwise_cons.mp h
    unfold walk
    split
    · intro f hf; simp at hf
    · rename_i hc
      split
      · rename_i hs
        intro f hf y hy hys hn
        have hy' : y ∈ ms := by
          rcases List.mem_cons.mp hy with rfl | hy'
          · exact absurd hs hys
          · exact hy'
        obtain ⟨x, hx, e, hp⟩ :=
          walk_best s limit taker ms left led h'.2 f (by simpa using hf) y hy' hys
            (fun g hg => hn g (by simpa using hg))
        exact ⟨x, List.mem_cons_of_mem _ hx, e, hp⟩
      · split
        · intro f hf y hy hys hn
          have hm := hn ⟨m.price, m.size, m.seat, m.seq⟩ (by simp)
          have hy' : y ∈ ms := by
            rcases List.mem_cons.mp hy with rfl | hy'
            · exact absurd rfl hm
            · exact hy'
          simp at hf
          rcases hf with rfl | hf
          · exact ⟨m, List.mem_cons_self .., rfl, h'.1 y hy'⟩
          · obtain ⟨x, hx, e, hp⟩ :=
              walk_best s limit taker ms _ _ h'.2 f hf y hy' hys
                (fun g hg => hn g (by simp [hg]))
            exact ⟨x, List.mem_cons_of_mem _ hx, e, hp⟩
        · intro f hf y hy hys hn
          have hm := hn ⟨m.price, left, m.seat, m.seq⟩ (by simp)
          have hy' : y ∈ ms := by
            rcases List.mem_cons.mp hy with rfl | hy'
            · exact absurd rfl hm
            · exact hy'
          simp at hf
          subst hf
          exact ⟨m, List.mem_cons_self .., rfl, h'.1 y hy'⟩

/-- The sizes resting under one sequence number. -/
def restingSize (n : Nat) : List Order → Nat
  | [] => 0
  | o :: os => (if o.seq = n then o.size else 0) + restingSize n os

/-- The sizes filled against the maker with one sequence number. -/
def filledBy (n : Nat) : List Fill → Nat
  | [] => 0
  | f :: fs => (if f.makerSeq = n then f.size else 0) + filledBy n fs

theorem restingSize_zero {n : Nat} {l : List Order} (h : ∀ o ∈ l, o.seq ≠ n) :
    restingSize n l = 0 := by
  induction l with
  | nil => rfl
  | cons o os ih =>
    simp [restingSize, h o (List.mem_cons_self ..), ih (fun x hx => h x (List.mem_cons_of_mem _ hx))]

theorem restingSize_mem {l : List Order} {m : Order} (h : Distinct l) (hm : m ∈ l) :
    restingSize m.seq l = m.size := by
  induction l with
  | nil => simp at hm
  | cons a as ih =>
    have h' := List.pairwise_cons.mp h
    rcases List.mem_cons.mp hm with rfl | hm
    · simp [restingSize, restingSize_zero (fun o ho => (h'.1 o ho).symm)]
    · simp [restingSize, h'.1 m hm, ih h'.2 hm]

theorem Distinct.eq {l : List Order} {x y : Order} (h : Distinct l) (hx : x ∈ l) (hy : y ∈ l)
    (e : x.seq = y.seq) : x = y := by
  induction l with
  | nil => simp at hx
  | cons a as ih =>
    have h' := List.pairwise_cons.mp h
    rcases List.mem_cons.mp hx with hxa | hx' <;> rcases List.mem_cons.mp hy with hya | hy'
    · rw [hxa, hya]
    · exact absurd (hxa ▸ e) (h'.1 y hy')
    · exact absurd (hya ▸ e).symm (h'.1 x hx')
    · exact ih h'.2 hx' hy'

/-- A walk loses no size: what was filled against a sequence number, what rests under
it and what was cancelled under it add up to what rested under it before. -/
theorem walk_frame (s : Side) (limit taker n : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      filledBy n (walk s limit taker ms left led).fills
        + restingSize n (walk s limit taker ms left led).book
        + restingSize n (walk s limit taker ms left led).selfCancelled = restingSize n ms
  | [], left, led => by simp [walk, filledBy, restingSize]
  | m :: ms, left, led => by
    unfold walk
    split
    · simp [filledBy, restingSize]
    · split
      · have ih := walk_frame s limit taker n ms left led
        simp only [restingSize] at ih ⊢
        split <;> omega
      · split
        · have ih := walk_frame s limit taker n ms (left - m.size) (settle s taker m m.size led)
          simp only [filledBy, restingSize] at ih ⊢
          split <;> omega
        · rename_i hle
          simp only [filledBy, restingSize]
          split <;> omega

/-- Only the taker's own makers are cancelled, and each of them is cancelled or stays
resting unchanged. -/
theorem walk_self (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      (∀ o ∈ (walk s limit taker ms left led).selfCancelled, o.seat = taker ∧ o ∈ ms) ∧
      (∀ o ∈ ms, o.seat = taker →
        o ∈ (walk s limit taker ms left led).book ∨
          o ∈ (walk s limit taker ms left led).selfCancelled)
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · exact ⟨fun o ho => by simp at ho, fun o ho _ => Or.inl ho⟩
    · rename_i hc
      split
      · rename_i hs
        obtain ⟨h1, h2⟩ := walk_self s limit taker ms left led
        refine ⟨fun o ho => ?_, fun o ho hseat => ?_⟩
        · simp at ho
          rcases ho with rfl | ho
          · exact ⟨hs, List.mem_cons_self ..⟩
          · obtain ⟨a, b⟩ := h1 o ho
            exact ⟨a, List.mem_cons_of_mem _ b⟩
        · rcases List.mem_cons.mp ho with rfl | ho'
          · exact Or.inr (List.mem_cons_self ..)
          · rcases h2 o ho' hseat with h | h
            · exact Or.inl h
            · exact Or.inr (List.mem_cons_of_mem _ h)
      · rename_i hs
        split
        · obtain ⟨h1, h2⟩ := walk_self s limit taker ms (left - m.size) (settle s taker m m.size led)
          refine ⟨fun o ho => ?_, fun o ho hseat => ?_⟩
          · obtain ⟨a, b⟩ := h1 o ho
            exact ⟨a, List.mem_cons_of_mem _ b⟩
          · rcases List.mem_cons.mp ho with rfl | ho'
            · exact absurd hseat hs
            · exact h2 o ho' hseat
        · refine ⟨fun o ho => by simp at ho, fun o ho hseat => ?_⟩
          rcases List.mem_cons.mp ho with rfl | ho'
          · exact absurd hseat hs
          · exact Or.inl (List.mem_cons_of_mem _ ho')

theorem walk_uncrossed (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger), Sorted s.opp ms →
      0 < (walk s limit taker ms left led).left →
      ∀ y ∈ (walk s limit taker ms left led).book, atLimit s limit y.price = false
  | [], left, led, _, _ => by simp [walk]
  | m :: ms, left, led, h, hpos => by
    have h' := List.pairwise_cons.mp h
    revert hpos
    unfold walk
    split
    · rename_i hc
      intro hpos
      have hnc : atLimit s limit m.price = false := by
        rcases hc with hc | hc
        · simp [hc] at hpos
        · exact hc
      intro y hy
      simp at hy
      rcases hy with rfl | hy
      · exact hnc
      · have := h'.1 y hy
        cases s <;>
          simp only [Side.opp, prio, atLimit, decide_eq_true_eq, decide_eq_false_iff_not] at * <;>
          omega
    · split
      · intro hpos
        simpa using walk_uncrossed s limit taker ms left led h'.2 (by simpa using hpos)
      · split
        · intro hpos
          simpa using walk_uncrossed s limit taker ms _ _ h'.2 (by simpa using hpos)
        · intro hpos
          simp at hpos

def toFill (o : Order) : Fill := ⟨o.price, o.size, o.seat, o.seq⟩

/-- Fills consume makers in book order: some number of makers are filled in full,
skipping the taker's own orders, then at most one more is filled in part. -/
theorem walk_fills_shape (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      ∃ (k : Nat) (p : Option Fill),
        (walk s limit taker ms left led).fills
          = ((ms.filter (fun o => o.seat != taker)).take k).map toFill ++ p.toList ∧
        ∀ f, p = some f → ∃ m : Order,
          ((ms.filter (fun o => o.seat != taker)).drop k).head? = some m ∧
          f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq ∧ f.size ≤ m.size
  | [], left, led => ⟨0, none, by simp [walk], by simp⟩
  | m :: ms, left, led => by
    unfold walk
    split
    · exact ⟨0, none, by simp, by simp⟩
    · rename_i hc
      split
      · rename_i hs
        obtain ⟨k, p, h1, h2⟩ := walk_fills_shape s limit taker ms left led
        have hf : (m :: ms).filter (fun o => o.seat != taker) = ms.filter (fun o => o.seat != taker) := by
          simp [hs]
        rw [hf]
        exact ⟨k, p, by simpa using h1, h2⟩
      · rename_i hs
        split
        · rename_i hle
          obtain ⟨k, p, h1, h2⟩ :=
            walk_fills_shape s limit taker ms (left - m.size) (settle s taker m m.size led)
          refine ⟨k + 1, p, ?_, ?_⟩
          · have hs' : (m.seat != taker) = true := by simpa using hs
            simp [hs', h1, toFill]
          · have hs' : (m.seat != taker) = true := by simpa using hs
            simpa [List.filter_cons, hs'] using h2
        · rename_i hle
          have hs' : (m.seat != taker) = true := by simpa using hs
          refine ⟨0, some ⟨m.price, left, m.seat, m.seq⟩, by simp, ?_⟩
          intro f hf
          simp at hf
          subst hf
          exact ⟨m, by simp [hs'], rfl, rfl, rfl, by show left ≤ m.size; omega⟩

theorem place_fills (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).2.fills
      = (walk s limit seat (st.book.opp s) size st.ledger).fills := by
  unfold place; dsimp only; split <;> rfl

theorem place_ledger (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).1.ledger
      = (walk s limit seat (st.book.opp s) size st.ledger).ledger := by
  unfold place; dsimp only; split <;> rfl

/-- Size accounting: what was filled, what rests and what is cancelled add up to
the order's size. -/
theorem place_size (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    totalSize (place st s limit size seat tif).2.fills
      + (place st s limit size seat tif).2.rested
      + (place st s limit size seat tif).2.cancelled = size := by
  have := walk_size s limit seat (st.book.opp s) size st.ledger
  unfold place; dsimp only; split <;> simp <;> omega

/-- Every fill is at the taker's limit price or better. -/
theorem place_price_limit (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    ∀ f ∈ (place st s limit size seat tif).2.fills, atLimit s limit f.price = true := by
  rw [place_fills]
  exact walk_price_limit s limit seat _ _ _

/-- The fills are the opposite orders in book order (the taker's own orders skipped),
each in full, followed by at most one partial fill of the next one. -/
theorem place_fills_shape (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    ∃ (k : Nat) (p : Option Fill),
      (place st s limit size seat tif).2.fills
        = (((st.book.opp s).filter (fun o => o.seat != seat)).take k).map toFill ++ p.toList ∧
      ∀ f, p = some f → ∃ m : Order,
        (((st.book.opp s).filter (fun o => o.seat != seat)).drop k).head? = some m ∧
        f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq ∧ f.size ≤ m.size := by
  rw [place_fills]
  exact walk_fills_shape s limit seat _ _ _

theorem place_book (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).1.book =
      if tif = Tif.gtc ∧ 0 < (walk s limit seat (st.book.opp s) size st.ledger).left then
        Book.assemble s
          (insertOrder s ⟨limit, (walk s limit seat (st.book.opp s) size st.ledger).left, st.next, seat⟩
            (st.book.own s))
          (walk s limit seat (st.book.opp s) size st.ledger).book
      else
        Book.assemble s (st.book.own s) (walk s limit seat (st.book.opp s) size st.ledger).book := by
  unfold place; dsimp only
  by_cases h : tif = Tif.gtc ∧ 0 < (walk s limit seat (st.book.opp s) size st.ledger).left
  · simp only [h, and_self, ↓reduceIte]
  · simp only [h, ↓reduceIte]

theorem own_assemble (s : Side) (own opp : List Order) : (Book.assemble s own opp).own s = own := by
  cases s <;> rfl

theorem opp_assemble (s : Side) (own opp : List Order) : (Book.assemble s own opp).opp s = opp := by
  cases s <;> rfl

/-- Every placed order takes a sequence number: the counter moves up by one. -/
theorem place_next (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).1.next = st.next + 1 := by
  unfold place; dsimp only; split <;> rfl

theorem place_opp (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).1.book.opp s
      = (walk s limit seat (st.book.opp s) size st.ledger).book := by
  unfold place; dsimp only; split <;> exact opp_assemble ..

theorem place_selfCancelled (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (place st s limit size seat tif).2.selfCancelled
      = (walk s limit seat (st.book.opp s) size st.ledger).selfCancelled := by
  unfold place; dsimp only; split <;> rfl

/-- The taker's own side changes only by the new order: if something rests, it is
exactly one new order with this order's sequence number; otherwise nothing changes. -/
theorem place_own_side (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (0 < (place st s limit size seat tif).2.rested →
      ((place st s limit size seat tif).1.book.own s).Perm
        (⟨limit, (place st s limit size seat tif).2.rested, st.next, seat⟩ :: st.book.own s)) ∧
    ((place st s limit size seat tif).2.rested = 0 →
      (place st s limit size seat tif).1.book.own s = st.book.own s) := by
  unfold place; dsimp only; split
  · rename_i hc
    exact ⟨fun _ => (own_assemble ..).symm ▸ insertOrder_perm .., fun h => by
      have := hc.2; simp only at h; omega⟩
  · exact ⟨fun h => absurd h (Nat.lt_irrefl 0), fun _ => own_assemble ..⟩

/-- Only the taker's own makers are cancelled, and each of its makers either still rests
unchanged or was cancelled. -/
theorem place_self_cancel (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    (∀ o ∈ (place st s limit size seat tif).2.selfCancelled,
      o.seat = seat ∧ o ∈ st.book.opp s) ∧
    (∀ o ∈ st.book.opp s, o.seat = seat →
      o ∈ (place st s limit size seat tif).1.book.opp s ∨
        o ∈ (place st s limit size seat tif).2.selfCancelled) := by
  rw [place_selfCancelled, place_opp]
  exact walk_self s limit seat _ _ _

theorem Book.Ordered.own {b : Book} (h : b.Ordered) (s : Side) : Sorted s (b.own s) := by
  cases s
  · exact h.1
  · exact h.2

theorem Book.Ordered.opp {b : Book} (h : b.Ordered) (s : Side) : Sorted s.opp (b.opp s) := by
  cases s
  · exact h.2
  · exact h.1

theorem ordered_assemble {s : Side} {own opp : List Order}
    (h1 : Sorted s own) (h2 : Sorted s.opp opp) : (Book.assemble s own opp).Ordered := by
  cases s
  · exact ⟨h1, h2⟩
  · exact ⟨h2, h1⟩

/-- Book order is preserved by `place`. -/
theorem place_ordered (st : State) (s : Side) (limit size seat : Nat) (tif : Tif)
    (h : st.book.Ordered) : (place st s limit size seat tif).1.book.Ordered := by
  have hw := walk_sorted s limit seat (st.book.opp s) size st.ledger (h.opp s)
  unfold place; dsimp only; split
  · exact ordered_assemble (sorted_insertOrder s _ _ (h.own s)) hw
  · exact ordered_assemble (h.own s) hw

/-- A successful `cancel` found an order of `seat` with sequence number `n` and removed
exactly that from both sides of the book. -/
theorem cancel_some {st st' : State} {seat n : Nat} (h : cancel st seat n = some st') :
    (st.book.bids.any (owns seat n) || st.book.asks.any (owns seat n)) = true ∧
      st' = { st with
        book := ⟨st.book.bids.filter (fun o => !owns seat n o),
          st.book.asks.filter (fun o => !owns seat n o)⟩ } := by
  unfold cancel at h
  split at h
  · rename_i hc
    cases h
    exact ⟨hc, rfl⟩
  · cases h

/-- Book order is preserved by `cancel`. -/
theorem cancel_ordered (st st' : State) (seat n : Nat) (h : st.book.Ordered)
    (hc : cancel st seat n = some st') : st'.book.Ordered := by
  obtain ⟨-, rfl⟩ := cancel_some hc
  exact ⟨List.Pairwise.sublist (List.filter_sublist ..) h.1,
    List.Pairwise.sublist (List.filter_sublist ..) h.2⟩

/-- Only the owner can cancel: a successful `cancel` means `seat` had a resting order
with sequence number `n`. -/
theorem cancel_owner (st st' : State) (seat n : Nat) (hc : cancel st seat n = some st') :
    ∃ s, ∃ o ∈ st.book.own s, o.seq = n ∧ o.seat = seat := by
  obtain ⟨h, -⟩ := cancel_some hc
  simp only [Bool.or_eq_true, List.any_eq_true, owns, Bool.and_eq_true, beq_iff_eq] at h
  rcases h with ⟨o, ho, h1, h2⟩ | ⟨o, ho, h1, h2⟩
  · exact ⟨.bid, o, ho, h1, h2⟩
  · exact ⟨.ask, o, ho, h1, h2⟩

/-- `cancel` touches nothing else: every resting order with another sequence number
is still resting afterwards. -/
theorem cancel_keeps (st st' : State) (seat n : Nat) (hc : cancel st seat n = some st')
    (s : Side) (o : Order) (ho : o ∈ st.book.own s) (hn : o.seq ≠ n) :
    o ∈ st'.book.own s := by
  obtain ⟨-, rfl⟩ := cancel_some hc
  cases s <;> simp_all [Book.own, owns]

/-- The sum of cash over all seats is unchanged by `place`. -/
theorem place_cash (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    totalCash (place st s limit size seat tif).1.ledger = totalCash st.ledger := by
  rw [place_ledger]
  exact walk_cash s limit seat _ _ _

/-- No account moves on a cancel. -/
theorem cancel_ledger (st st' : State) (seat n : Nat) (hc : cancel st seat n = some st') :
    st'.ledger = st.ledger := by
  obtain ⟨-, rfl⟩ := cancel_some hc
  rfl

/-- The sum of base positions over all seats is unchanged by `place`. -/
theorem place_base (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    totalBase (place st s limit size seat tif).1.ledger = totalBase st.ledger := by
  rw [place_ledger]
  exact walk_base s limit seat _ _ _

/-- No order on the bid side is priced at or above any order on the ask side. -/
def Uncrossed (b : Book) : Prop := ∀ x ∈ b.bids, ∀ y ∈ b.asks, x.price < y.price

/-- No crossed book: if no bid was priced at or above an ask before `place`, none is
afterwards. -/
theorem place_uncrossed (st : State) (s : Side) (limit size seat : Nat) (tif : Tif)
    (ho : st.book.Ordered) (hu : Uncrossed st.book) :
    Uncrossed (place st s limit size seat tif).1.book := by
  have hw := walk_uncrossed s limit seat (st.book.opp s) size st.ledger (ho.opp s)
  have hp := walk_book_from s limit seat (st.book.opp s) size st.ledger
  rw [place_book]
  cases s
  · simp only [Book.opp, Book.own, Side.opp, Book.assemble] at hw hp ⊢
    by_cases hc : tif = Tif.gtc ∧ 0 < (walk Side.bid limit seat st.book.asks size st.ledger).left
    · simp only [hc, and_self, ↓reduceIte]
      intro x hx y hy
      rcases mem_insertOrder .bid _ x _ hx with rfl | hx
      · have := hw hc.2 y hy
        simp [atLimit] at this
        simpa using this
      · obtain ⟨z, hz, hzy, -⟩ := hp y hy
        have := hu x hx z hz
        omega
    · simp only [hc, ↓reduceIte]
      intro x hx y hy
      obtain ⟨z, hz, hzy, -⟩ := hp y hy
      have := hu x hx z hz
      omega
  · simp only [Book.opp, Book.own, Side.opp, Book.assemble] at hw hp ⊢
    by_cases hc : tif = Tif.gtc ∧ 0 < (walk Side.ask limit seat st.book.bids size st.ledger).left
    · simp only [hc, and_self, ↓reduceIte]
      intro x hx y hy
      rcases mem_insertOrder .ask _ y _ hy with rfl | hy
      · have := hw hc.2 x hx
        simp [atLimit] at this
        simpa using this
      · obtain ⟨z, hz, hzx, -⟩ := hp x hx
        have := hu z hz y hy
        omega
    · simp only [hc, ↓reduceIte]
      intro x hx y hy
      obtain ⟨z, hz, hzx, -⟩ := hp x hx
      have := hu z hz y hy
      omega

/-- No crossed book: a `cancel` cannot cross a book. -/
theorem cancel_uncrossed (st st' : State) (seat n : Nat) (hu : Uncrossed st.book)
    (hc : cancel st seat n = some st') : Uncrossed st'.book := by
  obtain ⟨-, rfl⟩ := cancel_some hc
  intro x hx y hy
  exact hu x (List.mem_filter.mp hx).1 y (List.mem_filter.mp hy).1

end NoirWire
