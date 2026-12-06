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
      Sorted s.opp (pre ++ m :: ms) → Distinct (pre ++ m :: ms) →
      (∀ x ∈ pre, x.seat = taker) → m.seat ≠ taker →
      atLimit s limit m.price = true → 0 < left →
      ∃ f fs, (walk s limit taker (pre ++ m :: ms) left led).fills = f :: fs ∧
        f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq ∧
        f.size = min left m.size ∧
        (left < m.size → ∃ r ∈ (walk s limit taker (pre ++ m :: ms) left led).book,
          r.seq = m.seq ∧ r.size = m.size - left ∧ r.price = m.price ∧ r.seat = m.seat) ∧
        (m.size ≤ left → ∀ r ∈ (walk s limit taker (pre ++ m :: ms) left led).book,
          r.seq ≠ m.seq)
  | [], m, ms, left, led, _, hd, _, hs, hp, hleft => by
    simp only [List.nil_append] at hd ⊢
    unfold walk
    have h1 : ¬ (left = 0 ∨ atLimit s limit m.price = false) := by
      rintro (h | h)
      · omega
      · rw [hp] at h; cases h
    simp only [h1, hs, ↓reduceIte]
    split
    · rename_i hle
      refine ⟨_, _, rfl, rfl, rfl, rfl, ?_, fun h => by omega, fun _ r hr => ?_⟩
      · show m.size = min left m.size
        omega
      · obtain ⟨x, hx, -, e, -⟩ := walk_book_from s limit taker ms _ _ r hr
        exact fun h => (List.pairwise_cons.mp hd).1 x hx (e ▸ h).symm
    · rename_i hle
      refine ⟨_, _, rfl, rfl, rfl, rfl, ?_,
        fun _ => ⟨_, List.mem_cons_self .., rfl, rfl, rfl, rfl⟩, fun h => by omega⟩
      show left = min left m.size
      omega
  | x :: pre, m, ms, left, led, hsort, hd, hpre, hs, hp, hleft => by
    rw [List.cons_append] at hsort hd ⊢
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
    exact walk_first s limit taker pre m ms left led hsort'.2 (List.pairwise_cons.mp hd).2
      (fun y hy => hpre y (List.mem_cons_of_mem _ hy)) hs hp hleft

/-- A taker whose limit reaches the best order of another seat, with positive size, gets
at least one fill, and its first fill is at that order's price, against that order, for
the smaller of what the taker has and what the order has, so for a positive size. If the
taker has less than the order, the order stays under its sequence number with the rest;
otherwise it is gone. The best order of another seat is the first one that is not the
taker's own; the taker's own orders in front of it are skipped by the self-trade rule,
and in a reachable state they sit at least as well priced as it, so they reach the limit
too. -/
theorem place_first_fill {st : State} (hr : Reachable st) (s : Side) (limit size seat : Nat)
    (tif : Tif) (pre : List Order) (m : Order) (ms : List Order)
    (hbook : st.book.opp s = pre ++ m :: ms) (hpre : ∀ x ∈ pre, x.seat = seat)
    (hm : m.seat ≠ seat) (hlim : atLimit s limit m.price = true) (hsize : 0 < size) :
    ∃ f fs, (place st s limit size seat tif).2.fills = f :: fs ∧
      f.price = m.price ∧ f.makerSeat = m.seat ∧ f.makerSeq = m.seq ∧
      f.size = min size m.size ∧ 0 < f.size ∧
      (size < m.size → ∃ r ∈ (place st s limit size seat tif).1.book.opp s,
        r.seq = m.seq ∧ r.size = m.size - f.size ∧ r.price = m.price ∧ r.seat = m.seat) ∧
      (m.size ≤ size → ∀ r ∈ (place st s limit size seat tif).1.book.opp s, r.seq ≠ m.seq) := by
  have hmem : m ∈ st.book.own s.opp := by
    show m ∈ st.book.opp s
    rw [hbook]; exact List.mem_append_right _ (List.mem_cons_self ..)
  have hpos := (hr.valid.live s.opp m hmem).1
  have hso := hr.valid.ordered.opp s
  have hdist := (hr.valid.unique.split s).2.1
  rw [place_fills, place_opp]
  rw [hbook] at hso hdist ⊢
  obtain ⟨f, fs, h, h1, h2, h3, h4, h5, h6⟩ :=
    walk_first s limit seat pre m ms size st.ledger hso hdist hpre hm hlim hsize
  refine ⟨f, fs, h, h1, h2, h3, h4, ?_, fun hl => ?_, h6⟩
  · rw [h4]; exact Nat.lt_min.mpr ⟨hsize, hpos⟩
  · obtain ⟨r, hr', a, b, c, d⟩ := h5 hl
    exact ⟨r, hr', a, by rw [h4, Nat.min_eq_left (Nat.le_of_lt hl)]; exact b, c, d⟩

end NoirWire
