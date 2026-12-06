import NoirWire.Liveness

/-!
# Whatever the other seats do

The one-step promises lifted to any number of steps. A trace is a list of places and
cancels, each by some seat. Whatever any number of operations by anyone, including the
owner, do, a resting order of seat `u` ends in exactly one way: it still rests, smaller
by what was filled against it; or it was filled in full; or `u` itself took it off the
book, by cancelling it or by trading against it, and then filled plus taken off is its
size. A sequence number that left the book never rests again, and `u` can cancel an order
that still rests. Whatever other seats do, `u`'s cash and base move by exactly its fills
as a maker.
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

/-- The orders an operation takes off the book without filling them: the taker's own
resting orders cancelled by the self-trade rule, or the order a cancel removes. -/
def Op.removed (st : State) : Op → List Order
  | .place s limit size seat tif => (NoirWire.place st s limit size seat tif).2.selfCancelled
  | .cancel seat n =>
    match NoirWire.cancel st seat n with
    | some _ => st.book.bids.filter (owns seat n) ++ st.book.asks.filter (owns seat n)
    | none => []

/-- Every order taken off the book without being filled, over the whole trace. -/
def removals : State → List Op → List Order
  | _, [] => []
  | st, op :: ops => op.removed st ++ removals (op.step st).1 ops

/-- The operation is one by the owner `u` that can take its order `n` off the book: a
cancel of `n`, or a place, whose self-trade rule cancels the placer's own orders. -/
def Op.ByOwner (u n : Nat) (op : Op) : Prop :=
  op = .cancel u n ∨ ∃ s limit size tif, op = .place s limit size u tif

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

theorem restingSize_append (n : Nat) :
    ∀ a b : List Order, restingSize n (a ++ b) = restingSize n a + restingSize n b
  | [], b => by simp [restingSize]
  | o :: os, b => by
    have ih := restingSize_append n os b
    simp only [List.cons_append, restingSize, ih]
    omega

/-- Filtering splits what rests under a sequence number between what is kept and what
is dropped. -/
theorem restingSize_partition (n : Nat) (p : Order → Bool) :
    ∀ l : List Order,
      restingSize n (l.filter p) + restingSize n (l.filter (fun o => !p o)) = restingSize n l
  | [] => rfl
  | o :: os => by
    have ih := restingSize_partition n p os
    by_cases hp : p o = true
    · simp only [List.filter_cons, hp, Bool.not_true, ite_true, Bool.false_eq_true, ite_false,
        restingSize]
      omega
    · simp only [List.filter_cons, hp, Bool.not_false, ite_true, Bool.false_eq_true, ite_false,
        restingSize]
      omega

theorem restingSize_ge_mem {n : Nat} {l : List Order} {o : Order} (ho : o ∈ l)
    (he : o.seq = n) : o.size ≤ restingSize n l := by
  induction l with
  | nil => simp at ho
  | cons a as ih =>
    simp only [restingSize]
    rcases List.mem_cons.mp ho with rfl | h
    · simp [he]
    · have := ih h
      omega

theorem exists_of_restingSize_pos {n : Nat} {l : List Order} (h : 0 < restingSize n l) :
    ∃ o ∈ l, o.seq = n := by
  refine Classical.byContradiction fun hc => ?_
  have := restingSize_zero (n := n) (l := l) (fun o ho e => hc ⟨o, ho, e⟩)
  omega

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

/-- Any operation, by anyone, keeps a tracked order tracked: its sequence number is
never reissued, and nothing new rests under it. -/
theorem step_tracks {s : Side} {u n p : Nat} {st : State} (ht : Tracks s u n p st) (op : Op) :
    Tracks s u n p (op.step st).1 := by
  cases op with
  | place t limit size seat tif =>
    have hnn : n ≠ st.next := Nat.ne_of_lt ht.1
    refine ⟨?_, fun r o ho hon => ?_⟩
    · have := ht.1
      simp only [Op.step, place_next]; omega
    · simp only [Op.step] at ho
      rcases place_origin st t limit size seat tif r o ho with e | ⟨x, hx, h1, h2, h3⟩
      · exact absurd (e ▸ hon) (Ne.symm hnn)
      · obtain ⟨a, b, c⟩ := ht.2 r x hx (h2 ▸ hon)
        exact ⟨a, h3 ▸ b, h1 ▸ c⟩
  | cancel seat n' =>
    simp only [Op.step]
    cases hc : cancel st seat n' with
    | none => exact ht
    | some st' =>
      obtain ⟨-, rfl⟩ := cancel_some hc
      refine ⟨ht.1, fun r o ho hon => ?_⟩
      apply ht.2 r o _ hon
      cases r
      · exact (List.mem_filter.mp ho).1
      · exact (List.mem_filter.mp ho).1

