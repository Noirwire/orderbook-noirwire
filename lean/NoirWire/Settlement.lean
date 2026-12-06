import NoirWire.Proofs

/-!
# Exact settlement and best execution

Conservation says money is neither created nor destroyed. These theorems say where it
goes: the taker pays or receives exactly the notional of its fills, each maker gets the
opposite of what it made, no other seat is touched, and an order that is not fully
filled has taken everything it could.
-/

namespace NoirWire

/-- The account of a seat: its first ledger entry, or an empty account if it has none. -/
def accountOf (k : Nat) : Ledger → Account
  | [] => ⟨0, 0⟩
  | (j, a) :: rest => if j = k then a else accountOf k rest

/-- Quote value of a list of fills, each at its own price. -/
def notional : List Fill → Int
  | [] => 0
  | f :: fs => (f.price : Int) * (f.size : Int) + notional fs

/-- The fills made by one maker seat. -/
def fillsBy (j : Nat) (fs : List Fill) : List Fill := fs.filter (fun f => f.makerSeat == j)

/-- Plus one for a taker that buys, minus one for a taker that sells. -/
def Side.sign : Side → Int
  | .bid => 1
  | .ask => -1

theorem fillsBy_cons (j : Nat) (f : Fill) (fs : List Fill) :
    fillsBy j (f :: fs) = if f.makerSeat = j then f :: fillsBy j fs else fillsBy j fs := by
  simp [fillsBy, List.filter_cons]

theorem fillsBy_nil (j : Nat) : fillsBy j [] = [] := rfl

theorem accountOf_credit_same (k : Nat) (dc db : Int) :
    ∀ l : Ledger, accountOf k (credit k dc db l)
      = ⟨(accountOf k l).cash + dc, (accountOf k l).base + db⟩
  | [] => by simp [credit, accountOf]
  | (j, a) :: rest => by
    unfold credit
    split
    · rename_i h
      subst h
      simp [accountOf]
    · rename_i h
      simp [accountOf, h, accountOf_credit_same k dc db rest]

theorem accountOf_credit_ne {j k : Nat} (h : j ≠ k) (dc db : Int) :
    ∀ l : Ledger, accountOf j (credit k dc db l) = accountOf j l
  | [] => by simp [credit, accountOf, h.symm]
  | (i, a) :: rest => by
    unfold credit
    split
    · rename_i hik
      subst hik
      simp [accountOf, h.symm]
    · simp [accountOf, accountOf_credit_ne h dc db rest]

