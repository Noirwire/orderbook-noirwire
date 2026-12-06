import NoirWire.Liveness

/-!
# Whatever the other seats do

The one-step promises lifted to any number of steps. A trace is a list of places and
cancels, each by some seat. For a seat `u`, whatever any number of other seats do:
every resting order of `u` rests with its size reduced by exactly what was filled
against it, or was filled in full; `u`'s cash and base move by exactly its fills as a
maker; and `u` can still cancel an order that still rests.
-/

namespace NoirWire

/-- One operation: place an order, or cancel the order with a sequence number. -/
inductive Op where
  | place (s : Side) (limit size seat : Nat) (tif : Tif)
  | cancel (seat n : Nat)
  deriving DecidableEq, Repr

/-- The seat that issues the operation. -/
def Op.seat : Op → Nat
  | .place _ _ _ seat _ => seat
  | .cancel seat _ => seat

/-- A fill together with the side of the taker that caused it. -/
structure Exec where
  side : Side
  fill : Fill
  deriving DecidableEq, Repr

/-- Mark each fill with the side of the taker. -/
def tagFills (s : Side) (fs : List Fill) : List Exec := fs.map (Exec.mk s)

/-- A place gives its new state and its fills; a cancel that succeeds gives the new
state, and one that is refused changes nothing. -/
def Op.step (st : State) : Op → State × List Exec
  | .place s limit size seat tif =>
    ((NoirWire.place st s limit size seat tif).1,
      tagFills s (NoirWire.place st s limit size seat tif).2.fills)
  | .cancel seat n =>
    match NoirWire.cancel st seat n with
    | some st' => (st', [])
    | none => (st, [])

/-- Run the operations in order: the final state and every fill, in order. -/
def run : State → List Op → State × List Exec
  | st, [] => (st, [])
  | st, op :: ops =>
    ((run (op.step st).1 ops).1, (op.step st).2 ++ (run (op.step st).1 ops).2)

/-- No operation of the trace is by seat `u`. -/
def ByOthers (u : Nat) (ops : List Op) : Prop := ∀ op ∈ ops, op.seat ≠ u

/-- The size filled against the maker with one sequence number. -/
def filledByE (n : Nat) : List Exec → Nat
  | [] => 0
  | e :: es => (if e.fill.makerSeq = n then e.fill.size else 0) + filledByE n es

/-- Cash that maker seat `u` gains over the fills: price times size, signed by the
taker's side (a maker gains against a buyer and pays against a seller). -/
def makerCash (u : Nat) : List Exec → Int
  | [] => 0
  | e :: es =>
    (if e.fill.makerSeat = u then e.side.sign * ((e.fill.price : Int) * (e.fill.size : Int))
      else 0) + makerCash u es

/-- Base that maker seat `u` gains over the fills: the filled size, signed against the
taker's side. -/
def makerBase (u : Nat) : List Exec → Int
  | [] => 0
  | e :: es =>
    (if e.fill.makerSeat = u then -(e.side.sign * (e.fill.size : Int)) else 0) + makerBase u es

theorem filledByE_append (n : Nat) (a b : List Exec) :
    filledByE n (a ++ b) = filledByE n a + filledByE n b := by
  induction a with
  | nil => simp [filledByE]
  | cons e es ih => simp only [List.cons_append, filledByE, ih]; omega

theorem makerCash_append (u : Nat) (a b : List Exec) :
    makerCash u (a ++ b) = makerCash u a + makerCash u b := by
  induction a with
  | nil => simp [makerCash]
  | cons e es ih => simp only [List.cons_append, makerCash, ih]; omega

theorem makerBase_append (u : Nat) (a b : List Exec) :
    makerBase u (a ++ b) = makerBase u a + makerBase u b := by
  induction a with
  | nil => simp [makerBase]
  | cons e es ih => simp only [List.cons_append, makerBase, ih]; omega

theorem filledByE_tag (n : Nat) (s : Side) :
    ∀ fs : List Fill, filledByE n (tagFills s fs) = filledBy n fs
  | [] => rfl
  | f :: fs => by
    simp only [tagFills, List.map_cons, filledByE, filledBy] at *
    rw [← filledByE_tag n s fs]
    rfl

