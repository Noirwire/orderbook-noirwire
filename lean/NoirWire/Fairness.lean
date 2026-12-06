import NoirWire.Valid

/-!
# Identity does not matter

Renaming seats by an injective function changes nothing about how orders match or
settle: placing as the renamed seat in the renamed state gives the renamed outcome, and
likewise for cancel. Who you are never changes how an order matches or settles; only
which seat owns which order does, through the self-trade rule.
-/

namespace NoirWire

/-- The order with its seat renamed. -/
def renameOrder (σ : Nat → Nat) (o : Order) : Order := { o with seat := σ o.seat }

/-- The fill with its maker seat renamed. -/
def renameFill (σ : Nat → Nat) (f : Fill) : Fill := { f with makerSeat := σ f.makerSeat }

/-- The ledger with its seats renamed. -/
def renameLedger (σ : Nat → Nat) (l : Ledger) : Ledger := l.map fun p => (σ p.1, p.2)

/-- The book with every resting order's seat renamed. -/
def renameBook (σ : Nat → Nat) (b : Book) : Book :=
  ⟨b.bids.map (renameOrder σ), b.asks.map (renameOrder σ)⟩

/-- The state with every seat renamed, in the book and in the ledger. -/
def renameState (σ : Nat → Nat) (st : State) : State :=
  ⟨renameBook σ st.book, renameLedger σ st.ledger, st.next⟩

/-- The outcome of a place with every seat renamed. -/
def renameResult (σ : Nat → Nat) (r : PlaceResult) : PlaceResult :=
  { r with fills := r.fills.map (renameFill σ), selfCancelled := r.selfCancelled.map (renameOrder σ) }

/-- The result of a walk with every seat renamed. -/
def renameWalk (σ : Nat → Nat) (w : Walk) : Walk :=
  { w with
    fills := w.fills.map (renameFill σ)
    selfCancelled := w.selfCancelled.map (renameOrder σ)
    book := w.book.map (renameOrder σ)
    ledger := renameLedger σ w.ledger }

@[simp] theorem renameOrder_price (σ : Nat → Nat) (o : Order) : (renameOrder σ o).price = o.price := rfl
@[simp] theorem renameOrder_size (σ : Nat → Nat) (o : Order) : (renameOrder σ o).size = o.size := rfl
@[simp] theorem renameOrder_seq (σ : Nat → Nat) (o : Order) : (renameOrder σ o).seq = o.seq := rfl
@[simp] theorem renameOrder_seat (σ : Nat → Nat) (o : Order) : (renameOrder σ o).seat = σ o.seat := rfl

