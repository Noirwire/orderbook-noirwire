/-!
# Exit room in a market's trigger heap

Model, in `Nat`, of how exits claim room in one market's trigger heap
(`crates/engine/src/trigger_heap.rs` `reserve`, `reserve_best_effort`,
`best_effort_room`, `release`, `release_best_effort`, and `rooms` and `release` in
`crates/engine/src/exits.rs`). The heap has a capacity and counts its records and, among
them, its best-effort records. A seat's first stop loss and first take profit on a market
are guaranteed: they take the kind's place when a placeholder holds it, or a new slot, and
count against the capacity only. Every other exit is best effort and counts against
`best_effort_room`, the capacity less two entries per seat of the ledger.

Cancelling, firing, reaping and releasing an exit all remove its record the same way:
`remove`. A removed first that held its kind's place leaves the placeholder behind.

The promises, under `Inv`: the two counters are exactly the records and the best-effort
records (`set_inv`, `remove_inv`); a seat holds at most one first of each kind, so there
are at most two firsts per seat (`firsts_le`); and with a capacity of at least two entries
per seat, a seat's first of a kind is never refused for room (`first_never_refused`).

A record claims its room when it is made and holds a heap entry only while it is armed:
an exit that waits for its order's fills is parked. `arm` takes the entry and `park` gives
it back; neither moves a counter. Both keep `Inv` and leave no more armed records than
records (`arm_inv`, `park_inv`), and arming a parked record is never refused for room
(`arm_never_refused`).

The ledger is fixed here. `grow_counterexample` shows that growing it under the condition
the layout contract names for a future grow (every heap holds two entries per seat of the
grown ledger) is not enough: best-effort records claimed beside the smaller ledger keep
their room, and a new seat's first is refused. `grow_safe` shows the extra condition that
suffices: the best-effort count also fits the grown ledger's room.
-/

namespace NoirWire.ExitRoom

inductive Kind where
  | sl
  | tp
  deriving DecidableEq, Repr

inductive Room where
  | place
  | guaranteed
  | best
  deriving DecidableEq, Repr

structure Rec where
  seat : Nat
  kind : Kind
  room : Room
  armed : Bool
  deriving DecidableEq, Repr

structure Heap where
  cap : Nat
  seats : Nat
  recs : List Rec
  held : List (Nat × Kind)
  records : Nat
  best : Nat
  deriving DecidableEq, Repr

inductive Refusal where
  | noSeat
  | heapFull
  | bestEffortFull
  | noRecord
  deriving DecidableEq, Repr

def isBest (r : Rec) : Bool := r.room == .best

def firstOf (s : Nat) (k : Kind) (r : Rec) : Bool := r.seat == s && r.kind == k && !isBest r

def countFirst (recs : List Rec) (s : Nat) (k : Kind) : Nat := (recs.filter (firstOf s k)).length

def bestRoom (h : Heap) : Nat := h.cap - 2 * h.seats

/-- `rooms`: best effort when the seat already has a first of the kind, else the place when
a placeholder holds it, else a new guaranteed slot. -/
def roomFor (h : Heap) (s : Nat) (k : Kind) : Room :=
  if h.recs.any (firstOf s k) then .best
  else if h.held.contains (s, k) then .place else .guaranteed

def set (h : Heap) (s : Nat) (k : Kind) : Except Refusal Heap :=
  if h.seats ≤ s then .error .noSeat
  else
    match roomFor h s k with
    | .best =>
      if bestRoom h < h.best + 1 then .error .bestEffortFull
      else if h.cap < h.records + 1 then .error .heapFull
      else .ok { h with recs := ⟨s, k, .best, false⟩ :: h.recs, records := h.records + 1,
                        best := h.best + 1 }
    | .place =>
      if h.cap < h.records + 1 then .error .heapFull
      else .ok { h with recs := ⟨s, k, .place, false⟩ :: h.recs, held := h.held.erase (s, k),
                        records := h.records + 1 }
    | .guaranteed =>
      if h.cap < h.records + 1 then .error .heapFull
      else .ok { h with recs := ⟨s, k, .guaranteed, false⟩ :: h.recs, records := h.records + 1 }