theorem makerCash_tag (u : Nat) (s : Side) :
    ∀ fs : List Fill, makerCash u (tagFills s fs) = s.sign * notional (fillsBy u fs)
  | [] => by simp [tagFills, makerCash, fillsBy, notional]
  | f :: fs => by
    have ih := makerCash_tag u s fs
    simp only [tagFills, List.map_cons, makerCash] at ih ⊢
    rw [ih, fillsBy_cons]
    by_cases h : f.makerSeat = u
    · simp only [h, ite_true, notional, Int.mul_add]
    · simp only [h, ite_false, Int.zero_add]

theorem makerBase_tag (u : Nat) (s : Side) :
    ∀ fs : List Fill,
      makerBase u (tagFills s fs) = -(s.sign * (totalSize (fillsBy u fs) : Int))
  | [] => by simp [tagFills, makerBase, fillsBy, totalSize]
  | f :: fs => by
    have ih := makerBase_tag u s fs
    simp only [tagFills, List.map_cons, makerBase] at ih ⊢
    rw [ih, fillsBy_cons]
    by_cases h : f.makerSeat = u
    · simp only [h, ite_true, totalSize, Int.natCast_add, Int.mul_add, Int.neg_add]
    · simp only [h, ite_false, Int.zero_add]

/-- One operation by a seat other than `u` moves `u`'s account by exactly its fills as
a maker, and nothing else. -/
theorem step_maker (u : Nat) (st : State) (op : Op) (h : op.seat ≠ u) :
    (accountOf u (op.step st).1.ledger).cash
        = (accountOf u st.ledger).cash + makerCash u (op.step st).2 ∧
      (accountOf u (op.step st).1.ledger).base
        = (accountOf u st.ledger).base + makerBase u (op.step st).2 := by
  cases op with
  | place s limit size seat tif =>
    have hj : u ≠ seat := fun e => h e.symm
    simp only [Op.step, makerCash_tag, makerBase_tag, place_ledger, place_fills]
    have := walk_maker s limit seat u hj (st.book.opp s) size st.ledger
    omega
  | cancel seat n =>
    simp only [Op.step]
    cases hc : cancel st seat n with
    | none => simp [makerCash, makerBase]
    | some st' => simp [cancel_ledger st st' seat n hc, makerCash, makerBase]

/-- (b) Whatever any number of other seats do, `u`'s cash and base change by exactly
the sum over the fills in which `u` was the maker (price times size, signed by side),
and by nothing else. -/
theorem trace_maker (u : Nat) :
    ∀ (ops : List Op) (st : State), ByOthers u ops →
      (accountOf u (run st ops).1.ledger).cash
          = (accountOf u st.ledger).cash + makerCash u (run st ops).2 ∧
      (accountOf u (run st ops).1.ledger).base
          = (accountOf u st.ledger).base + makerBase u (run st ops).2
  | [], st, _ => by simp [run, makerCash, makerBase]
  | op :: ops, st, h => by
    have ih := trace_maker u ops (op.step st).1 (fun o ho => h o (List.mem_cons_of_mem _ ho))
    have hs := step_maker u st op (h op (List.mem_cons_self ..))
    simp only [run, makerCash_append, makerBase_append]
    omega

/-! ### The resting orders of one seat -/

/-- Everything resting under a sequence number, on both sides. -/
def Book.rest (n : Nat) (b : Book) : Nat := restingSize n b.bids + restingSize n b.asks

theorem Book.rest_eq (n : Nat) (b : Book) (t : Side) :
    b.rest n = restingSize n (b.own t) + restingSize n (b.opp t) := by
  cases t <;> simp only [Book.rest, Book.own, Book.opp, Side.opp] <;> omega

theorem restingSize_insertOrder (n : Nat) (s : Side) (o : Order) :
    ∀ l : List Order, restingSize n (insertOrder s o l) = restingSize n (o :: l)
  | [] => by simp [insertOrder]
  | x :: xs => by
    unfold insertOrder
    split
    · rfl
    · have ih := restingSize_insertOrder n s o xs
      simp only [restingSize] at ih ⊢
      omega