theorem rename_credit {σ : Nat → Nat} (hσ : Function.Injective σ) (k : Nat) (dc db : Int) :
    ∀ l : Ledger, renameLedger σ (credit k dc db l) = credit (σ k) dc db (renameLedger σ l)
  | [] => rfl
  | (j, a) :: rest => by
    have ih := rename_credit hσ k dc db rest
    by_cases h : j = k
    · simp [renameLedger, credit, h]
    · have h' : σ j ≠ σ k := fun e => h (hσ e)
      simp only [renameLedger] at ih ⊢
      simp [credit, h, h', ih]

theorem rename_settle {σ : Nat → Nat} (hσ : Function.Injective σ) (s : Side) (taker : Nat)
    (m : Order) (size : Nat) (led : Ledger) :
    renameLedger σ (settle s taker m size led)
      = settle s (σ taker) (renameOrder σ m) size (renameLedger σ led) := by
  cases s <;> simp [settle, renameOrder, rename_credit hσ]

theorem rename_walk {σ : Nat → Nat} (hσ : Function.Injective σ) (s : Side) (limit taker : Nat) :
    ∀ (l : List Order) (left : Nat) (led : Ledger),
      walk s limit (σ taker) (l.map (renameOrder σ)) left (renameLedger σ led)
        = renameWalk σ (walk s limit taker l left led)
  | [], left, led => rfl
  | m :: ms, left, led => by
    by_cases h1 : left = 0 ∨ atLimit s limit m.price = false
    · simp [walk, renameWalk, h1]
    · by_cases h2 : m.seat = taker
      · have ih := rename_walk hσ s limit taker ms left led
        subst h2
        simp [walk, renameWalk, h1, ih]
      · have h2' : σ m.seat ≠ σ taker := fun e => h2 (hσ e)
        by_cases h3 : m.size ≤ left
        · have ih := rename_walk hσ s limit taker ms (left - m.size) (settle s taker m m.size led)
          rw [rename_settle hσ] at ih
          simp [walk, renameWalk, renameFill, h1, h2, h2', h3, ih]
        · simp [walk, renameWalk, renameFill, h1, h2, h2', h3, rename_settle hσ, renameOrder]

theorem prio_rename (σ : Nat → Nat) (s : Side) (a b : Order) :
    prio s (renameOrder σ a) (renameOrder σ b) = prio s a b := by
  cases s <;> rfl

theorem rename_insertOrder (σ : Nat → Nat) (s : Side) (o : Order) :
    ∀ l : List Order, (insertOrder s o l).map (renameOrder σ)
      = insertOrder s (renameOrder σ o) (l.map (renameOrder σ))
  | [] => rfl
  | x :: xs => by
    have ih := rename_insertOrder σ s o xs
    simp only [insertOrder, List.map_cons, prio_rename]
    split
    · rfl
    · simp [ih]

theorem rename_opp (σ : Nat → Nat) (b : Book) (s : Side) :
    (renameBook σ b).opp s = (b.opp s).map (renameOrder σ) := by
  cases s <;> rfl

theorem rename_own (σ : Nat → Nat) (b : Book) (s : Side) :
    (renameBook σ b).own s = (b.own s).map (renameOrder σ) := by
  cases s <;> rfl

theorem rename_assemble (σ : Nat → Nat) (s : Side) (own opp : List Order) :
    renameBook σ (Book.assemble s own opp)
      = Book.assemble s (own.map (renameOrder σ)) (opp.map (renameOrder σ)) := by
  cases s <;> rfl

/-- Placing as a renamed seat in the renamed state gives exactly the renamed result of
placing as the original seat, in the state and in the outcome. -/
theorem place_rename {σ : Nat → Nat} (hσ : Function.Injective σ) (st : State) (s : Side)
    (limit size seat : Nat) (tif : Tif) :
    place (renameState σ st) s limit size (σ seat) tif
      = (renameState σ (place st s limit size seat tif).1,
         renameResult σ (place st s limit size seat tif).2) := by
  have hw := rename_walk hσ s limit seat (st.book.opp s) size st.ledger
  unfold place
  simp only [renameState, rename_opp]
  rw [hw]
  by_cases hc : tif = Tif.gtc ∧ 0 < (walk s limit seat (st.book.opp s) size st.ledger).left
  · have hc' : tif = Tif.gtc ∧ 0 < (renameWalk σ (walk s limit seat (st.book.opp s) size st.ledger)).left := hc
    simp only [hc, hc']
    simp [renameWalk, renameResult, rename_assemble, rename_own, rename_insertOrder,
      renameOrder]
  · have hc' : ¬(tif = Tif.gtc ∧ 0 < (renameWalk σ (walk s limit seat (st.book.opp s) size st.ledger)).left) := hc
    simp only [hc, hc', ite_false]
    simp [renameWalk, renameResult, rename_assemble, rename_own]

theorem owns_rename {σ : Nat → Nat} (hσ : Function.Injective σ) (seat n : Nat) (o : Order) :
    owns (σ seat) n (renameOrder σ o) = owns seat n o := by
  have h : (σ o.seat == σ seat) = (o.seat == seat) := by
    rw [Bool.eq_iff_iff]
    simp only [beq_iff_eq]
    exact hσ.eq_iff
  simp [owns, h]

/-- Cancelling as a renamed seat in the renamed state gives exactly the renamed result of
cancelling as the original seat, refusals included. -/
theorem cancel_rename {σ : Nat → Nat} (hσ : Function.Injective σ) (st : State)
    (seat n : Nat) :
    cancel (renameState σ st) (σ seat) n = (cancel st seat n).map (renameState σ) := by
  unfold cancel
  simp only [renameState, renameBook, List.any_map, List.filter_map, Function.comp_def]
  have e : ∀ o, owns (σ seat) n (renameOrder σ o) = owns seat n o := owns_rename hσ seat n
  simp only [e]
  split <;> simp [renameState, renameBook]

/-- Renaming seats keeps a state reachable. -/
theorem reachable_rename {σ : Nat → Nat} (hσ : Function.Injective σ) {st : State}
    (h : Reachable st) : Reachable (renameState σ st) := by
  induction h with
  | empty => exact Reachable.empty
  | placed s limit size seat tif _ ih =>
    have := Reachable.placed s limit size (σ seat) tif ih
    rw [place_rename hσ] at this
    exact this
  | @cancelled st0 st' seat n _ hc ih =>
    have h2 := cancel_rename hσ st0 seat n
    rw [hc] at h2
    exact Reachable.cancelled (σ seat) n ih h2

end NoirWire
