import NoirWire.Valid

/-!
# Liveness

The promises so far say what the book never does. These say what it always does: a
seat can always take back an order it has resting, and an order that reaches the best
order of another seat trades.
-/

namespace NoirWire

/-- In any state, a seat can cancel any order it owns that rests: `cancel` answers `some`. -/
theorem cancel_resting (st : State) (s : Side) (o : Order) (ho : o ∈ st.book.own s) :
    ∃ st', cancel st o.seat o.seq = some st' := by
  unfold cancel
  split
  · exact ⟨_, rfl⟩
  · rename_i hn
    exfalso
    apply hn
    have h : owns o.seat o.seq o = true := by simp [owns]
    cases s
    · simp only [Bool.or_eq_true, List.any_eq_true]
      exact Or.inl ⟨o, ho, h⟩
    · simp only [Bool.or_eq_true, List.any_eq_true]
      exact Or.inr ⟨o, ho, h⟩

theorem walk_first (s : Side) (limit taker : Nat) :
    ∀ (pre : List Order) (m : Order) (ms : List Order) (left : Nat) (led : Ledger),
      Sorted s.opp (pre ++ m :: ms) → (∀ x ∈ pre, x.seat = taker) → m.seat ≠ taker →
      atLimit s limit m.price = true → 0 < left →
      ∃ f fs, (walk s limit taker (pre ++ m :: ms) left led).fills = f :: fs ∧
        f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq
  | [], m, ms, left, led, _, _, hs, hp, hleft => by
    simp only [List.nil_append]
    unfold walk
    have h1 : ¬ (left = 0 ∨ atLimit s limit m.price = false) := by
      rintro (h | h)
      · omega
      · rw [hp] at h; cases h
    simp only [h1, hs, ↓reduceIte]
    split
    · exact ⟨_, _, rfl, rfl, rfl, rfl⟩
    · exact ⟨_, _, rfl, rfl, rfl, rfl⟩
  | x :: pre, m, ms, left, led, hsort, hpre, hs, hp, hleft => by
    rw [List.cons_append] at hsort ⊢
    have hsort' := List.pairwise_cons.mp hsort
    have hxm : prio s.opp x m = true := hsort'.1 m (by simp)
    have hx : atLimit s limit x.price = true := by
      cases s <;> simp [Side.opp, prio, atLimit] at hxm hp ⊢ <;> omega
    unfold walk
    have h1 : ¬ (left = 0 ∨ atLimit s limit x.price = false) := by
      rintro (h | h)
      · omega
      · rw [hx] at h; cases h
    have hxs := hpre x (List.mem_cons_self ..)
    simp only [h1, hxs, ↓reduceIte]
    obtain ⟨f, fs, h, h2, h3, h4⟩ := walk_first s limit taker pre m ms left led hsort'.2
      (fun y hy => hpre y (List.mem_cons_of_mem _ hy)) hs hp hleft
    exact ⟨f, fs, h, h2, h3, h4⟩

/-- A taker whose limit reaches the best order of another seat, with positive size, gets
at least one fill, and its first fill is at that order's price, against that order. The
best order of another seat is the first one that is not the taker's own; the taker's own
orders in front of it are skipped by the self-trade rule, and in a reachable state they
sit at least as well priced as it, so they reach the limit too. -/
theorem place_first_fill {st : State} (hr : Reachable st) (s : Side) (limit size seat : Nat)
    (tif : Tif) (pre : List Order) (m : Order) (ms : List Order)
    (hbook : st.book.opp s = pre ++ m :: ms) (hpre : ∀ x ∈ pre, x.seat = seat)
    (hm : m.seat ≠ seat) (hlim : atLimit s limit m.price = true) (hsize : 0 < size) :
    ∃ f fs, (place st s limit size seat tif).2.fills = f :: fs ∧
      f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq := by
  rw [place_fills]
  have hso := hr.valid.ordered.opp s
  rw [hbook] at hso ⊢
  exact walk_first s limit seat pre m ms size st.ledger hso hpre hm hlim hsize

end NoirWire