theorem restingSize_filter {n : Nat} {p : Order → Bool} :
    ∀ {l : List Order}, (∀ o ∈ l, o.seq = n → p o = true) →
      restingSize n (l.filter p) = restingSize n l
  | [], _ => rfl
  | o :: os, h => by
    have ih := restingSize_filter (fun x hx => h x (List.mem_cons_of_mem _ hx))
    simp only [List.filter_cons]
    by_cases hp : p o = true
    · simp only [hp, ite_true, restingSize, ih]
    · have : o.seq ≠ n := fun e => hp (h o (List.mem_cons_self ..) e)
      simp [hp, restingSize, this, ih]

/-- Every order left on the maker side is an original one with the same price, sequence
number and seat. -/
theorem walk_book_origin (s : Side) (limit taker : Nat) :
    ∀ (ms : List Order) (left : Nat) (led : Ledger),
      ∀ y ∈ (walk s limit taker ms left led).book,
        ∃ x ∈ ms, y.price = x.price ∧ y.seq = x.seq ∧ y.seat = x.seat
  | [], left, led => by simp [walk]
  | m :: ms, left, led => by
    unfold walk
    split
    · intro y hy; exact ⟨y, hy, rfl, rfl, rfl⟩
    · split
      · intro y hy
        obtain ⟨x, hx, h⟩ := walk_book_origin s limit taker ms left led y (by simpa using hy)
        exact ⟨x, List.mem_cons_of_mem _ hx, h⟩
      · split
        · intro y hy
          obtain ⟨x, hx, h⟩ := walk_book_origin s limit taker ms _ _ y (by simpa using hy)
          exact ⟨x, List.mem_cons_of_mem _ hx, h⟩
        · intro y hy
          simp at hy
          rcases hy with rfl | hy
          · exact ⟨m, List.mem_cons_self .., rfl, rfl, rfl⟩
          · exact ⟨y, List.mem_cons_of_mem _ hy, rfl, rfl, rfl⟩

/-- Every order resting after a place is the new order, or an old order of the same
side with the same price, sequence number and seat. -/
theorem place_origin (st : State) (t : Side) (limit size seat : Nat) (tif : Tif)
    (r : Side) (o : Order) (ho : o ∈ (place st t limit size seat tif).1.book.own r) :
    o.seq = st.next ∨
      ∃ x ∈ st.book.own r, o.price = x.price ∧ o.seq = x.seq ∧ o.seat = x.seat := by
  by_cases h : r = t
  · subst h
    rw [place_book] at ho
    split at ho
    · rw [own_assemble] at ho
      rcases mem_insertOrder r _ o _ ho with rfl | h
      · exact Or.inl rfl
      · exact Or.inr ⟨o, h, rfl, rfl, rfl⟩
    · rw [own_assemble] at ho
      exact Or.inr ⟨o, ho, rfl, rfl, rfl⟩
  · have hr : r = t.opp := by cases r <;> cases t <;> simp_all [Side.opp]
    subst hr
    have ho' : o ∈ (place st t limit size seat tif).1.book.opp t := ho
    rw [place_opp] at ho'
    obtain ⟨x, hx, h1, h2, h3⟩ := walk_book_origin t limit seat _ _ _ o ho'
    exact Or.inr ⟨x, hx, h1, h2, h3⟩

theorem place_own_resting (st : State) (t : Side) (limit size seat : Nat) (tif : Tif) (n : Nat)
    (hn : n ≠ st.next) :
    restingSize n ((place st t limit size seat tif).1.book.own t) = restingSize n (st.book.own t) := by
  rw [place_book]
  split
  · rw [own_assemble, restingSize_insertOrder]
    simp only [restingSize]
    have : (st.next = n) = False := by simp [Ne.symm hn]
    simp [this]
  · rw [own_assemble]