/-- Every order an operation takes off the book was resting before it. -/
theorem removed_mem {st : State} (op : Op) :
    ∀ o ∈ op.removed st, ∃ r, o ∈ st.book.own r := by
  cases op with
  | place t limit size seat tif =>
    intro o ho
    simp only [Op.removed, place_selfCancelled] at ho
    exact ⟨t.opp, ((walk_self t limit seat _ size st.ledger).1 o ho).2⟩
  | cancel seat n =>
    intro o ho
    simp only [Op.removed] at ho
    cases hc : cancel st seat n with
    | none => simp [hc] at ho
    | some st' =>
      simp only [hc, List.mem_append] at ho
      rcases ho with ho | ho
      · exact ⟨.bid, (List.mem_filter.mp ho).1⟩
      · exact ⟨.ask, (List.mem_filter.mp ho).1⟩

/-- Only the owner takes a tracked order off the book without filling it. -/
theorem removed_owner {s : Side} {u n p : Nat} {st : State} (ht : Tracks s u n p st) (op : Op) :
    ∀ o ∈ op.removed st, o.seq = n → op.ByOwner u n := by
  cases op with
  | place t limit size seat tif =>
    intro o ho hon
    simp only [Op.removed, place_selfCancelled] at ho
    obtain ⟨h1, h2⟩ := (walk_self t limit seat _ size st.ledger).1 o ho
    have := (ht.2 t.opp o h2 hon).2.1
    exact Or.inr ⟨t, limit, size, tif, by rw [h1] at this; rw [this]⟩
  | cancel seat k =>
    intro o ho hon
    simp only [Op.removed] at ho
    cases hc : cancel st seat k with
    | none => simp [hc] at ho
    | some st' =>
      simp only [hc, List.mem_append] at ho
      have key : ∀ r : Side, o ∈ st.book.own r → owns seat k o = true →
          (Op.cancel seat k).ByOwner u n := by
        intro r hr hown
        simp only [owns, Bool.and_eq_true, beq_iff_eq] at hown
        have e1 : k = n := hown.1.symm.trans hon
        have e2 : seat = u := hown.2.symm.trans (ht.2 r o hr hon).2.1
        exact Or.inl (by rw [e1, e2])
      rcases ho with ho | ho
      · exact key .bid (List.mem_filter.mp ho).1 (List.mem_filter.mp ho).2
      · exact key .ask (List.mem_filter.mp ho).1 (List.mem_filter.mp ho).2

/-- One operation by anyone: what was filled against a sequence number, what was taken
off the book under it and what rests under it afterwards are what rested before. -/
theorem step_life {n : Nat} {st : State} (hn : n < st.next) (op : Op) :
    filledByE n (op.step st).2 + restingSize n (op.removed st) + (op.step st).1.book.rest n
      = st.book.rest n := by
  cases op with
  | place t limit size seat tif =>
    have hnn : n ≠ st.next := Nat.ne_of_lt hn
    simp only [Op.step, Op.removed, filledByE_tag]
    rw [Book.rest_eq n _ t, Book.rest_eq n st.book t,
      place_own_resting st t limit size seat tif n hnn, place_selfCancelled, place_fills,
      place_opp]
    have := walk_frame t limit seat n (st.book.opp t) size st.ledger
    omega
  | cancel seat k =>
    simp only [Op.step, Op.removed]
    cases hc : cancel st seat k with
    | none => simp [filledByE, restingSize]
    | some st' =>
      obtain ⟨-, rfl⟩ := cancel_some hc
      have h1 := restingSize_partition n (owns seat k) st.book.bids
      have h2 := restingSize_partition n (owns seat k) st.book.asks
      simp only [filledByE, Book.rest, restingSize_append]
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

/-- A step that takes an order off the book under `n` leaves nothing resting under `n`. -/
theorem step_gone {s : Side} {u n p : Nat} {st : State} (hr : Reachable st)
    (ht : Tracks s u n p st) (op : Op) (h : 0 < restingSize n (op.removed st)) :
    (op.step st).1.book.rest n = 0 := by
  obtain ⟨o, ho, hon⟩ := exists_of_restingSize_pos h
  obtain ⟨r, hmem⟩ := removed_mem op o ho
  have h1 := rest_start hr hmem
  have h2 := restingSize_ge_mem ho hon
  have h3 := step_life ht.1 op
  rw [hon] at h1
  omega

