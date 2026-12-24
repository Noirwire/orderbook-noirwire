import NoirWire.Migration

/-!
# The move to the next layout: the proofs

The move writes nothing the current layout holds except trigger records, which only the
clearing step drops (`move_keeps_old`, `move_keeps_old_exact`); while frozen, the current
layout's own operations are refused (`frozen_refuses_setup`). For every reachable state
(`Reachable.inv`) the census is exactly the census of the seats before its cursor, so a switch
it lets through has read every seat, found every market's long and short lots equal to its
open interest and custody covering what the seats are owed, with no trigger record left
(`switch_census`, `move_preserves`). An abort returns the current layout's accounts as they
were, except trigger records the clearing step dropped (`abort_restores`), which a
counterexample shows is a real exception (`abort_keeps_cleared`).
-/

namespace NoirWire.Migration

/-! ## What the move writes -/

theorem setup_refused {σ : Mig} (h : σ.layout ≠ .current) (ok : Bool) (o : Old) :
    σ.setup ok o = (σ, .refused .layoutNotActive) := by
  simp [Mig.setup, h]

/-- While the move runs or after the switch, every operation of the current layout is refused
and changes nothing. -/
theorem frozen_refuses_setup {σ : Mig} (h : σ.layout ≠ .current) (op : Op)
    (hm : op.isMove = false) : σ.apply op = (σ, .refused .layoutNotActive) := by
  cases op <;> simp [Op.isMove] at hm <;> simp only [Mig.apply] <;> exact setup_refused h _ _

/-- After the switch every operation, of either layout's move or of the current layout, is
refused and changes nothing. -/
theorem next_refuses_all {σ : Mig} (h : σ.layout = .next) (op : Op) :
    σ.apply op = (σ, .refused .layoutNotActive) := by
  cases op <;> simp [Mig.apply, Mig.setup, h]