/-- Cancel, fire, reap or release the record at position `i`. -/
def remove (h : Heap) (i : Nat) : Except Refusal Heap :=
  match h.recs[i]? with
  | none => .error .noRecord
  | some r =>
    match r.room with
    | .best => .ok { h with recs := h.recs.eraseIdx i, records := h.records - 1,
                            best := h.best - 1 }
    | .place => .ok { h with recs := h.recs.eraseIdx i, records := h.records - 1,
                             held := (r.seat, r.kind) :: h.held }
    | .guaranteed => .ok { h with recs := h.recs.eraseIdx i, records := h.records - 1 }

structure Inv (h : Heap) : Prop where
  records : h.records = h.recs.length
  best : h.best = (h.recs.filter isBest).length
  bestRoom : h.best ≤ bestRoom h
  full : h.records ≤ h.cap
  seats : ∀ r ∈ h.recs, r.seat < h.seats
  one : ∀ s k, countFirst h.recs s k ≤ 1

/-! ## Counting -/

theorem len_filter_split {α : Type} (l : List α) (p q : α → Bool) :
    (l.filter p).length =
      (l.filter (fun x => p x && q x)).length + (l.filter (fun x => p x && !q x)).length := by
  induction l with
  | nil => rfl
  | cons a l ih =>
    simp only [List.filter_cons]
    cases hp : p a <;> cases hq : q a <;> simp [ih] <;> omega

theorem len_filter_mono {α : Type} (l : List α) (p q : α → Bool) (h : ∀ x, p x = true → q x = true) :
    (l.filter p).length ≤ (l.filter q).length := by
  induction l with
  | nil => exact Nat.le_refl _
  | cons a l ih =>
    simp only [List.filter_cons]
    cases hp : p a <;> cases hq : q a
    · simpa using ih
    · simp only [Bool.false_eq_true, ↓reduceIte, List.length_cons]; omega
    · exact absurd (h a hp) (by simp [hq])
    · simp only [↓reduceIte, List.length_cons]; omega