/-- What the taker fills or leaves of the opposite side, by sequence number, given that
none of the taker's own orders carries that number. -/
theorem place_opp_resting (st : State) (t : Side) (limit size seat : Nat) (tif : Tif) (n : Nat)
    (hn : ∀ o ∈ st.book.opp t, o.seq = n → o.seat ≠ seat) :
    filledBy n (place st t limit size seat tif).2.fills
      + restingSize n ((place st t limit size seat tif).1.book.opp t)
      = restingSize n (st.book.opp t) := by
  have hf := walk_frame t limit seat n (st.book.opp t) size st.ledger
  have hcan : restingSize n (walk t limit seat (st.book.opp t) size st.ledger).selfCancelled
      = 0 := by
    refine restingSize_zero (fun o ho e => ?_)
    obtain ⟨h1, h2⟩ := (walk_self t limit seat (st.book.opp t) size st.ledger).1 o ho
    exact hn o h2 e h1
  rw [place_fills, place_opp]
  omega

/-- A resting order with sequence number `n` is on side `s`, owned by `u`, at price `p`. -/
def Tracks (s : Side) (u n p : Nat) (st : State) : Prop :=
  n < st.next ∧ ∀ r, ∀ o ∈ st.book.own r, o.seq = n → r = s ∧ o.seat = u ∧ o.price = p

theorem step_reachable {st : State} (hr : Reachable st) (op : Op) : Reachable (op.step st).1 := by
  cases op with
  | place s limit size seat tif => exact hr.placed s limit size seat tif
  | cancel seat n =>
    simp only [Op.step]
    cases hc : cancel st seat n with
    | none => exact hr
    | some st' => exact hr.cancelled seat n hc