/-- Along any trace: what was filled against a tracked sequence number, what was taken
off the book under it and what rests under it afterwards are what rested at the start;
and if anything was taken off, nothing rests any more and the owner did it. -/
theorem trace_life {s : Side} {u n p : Nat} :
    ∀ (ops : List Op) (st : State), Reachable st → Tracks s u n p st →
      Reachable (run st ops).1 ∧ Tracks s u n p (run st ops).1 ∧
        filledByE n (run st ops).2 + restingSize n (removals st ops)
          + (run st ops).1.book.rest n = st.book.rest n ∧
        (0 < restingSize n (removals st ops) →
          (run st ops).1.book.rest n = 0 ∧ ∃ op ∈ ops, op.ByOwner u n)
  | [], st, hr, ht => ⟨hr, ht, by simp [run, removals, filledByE, restingSize],
    fun h => by simp [removals, restingSize] at h⟩
  | op :: ops, st, hr, ht => by
    have hs := step_life ht.1 op
    have ih := trace_life ops (op.step st).1 (step_reachable hr op) (step_tracks ht op)
    have h1 := ih.2.2.1
    simp only [run, removals, filledByE_append, restingSize_append]
    refine ⟨ih.1, ih.2.1, by omega, fun h => ?_⟩
    by_cases hp : 0 < restingSize n (op.removed st)
    · have hg := step_gone hr ht op hp
      obtain ⟨o, ho, hon⟩ := exists_of_restingSize_pos hp
      exact ⟨by omega, op, List.mem_cons_self .., removed_owner ht op o ho hon⟩
    · obtain ⟨a, op', hop', hb⟩ := ih.2.2.2 (by omega)
      exact ⟨a, op', List.mem_cons_of_mem _ hop', hb⟩

/-- The three ways a resting order `m` of `s` can stand after `ops`: it still rests at its
price, seat and sequence number, smaller by exactly what was filled against it; or it is
gone and was filled in full; or its owner took it off the book, by cancelling it or by
trading against it (the self-trade rule), and what was filled plus what was left when it
went is its size. -/
def Lifecycle (st : State) (s : Side) (m : Order) (ops : List Op) : Prop :=
  (∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq ∧ o.seat = m.seat ∧ o.price = m.price ∧
      0 < o.size ∧ restingSize m.seq (removals st ops) = 0 ∧
      filledByE m.seq (run st ops).2 + o.size = m.size) ∨
    (restingSize m.seq (removals st ops) = 0 ∧ filledByE m.seq (run st ops).2 = m.size ∧
      ∀ r, ∀ o ∈ (run st ops).1.book.own r, o.seq ≠ m.seq) ∨
    (0 < restingSize m.seq (removals st ops) ∧
      filledByE m.seq (run st ops).2 + restingSize m.seq (removals st ops) = m.size ∧
      (∀ r, ∀ o ∈ (run st ops).1.book.own r, o.seq ≠ m.seq) ∧
      ∃ op ∈ ops, op.ByOwner m.seat m.seq)

/-- Whatever any number of operations by anyone, the owner included, do, a resting order
ends in exactly one of the three ways of `Lifecycle`. -/
theorem trace_lifecycle {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) (ops : List Op) : Lifecycle st s m ops := by
  unfold Lifecycle
  obtain ⟨hr', ht, hf, hg⟩ := trace_life ops st hr (tracks_start hr hm)
  rw [rest_start hr hm] at hf
  have hv := hr'.valid
  obtain ⟨hd, -, -⟩ := hv.unique.split s
  have hopp : ∀ o ∈ (run st ops).1.book.own s.opp, o.seq ≠ m.seq := fun o ho e => by
    have := (ht.2 s.opp o ho e).1
    cases s <;> simp [Side.opp] at this
  have hopp0 : restingSize m.seq ((run st ops).1.book.opp s) = 0 := restingSize_zero hopp
  have hrest := Book.rest_eq m.seq (run st ops).1.book s
  by_cases hx : ∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq
  · obtain ⟨o, ho, he⟩ := hx
    obtain ⟨-, h2, h3⟩ := ht.2 s o ho he
    have h4 := restingSize_mem hd ho
    rw [he] at h4
    have h5 := (hv.live s o ho).1
    have hz : restingSize m.seq (removals st ops) = 0 := by
      refine Classical.byContradiction fun hc => ?_
      have := (hg (by omega)).1
      omega
    exact Or.inl ⟨o, ho, he, h2, h3, h5, hz, by omega⟩
  · have hx' : ∀ o ∈ (run st ops).1.book.own s, o.seq ≠ m.seq :=
      fun o ho e => hx ⟨o, ho, e⟩
    have h0 := restingSize_zero hx'
    have hgone : ∀ r, ∀ o ∈ (run st ops).1.book.own r, o.seq ≠ m.seq := by
      intro r
      by_cases h : r = s
      · subst h; exact hx'
      · have : r = s.opp := by cases r <;> cases s <;> simp_all [Side.opp]
        subst this; exact hopp
    by_cases hp : 0 < restingSize m.seq (removals st ops)
    · have := (hg hp).1
      exact Or.inr (Or.inr ⟨hp, by omega, hgone, (hg hp).2⟩)
    · exact Or.inr (Or.inl ⟨by omega, by omega, hgone⟩)