/-- With every first on a seat below `n` and at most one first per seat and kind, there
are at most two firsts per seat. -/
theorem firsts_le (n : Nat) (recs : List Rec) (hs : ∀ r ∈ recs, r.seat < n)
    (h1 : ∀ s k, countFirst recs s k ≤ 1) :
    (recs.filter (fun r => !isBest r)).length ≤ 2 * n := by
  induction n generalizing recs with
  | zero =>
    cases recs with
    | nil => simp
    | cons r rest => exact absurd (hs r (List.mem_cons_self ..)) (by omega)
  | succ n ih =>
    rw [len_filter_split _ _ (fun r => r.seat == n)]
    have htop : (recs.filter (fun r => !isBest r && r.seat == n)).length ≤ 2 := by
      rw [len_filter_split _ _ (fun r => r.kind == .sl)]
      have a := h1 n .sl
      have b := h1 n .tp
      unfold countFirst at a b
      have ea : (recs.filter (fun r => (!isBest r && r.seat == n) && r.kind == .sl)).length ≤
          (recs.filter (firstOf n .sl)).length := by
        apply len_filter_mono
        intro x hx
        simp only [firstOf, Bool.and_eq_true] at hx ⊢
        exact ⟨⟨hx.1.2, hx.2⟩, hx.1.1⟩
      have eb : (recs.filter (fun r => (!isBest r && r.seat == n) && !(r.kind == .sl))).length ≤
          (recs.filter (firstOf n .tp)).length := by
        apply len_filter_mono
        intro x hx
        simp only [firstOf, Bool.and_eq_true, Bool.not_eq_true'] at hx ⊢
        refine ⟨⟨hx.1.2, ?_⟩, hx.1.1⟩
        cases hk : x.kind
        · simp [hk] at hx
        · rfl
      omega
    have hrest : (recs.filter (fun r => !isBest r && !(r.seat == n))).length ≤ 2 * n := by
      have e : recs.filter (fun r => !isBest r && !(r.seat == n)) =
          (recs.filter (fun r => !(r.seat == n))).filter (fun r => !isBest r) := by
        rw [List.filter_filter]
      rw [e]
      apply ih
      · intro r hr
        simp only [List.mem_filter, Bool.not_eq_true', beq_eq_false_iff_ne] at hr
        have := hs r hr.1
        omega
      · intro s k
        unfold countFirst
        rw [List.filter_filter]
        have := h1 s k
        unfold countFirst at this
        have m := len_filter_mono recs (fun r => firstOf s k r && !(r.seat == n)) (firstOf s k)
          (by intro x hx; simp only [Bool.and_eq_true] at hx; exact hx.1)
        omega
    omega

/-! ## The counters stay exact -/

theorem countFirst_cons (r : Rec) (recs : List Rec) (s : Nat) (k : Kind) :
    countFirst (r :: recs) s k = countFirst recs s k + (if firstOf s k r then 1 else 0) := by
  unfold countFirst
  simp only [List.filter_cons]
  split <;> simp

theorem filter_eraseIdx {α : Type} (p : α → Bool) (l : List α) (i : Nat) (x : α)
    (h : l[i]? = some x) :
    ((l.eraseIdx i).filter p).length + (if p x then 1 else 0) = (l.filter p).length := by
  induction l generalizing i with
  | nil => simp at h
  | cons a l ih =>
    cases i with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      subst h
      simp only [List.eraseIdx_cons_zero, List.filter_cons]
      split <;> simp
    | succ j =>
      simp only [List.getElem?_cons_succ] at h
      simp only [List.eraseIdx_cons_succ, List.filter_cons]
      have := ih j h
      split <;> (try simp) <;> omega

theorem set_inv (h h' : Heap) (s : Nat) (k : Kind) (hi : Inv h) (hs : set h s k = .ok h') :
    Inv h' := by
  unfold set at hs
  by_cases hn : h.seats ≤ s
  · simp [hn] at hs
  simp only [hn, ↓reduceIte] at hs
  have hseat : s < h.seats := by omega
  cases hr : roomFor h s k <;> simp only [hr] at hs
  · -- place
    split at hs
    · simp at hs
    · rename_i hc
      simp only [Except.ok.injEq] at hs
      subst hs
      have hno : h.recs.any (firstOf s k) = false := by
        unfold roomFor at hr
        by_cases hany : h.recs.any (firstOf s k) = true
        · simp [hany] at hr
        · exact Bool.eq_false_iff.mpr hany
      refine ⟨by simp [hi.records], ?_, (by unfold bestRoom; exact hi.bestRoom),
        by simp; omega, ?_, ?_⟩
      · simp [isBest, hi.best]
      · intro r hm
        simp only [List.mem_cons] at hm
        rcases hm with hm | hm
        · subst hm; exact hseat
        · exact hi.seats r hm
      · intro s' k'
        rw [countFirst_cons]
        have := hi.one s' k'
        by_cases hf : firstOf s' k' ⟨s, k, .place, false⟩ = true
        · simp only [hf, ↓reduceIte]
          simp only [firstOf, isBest, Bool.and_eq_true, beq_iff_eq] at hf
          obtain ⟨⟨e1, e2⟩, _⟩ := hf
          subst e1; subst e2
          have : countFirst h.recs s k = 0 := by
            unfold countFirst
            simp only [List.length_eq_zero_iff, List.filter_eq_nil_iff]
            intro x hx hf
            have := List.any_eq_false.mp hno x hx
            simp [hf] at this
          omega
        · simp only [hf]
          simpa using this
  · -- guaranteed
    split at hs
    · simp at hs
    · rename_i hc
      simp only [Except.ok.injEq] at hs
      subst hs
      have hno : h.recs.any (firstOf s k) = false := by
        unfold roomFor at hr
        by_cases hany : h.recs.any (firstOf s k) = true
        · simp [hany] at hr
        · exact Bool.eq_false_iff.mpr hany
      refine ⟨by simp [hi.records], ?_, (by unfold bestRoom; exact hi.bestRoom),
        by simp; omega, ?_, ?_⟩
      · simp [isBest, hi.best]
      · intro r hm
        simp only [List.mem_cons] at hm
        rcases hm with hm | hm
        · subst hm; exact hseat
        · exact hi.seats r hm
      · intro s' k'
        rw [countFirst_cons]
        have := hi.one s' k'
        by_cases hf : firstOf s' k' ⟨s, k, .guaranteed, false⟩ = true
        · simp only [hf, ↓reduceIte]
          simp only [firstOf, isBest, Bool.and_eq_true, beq_iff_eq] at hf
          obtain ⟨⟨e1, e2⟩, _⟩ := hf
          subst e1; subst e2
          have : countFirst h.recs s k = 0 := by
            unfold countFirst
            simp only [List.length_eq_zero_iff, List.filter_eq_nil_iff]
            intro x hx hf
            have := List.any_eq_false.mp hno x hx
            simp [hf] at this
          omega
        · simp only [hf]
          simpa using this
  · -- best effort
    split at hs
    · simp at hs
    · split at hs
      · simp at hs
      · rename_i hb hc
        simp only [Except.ok.injEq] at hs
        subst hs
        refine ⟨by simp [hi.records], ?_, ?_, by simp; omega, ?_, ?_⟩
        · simp [isBest, hi.best]
        · simp only [bestRoom] at hb ⊢
          omega
        · intro r hm
          simp only [List.mem_cons] at hm
          rcases hm with hm | hm
          · subst hm; exact hseat
          · exact hi.seats r hm
        · intro s' k'
          rw [countFirst_cons]
          have := hi.one s' k'
          simp [firstOf, isBest, this]

theorem remove_inv (h h' : Heap) (i : Nat) (hi : Inv h) (hs : remove h i = .ok h') :
    Inv h' := by
  unfold remove at hs
  split at hs
  · simp at hs
  · rename_i r hr
    have hlen : (h.recs.eraseIdx i).length + 1 = h.recs.length := by
      have hlt : i < h.recs.length := by
        rcases List.getElem?_eq_some_iff.mp hr with ⟨hl, _⟩
        exact hl
      rw [List.length_eraseIdx]
      simp only [hlt, ↓reduceIte]
      omega
    have hb := filter_eraseIdx isBest h.recs i r hr
    have hseats : ∀ x ∈ h.recs.eraseIdx i, x.seat < h.seats :=
      fun x hx => hi.seats x ((List.eraseIdx_sublist _ _).subset hx)
    have hone : ∀ s k, countFirst (h.recs.eraseIdx i) s k ≤ 1 := by
      intro s k
      have := filter_eraseIdx (firstOf s k) h.recs i r hr
      have := hi.one s k
      unfold countFirst at *
      split at * <;> omega
    have hR := hi.records
    have hB := hi.best
    have hBR := hi.bestRoom
    have hF := hi.full
    have hrec : h.records - 1 = (h.recs.eraseIdx i).length := by omega
    cases hroom : r.room <;> simp only [hroom, Except.ok.injEq] at hs <;> subst hs
    · have hb' : isBest r = false := by simp [isBest, hroom]
      rw [hb'] at hb
      simp only [Bool.false_eq_true, ↓reduceIte, Nat.add_zero] at hb
      exact ⟨hrec, (show h.best = (List.filter isBest (h.recs.eraseIdx i)).length by omega), hBR,
        by show h.records - 1 ≤ h.cap; omega, hseats, hone⟩
    · have hb' : isBest r = false := by simp [isBest, hroom]
      rw [hb'] at hb
      simp only [Bool.false_eq_true, ↓reduceIte, Nat.add_zero] at hb
      exact ⟨hrec, (show h.best = (List.filter isBest (h.recs.eraseIdx i)).length by omega), hBR,
        by show h.records - 1 ≤ h.cap; omega, hseats, hone⟩
    · have hb' : isBest r = true := by simp [isBest, hroom]
      rw [hb'] at hb
      simp only [↓reduceIte] at hb
      exact ⟨hrec,
        (show h.best - 1 = (List.filter isBest (h.recs.eraseIdx i)).length by omega),
        by show h.best - 1 ≤ bestRoom h; omega, by show h.records - 1 ≤ h.cap; omega, hseats,
        hone⟩

theorem len_split_best (l : List Rec) :
    l.length = (l.filter isBest).length + (l.filter (fun r => !isBest r)).length := by
  induction l with
  | nil => rfl
  | cons a l ih =>
    simp only [List.filter_cons, List.length_cons]
    cases isBest a <;> (try simp) <;> omega

/-! ## A first is never refused -/

/-- With a capacity of at least two entries per seat, a seat's first exit of a kind always
finds room. -/
theorem first_never_refused (h : Heap) (s : Nat) (k : Kind) (hi : Inv h)
    (hc : 2 * h.seats ≤ h.cap) (hs : s < h.seats)
    (hf : h.recs.any (firstOf s k) = false) : ∃ h', set h s k = .ok h' := by
  have hroom : roomFor h s k ≠ .best := by
    unfold roomFor
    simp only [hf, Bool.false_eq_true, ↓reduceIte]
    split <;> simp
  have hzero : countFirst h.recs s k = 0 := by
    unfold countFirst
    simp only [List.length_eq_zero_iff, List.filter_eq_nil_iff]
    intro x hx hx'
    have := List.any_eq_false.mp hf x hx
    simp [hx'] at this
  have hfit : h.records + 1 ≤ h.cap := by
    let r : Rec := ⟨s, k, .guaranteed, false⟩
    have hb2 := firsts_le h.seats (r :: h.recs)
      (by
        intro x hx
        simp only [List.mem_cons] at hx
        rcases hx with hx | hx
        · subst hx; exact hs
        · exact hi.seats x hx)
      (by
        intro s' k'
        rw [countFirst_cons]
        have := hi.one s' k'
        by_cases e : firstOf s' k' r = true
        · simp only [e, ↓reduceIte]
          simp only [r, firstOf, isBest, Bool.and_eq_true, beq_iff_eq] at e
          obtain ⟨⟨e1, e2⟩, _⟩ := e
          subst e1; subst e2
          omega
        · simp only [e]
          simpa using this)
    have hsplit := len_split_best h.recs
    have hr' : (!isBest r) = true := rfl
    simp only [List.filter_cons, hr', ↓reduceIte, List.length_cons] at hb2
    have := hi.records
    have := hi.best
    have := hi.bestRoom
    simp only [bestRoom] at *
    omega
  unfold set
  simp only [show ¬ h.seats ≤ s by omega, ↓reduceIte]
  cases hr : roomFor h s k
  · simp only
    split
    · omega
    · exact ⟨_, rfl⟩
  · simp only
    split
    · omega
    · exact ⟨_, rfl⟩
  · exact absurd hr hroom

/-! ## Armed and parked records -/

/-- The heap entries exits hold: one an armed record. -/
def entries (h : Heap) : Nat := (h.recs.filter (·.armed)).length

/-- Takes the heap entry of record `i`; an armed record already holds one. -/
def arm (h : Heap) (i : Nat) : Except Refusal Heap :=
  match h.recs[i]? with
  | none => .error .noRecord
  | some r =>
    if r.armed then .ok h
    else if h.cap < entries h + 1 then .error .heapFull
    else .ok { h with recs := h.recs.set i { r with armed := true } }

/-- Gives back the heap entry of record `i`; the record keeps its room. -/
def park (h : Heap) (i : Nat) : Except Refusal Heap :=
  match h.recs[i]? with
  | none => .error .noRecord
  | some r => .ok { h with recs := h.recs.set i { r with armed := false } }

theorem filter_set_same {α : Type} (p : α → Bool) (l : List α) (i : Nat) (x y : α)
    (h : l[i]? = some x) (e : p y = p x) :
    ((l.set i y).filter p).length = (l.filter p).length := by
  induction l generalizing i with
  | nil => simp at h
  | cons a l ih =>
    cases i with
    | zero =>
      simp only [List.getElem?_cons_zero, Option.some.injEq] at h
      subst h
      simp only [List.set_cons_zero, List.filter_cons, e]
      split <;> simp
    | succ j =>
      simp only [List.getElem?_cons_succ] at h
      simp only [List.set_cons_succ, List.filter_cons]
      have := ih j h
      split <;> simp [this]

theorem set_armed_inv (h : Heap) (i : Nat) (r : Rec) (b : Bool) (hi : Inv h)
    (hr : h.recs[i]? = some r) : Inv { h with recs := h.recs.set i { r with armed := b } } := by
  have hmem : r ∈ h.recs := List.mem_of_getElem? hr
  have hbest := filter_set_same isBest h.recs i r { r with armed := b } hr rfl
  refine ⟨?_, ?_, hi.bestRoom, hi.full, ?_, ?_⟩
  · simpa using hi.records
  · exact hi.best.trans hbest.symm
  · intro x hx
    rcases List.mem_or_eq_of_mem_set hx with hx | hx
    · exact hi.seats x hx
    · subst hx; exact hi.seats r hmem
  · intro s k
    have := filter_set_same (firstOf s k) h.recs i r { r with armed := b } hr rfl
    have := hi.one s k
    unfold countFirst at *
    show ((h.recs.set i { r with armed := b }).filter (firstOf s k)).length ≤ 1
    omega

theorem entries_le_records (h : Heap) (hi : Inv h) : entries h ≤ h.records := by
  rw [hi.records]
  exact List.length_filter_le ..

theorem arm_inv (h h' : Heap) (i : Nat) (hi : Inv h) (ha : arm h i = .ok h') :
    Inv h' ∧ entries h' ≤ h'.records := by
  have keeps : Inv h' := by
    unfold arm at ha
    split at ha
    · simp at ha
    · rename_i r hr
      split at ha
      · simp only [Except.ok.injEq] at ha
        subst ha
        exact hi
      · split at ha
        · simp at ha
        · simp only [Except.ok.injEq] at ha
          subst ha
          exact set_armed_inv h i r true hi hr
  exact ⟨keeps, entries_le_records h' keeps⟩

theorem park_inv (h h' : Heap) (i : Nat) (hi : Inv h) (hp : park h i = .ok h') :
    Inv h' ∧ entries h' ≤ h'.records := by
  have keeps : Inv h' := by
    unfold park at hp
    split at hp
    · simp at hp
    · rename_i r hr
      simp only [Except.ok.injEq] at hp
      subst hp
      exact set_armed_inv h i r false hi hr
  exact ⟨keeps, entries_le_records h' keeps⟩

theorem filter_length_lt {α : Type} (p : α → Bool) (l : List α) (i : Nat) (x : α)
    (h : l[i]? = some x) (hx : p x = false) : (l.filter p).length < l.length := by
  have split := filter_eraseIdx p l i x h
  have shorter := List.length_filter_le p (l.eraseIdx i)
  have hlt : i < l.length := (List.getElem?_eq_some_iff.mp h).1
  rw [List.length_eraseIdx] at shorter
  simp only [hlt, ↓reduceIte] at shorter
  simp only [hx, Bool.false_eq_true, ↓reduceIte, Nat.add_zero] at split
  omega

/-- A parked record always finds the entry it was reserved for, also with every place of
the heap reserved. -/
theorem arm_never_refused (h : Heap) (i : Nat) (r : Rec) (hi : Inv h)
    (hr : h.recs[i]? = some r) (hp : r.armed = false) : ∃ h', arm h i = .ok h' := by
  have hfit : entries h < h.cap := by
    have := filter_length_lt (·.armed) h.recs i r hr hp
    have := hi.records
    have := hi.full
    unfold entries
    omega
  refine ⟨{ h with recs := h.recs.set i { r with armed := true } }, ?_⟩
  unfold arm
  simp only [hr, hp, Bool.false_eq_true, ↓reduceIte,
    show ¬ h.cap < entries h + 1 by omega]

/-! ## Growing the ledger -/

/-- A grow by one seat under the layout contract's stated condition. -/
def growAsStated (h : Heap) : Option Heap :=
  if 2 * (h.seats + 1) ≤ h.cap then some { h with seats := h.seats + 1 } else none

/-- A grow that also needs the best-effort records to fit the grown ledger's room. -/
def growSafe (h : Heap) : Option Heap :=
  if 2 * (h.seats + 1) ≤ h.cap ∧ h.best ≤ h.cap - 2 * (h.seats + 1) then
    some { h with seats := h.seats + 1 }
  else none

def emptyHeap (cap seats : Nat) : Heap :=
  { cap := cap, seats := seats, recs := [], held := [], records := 0, best := 0 }

def bind (r : Except Refusal Heap) (f : Heap → Except Refusal Heap) : Except Refusal Heap :=
  match r with
  | .ok h => f h
  | .error e => .error e

def refusalOf : Except Refusal Heap → Option Refusal
  | .ok _ => none
  | .error e => some e

/-- One seat, capacity 4: its first stop loss and two more stop losses fill the heap to 3
with 2 best effort, as `best_effort_room` allows beside one seat. The ledger grows to two
seats, which the stated condition allows (4 ≥ 2 × 2). The new seat's first stop loss takes
the last place and its first take profit is refused for room. -/
theorem grow_counterexample :
    refusalOf (bind (set (emptyHeap 4 1) 0 .sl) fun h =>
      bind (set h 0 .sl) fun h =>
        bind (set h 0 .sl) fun h =>
          match growAsStated h with
          | none => .error .noSeat
          | some h => bind (set h 1 .sl) fun h => set h 1 .tp) = some .heapFull := by
  decide

theorem growSafe_inv (h h' : Heap) (hi : Inv h) (hg : growSafe h = some h') : Inv h' := by
  unfold growSafe at hg
  split at hg
  · rename_i hc
    simp only [Option.some.injEq] at hg
    subst hg
    exact ⟨hi.records, hi.best, by simp only [bestRoom]; omega, hi.full,
      fun r hr => Nat.lt_succ_of_lt (hi.seats r hr), hi.one⟩
  · simp at hg

end NoirWire.ExitRoom