/-- One operation by a seat other than `u` keeps a tracked order tracked, and what was
filled against its sequence number plus what rests under it is what rested before. -/
theorem step_tracks {s : Side} {u n p : Nat} {st : State} (ht : Tracks s u n p st) (op : Op) (h : op.seat ≠ u) :
    Tracks s u n p (op.step st).1 ∧
      filledByE n (op.step st).2 + (op.step st).1.book.rest n = st.book.rest n := by
  cases op with
  | place t limit size seat tif =>
    have hseat : seat ≠ u := h
    have hnn : n ≠ st.next := Nat.ne_of_lt ht.1
    refine ⟨⟨?_, fun r o ho hon => ?_⟩, ?_⟩
    · have := ht.1
      simp only [Op.step, place_next]; omega
    · simp only [Op.step] at ho
      rcases place_origin st t limit size seat tif r o ho with e | ⟨x, hx, h1, h2, h3⟩
      · exact absurd (e ▸ hon) (Ne.symm hnn)
      · obtain ⟨a, b, c⟩ := ht.2 r x hx (h2 ▸ hon)
        exact ⟨a, h3 ▸ b, h1 ▸ c⟩
    · simp only [Op.step, filledByE_tag]
      rw [Book.rest_eq n _ t, Book.rest_eq n st.book t, place_own_resting st t limit size seat tif n hnn]
      have := place_opp_resting st t limit size seat tif n (fun o ho e hs =>
        hseat (hs ▸ (ht.2 t.opp o ho e).2.1))
      omega
  | cancel seat n' =>
    simp only [Op.step]
    cases hc : cancel st seat n' with
    | none => exact ⟨ht, by simp [filledByE]⟩
    | some st' =>
      obtain ⟨-, rfl⟩ := cancel_some hc
      have hkeep : ∀ (l : List Order) (r : Side), (∀ o ∈ l, o ∈ st.book.own r) →
          ∀ o ∈ l, o.seq = n → (!owns seat n' o) = true := by
        intro l r hl o ho hon
        have := (ht.2 r o (hl o ho) hon).2.1
        have hne : o.seat ≠ seat := fun e => h (this ▸ e ▸ rfl)
        simp [owns, hne]
      refine ⟨⟨ht.1, fun r o ho hon => ?_⟩, ?_⟩
      · apply ht.2 r o _ hon
        cases r
        · exact (List.mem_filter.mp ho).1
        · exact (List.mem_filter.mp ho).1
      · simp only [filledByE, Book.rest]
        rw [restingSize_filter (hkeep st.book.bids .bid (fun o ho => ho)),
          restingSize_filter (hkeep st.book.asks .ask (fun o ho => ho))]
        omega

/-- The invariant carried along a trace by other seats. -/
theorem trace_tracks {s : Side} {u n p : Nat} :
    ∀ (ops : List Op) (st : State), Reachable st → Tracks s u n p st → ByOthers u ops →
      Reachable (run st ops).1 ∧ Tracks s u n p (run st ops).1 ∧
        filledByE n (run st ops).2 + (run st ops).1.book.rest n = st.book.rest n
  | [], st, hr, ht, _ => ⟨hr, ht, by simp [run, filledByE]⟩
  | op :: ops, st, hr, ht, h => by
    have hs := step_tracks ht op (h op (List.mem_cons_self ..))
    have ih := trace_tracks ops (op.step st).1 (step_reachable hr op) hs.1
      (fun o ho => h o (List.mem_cons_of_mem _ ho))
    simp only [run, filledByE_append]
    refine ⟨ih.1, ih.2.1, ?_⟩
    have := hs.2
    have := ih.2.2
    omega

/-- The tracking invariant holds for a resting order at the start of a trace. -/
theorem tracks_start {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) : Tracks s m.seat m.seq m.price st := by
  have hv := hr.valid
  obtain ⟨hd, -, hx⟩ := hv.unique.split s
  refine ⟨(hv.live s m hm).2, fun r o ho hon => ?_⟩
  by_cases h : r = s
  · subst h
    have := hd.eq ho hm hon
    subst this
    exact ⟨rfl, rfl, rfl⟩
  · have hr' : r = s.opp := by cases r <;> cases s <;> simp_all [Side.opp]
    subst hr'
    exact absurd hon.symm (hx m hm o ho)

theorem rest_start {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) : st.book.rest m.seq = m.size := by
  obtain ⟨hd, -, hx⟩ := hr.valid.unique.split s
  rw [Book.rest_eq m.seq _ s, restingSize_mem hd hm,
    restingSize_zero (fun o ho e => hx m hm o ho e.symm), Nat.add_zero]

/-- (a) Whatever any number of other seats do, a resting order of `u` either still rests
with its size reduced by exactly what was filled against it, at the same price and
sequence number and still owned by `u`, or was filled in full. -/
theorem trace_own_order {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) (ops : List Op) (hops : ByOthers m.seat ops) :
    (∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq ∧ o.seat = m.seat ∧ o.price = m.price ∧
        0 < o.size ∧ filledByE m.seq (run st ops).2 + o.size = m.size) ∨
      (filledByE m.seq (run st ops).2 = m.size ∧
        ∀ o ∈ (run st ops).1.book.own s, o.seq ≠ m.seq) := by
  obtain ⟨hr', ht, hf⟩ := trace_tracks ops st hr (tracks_start hr hm) hops
  rw [rest_start hr hm] at hf
  have hv := hr'.valid
  obtain ⟨hd, -, -⟩ := hv.unique.split s
  have hopp : restingSize m.seq ((run st ops).1.book.opp s) = 0 :=
    restingSize_zero (fun o ho e => by
      have := (ht.2 s.opp o ho e).1
      cases s <;> simp [Side.opp] at this)
  rw [Book.rest_eq m.seq _ s, hopp] at hf
  by_cases hx : ∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq
  · obtain ⟨o, ho, he⟩ := hx
    obtain ⟨-, h2, h3⟩ := ht.2 s o ho he
    have := restingSize_mem hd ho
    rw [he] at this
    exact Or.inl ⟨o, ho, he, h2, h3, (hv.live s o ho).1, by omega⟩
  · have hx' : ∀ o ∈ (run st ops).1.book.own s, o.seq ≠ m.seq := fun o ho e => hx ⟨o, ho, e⟩
    have := restingSize_zero (n := m.seq) (l := (run st ops).1.book.own s) hx'
    exact Or.inr ⟨by omega, hx'⟩

/-- (c) If one of `u`'s orders still rests after any number of operations by other
seats, `u` can still cancel it. -/
theorem trace_can_cancel {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) (ops : List Op) (hops : ByOthers m.seat ops)
    (hrest : ∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq) :
    ∃ st', cancel (run st ops).1 m.seat m.seq = some st' := by
  obtain ⟨hr', ht, -⟩ := trace_tracks ops st hr (tracks_start hr hm) hops
  obtain ⟨o, ho, he⟩ := hrest
  obtain ⟨-, h2, -⟩ := ht.2 s o ho he
  have := cancel_resting (run st ops).1 s o ho
  rwa [h2, he] at this

end NoirWire