theorem accountOf_settle_taker (s : Side) {taker : Nat} (m : Order) (size : Nat) (led : Ledger)
    (h : m.seat ≠ taker) :
    accountOf taker (settle s taker m size led)
      = ⟨(accountOf taker led).cash - s.sign * ((m.price : Int) * (size : Int)),
         (accountOf taker led).base + s.sign * (size : Int)⟩ := by
  have h' : taker ≠ m.seat := fun e => h e.symm
  cases s <;> simp [settle, Side.sign, accountOf_credit_ne h', accountOf_credit_same] <;> omega

theorem accountOf_settle_maker (s : Side) {taker : Nat} (m : Order) (size : Nat) (led : Ledger)
    (h : m.seat ≠ taker) :
    accountOf m.seat (settle s taker m size led)
      = ⟨(accountOf m.seat led).cash + s.sign * ((m.price : Int) * (size : Int)),
         (accountOf m.seat led).base - s.sign * (size : Int)⟩ := by
  cases s <;> simp [settle, Side.sign, accountOf_credit_ne h, accountOf_credit_same] <;> omega

theorem accountOf_settle_other (s : Side) {taker j : Nat} (m : Order) (size : Nat) (led : Ledger)
    (h1 : j ≠ taker) (h2 : j ≠ m.seat) :
    accountOf j (settle s taker m size led) = accountOf j led := by
  cases s <;> simp [settle, accountOf_credit_ne h1, accountOf_credit_ne h2]

theorem walk_taker (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      (accountOf taker (walk s limit taker ms left led).ledger).cash
          = (accountOf taker led).cash
            - s.sign * notional (walk s limit taker ms left led).fills ∧
      (accountOf taker (walk s limit taker ms left led).ledger).base
          = (accountOf taker led).base
            + s.sign * (totalSize (walk s limit taker ms left led).fills : Int)
  | [], left, led => by simp [walk, notional, totalSize]
  | m :: ms, left, led => by
    unfold walk
    split
    · simp [notional, totalSize]
    · split
      · simpa using walk_taker s limit taker ms left led
      · rename_i hs
        split
        · have ih := walk_taker s limit taker ms (left - m.size) (settle s taker m m.size led)
          have e := accountOf_settle_taker s m m.size led hs
          rw [e] at ih
          simp only [notional, totalSize]
          cases s <;> simp only [Side.sign] at ih ⊢ <;> omega
        · have e := accountOf_settle_taker s m left led hs
          rw [e]
          simp only [notional, totalSize]
          cases s <;> simp only [Side.sign] <;> omega

theorem walk_maker (s : Side) (limit taker j : Nat) (hj : j ≠ taker) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      (accountOf j (walk s limit taker ms left led).ledger).cash
          = (accountOf j led).cash
            + s.sign * notional (fillsBy j (walk s limit taker ms left led).fills) ∧
      (accountOf j (walk s limit taker ms left led).ledger).base
          = (accountOf j led).base
            - s.sign * (totalSize (fillsBy j (walk s limit taker ms left led).fills) : Int)
  | [], left, led => by simp [walk, fillsBy, notional, totalSize]
  | m :: ms, left, led => by
    unfold walk
    split
    · simp [fillsBy, notional, totalSize]
    · split
      · simpa using walk_maker s limit taker j hj ms left led
      · rename_i hs
        split
        · have ih := walk_maker s limit taker j hj ms (left - m.size) (settle s taker m m.size led)
          simp only [fillsBy_cons]
          by_cases hm : m.seat = j
          · subst hm
            have e := accountOf_settle_maker s m m.size led hs
            rw [e] at ih
            simp only [ite_true, notional, totalSize]
            cases s <;> simp only [Side.sign] at ih ⊢ <;> omega
          · have e := accountOf_settle_other s m m.size led hj (Ne.symm hm)
            rw [e] at ih
            simpa [hm] using ih
        · simp only [fillsBy_cons, fillsBy_nil]
          by_cases hm : m.seat = j
          · subst hm
            have e := accountOf_settle_maker s m left led hs
            rw [e]
            simp only [ite_true, notional, totalSize]
            cases s <;> simp only [Side.sign] <;> omega
          · have e := accountOf_settle_other s m left led hj (Ne.symm hm)
            rw [e]
            simp [hm, notional, totalSize]

/-- A buyer pays exactly price times size over its fills and receives exactly the
filled size. -/
theorem place_buy_taker (st : State) (limit size seat seq : Nat) (tif : Tif) :
    (accountOf seat (place st .bid limit size seat seq tif).1.ledger).cash
        = (accountOf seat st.ledger).cash - notional (place st .bid limit size seat seq tif).2.fills ∧
    (accountOf seat (place st .bid limit size seat seq tif).1.ledger).base
        = (accountOf seat st.ledger).base
          + (totalSize (place st .bid limit size seat seq tif).2.fills : Int) := by
  rw [place_ledger, place_fills]
  have h := walk_taker .bid limit seat (st.book.opp .bid) size st.ledger
  simp only [Side.sign] at h
  omega

/-- A seller receives exactly price times size over its fills and gives up exactly the
filled size. -/
theorem place_sell_taker (st : State) (limit size seat seq : Nat) (tif : Tif) :
    (accountOf seat (place st .ask limit size seat seq tif).1.ledger).cash
        = (accountOf seat st.ledger).cash + notional (place st .ask limit size seat seq tif).2.fills ∧
    (accountOf seat (place st .ask limit size seat seq tif).1.ledger).base
        = (accountOf seat st.ledger).base
          - (totalSize (place st .ask limit size seat seq tif).2.fills : Int) := by
  rw [place_ledger, place_fills]
  have h := walk_taker .ask limit seat (st.book.opp .ask) size st.ledger
  simp only [Side.sign] at h
  omega

/-- Against a buyer, each maker seat receives exactly price times size over the fills it
made and gives up exactly their size. -/
theorem place_buy_maker (st : State) (limit size seat seq : Nat) (tif : Tif) (j : Nat)
    (hj : j ≠ seat) :
    (accountOf j (place st .bid limit size seat seq tif).1.ledger).cash
        = (accountOf j st.ledger).cash
          + notional (fillsBy j (place st .bid limit size seat seq tif).2.fills) ∧
    (accountOf j (place st .bid limit size seat seq tif).1.ledger).base
        = (accountOf j st.ledger).base
          - (totalSize (fillsBy j (place st .bid limit size seat seq tif).2.fills) : Int) := by
  rw [place_ledger, place_fills]
  have h := walk_maker .bid limit seat j hj (st.book.opp .bid) size st.ledger
  simp only [Side.sign] at h
  omega

/-- Against a seller, each maker seat pays exactly price times size over the fills it
made and receives exactly their size. -/
theorem place_sell_maker (st : State) (limit size seat seq : Nat) (tif : Tif) (j : Nat)
    (hj : j ≠ seat) :
    (accountOf j (place st .ask limit size seat seq tif).1.ledger).cash
        = (accountOf j st.ledger).cash
          - notional (fillsBy j (place st .ask limit size seat seq tif).2.fills) ∧
    (accountOf j (place st .ask limit size seat seq tif).1.ledger).base
        = (accountOf j st.ledger).base
          + (totalSize (fillsBy j (place st .ask limit size seat seq tif).2.fills) : Int) := by
  rw [place_ledger, place_fills]
  have h := walk_maker .ask limit seat j hj (st.book.opp .ask) size st.ledger
  simp only [Side.sign] at h
  omega

/-- A seat that is neither the taker nor the maker of any fill keeps exactly its cash
and base. -/
theorem place_bystander (st : State) (s : Side) (limit size seat seq : Nat) (tif : Tif)
    (j : Nat) (hj : j ≠ seat)
    (hf : ∀ f ∈ (place st s limit size seat seq tif).2.fills, f.makerSeat ≠ j) :
    (accountOf j (place st s limit size seat seq tif).1.ledger).cash = (accountOf j st.ledger).cash ∧
    (accountOf j (place st s limit size seat seq tif).1.ledger).base
      = (accountOf j st.ledger).base := by
  have hnil : fillsBy j (place st s limit size seat seq tif).2.fills = [] := by
    simp only [fillsBy, List.filter_eq_nil_iff, beq_iff_eq]
    exact hf
  rw [place_ledger]
  have h := walk_maker s limit seat j hj (st.book.opp s) size st.ledger
  rw [place_fills] at hnil
  rw [hnil] at h
  simpa [notional, totalSize] using h

theorem place_rested_cancelled (st : State) (s : Side) (limit size seat seq : Nat) (tif : Tif) :
    (place st s limit size seat seq tif).2.rested + (place st s limit size seat seq tif).2.cancelled
      = (walk s limit seat (st.book.opp s) size st.ledger).left := by
  unfold place; dsimp only; split <;> simp

/-- Best execution: if any of the order is left over, resting or cancelled, no order
remaining on the opposite side of the new book is at the taker's limit or better. -/
theorem place_best_execution (st : State) (s : Side) (limit size seat seq : Nat) (tif : Tif)
    (ho : st.book.Ordered)
    (h : 0 < (place st s limit size seat seq tif).2.rested
      + (place st s limit size seat seq tif).2.cancelled) :
    ∀ o ∈ (place st s limit size seat seq tif).1.book.opp s, atLimit s limit o.price = false := by
  rw [place_rested_cancelled] at h
  have hw := walk_uncrossed s limit seat (st.book.opp s) size st.ledger (ho.opp s) h
  have hb : (place st s limit size seat seq tif).1.book.opp s
      = (walk s limit seat (st.book.opp s) size st.ledger).book := by
    rw [place_book]
    split <;> cases s <;> rfl
  rw [hb]
  exact hw

end NoirWire