/-- No step of the move, the switch and the abort included, writes anything the current layout
holds except trigger records, and those only shrink. -/
theorem move_keeps_old (σ : Mig) (op : Op) (hm : op.isMove = true) :
    (σ.apply op).1.old = { σ.old with trig := (σ.apply op).1.old.trig } ∧
    ((σ.apply op).1.old.trig).Sublist σ.old.trig := by
  cases op <;> simp [Op.isMove] at hm <;> simp only [Mig.apply] <;> (repeat' split) <;>
    simp [dropWindow, List.filter_sublist]

/-- Every step of the move other than the clearing step leaves the current layout's accounts
exactly as they were, trigger records included. -/
theorem move_keeps_old_exact (σ : Mig) (op : Op) (hm : op.isMove = true)
    (hc : ∀ m, op ≠ .clear m) : (σ.apply op).1.old = σ.old := by
  cases op <;> simp [Op.isMove] at hm
  case clear m => exact absurd rfl (hc m)
  all_goals simp only [Mig.apply]
  all_goals (repeat' split) <;> rfl

/-- Clearing trigger records moves no money: it changes the trigger records of the window and
where the next clearing call starts, and nothing else, no seat, market, custody, census or
meter. -/
theorem clear_moves_no_money (σ : Mig) (m : Nat) :
    (σ.apply (.clear m)).1.old = { σ.old with trig := (σ.apply (.clear m)).1.old.trig } ∧
    (σ.apply (.clear m)).1.census = σ.census ∧ (σ.apply (.clear m)).1.booked = σ.booked ∧
    (σ.apply (.clear m)).1.meter = σ.meter ∧ (σ.apply (.clear m)).1.layout = σ.layout := by
  simp only [Mig.apply]
  (repeat' split) <;> simp

/-- What a step does to the layout while the current layout does not run: only the abort gives
the current layout back. -/
theorem apply_keeps_frozen {σ : Mig} (hl : σ.layout ≠ .current) (op : Op) (hop : op ≠ .abort) :
    (σ.apply op).1.layout ≠ .current ∧ (σ.apply op).1.old.seats = σ.old.seats ∧
    (σ.apply op).1.old.markets = σ.old.markets ∧ (σ.apply op).1.old.custody = σ.old.custody ∧
    (σ.apply op).1.old.paused = σ.old.paused ∧ ((σ.apply op).1.old.trig).Sublist σ.old.trig := by
  cases hm : op.isMove
  · rw [frozen_refuses_setup hl op hm]
    exact ⟨hl, rfl, rfl, rfl, rfl, List.Sublist.refl _⟩
  · obtain ⟨h1, h2⟩ := move_keeps_old σ op hm
    rw [h1]
    refine ⟨?_, rfl, rfl, rfl, rfl, h2⟩
    cases op <;> simp [Op.isMove] at hm
    case abort => exact absurd rfl hop
    all_goals simp only [Mig.apply]
    all_goals (repeat' split) <;> first | exact hl | exact absurd hl ‹_› | (simp; done)

theorem run_keeps_frozen {σ : Mig} (hl : σ.layout ≠ .current) (ops : List Op)
    (hop : ∀ op ∈ ops, op ≠ .abort) :
    (σ.run ops).layout ≠ .current ∧ (σ.run ops).old.seats = σ.old.seats ∧
    (σ.run ops).old.markets = σ.old.markets ∧ (σ.run ops).old.custody = σ.old.custody ∧
    (σ.run ops).old.paused = σ.old.paused ∧ ((σ.run ops).old.trig).Sublist σ.old.trig := by
  induction ops generalizing σ with
  | nil => exact ⟨hl, rfl, rfl, rfl, rfl, List.Sublist.refl _⟩
  | cons op ops ih =>
    obtain ⟨l1, a1, b1, c1, d1, e1⟩ := apply_keeps_frozen hl op (hop op List.mem_cons_self)
    obtain ⟨l2, a2, b2, c2, d2, e2⟩ :=
      ih l1 (fun o ho => hop o (List.mem_cons_of_mem _ ho))
    simp only [Mig.run]
    exact ⟨l2, a2.trans a1, b2.trans b1, c2.trans c1, d2.trans d1, e2.trans e1⟩

theorem freeze_done {σ : Mig} (h : (σ.apply .freeze).2 = .done) :
    σ.layout = .current ∧ σ.old.paused = true ∧ (σ.apply .freeze).1.layout = .frozen ∧
    (σ.apply .freeze).1.old = σ.old := by
  simp only [Mig.apply] at h ⊢
  split at h
  · simp at h
  · split at h
    · simp at h
    · rename_i h1 h2
      simp only [ne_eq, Decidable.not_not] at h1
      simp only [Bool.not_eq_true', Bool.not_eq_false] at h2
      simp [h1, h2]

/-! ## The census in closed form -/

def censusOf (ms : List Market) (l : List Seat) : Census := l.foldl (Census.read ms) Census.new

theorem foldl_read (ms : List Market) (l : List Seat) (c : Census) :
    (l.foldl (Census.read ms) c).owed = c.owed + (l.map (seatOwed ms)).sum ∧
    (l.foldl (Census.read ms) c).collateral = c.collateral + (l.map Seat.collateral).sum ∧
    (∀ m, (l.foldl (Census.read ms) c).long m = c.long m + (l.map (seatLong ms m)).sum) ∧
    (∀ m, (l.foldl (Census.read ms) c).short m = c.short m + (l.map (seatShort ms m)).sum) ∧
    (l.foldl (Census.read ms) c).cursor = c.cursor + l.length ∧
    (l.foldl (Census.read ms) c).finished = c.finished := by
  induction l generalizing c with
  | nil => simp
  | cons s l ih =>
    obtain ⟨a, b, d, e, f, g⟩ := ih (Census.read ms c s)
    simp only [List.foldl_cons, List.map_cons, List.sum_cons, List.length_cons]
    refine ⟨?_, ?_, fun m => ?_, fun m => ?_, ?_, ?_⟩
    · rw [a]; simp only [Census.read]; omega
    · rw [b]; simp only [Census.read]; omega
    · rw [d m]; simp only [Census.read]; omega
    · rw [e m]; simp only [Census.read]; omega
    · rw [f]; simp only [Census.read]; omega
    · rw [g]; rfl

theorem foldl_read_fees (ms : List Market) (l : List Seat) (c : Census) :
    (l.foldl (Census.read ms) c).fees =
      if c.cursor = 0 then (l.head?.map Seat.collateral).getD c.fees else c.fees := by
  induction l generalizing c with
  | nil => simp
  | cons s l ih =>
    simp only [List.foldl_cons, ih, Census.read]
    split <;> simp_all

theorem foldl_read_insurance (ms : List Market) (l : List Seat) (c : Census) :
    (l.foldl (Census.read ms) c).insurance =
      if c.cursor = 1 then (l.head?.map Seat.collateral).getD c.insurance
      else if c.cursor = 0 then (l[1]?.map Seat.collateral).getD c.insurance
      else c.insurance := by
  induction l generalizing c with
  | nil => simp
  | cons s l ih =>
    simp only [List.foldl_cons, ih, Census.read]
    by_cases h1 : c.cursor = 1
    · simp [h1]
    · by_cases h0 : c.cursor = 0
      · simp [h0]
        cases l <;> simp
      · simp [h1, h0]

/-- What the census holds after reading the seats of `l`, from the first: the sum of I1' over
them, their collateral, the fee seat's and the insurance seat's collateral, and each market's
long and short lots. -/
theorem censusOf_eq (ms : List Market) (l : List Seat) :
    (censusOf ms l).owed = (l.map (seatOwed ms)).sum ∧
    (censusOf ms l).collateral = (l.map Seat.collateral).sum ∧
    (∀ m, (censusOf ms l).long m = (l.map (seatLong ms m)).sum) ∧
    (∀ m, (censusOf ms l).short m = (l.map (seatShort ms m)).sum) ∧
    (censusOf ms l).cursor = l.length ∧
    (censusOf ms l).fees = (l.head?.map Seat.collateral).getD 0 ∧
    (censusOf ms l).insurance = (l[1]?.map Seat.collateral).getD 0 := by
  obtain ⟨a, b, d, e, f, _⟩ := foldl_read ms l Census.new
  refine ⟨?_, ?_, fun m => ?_, fun m => ?_, ?_, ?_, ?_⟩
  · simp only [censusOf]; rw [a]; simp [Census.new]
  · simp only [censusOf]; rw [b]; simp [Census.new]
  · simp only [censusOf]; rw [d m]; simp [Census.new]
  · simp only [censusOf]; rw [e m]; simp [Census.new]
  · simp only [censusOf]; rw [f]; simp [Census.new]
  · simp [censusOf, foldl_read_fees, Census.new]
  · simp [censusOf, foldl_read_insurance, Census.new]

theorem read_finished (ms : List Market) (c : Census) (s : Seat) (b : Bool) :
    Census.read ms { c with finished := b } s = { Census.read ms c s with finished := b } := rfl

theorem foldl_finished (ms : List Market) (l : List Seat) (c : Census) (b : Bool) :
    l.foldl (Census.read ms) { c with finished := b } =
      { l.foldl (Census.read ms) c with finished := b } := by
  induction l generalizing c with
  | nil => rfl
  | cons s l ih => simp only [List.foldl_cons, read_finished, ih]

theorem take_len_take {α : Type} (l : List α) (n : Nat) :
    l.take (l.take n).length = l.take n := by
  induction l generalizing n with
  | nil => simp
  | cons x l ih =>
    cases n with
    | zero => simp
    | succ n => simp only [List.take_succ_cons, List.length_cons]; rw [ih]

theorem window_take (l : List Seat) (k n : Nat) :
    l.take (k + ((l.drop k).take n).length) = l.take k ++ (l.drop k).take n := by
  rw [List.take_add, take_len_take]

/-- Reading the next window of seats keeps the census equal to the census of every seat before
its cursor. -/
theorem fold_window {ms : List Market} {l : List Seat} {c : Census}
    (hc : { c with finished := false } = censusOf ms (l.take c.cursor)) (n : Nat) :
    { ((l.drop c.cursor).take n).foldl (Census.read ms) c with finished := false } =
      censusOf ms (l.take (((l.drop c.cursor).take n).foldl (Census.read ms) c).cursor) := by
  rw [← foldl_finished, hc, (foldl_read ms _ c).2.2.2.2.1, window_take]
  simp only [censusOf, List.foldl_append]

/-! ## The invariant -/

/-- Every trigger record is a perp market's, held by a seat of the ledger. -/
def Good (o : Old) : Prop := ∀ r ∈ o.trig, isPerp o.markets r.1 = true ∧ r.2 < o.seats.length

/-- What holds from the freeze on: the census is the census of the seats before its cursor,
each of which converts, and it ends only over every seat and balanced; no trigger record of a
market sits below where its clearing stopped; the meter, once written, holds what the census
found. -/
structure Frozen (σ : Mig) : Prop where
  seats : σ.seats = σ.old.seats.length
  cursor : σ.census.cursor ≤ σ.seats
  census : { σ.census with finished := false } =
    censusOf σ.old.markets (σ.old.seats.take σ.census.cursor)
  convertible : ∀ s ∈ σ.old.seats.take σ.census.cursor, s.ok σ.old.markets = true
  finished : σ.census.finished = true →
    σ.census.cursor = σ.seats ∧ σ.census.balanced σ.old.markets ∧
      σ.booked = σ.census.owed.toNat
  clearedTo : ∀ r ∈ σ.old.trig, σ.clearedTo r.1 ≤ r.2
  cleared : ∀ m, σ.cleared m = true → σ.seats ≤ σ.clearedTo m
  meter : ∀ b cap, σ.meter = some (b, cap) → b = σ.booked ∧ σ.counted = true ∧ σ.booked ≤ cap

structure Inv (σ : Mig) : Prop where
  good : Good σ.old
  frozen : σ.layout ≠ .current → Frozen σ

theorem isPerp_lt {ms : List Market} {m : Nat} (h : isPerp ms m = true) : m < ms.length := by
  unfold isPerp at h
  by_cases hc : m < ms.length
  · exact hc
  · rw [List.getElem?_eq_none (by omega)] at h
    simp at h

theorem isPerp_append {ms : List Market} {m : Nat} (k : Market) (h : isPerp ms m = true) :
    isPerp (ms ++ [k]) m = true := by
  have hl := isPerp_lt h
  unfold isPerp at h ⊢
  rw [List.getElem?_append_left hl]
  exact h

theorem isPerp_modify {ms : List Market} {m : Nat} (i : Nat) (f : Int) (oi : Nat) :
    isPerp (ms.modify i (fun k => { k with funding := f, oi })) m = isPerp ms m := by
  unfold isPerp
  rw [List.getElem?_modify]
  by_cases h : i = m
  · subst h; cases ms[i]? <;> simp
  · simp [h]

theorem Good.setup_step {σ : Mig} (hg : Good σ.old) (op : Op) (hm : op.isMove = false) :
    Good (σ.apply op).1.old := by
  cases op <;> simp [Op.isMove] at hm <;> simp only [Mig.apply, Mig.setup] <;> (repeat' split) <;>
    (try exact hg)
  · intro r hr
    have := hg r hr
    simp only [List.length_append, List.length_singleton]
    exact ⟨this.1, by omega⟩
  · intro r hr
    have := hg r hr
    simp only [List.length_set]
    exact this
  · intro r hr
    have := hg r hr
    exact ⟨isPerp_append _ this.1, this.2⟩
  · intro r hr
    have := hg r hr
    rw [isPerp_modify]
    exact this
  · rename_i hok
    intro r hr
    simp only [List.mem_cons] at hr
    rcases hr with rfl | hr
    · simp only [Bool.and_eq_true, decide_eq_true_eq] at hok
      exact hok
    · exact hg r hr

theorem Good.move_step {σ : Mig} (hg : Good σ.old) (op : Op) (hm : op.isMove = true) :
    Good (σ.apply op).1.old := by
  obtain ⟨h1, h2⟩ := move_keeps_old σ op hm
  intro r hr
  rw [h1]
  exact hg r (h2.subset hr)

theorem Inv.init : Inv Mig.init :=
  ⟨fun r hr => by simp [Mig.init, Old.empty] at hr, fun h => absurd rfl h⟩

theorem setup_layout (σ : Mig) (op : Op) (hm : op.isMove = false) :
    (σ.apply op).1.layout = σ.layout := by
  cases op <;> simp [Op.isMove] at hm <;> simp only [Mig.apply, Mig.setup] <;> (repeat' split) <;>
    rfl

theorem Frozen.meter_none {σ : Mig} (h : Frozen σ) (hf : σ.census.finished = false) :
    σ.meter = none := by
  cases hm : σ.meter with
  | none => rfl
  | some p =>
    obtain ⟨b, cap⟩ := p
    have := (h.meter b cap hm).2.1
    simp [Mig.counted, hf] at this

theorem Frozen.withLayout {σ : Mig} (h : Frozen σ) (l : Layout) :
    Frozen { σ with layout := l } :=
  ⟨h.1, h.2, h.3, h.4, h.5, h.6, h.7, h.8⟩

theorem Frozen.withBuilt {σ : Mig} (h : Frozen σ) (b : List Nat) :
    Frozen { σ with built := b } :=
  ⟨h.1, h.2, h.3, h.4, h.5, h.6, h.7, h.8⟩

theorem Frozen.clear {σ : Mig} (h : Frozen σ) (m : Nat) :
    Frozen { σ with old := { σ.old with trig := dropWindow σ.old.trig m (σ.clearedTo m)
                                                 (min (σ.clearedTo m + clearSeats) σ.seats) },
                    clearedTo := upd σ.clearedTo m (min (σ.clearedTo m + clearSeats) σ.seats),
                    cleared := upd σ.cleared m
                      (decide (σ.seats ≤ min (σ.clearedTo m + clearSeats) σ.seats)) } := by
  refine ⟨h.seats, h.cursor, h.census, h.convertible, h.finished, fun r hr => ?_,
    fun k hk => ?_, h.meter⟩
  · simp only [dropWindow, List.mem_filter, Bool.not_eq_true', Bool.and_eq_false_iff,
      beq_eq_false_iff_ne, decide_eq_false_iff_not] at hr
    obtain ⟨hr, hn⟩ := hr
    have := h.clearedTo r hr
    simp only [upd]
    split
    · rename_i he
      rw [he] at this hn
      simp only [ne_eq, not_true_eq_false, false_or, Nat.not_le, Nat.not_lt] at hn
      omega
    · exact this
  · simp only [upd] at hk ⊢
    split at hk
    · rename_i he
      rw [he]
      simp only [↓reduceIte]
      simp only [decide_eq_true_eq] at hk
      omega
    · rename_i he
      simp only [he, ↓reduceIte]
      exact h.cleared k hk

theorem Frozen.count {σ : Mig} (hf : Frozen σ) (hfz : σ.layout = .frozen) (n : Nat) :
    Frozen (σ.apply (.count n)).1 := by
  simp only [Mig.apply, hfz, ne_eq, not_true_eq_false, ↓reduceIte]
  split
  · exact hf
  split
  · exact hf
  split
  · exact hf
  rename_i hst
  simp only [not_or, Bool.not_eq_true, Nat.not_le] at hst
  obtain ⟨hnf, hlt⟩ := hst
  split
  · exact hf
  rename_i c hw
  simp only [readWindow] at hw
  cases hok : ((σ.old.seats.drop σ.census.cursor).take n).all (Seat.ok σ.old.markets)
  · simp [hok] at hw
  simp only [hok, ↓reduceIte, Option.some.injEq] at hw
  subst hw
  have hmn := hf.meter_none hnf
  have hcur := (foldl_read σ.old.markets ((σ.old.seats.drop σ.census.cursor).take n)
    σ.census).2.2.2.2
  have hwin := fold_window hf.census n
  have hconv : ∀ s ∈ σ.old.seats.take
      (((σ.old.seats.drop σ.census.cursor).take n).foldl (Census.read σ.old.markets)
        σ.census).cursor, s.ok σ.old.markets = true := by
    rw [hcur.1, window_take]
    intro s hs
    rcases List.mem_append.1 hs with hs | hs
    · exact hf.convertible s hs
    · exact List.all_eq_true.1 hok s hs
  have hle : (((σ.old.seats.drop σ.census.cursor).take n).foldl (Census.read σ.old.markets)
      σ.census).cursor ≤ σ.seats := by
    rw [hcur.1, List.length_take, List.length_drop]
    have := hf.seats
    omega
  split
  · exact hf
  split
  · split
    · rename_i hend hbal
      exact ⟨hf.seats, hle, hwin, hconv, fun _ => ⟨hend, hbal, rfl⟩, hf.clearedTo, hf.cleared,
        fun b cap hb => by simp [hmn] at hb⟩
    · exact hf
  · exact ⟨hf.seats, hle, hwin, hconv, fun hfn => by simp [hcur.2, hnf] at hfn, hf.clearedTo,
      hf.cleared, fun b cap hb => by simp [hmn] at hb⟩

theorem Frozen.step {σ : Mig} (hf : Frozen σ) (hfz : σ.layout = .frozen) (op : Op)
    (hl : (σ.apply op).1.layout ≠ .current) : Frozen (σ.apply op).1 := by
  cases hm : op.isMove
  · rw [frozen_refuses_setup (by rw [hfz]; decide) op hm]; exact hf
  · cases op with
    | freeze =>
      simp only [Mig.apply, hfz, ne_eq, reduceCtorEq, not_false_eq_true, ↓reduceIte]
      exact hf
    | clear m =>
      simp only [Mig.apply, hfz, ne_eq, not_true_eq_false, ↓reduceIte]
      split
      · exact hf
      split
      · exact hf
      · have hc := hf.clear m
        exact ⟨hc.1, hc.2, hc.3, hc.4, hc.5, hc.6, hc.7, hc.8⟩
    | build p =>
      simp only [Mig.apply, hfz, ne_eq, not_true_eq_false, ↓reduceIte]
      split
      · exact hf
      · exact ⟨hf.1, hf.2, hf.3, hf.4, hf.5, hf.6, hf.7, hf.8⟩
    | count n => exact hf.count hfz n
    | meter cap =>
      simp only [Mig.apply, hfz, ne_eq, not_true_eq_false, ↓reduceIte]
      split
      · exact hf
      rename_i hcnt
      split
      · exact hf
      rename_i hcap
      split
      · exact hf
      refine ⟨hf.seats, hf.cursor, hf.census, hf.convertible, hf.finished, hf.clearedTo,
        hf.cleared, fun b c hb => ?_⟩
      simp only [Option.some.injEq, Prod.mk.injEq] at hb
      obtain ⟨rfl, rfl⟩ := hb
      have hc : σ.counted = true := by simpa using hcnt
      show σ.booked = σ.booked ∧ σ.counted = true ∧ σ.booked ≤ cap
      exact ⟨rfl, hc, by omega⟩
    | switch =>
      simp only [Mig.apply, hfz, ne_eq, not_true_eq_false, ↓reduceIte]
      (repeat' split) <;> first | exact hf | exact hf.withLayout _
    | abort => simp [Mig.apply, hfz] at hl
    | _ => simp [Op.isMove] at hm

theorem Inv.apply {σ : Mig} (h : Inv σ) (op : Op) : Inv (σ.apply op).1 := by
  refine ⟨?_, fun hl => ?_⟩
  · cases hm : op.isMove
    · exact h.good.setup_step op hm
    · exact h.good.move_step op hm
  · by_cases hfz : σ.layout = .frozen
    · exact (h.frozen (by rw [hfz]; decide)).step hfz op hl
    · by_cases hc : σ.layout = .current
      · cases hm : op.isMove
        · rw [setup_layout σ op hm] at hl
          exact absurd hc hl
        · cases op with
          | freeze =>
            by_cases hp : σ.old.paused = true
            · simp only [Mig.apply, hc, hp, ne_eq, not_true_eq_false, Bool.not_true,
                Bool.false_eq_true, ↓reduceIte]
              exact ⟨rfl, Nat.zero_le _, rfl, fun s hs => by simp [Census.new] at hs,
                fun hf => by simp [Census.new] at hf, fun r _ => Nat.zero_le _,
                fun k hk => by simp at hk, fun b cap hb => by simp at hb⟩
            · simp [Mig.apply, hc, hp] at hl
          | _ => first | (simp [Op.isMove] at hm; done) | (simp [Mig.apply, hc] at hl; done)
      · have hn : σ.layout = .next := by
          cases hσ : σ.layout <;> simp_all
        rw [next_refuses_all hn]
        exact h.frozen hc

theorem Reachable.inv {σ : Mig} (h : Reachable σ) : Inv σ := by
  induction h with
  | init => exact Inv.init
  | step op _ ih => exact ih.apply op

theorem Reachable.run {σ : Mig} (h : Reachable σ) (ops : List Op) : Reachable (σ.run ops) := by
  induction ops generalizing σ with
  | nil => exact h
  | cons op ops ih => exact ih (.step op h)

/-! ## The switch -/

/-- Once every perp market's clearing has passed the last seat, no trigger record is left. -/
theorem Frozen.trig_nil {σ : Mig} (hg : Good σ.old) (hf : Frozen σ) (hc : σ.allCleared = true) :
    σ.old.trig = [] := by
  cases ht : σ.old.trig with
  | nil => rfl
  | cons r rs =>
    exfalso
    have hr : r ∈ σ.old.trig := by rw [ht]; exact List.mem_cons_self
    obtain ⟨hp, hs⟩ := hg r hr
    have hcl : σ.cleared r.1 = true := by
      have := List.all_eq_true.1 hc r.1 (List.mem_range.2 (isPerp_lt hp))
      simpa [hp] using this
    have h1 := hf.cleared r.1 hcl
    have h2 := hf.clearedTo r hr
    have h3 := hf.seats
    omega

theorem switch_result (σ : Mig) :
    σ.apply .switch = ({ σ with layout := .next }, .done) ∨
      ∃ e, σ.apply .switch = (σ, .refused e) := by
  simp only [Mig.apply]
  (repeat' split) <;> simp

/-- What an accepted switch needed, read straight off the checks. -/
theorem switch_done {σ : Mig} (h : (σ.apply .switch).2 = .done) :
    σ.layout = .frozen ∧ σ.old.paused = true ∧ σ.seats = σ.old.seats.length ∧
    σ.allCleared = true ∧ σ.counted = true ∧ (∀ p, p < parts → p ∈ σ.built) ∧
    (∃ cap, σ.meter = some (σ.booked, cap) ∧ σ.booked ≤ cap) ∧ σ.booked ≤ σ.old.custody ∧
    σ.apply .switch = ({ σ with layout := .next }, .done) := by
  have hpost : σ.apply .switch = ({ σ with layout := .next }, .done) := by
    rcases switch_result σ with h' | ⟨e, h'⟩
    · exact h'
    · rw [h'] at h; simp at h
  simp only [Mig.apply] at h
  split at h
  · simp at h
  rename_i hfz
  split at h
  · simp at h
  rename_i hp
  split at h
  · simp at h
  rename_i hs
  split at h
  · simp at h
  rename_i hall
  have hall' : (σ.allCleared = true ∧ σ.counted = true) ∧ ∀ x, x < parts → x ∈ σ.built := by
    simp at hall; exact hall.1
  obtain ⟨⟨hcl, hcnt⟩, hbuilt⟩ := hall'
  split at h
  · rename_i b cap hm
    split at h
    · simp at h
    rename_i hb
    split at h
    · simp at h
    rename_i hc
    refine ⟨Decidable.not_not.1 hfz, by simpa using hp, Decidable.not_not.1 hs, hcl, hcnt,
      hbuilt, ⟨cap, ?_, by omega⟩, by omega, hpost⟩
    · have hb1 : b = σ.booked := by omega
      rw [hm, hb1]
  · simp at h

/-- The switch is refused unless the census matches. When it is accepted, the census has read
every seat of the ledger, each of which converts; it holds their summed collateral, the fee
seat's and the insurance seat's collateral, and the summed I1' it booked, which is not negative
and which custody covers; in every market the long lots equal the short lots and the open
interest; no trigger record is left; and the switch writes nothing of the current layout. -/
theorem switch_census {σ : Mig} (hr : Reachable σ) (h : (σ.apply .switch).2 = .done) :
    (σ.apply .switch).1 = { σ with layout := .next } ∧
    σ.census.owed = (σ.old.seats.map (seatOwed σ.old.markets)).sum ∧
    0 ≤ (σ.old.seats.map (seatOwed σ.old.markets)).sum ∧
    σ.booked = (σ.old.seats.map (seatOwed σ.old.markets)).sum.toNat ∧
    σ.booked ≤ σ.old.custody ∧
    σ.census.collateral = (σ.old.seats.map Seat.collateral).sum ∧
    σ.census.fees = (σ.old.seats.head?.map Seat.collateral).getD 0 ∧
    σ.census.insurance = (σ.old.seats[1]?.map Seat.collateral).getD 0 ∧
    (∀ m, m < σ.old.markets.length →
      (σ.old.seats.map (seatLong σ.old.markets m)).sum =
        (σ.old.seats.map (seatShort σ.old.markets m)).sum ∧
      (σ.old.seats.map (seatLong σ.old.markets m)).sum =
        (if isPerp σ.old.markets m then (σ.old.markets[m]?.map Market.oi).getD 0 else 0)) ∧
    (∀ s ∈ σ.old.seats, s.ok σ.old.markets = true) ∧ σ.old.trig = [] := by
  obtain ⟨hfz, -, hs, hcl, hcnt, -, -, hcus, hpost⟩ := switch_done h
  have hi := hr.inv
  have hf := hi.frozen (by rw [hfz]; decide)
  simp only [Mig.counted, Bool.and_eq_true, beq_iff_eq] at hcnt
  obtain ⟨hfin, hcur⟩ := hcnt
  obtain ⟨-, hbal, hbk⟩ := hf.finished hfin
  have htake : σ.old.seats.take σ.census.cursor = σ.old.seats := by
    rw [hcur, hs]; simp
  have hcen := hf.census
  rw [htake] at hcen
  obtain ⟨eo, ec, el, es, -, ef, ei⟩ := censusOf_eq σ.old.markets σ.old.seats
  have howed : σ.census.owed = (σ.old.seats.map (seatOwed σ.old.markets)).sum := by
    rw [← eo, ← hcen]
  have hlong : ∀ m, σ.census.long m = (σ.old.seats.map (seatLong σ.old.markets m)).sum := by
    intro m; rw [← el m, ← hcen]
  have hshort : ∀ m, σ.census.short m = (σ.old.seats.map (seatShort σ.old.markets m)).sum := by
    intro m; rw [← es m, ← hcen]
  refine ⟨by rw [hpost], howed, by rw [← howed]; exact hbal.2, by rw [hbk, howed], hcus, ?_, ?_,
    ?_, fun m hm => ?_, ?_, hf.trig_nil hi.good hcl⟩
  · rw [← ec, ← hcen]
  · rw [← ef, ← hcen]
  · rw [← ei, ← hcen]
  · rw [← hlong m, ← hshort m]; exact hbal.1 m hm
  · have := hf.convertible; rwa [htake] at this

/-- The switch is refused when a market's long and short lots differ or differ from its open
interest, when a seat cannot be converted, when custody does not cover what the seats are owed,
when that sum is negative, or while a trigger record is left. -/
theorem switch_refused {σ : Mig} (hr : Reachable σ)
    (hbad : (∃ m, m < σ.old.markets.length ∧
        ((σ.old.seats.map (seatLong σ.old.markets m)).sum ≠
          (σ.old.seats.map (seatShort σ.old.markets m)).sum ∨
        (σ.old.seats.map (seatLong σ.old.markets m)).sum ≠
          (if isPerp σ.old.markets m then (σ.old.markets[m]?.map Market.oi).getD 0 else 0))) ∨
      (∃ s ∈ σ.old.seats, s.ok σ.old.markets = false) ∨
      σ.old.custody < (σ.old.seats.map (seatOwed σ.old.markets)).sum.toNat ∨
      (σ.old.seats.map (seatOwed σ.old.markets)).sum < 0 ∨ σ.old.trig ≠ []) :
    (σ.apply .switch).2 ≠ .done := by
  intro h
  obtain ⟨-, -, h0, hbk, hcus, -, -, -, hm, hok, ht⟩ := switch_census hr h
  rcases hbad with ⟨m, hlt, hne | hne⟩ | ⟨s, hs, hno⟩ | hc | hneg | ht'
  · exact hne (hm m hlt).1
  · exact hne (hm m hlt).2
  · simp [hok s hs] at hno
  · omega
  · omega
  · exact ht' ht

/-- The census's trigger check never fires: the clearing step has to finish on every perp
market before any seat is counted, and nothing writes a trigger book while frozen. -/
theorem count_never_triggers_live {σ : Mig} (hr : Reachable σ) (n : Nat) :
    (σ.apply (.count n)).2 ≠ .refused .triggersLive := by
  have hi := hr.inv
  simp only [Mig.apply]
  split
  · simp
  rename_i hfz
  simp only [ne_eq, Decidable.not_not] at hfz
  have hf := hi.frozen (by rw [hfz]; decide)
  split
  · simp
  split
  · simp
  rename_i hcl
  have ht := hf.trig_nil hi.good (by simpa using hcl)
  split
  · simp
  split
  · simp
  split
  · rename_i hany
    simp [ht] at hany
  split
  · split <;> simp
  · simp

/-! ## Before and after the move -/

/-- From an accepted freeze through any steps but an abort to an accepted switch, the accounts
the next layout reads are the current layout's at the freeze with the trigger records gone:
every seat (collateral, token balances, every position, funding checkpoint and order), every
market (funding index and open interest) and custody identical. The census the switch checked
holds the totals of those very accounts: collateral, the fee seat, the insurance seat, what the
seats are owed, and each market's long and short lots equal to its open interest. -/
theorem move_preserves {σ ρ : Mig} (hr : Reachable σ) (ops : List Op)
    (hf : (σ.apply .freeze).2 = .done) (hop : ∀ op ∈ ops, op ≠ .abort)
    (hρ : ρ = (σ.apply .freeze).1.run ops) (hs : (ρ.apply .switch).2 = .done) :
    (ρ.apply .switch).1.layout = .next ∧
    (ρ.apply .switch).1.old = { σ.old with trig := [] } ∧
    ρ.census.collateral = (σ.old.seats.map Seat.collateral).sum ∧
    ρ.census.fees = (σ.old.seats.head?.map Seat.collateral).getD 0 ∧
    ρ.census.insurance = (σ.old.seats[1]?.map Seat.collateral).getD 0 ∧
    ρ.booked = (σ.old.seats.map (seatOwed σ.old.markets)).sum.toNat ∧
    0 ≤ (σ.old.seats.map (seatOwed σ.old.markets)).sum ∧ ρ.booked ≤ σ.old.custody ∧
    (∀ m, m < σ.old.markets.length →
      (σ.old.seats.map (seatLong σ.old.markets m)).sum =
        (σ.old.seats.map (seatShort σ.old.markets m)).sum ∧
      (σ.old.seats.map (seatLong σ.old.markets m)).sum =
        (if isPerp σ.old.markets m then (σ.old.markets[m]?.map Market.oi).getD 0 else 0)) := by
  obtain ⟨-, -, hfz, hold⟩ := freeze_done hf
  have hrρ : Reachable ρ := hρ ▸ (Reachable.step .freeze hr).run ops
  obtain ⟨hpost, -, h0, hbk, hcus, hcol, hfee, hins, hm, -, ht⟩ := switch_census hrρ hs
  obtain ⟨-, a, b, c, d, -⟩ := run_keeps_frozen (by rw [hfz]; decide) ops hop
  rw [← hρ, hold] at a b c d
  have hold' : ρ.old = { σ.old with trig := [] } := by
    cases hρo : ρ.old
    simp only [hρo] at a b c d ht
    subst a b c d ht
    rfl
  rw [hpost]
  refine ⟨rfl, hold', ?_, ?_, ?_, ?_, ?_, ?_, ?_⟩
  · rw [hcol, a]
  · rw [hfee, a]
  · rw [hins, a]
  · rw [hbk, a, b]
  · rw [← a, ← b]; exact h0
  · rw [← c]; exact hcus
  · rw [← a, ← b]; exact hm

/-! ## The abort -/

/-- An abort at any step before the switch is accepted and gives the exchange back to the
current layout with every seat, market, custody and the pause flag exactly as at the freeze.
Trigger records are the one exception: those the clearing step dropped stay dropped. -/
theorem abort_restores {σ ρ : Mig} (ops : List Op) (hf : (σ.apply .freeze).2 = .done)
    (hop : ∀ op ∈ ops, op ≠ .abort) (hρ : ρ = (σ.apply .freeze).1.run ops)
    (hfz : ρ.layout = .frozen) :
    (ρ.apply .abort).2 = .done ∧ (ρ.apply .abort).1.layout = .current ∧
    (ρ.apply .abort).1.old = { σ.old with trig := (ρ.apply .abort).1.old.trig } ∧
    ((ρ.apply .abort).1.old.trig).Sublist σ.old.trig := by
  obtain ⟨-, -, hfr, hold⟩ := freeze_done hf
  obtain ⟨-, a, b, c, d, e⟩ := run_keeps_frozen (by rw [hfr]; decide) ops hop
  rw [← hρ, hold] at a b c d e
  have hab : ρ.apply .abort = ({ ρ with layout := .current }, .done) := by
    simp [Mig.apply, hfz]
  rw [hab]
  refine ⟨rfl, rfl, ?_, e⟩
  clear e
  show ρ.old = { σ.old with trig := ρ.old.trig }
  cases hρo : ρ.old
  simp only [hρo] at a b c d
  subst a b c d
  rfl

/-- With no trigger record at the freeze, an abort restores the current layout's accounts
exactly. -/
theorem abort_exact {σ ρ : Mig} (ops : List Op) (hf : (σ.apply .freeze).2 = .done)
    (hop : ∀ op ∈ ops, op ≠ .abort) (hρ : ρ = (σ.apply .freeze).1.run ops)
    (hfz : ρ.layout = .frozen) (ht : σ.old.trig = []) :
    (ρ.apply .abort).1.old = σ.old := by
  obtain ⟨-, -, h1, h2⟩ := abort_restores ops hf hop hρ hfz
  rw [ht] at h2
  rw [h1, List.sublist_nil.1 h2, ← ht]

theorem run_keeps_old_uncleared {τ : Mig} (hl : τ.layout ≠ .current) (ops : List Op)
    (hop : ∀ op ∈ ops, op ≠ .abort) (hc : ∀ op ∈ ops, ∀ m, op ≠ .clear m) :
    (τ.run ops).old = τ.old := by
  induction ops generalizing τ with
  | nil => rfl
  | cons op ops ih =>
    simp only [Mig.run]
    have hτ := (apply_keeps_frozen hl op (hop op List.mem_cons_self)).1
    rw [ih hτ (fun o ho => hop o (List.mem_cons_of_mem _ ho))
      (fun o ho => hc o (List.mem_cons_of_mem _ ho))]
    cases hm : op.isMove
    · rw [frozen_refuses_setup hl op hm]
    · exact move_keeps_old_exact τ op hm (hc op List.mem_cons_self)

/-- The same exact restore when the clearing step never ran, whatever trigger records there
were. -/
theorem abort_exact_uncleared {σ ρ : Mig} (ops : List Op) (hf : (σ.apply .freeze).2 = .done)
    (hop : ∀ op ∈ ops, op ≠ .abort) (hc : ∀ op ∈ ops, ∀ m, op ≠ .clear m)
    (hρ : ρ = (σ.apply .freeze).1.run ops) (hfz : ρ.layout = .frozen) :
    (ρ.apply .abort).1.old = σ.old := by
  obtain ⟨-, -, hfr, hold⟩ := freeze_done hf
  have hab : ρ.apply .abort = ({ ρ with layout := .current }, .done) := by
    simp [Mig.apply, hfz]
  rw [hab]
  show ρ.old = σ.old
  rw [hρ, run_keeps_old_uncleared (by rw [hfr]; decide) ops hop hc, hold]

/-! ## Examples -/

/-- One perp market, two seats holding one lot long and one lot short, a take profit on the
first seat, the exchange paused. -/
def demo : Mig :=
  Mig.init.run [.addMarket ⟨true, 0, 1⟩,
    .addSeat ⟨true, 100, 0, 0, 0, 0, [⟨1, 1, 0, 0, 1, 0⟩]⟩,
    .addSeat ⟨true, 50, 0, 0, 0, 0, [⟨1, -1, 0, 0, 1, 0⟩]⟩,
    .addTrigger 0 0, .pause true, .setCustody 150]

/-- The trigger record the clearing step dropped is still gone after the abort: an abort does
not return the trigger book to its state at the freeze. -/
theorem abort_keeps_cleared :
    ((demo.run [.freeze, .clear 0]).apply .abort).2 = .done ∧
    ((demo.run [.freeze, .clear 0]).apply .abort).1.layout = .current ∧
    ((demo.run [.freeze, .clear 0]).apply .abort).1.old.trig = [] ∧
    demo.old.trig = [(0, 0)] := by
  decide

/-- The whole move on the example is accepted and books 150. -/
theorem demo_switch :
    ((demo.run [.freeze, .clear 0, .count 2, .meter 200, .build 0, .build 1, .build 2,
      .build 3, .build 4, .build 5]).apply .switch).2 = .done ∧
    (demo.run [.freeze, .clear 0, .count 2]).booked = 150 := by
  decide

/-- An open interest the positions do not add up to stops the census at its last seat. -/
theorem census_catches_open_interest :
    ((demo.run [.setMarket 0 0 2, .freeze, .clear 0]).apply (.count 2)).2 =
      .refused .sumMismatch := by
  decide

end NoirWire.Migration