/-- One operation never gives a sequence number that has been issued and is not resting
to any order. -/
theorem step_never {n : Nat} {st : State} (hn : n < st.next)
    (hg : ∀ r, ∀ o ∈ st.book.own r, o.seq ≠ n) (op : Op) :
    n < (op.step st).1.next ∧ ∀ r, ∀ o ∈ (op.step st).1.book.own r, o.seq ≠ n := by
  cases op with
  | place t limit size seat tif =>
    refine ⟨by simp only [Op.step, place_next]; omega, fun r o ho e => ?_⟩
    simp only [Op.step] at ho
    rcases place_origin st t limit size seat tif r o ho with e' | ⟨x, hx, -, h2, -⟩
    · omega
    · exact hg r x hx (h2.symm.trans e)
  | cancel seat k =>
    simp only [Op.step]
    cases hc : cancel st seat k with
    | none => exact ⟨hn, hg⟩
    | some st' =>
      obtain ⟨-, rfl⟩ := cancel_some hc
      refine ⟨hn, fun r o ho e => ?_⟩
      cases r
      · exact hg .bid o (List.mem_filter.mp ho).1 e
      · exact hg .ask o (List.mem_filter.mp ho).1 e

/-- A sequence number that has been issued and is not resting (it was filled in full or
taken off the book) never rests again, whatever anyone does. -/
theorem seq_never_returns {n : Nat} :
    ∀ (ops : List Op) (st : State), n < st.next → (∀ r, ∀ o ∈ st.book.own r, o.seq ≠ n) →
      ∀ r, ∀ o ∈ (run st ops).1.book.own r, o.seq ≠ n
  | [], _, _, hg => hg
  | op :: ops, st, hn, hg =>
    seq_never_returns ops (op.step st).1 (step_never hn hg op).1 (step_never hn hg op).2

/-- (a) Whatever any number of other seats do, a resting order of `u` either still rests
with its size reduced by exactly what was filled against it, at the same price and
sequence number and still owned by `u`, or was filled in full. -/
theorem trace_own_order {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) (ops : List Op) (hops : ByOthers m.seat ops) :
    (∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq ∧ o.seat = m.seat ∧ o.price = m.price ∧
        0 < o.size ∧ filledByE m.seq (run st ops).2 + o.size = m.size) ∨
      (filledByE m.seq (run st ops).2 = m.size ∧
        ∀ o ∈ (run st ops).1.book.own s, o.seq ≠ m.seq) := by
  have h := trace_lifecycle hr hm ops
  unfold Lifecycle at h
  rcases h with ⟨o, ho, he, h2, h3, h4, -, h6⟩ | ⟨-, h2, h3⟩ | ⟨-, -, -, op, hop, hb⟩
  · exact Or.inl ⟨o, ho, he, h2, h3, h4, h6⟩
  · exact Or.inr ⟨h2, h3 s⟩
  · exfalso
    apply hops op hop
    rcases hb with rfl | ⟨_, _, _, _, rfl⟩ <;> rfl

/-- (c) If one of `u`'s orders still rests after any number of operations, whoever made
them, `u` can still cancel it. -/
theorem trace_can_cancel {st : State} (hr : Reachable st) {s : Side} {m : Order}
    (hm : m ∈ st.book.own s) (ops : List Op)
    (hrest : ∃ o ∈ (run st ops).1.book.own s, o.seq = m.seq) :
    ∃ st', cancel (run st ops).1 m.seat m.seq = some st' := by
  obtain ⟨x, hx, hxe⟩ := hrest
  have h := trace_lifecycle hr hm ops
  unfold Lifecycle at h
  rcases h with ⟨o, ho, he, h2, -⟩ | ⟨-, -, h3⟩ | ⟨-, -, h3, -⟩
  · have := cancel_resting (run st ops).1 s o ho
    rwa [h2, he] at this
  · exact absurd hxe (h3 s x hx)
  · exact absurd hxe (h3 s x hx)

end NoirWire
