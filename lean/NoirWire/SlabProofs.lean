import NoirWire.Slab

/-!
# The slot pool, proven

`Valid` holds for the empty pool and is kept by every operation, so it holds for every
reachable pool. The promises are stated for reachable pools; the matching lemmas first.
-/

namespace NoirWire.Slab

theorem chain_congr {s s' : List Slot} {h : Option Nat} {l : List Nat} (hc : Chain s h l)
    (e : ∀ i ∈ l, s'[i]? = s[i]?) : Chain s' h l := by
  induction hc with
  | nil => exact .nil
  | cons h1 h2 h3 ih =>
    rename_i i sl l
    have := e i (List.mem_cons_self ..)
    exact .cons (this.trans h1) h2 (ih fun j hj => e j (List.mem_cons_of_mem _ hj))

theorem chain_walk {s : List Slot} {h : Option Nat} {l : List Nat} (hc : Chain s h l) :
    ∀ n, l.length ≤ n → freeWalk s n h = l := by
  induction hc with
  | nil => intro n _; cases n <;> rfl
  | cons h1 h2 h3 ih =>
    rename_i i sl l
    intro n hn
    cases n with
    | zero => simp at hn
    | succ n =>
      simp only [freeWalk, h1]
      rw [ih n (by simpa using hn)]

theorem chain_none {s : List Slot} {l : List Nat} (hc : Chain s none l) : l = [] := by
  cases hc; rfl

theorem countP_set (f : Slot → Bool) :
    ∀ (l : List Slot) (i : Nat) (a b : Slot), l[i]? = some b →
      (l.set i a).countP f + (if f b then 1 else 0) = l.countP f + (if f a then 1 else 0)
  | [], i, a, b, h => by simp at h
  | x :: xs, 0, a, b, h => by
    simp at h
    subst h
    simp only [List.set_cons_zero, List.countP_cons]
    omega
  | x :: xs, i + 1, a, b, h => by
    simp at h
    have := countP_set f xs i a b h
    simp only [List.set_cons_succ, List.countP_cons]
    omega

theorem count_split : ∀ l : List Slot,
    l.countP (fun s => decide (s.tag = .free)) + countKind l .position + countKind l .exit
      + countRetired l = l.length
  | [] => by simp [countKind, countRetired]
  | x :: xs => by
    have := count_split xs
    unfold countKind countRetired at this ⊢
    obtain ⟨t, g, n⟩ := x
    cases t with
    | free => simp; omega
    | live k => cases k <;> simp <;> omega
    | retired => simp; omega

theorem range_filter_length (slots : List Slot) (P : Slot → Bool) :
    ∀ n, n ≤ slots.length →
      ((List.range n).filter fun i => match slots[i]? with | some s => P s | none => false).length
        = (slots.take n).countP P := by
  intro n
  induction n with
  | zero => intro _; simp
  | succ n ih =>
    intro hn
    rw [List.range_succ, List.filter_append, List.length_append, ih (by omega),
      List.take_add_one, List.countP_append]
    have h2 : slots[n]? = some slots[n] := by simp [Nat.lt_of_succ_le hn]
    cases hp : P slots[n] <;> simp [h2, hp]

theorem free_length {slots : List Slot} {l : List Nat} (hn : l.Nodup)
    (hm : ∀ i, i ∈ l ↔ FreeAt slots i) :
    l.length = slots.countP fun s => decide (s.tag = .free) := by
  have hperm : l.Perm ((List.range slots.length).filter fun i =>
      match slots[i]? with | some s => decide (s.tag = .free) | none => false) := by
    rw [List.perm_iff_count]
    intro a
    have nd : ((List.range slots.length).filter fun i =>
      match slots[i]? with | some s => decide (s.tag = .free) | none => false).Nodup :=
      (List.nodup_range).filter _
    have key : a ∈ l ↔ a ∈ ((List.range slots.length).filter fun i =>
      match slots[i]? with | some s => decide (s.tag = .free) | none => false) := by
      rw [hm, List.mem_filter, List.mem_range]
      constructor
      · rintro ⟨s, h1, h2⟩
        obtain ⟨this, _⟩ := List.getElem?_eq_some_iff.mp h1
        refine ⟨this, ?_⟩
        simp [h1, h2]
      · rintro ⟨_, h⟩
        cases hs : slots[a]? with
        | none => simp [hs] at h
        | some s => exact ⟨s, hs, by simpa [hs] using h⟩
    rw [hn.count, nd.count]
    simp only [key]
  rw [hperm.length_eq, range_filter_length slots _ _ (Nat.le_refl _), List.take_length]

theorem lt_of_slot {l : List Slot} {i : Nat} {s : Slot} (h : l[i]? = some s) : i < l.length :=
  (List.getElem?_eq_some_iff.mp h).1

theorem resolve_iff (p : Pool) (h : Handle) :
    resolve p h = true ↔
      ∃ s, p.slots[h.index]? = some s ∧ s.tag = .live h.kind ∧ s.gen = h.gen := by
  unfold resolve
  cases hs : p.slots[h.index]? with
  | none => simp
  | some s => simp

theorem countKind_set {slots : List Slot} {i : Nat} {a b : Slot} (hb : slots[i]? = some b)
    (k : Kind) :
    countKind (slots.set i a) k + (if b.tag = .live k then 1 else 0)
      = countKind slots k + (if a.tag = .live k then 1 else 0) := by
  have := countP_set (fun s => decide (s.tag = .live k)) slots i a b hb
  simpa [countKind] using this

theorem countKind_append (slots : List Slot) (x : Slot) (k : Kind) :
    countKind (slots ++ [x]) k = countKind slots k + (if x.tag = .live k then 1 else 0) := by
  simp [countKind, List.countP_append]

theorem freeAt_set_ne {l : List Slot} {i j : Nat} {a : Slot} (h : i ≠ j) :
    FreeAt (l.set i a) j ↔ FreeAt l j := by
  simp [FreeAt, List.getElem?_set_ne h]

theorem freeAt_set_self {l : List Slot} {i : Nat} {a : Slot} (h : i < l.length) :
    FreeAt (l.set i a) i ↔ a.tag = .free := by
  simp [FreeAt, List.getElem?_set_self h]

theorem head_info {p : Pool} (hv : Valid p) {i : Nat} (hi : p.freeHead = some i) :
    ∃ s l, p.slots[i]? = some s ∧ s.tag = .free ∧ Chain p.slots s.next l ∧ i ∉ l ∧
      l.Nodup ∧ ∀ j, (j = i ∨ j ∈ l) ↔ FreeAt p.slots j := by
  obtain ⟨l, hc, hn, hm⟩ := hv.chain
  rw [hi] at hc
  cases hc with
  | cons h1 h2 h3 =>
    rename_i s l'
    have := List.nodup_cons.mp hn
    exact ⟨s, l', h1, h2, h3, this.1, this.2, fun j => by rw [← hm j]; simp⟩

theorem claim_cases {p p' : Pool} {k : Kind} {pr : Bool} {hd : Handle}
    (h : claim p k pr = .ok (p', hd)) :
    (∃ i s, p.freeHead = some i ∧ p.slots[i]? = some s ∧
      p' = { p with slots := p.slots.set i ⟨.live k, s.gen, none⟩, freeHead := s.next,
                    live := upd p.live k (p.live k + 1) } ∧ hd = ⟨i, s.gen, k⟩) ∨
    (p.freeHead = none ∧ p.bump < p.capacity ∧
      p' = { p with bump := p.bump + 1, slots := p.slots ++ [⟨.live k, 0, none⟩],
                    live := upd p.live k (p.live k + 1) } ∧ hd = ⟨p.bump, 0, k⟩) := by
  unfold claim at h
  split at h
  · simp at h
  split at h
  · simp at h
  split at h
  · simp at h
  split at h
  · rename_i i hi
    split at h
    · rename_i s hs
      simp at h
      obtain ⟨h1, h2⟩ := h
      exact Or.inl ⟨i, s, hi, hs, h1.symm, h2.symm⟩
    · simp at h
  · rename_i hi
    split at h
    · rename_i hb
      simp at h
      obtain ⟨h1, h2⟩ := h
      exact Or.inr ⟨hi, hb, h1.symm, h2.symm⟩
    · simp at h

theorem claim_guards {p p' : Pool} {k : Kind} {pr : Bool} {hd : Handle}
    (h : claim p k pr = .ok (p', hd)) :
    p.live k < p.limit k ∧ p.available ≠ 0 ∧ (pr = true ∨ p.reserve < p.available) := by
  unfold claim at h
  split at h
  · simp at h
  rename_i h1
  split at h
  · simp at h
  rename_i h2
  split at h
  · simp at h
  rename_i h3
  refine ⟨by omega, h2, ?_⟩
  cases pr <;> simp at h3 ⊢ <;> omega

theorem claim_valid {p p' : Pool} {k : Kind} {pr : Bool} {hd : Handle} (hv : Valid p)
    (h : claim p k pr = .ok (p', hd)) : Valid p' := by
  rcases claim_cases h with ⟨i, s, hi, hs, rfl, rfl⟩ | ⟨hi, hb, rfl, rfl⟩
  · obtain ⟨s0, l, hs0, hfree, hc, hil, hnd, hm⟩ := head_info hv hi
    rw [hs] at hs0
    cases hs0
    have hlen : i < p.slots.length := lt_of_slot hs
    refine ⟨hv.bound, by simpa using hv.size, ⟨l, ?_, hnd, ?_⟩, ?_, ?_⟩
    · exact chain_congr hc fun j hj => List.getElem?_set_ne (fun e => hil (by rw [e]; exact hj))
    · intro j
      by_cases e : j = i
      · subst e
        simp [freeAt_set_self hlen, hil]
      · rw [freeAt_set_ne (Ne.symm e), ← hm j]
        simp [e]
    · intro k'
      have hc' := hv.counts k'
      have hk := hv.counts k
      have := countKind_set hs k' (a := ⟨.live k, s.gen, none⟩)
      simp only [hfree] at this
      by_cases e : k' = k
      · subst e
        simp [upd] at this ⊢
        omega
      · simp [upd, e, Ne.symm e] at this ⊢
        omega
    · intro j t ht
      by_cases e : j = i
      · subst e
        rw [List.getElem?_set_self hlen] at ht
        cases ht
        exact hv.gens _ s hs
      · rw [List.getElem?_set_ne (Ne.symm e)] at ht
        exact hv.gens j t ht
  · obtain ⟨l, hc, hn, hm⟩ := hv.chain
    rw [hi] at hc
    have hl := chain_none hc
    subst hl
    refine ⟨by show p.bump + 1 ≤ p.capacity; omega, by simpa using hv.size, ⟨[], ?_, List.nodup_nil, ?_⟩, ?_, ?_⟩
    · show Chain _ p.freeHead []
      rw [hi]
      exact .nil
    · intro j
      simp only [List.not_mem_nil, false_iff]
      rintro ⟨s, h1, h2⟩
      by_cases hj : j < p.slots.length
      · rw [List.getElem?_append_left hj] at h1
        exact (hm j).mpr ⟨s, h1, h2⟩ |> List.not_mem_nil
      · rw [List.getElem?_append_right (by omega)] at h1
        cases hk : j - p.slots.length with
        | zero => simp [hk] at h1; subst h1; simp at h2
        | succ => simp [hk] at h1
    · intro k'
      have := hv.counts k'
      have hk := hv.counts k
      show upd p.live k (p.live k + 1) k' = countKind (p.slots ++ [⟨.live k, 0, none⟩]) k'
      rw [countKind_append]
      by_cases e : k' = k
      · subst e
        simp [upd]
        omega
      · simp [upd, e, Ne.symm e]
        omega
    · intro j t ht
      change (p.slots ++ [_])[j]? = some t at ht
      by_cases hl : j < p.slots.length
      · rw [List.getElem?_append_left hl] at ht
        exact hv.gens j t ht
      · rw [List.getElem?_append_right (by omega)] at ht
        cases hk : j - p.slots.length with
        | zero => simp [hk] at ht; subst ht; exact Nat.zero_le _
        | succ => simp [hk] at ht

/-- A successful release is one of two things: the slot is freed and chained, with its
generation raised, or, at `maxGen`, retired and left off the chain. -/
theorem release_cases {p p' : Pool} {h : Handle} (hr : release p h = .ok p') :
    ∃ s, p.slots[h.index]? = some s ∧ s.tag = .live h.kind ∧ s.gen = h.gen ∧
      ((s.gen ≠ p.maxGen ∧
        p' = { p with slots := p.slots.set h.index ⟨.free, s.gen + 1, p.freeHead⟩,
                      freeHead := some h.index,
                      live := upd p.live h.kind (p.live h.kind - 1) }) ∨
       (s.gen = p.maxGen ∧
        p' = { p with slots := p.slots.set h.index ⟨.retired, s.gen, none⟩,
                      live := upd p.live h.kind (p.live h.kind - 1) })) := by
  unfold release at hr
  split at hr
  · rename_i s hs
    split at hr
    · rename_i c
      split at hr
      · rename_i hm
        simp at hr
        exact ⟨s, hs, c.1, c.2, Or.inr ⟨hm, hr.symm⟩⟩
      · rename_i hm
        simp at hr
        exact ⟨s, hs, c.1, c.2, Or.inl ⟨hm, hr.symm⟩⟩
    · simp at hr
  · simp at hr

/-- What a release does to the slot table: one slot is replaced, by a free slot one
generation higher or by a retired slot at the same generation. -/
theorem release_slots {p p' : Pool} {h : Handle} (hr : release p h = .ok p') :
    ∃ s a, p.slots[h.index]? = some s ∧ s.tag = .live h.kind ∧ s.gen = h.gen ∧
      p'.slots = p.slots.set h.index a ∧
      ((a.tag = .free ∧ a.gen = s.gen + 1) ∨ (a.tag = .retired ∧ a.gen = s.gen)) := by
  obtain ⟨s, hs, ht, hg, hc | hc⟩ := release_cases hr
  · obtain ⟨-, rfl⟩ := hc
    exact ⟨s, _, hs, ht, hg, rfl, Or.inl ⟨rfl, rfl⟩⟩
  · obtain ⟨-, rfl⟩ := hc
    exact ⟨s, _, hs, ht, hg, rfl, Or.inr ⟨rfl, rfl⟩⟩

theorem release_free_valid {p : Pool} {h : Handle} {s : Slot} (hv : Valid p)
    (hs : p.slots[h.index]? = some s) (ht : s.tag = .live h.kind) (hne : s.gen ≠ p.maxGen) :
    Valid { p with slots := p.slots.set h.index ⟨.free, s.gen + 1, p.freeHead⟩,
                    freeHead := some h.index,
                    live := upd p.live h.kind (p.live h.kind - 1) } := by
  obtain ⟨l, hc, hn, hm⟩ := hv.chain
  have hlen := lt_of_slot hs
  have hnotfree : ¬ FreeAt p.slots h.index := by
    rintro ⟨s', h1, h2⟩
    rw [hs] at h1
    cases h1
    rw [ht] at h2
    cases h2
  have hil : h.index ∉ l := fun m => hnotfree ((hm _).mp m)
  refine ⟨hv.bound, by simpa using hv.size, ⟨h.index :: l, ?_, List.nodup_cons.mpr ⟨hil, hn⟩, ?_⟩, ?_, ?_⟩
  · refine .cons (List.getElem?_set_self hlen) rfl ?_
    exact chain_congr hc fun j hj => List.getElem?_set_ne (fun e => hil (by rw [e]; exact hj))
  · intro j
    by_cases e : j = h.index
    · subst e
      simp [freeAt_set_self hlen]
    · rw [freeAt_set_ne (Ne.symm e), ← hm j]
      simp [e]
  · intro k'
    have hc' := hv.counts k'
    have := countKind_set hs k' (a := ⟨.free, s.gen + 1, p.freeHead⟩)
    rw [ht] at this
    by_cases e : h.kind = k'
    · subst e
      simp [upd] at this ⊢
      omega
    · simp [upd, Ne.symm e, e] at this ⊢
      omega
  · intro j t htj
    have hg := hv.gens h.index s hs
    by_cases e : j = h.index
    · subst e
      rw [List.getElem?_set_self hlen] at htj
      cases htj
      show s.gen + 1 ≤ p.maxGen
      omega
    · rw [List.getElem?_set_ne (Ne.symm e)] at htj
      exact hv.gens j t htj

theorem release_retire_valid {p : Pool} {h : Handle} {s : Slot} (hv : Valid p)
    (hs : p.slots[h.index]? = some s) (ht : s.tag = .live h.kind) :
    Valid { p with slots := p.slots.set h.index ⟨.retired, s.gen, none⟩,
                    live := upd p.live h.kind (p.live h.kind - 1) } := by
  obtain ⟨l, hc, hn, hm⟩ := hv.chain
  have hlen := lt_of_slot hs
  have hnotfree : ¬ FreeAt p.slots h.index := by
    rintro ⟨s', h1, h2⟩
    rw [hs] at h1
    cases h1
    rw [ht] at h2
    cases h2
  have hil : h.index ∉ l := fun m => hnotfree ((hm _).mp m)
  refine ⟨hv.bound, by simpa using hv.size, ⟨l, ?_, hn, ?_⟩, ?_, ?_⟩
  · exact chain_congr hc fun j hj => List.getElem?_set_ne (fun e => hil (by rw [e]; exact hj))
  · intro j
    by_cases e : j = h.index
    · subst e
      simp [freeAt_set_self hlen, hil]
    · rw [freeAt_set_ne (Ne.symm e), ← hm j]
  · intro k'
    have hc' := hv.counts k'
    have := countKind_set hs k' (a := ⟨.retired, s.gen, none⟩)
    rw [ht] at this
    by_cases e : h.kind = k'
    · subst e
      simp [upd] at this ⊢
      omega
    · simp [upd, Ne.symm e, e] at this ⊢
      omega
  · intro j t htj
    by_cases e : j = h.index
    · subst e
      rw [List.getElem?_set_self hlen] at htj
      cases htj
      exact hv.gens _ s hs
    · rw [List.getElem?_set_ne (Ne.symm e)] at htj
      exact hv.gens j t htj

theorem release_valid {p p' : Pool} {h : Handle} (hv : Valid p) (hr : release p h = .ok p') :
    Valid p' := by
  obtain ⟨s, hs, ht, hg, hc | hc⟩ := release_cases hr
  · obtain ⟨hne, rfl⟩ := hc
    exact release_free_valid hv hs ht hne
  · obtain ⟨heq, rfl⟩ := hc
    exact release_retire_valid hv hs ht

theorem apply_valid {p : Pool} (o : Op) (hv : Valid p) : Valid (apply p o).1 := by
  cases o with
  | claim k pr =>
    cases hc : claim p k pr with
    | ok r => obtain ⟨p', hd⟩ := r; simpa [apply, hc] using claim_valid hv hc
    | error e => simpa [apply, hc] using hv
  | release h =>
    cases hr : release p h with
    | ok p' => simpa [apply, hr] using release_valid hv hr
    | error e => simpa [apply, hr] using hv
  | resolve h => simpa [apply] using hv
  | grow n =>
    cases hg : grow p n with
    | ok p' =>
      unfold grow at hg
      split at hg
      · rename_i hle
        simp at hg
        subst hg
        simp only [apply, grow, hle, ite_true]
        exact ⟨Nat.le_trans hv.bound hle, hv.size, hv.chain, hv.counts, hv.gens⟩
      · simp at hg
    | error e => simpa [apply, hg] using hv
  | setLimit k n => exact ⟨hv.bound, hv.size, hv.chain, hv.counts, hv.gens⟩
  | setReserve n => exact ⟨hv.bound, hv.size, hv.chain, hv.counts, hv.gens⟩

theorem Reachable.valid {p : Pool} (h : Reachable p) : Valid p := by
  induction h with
  | empty c g l r =>
    exact ⟨Nat.zero_le _, rfl, ⟨[], .nil, List.nodup_nil, fun i => by simp [FreeAt, Pool.empty]⟩,
      fun _ => rfl, fun i s h => by simp [Pool.empty] at h⟩
  | step o _ ih => exact apply_valid o ih

theorem free_walk_none (slots : List Slot) (n : Nat) : freeWalk slots n none = [] := by
  cases n <;> rfl

theorem valid_free_list {p : Pool} (hv : Valid p) :
    Chain p.slots p.freeHead p.freeList ∧ p.freeList.Nodup ∧
      (∀ i, i ∈ p.freeList ↔ FreeAt p.slots i) ∧
      p.freeLen = p.slots.countP fun s => decide (s.tag = .free) := by
  obtain ⟨l, hc, hn, hm⟩ := hv.chain
  have hlen := free_length hn hm
  have hle : l.length ≤ p.bump := by
    rw [hlen, ← hv.size]
    exact List.countP_le_length
  have hw : p.freeList = l := chain_walk hc _ hle
  have hf : p.freeLen = l.length := by unfold Pool.freeLen; rw [hw]
  rw [hw]
  exact ⟨hc, hn, hm, hf.trans hlen⟩

/-- 1. Accounting: live slots of all kinds, the free list and the retired slots make up the
slots handed out, and those never exceed the capacity. (Changed: the retired count is a
fourth term.) -/
theorem reachable_accounting {p : Pool} (h : Reachable p) :
    p.live .position + p.live .exit + p.freeLen + p.retired = p.bump ∧
      p.bump ≤ p.capacity := by
  have hv := h.valid
  have h1 := (valid_free_list hv).2.2.2
  have h2 := count_split p.slots
  have h3 := hv.counts .position
  have h4 := hv.counts .exit
  have h5 := hv.size
  refine ⟨?_, hv.bound⟩
  unfold Pool.retired
  omega

/-- 2b. The free list never contains a retired slot. -/
theorem free_list_not_retired {p : Pool} (h : Reachable p) :
    ∀ i ∈ p.freeList, ¬ RetiredAt p.slots i := by
  intro i hi ⟨s, hs, ht⟩
  obtain ⟨s', hs', ht'⟩ := (valid_free_list h.valid).2.2.1 i |>.mp hi
  rw [hs] at hs'
  cases hs'
  rw [ht] at ht'
  cases ht'

/-- 1b. Generations never exceed `maxGen`. -/
theorem reachable_gen_le {p : Pool} (h : Reachable p) :
    ∀ (i : Nat) (s : Slot), p.slots[i]? = some s → s.gen ≤ p.maxGen := h.valid.gens

/-- 2. The free list follows the links from the head, visits only free slots, repeats no
index, and visits every free slot. -/
theorem reachable_free_list {p : Pool} (h : Reachable p) :
    Chain p.slots p.freeHead p.freeList ∧ p.freeList.Nodup ∧
      (∀ i ∈ p.freeList, FreeAt p.slots i) ∧
      (∀ i, i < p.bump → FreeAt p.slots i → i ∈ p.freeList) := by
  obtain ⟨hc, hn, hm, -⟩ := valid_free_list h.valid
  exact ⟨hc, hn, fun i hi => (hm i).mp hi, fun i _ hf => (hm i).mpr hf⟩

/-- 3. Each kind's stored live count is the number of slots live for it. -/
theorem reachable_counts {p : Pool} (h : Reachable p) (k : Kind) :
    p.live k = (p.slots.filter fun s => s.tag = .live k).length := by
  have := h.valid.counts k
  rw [this, countKind, List.countP_eq_length_filter]

/-- 3. After a successful claim the kind is within its limit. -/
theorem claim_limit {p p' : Pool} {k : Kind} {pr : Bool} {hd : Handle}
    (h : claim p k pr = .ok (p', hd)) : p'.live k ≤ p'.limit k := by
  have := (claim_guards h).1
  rcases claim_cases h with ⟨i, s, -, -, rfl, -⟩ | ⟨-, -, rfl, -⟩ <;> simp [upd] <;> omega

/-- 4. A claim hands out a slot that was not live, with the claimed kind and the slot's
generation, the handle resolves afterwards, and every other slot keeps tag and generation. -/
theorem claim_fresh {p p' : Pool} {k : Kind} {pr : Bool} {hd : Handle} (hp : Reachable p)
    (h : claim p k pr = .ok (p', hd)) :
    ¬ LiveAt p.slots hd.index ∧ hd.kind = k ∧ resolve p' hd = true ∧
      (∀ s, p.slots[hd.index]? = some s → s.gen = hd.gen) ∧
      ∀ j, j ≠ hd.index →
        (p'.slots[j]?).map (fun s => (s.tag, s.gen)) = (p.slots[j]?).map (fun s => (s.tag, s.gen)) := by
  have hv := hp.valid
  rcases claim_cases h with ⟨i, s, hi, hs, rfl, rfl⟩ | ⟨hi, hb, rfl, rfl⟩
  · obtain ⟨s0, l, hs0, hfree, -⟩ := head_info hv hi
    rw [hs] at hs0
    cases hs0
    have hlen := lt_of_slot hs
    refine ⟨?_, rfl, ?_, ?_, ?_⟩
    · rintro ⟨s', k', h1, h2⟩
      rw [hs] at h1
      cases h1
      rw [hfree] at h2
      cases h2
    · rw [resolve_iff]
      exact ⟨_, List.getElem?_set_self hlen, rfl, rfl⟩
    · intro s' h'
      rw [hs] at h'
      cases h'
      rfl
    · intro j hj
      simp [List.getElem?_set_ne (Ne.symm hj)]
  · have hlen := hv.size
    have hnone : p.slots[p.bump]? = none := List.getElem?_eq_none (by omega)
    refine ⟨?_, rfl, ?_, ?_, ?_⟩
    · rintro ⟨s', k', h1, -⟩
      simp [hnone] at h1
    · rw [resolve_iff]
      refine ⟨⟨.live k, 0, none⟩, ?_, rfl, rfl⟩
      show (p.slots ++ [_])[p.bump]? = _
      rw [List.getElem?_append_right (by omega)]
      simp [hlen]
    · intro s' h'
      simp [hnone] at h'
    · intro j hj
      show ((p.slots ++ [_])[j]?).map _ = _
      by_cases hl : j < p.slots.length
      · rw [List.getElem?_append_left hl]
      · have h1 : p.slots[j]? = none := List.getElem?_eq_none (by omega)
        rw [List.getElem?_append_right (by omega), h1]
        have : j - p.slots.length ≠ 0 := by simp at hj; omega
        cases hk : j - p.slots.length with
        | zero => exact absurd hk this
        | succ => simp

/-- 5. A release leaves every other slot as it was. -/
theorem release_others {p p' : Pool} {h : Handle} (hr : release p h = .ok p') :
    ∀ j, j ≠ h.index → p'.slots[j]? = p.slots[j]? := by
  obtain ⟨s, a, -, -, -, hp, -⟩ := release_slots hr
  intro j hj
  rw [hp]
  exact List.getElem?_set_ne (Ne.symm hj)

theorem apply_gen_mono {p : Pool} (o : Op) :
    ∀ (i : Nat) (s : Slot), p.slots[i]? = some s →
      ∃ s' : Slot, (apply p o).1.slots[i]? = some s' ∧ s.gen ≤ s'.gen := by
  intro i s hs
  cases o with
  | claim k pr =>
    cases hc : claim p k pr with
    | error e => exact ⟨s, by simpa [apply, hc] using hs, Nat.le_refl _⟩
    | ok r =>
      obtain ⟨p', hd⟩ := r
      simp only [apply, hc]
      rcases claim_cases hc with ⟨i0, s0, -, hs0, rfl, -⟩ | ⟨-, -, rfl, -⟩
      · by_cases e : i = i0
        · subst e
          rw [hs] at hs0
          cases hs0
          exact ⟨_, List.getElem?_set_self (lt_of_slot hs), Nat.le_refl _⟩
        · exact ⟨s, by simpa [List.getElem?_set_ne (Ne.symm e)] using hs, Nat.le_refl _⟩
      · exact ⟨s, by
          show (p.slots ++ _)[i]? = _
          rw [List.getElem?_append_left (lt_of_slot hs)]; exact hs, Nat.le_refl _⟩
  | release h =>
    cases hr : release p h with
    | error e => exact ⟨s, by simpa [apply, hr] using hs, Nat.le_refl _⟩
    | ok p' =>
      simp only [apply, hr]
      obtain ⟨s0, a, hs0, -, -, hp, ha⟩ := release_slots hr
      rw [hp]
      by_cases e : i = h.index
      · subst e
        rw [hs] at hs0
        cases hs0
        refine ⟨a, List.getElem?_set_self (lt_of_slot hs), ?_⟩
        omega
      · exact ⟨s, by simpa [List.getElem?_set_ne (Ne.symm e)] using hs, Nat.le_refl _⟩
  | resolve h => exact ⟨s, by simpa [apply] using hs, Nat.le_refl _⟩
  | grow n =>
    cases hg : grow p n with
    | error e => exact ⟨s, by simpa [apply, hg] using hs, Nat.le_refl _⟩
    | ok p' =>
      unfold grow at hg
      split at hg
      · simp at hg
        subst hg
        exact ⟨s, by simp [apply, grow, *], Nat.le_refl _⟩
      · simp at hg
  | setLimit k n => exact ⟨s, hs, Nat.le_refl _⟩
  | setReserve n => exact ⟨s, hs, Nat.le_refl _⟩

theorem run_gen_mono (ops : List Op) :
    ∀ (p : Pool) (i : Nat) (s : Slot), p.slots[i]? = some s →
      ∃ s' : Slot, (run p ops).slots[i]? = some s' ∧ s.gen ≤ s'.gen := by
  induction ops with
  | nil => intro p i s hs; exact ⟨s, hs, Nat.le_refl _⟩
  | cons o ops ih =>
    intro p i s hs
    obtain ⟨s1, h1, g1⟩ := apply_gen_mono (p := p) o i s hs
    obtain ⟨s2, h2, g2⟩ := ih _ i s1 h1
    exact ⟨s2, h2, Nat.le_trans g1 g2⟩

/-- 6. Generations never decrease, under any operation. -/
theorem apply_generation {p : Pool} (o : Op) (i : Nat) (s : Slot) (hs : p.slots[i]? = some s) :
    ∃ s', (apply p o).1.slots[i]? = some s' ∧ s.gen ≤ s'.gen := apply_gen_mono o i s hs

theorem apply_retired_stays {p : Pool} (hv : Valid p) (o : Op) (i : Nat) (s : Slot)
    (hs : p.slots[i]? = some s) (ht : s.tag = .retired) :
    ∃ s' : Slot, (apply p o).1.slots[i]? = some s' ∧ s'.tag = .retired ∧ s'.gen = s.gen := by
  cases o with
  | claim k pr =>
    cases hc : claim p k pr with
    | error e => exact ⟨s, by simpa [apply, hc] using hs, ht, rfl⟩
    | ok r =>
      obtain ⟨p', hd⟩ := r
      simp only [apply, hc]
      rcases claim_cases hc with ⟨i0, s0, hi0, hs0, rfl, -⟩ | ⟨-, -, rfl, -⟩
      · by_cases e : i = i0
        · subst e
          obtain ⟨s1, l, hs1, hfree, -⟩ := head_info hv hi0
          rw [hs] at hs1
          cases hs1
          rw [ht] at hfree
          cases hfree
        · exact ⟨s, by simpa [List.getElem?_set_ne (Ne.symm e)] using hs, ht, rfl⟩
      · exact ⟨s, by
          show (p.slots ++ _)[i]? = _
          rw [List.getElem?_append_left (lt_of_slot hs)]; exact hs, ht, rfl⟩
  | release h =>
    cases hr : release p h with
    | error e => exact ⟨s, by simpa [apply, hr] using hs, ht, rfl⟩
    | ok p' =>
      simp only [apply, hr]
      obtain ⟨s0, a, hs0, hl, -, hp, -⟩ := release_slots hr
      rw [hp]
      by_cases e : i = h.index
      · subst e
        rw [hs] at hs0
        cases hs0
        rw [ht] at hl
        cases hl
      · exact ⟨s, by simpa [List.getElem?_set_ne (Ne.symm e)] using hs, ht, rfl⟩
  | resolve h => exact ⟨s, by simpa [apply] using hs, ht, rfl⟩
  | grow n =>
    cases hg : grow p n with
    | error e => exact ⟨s, by simpa [apply, hg] using hs, ht, rfl⟩
    | ok p' =>
      unfold grow at hg
      split at hg
      · simp at hg
        subst hg
        exact ⟨s, by simp [apply, grow, *], ht, rfl⟩
      · simp at hg
  | setLimit k n => exact ⟨s, hs, ht, rfl⟩
  | setReserve n => exact ⟨s, hs, ht, rfl⟩

theorem run_reachable {p : Pool} (hp : Reachable p) (ops : List Op) : Reachable (run p ops) := by
  induction ops generalizing p with
  | nil => exact hp
  | cons o ops ih => exact ih (Reachable.step o hp)

/-- 6b. A retired slot stays retired, at the same generation, under any operations. -/
theorem retired_stays {p : Pool} (hp : Reachable p) {i : Nat} {s : Slot}
    (hs : p.slots[i]? = some s) (ht : s.tag = .retired) (ops : List Op) :
    ∃ s' : Slot, (run p ops).slots[i]? = some s' ∧ s'.tag = .retired ∧ s'.gen = s.gen := by
  induction ops generalizing p s with
  | nil => exact ⟨s, hs, ht, rfl⟩
  | cons o ops ih =>
    obtain ⟨s1, h1, t1, g1⟩ := apply_retired_stays hp.valid o i s hs ht
    obtain ⟨s2, h2, t2, g2⟩ := ih (Reachable.step o hp) h1 t1
    exact ⟨s2, h2, t2, g2.trans g1⟩

/-- 6c. A retired slot never becomes live again, so no handle to it ever resolves. -/
theorem retired_never_resolves {p : Pool} (hp : Reachable p) {s : Slot} (h : Handle)
    (hs : p.slots[h.index]? = some s) (ht : s.tag = .retired) (ops : List Op) :
    resolve (run p ops) h = false := by
  obtain ⟨s', h1, t1, -⟩ := retired_stays hp hs ht ops
  cases hres : resolve (run p ops) h with
  | false => rfl
  | true =>
    obtain ⟨s'', h2, h3, -⟩ := (resolve_iff _ _).mp hres
    rw [h1] at h2
    cases h2
    rw [t1] at h3
    cases h3

/-- 6d. A release of a slot at `maxGen` retires it: bump, the free list and its head are
unchanged. -/
theorem release_retires {p p' : Pool} {h : Handle} {s : Slot} (hp : Reachable p)
    (hr : release p h = .ok p') (hs : p.slots[h.index]? = some s) (hg : s.gen = p.maxGen) :
    RetiredAt p'.slots h.index ∧ p'.bump = p.bump ∧ p'.freeHead = p.freeHead ∧
      p'.freeLen = p.freeLen := by
  obtain ⟨s0, hs0, ht, -, hc | hc⟩ := release_cases hr
  · rw [hs] at hs0
    cases hs0
    exact absurd hg hc.1
  · obtain ⟨-, hp'⟩ := hc
    have hv' := release_valid hp.valid hr
    have hcount := countP_set (fun s => decide (s.tag = .free)) p.slots h.index
      ⟨.retired, s0.gen, none⟩ s0 hs0
    have e1 := (valid_free_list hp.valid).2.2.2
    have e2 := (valid_free_list hv').2.2.2
    simp only [ht] at hcount
    simp at hcount
    refine ⟨⟨⟨.retired, s0.gen, none⟩, ?_, rfl⟩, by rw [hp'], by rw [hp'], ?_⟩
    · rw [hp']
      exact List.getElem?_set_self (lt_of_slot hs)
    · have e3 : p'.freeLen = List.countP (fun s => decide (s.tag = .free))
          (p.slots.set h.index ⟨.retired, s0.gen, none⟩) := by
        rw [hp'] at e2 ⊢
        exact e2
      omega

/-- 6. The stale-handle theorem: a handle that was released never resolves again, whatever
operations follow. (Changed: stated for a reachable pool; a slot released at `maxGen` is
retired rather than raised, and the proof then rests on a retired slot staying retired.) -/
theorem released_never_resolves {p p1 : Pool} {h : Handle} (hp : Reachable p)
    (hr : release p h = .ok p1) (ops : List Op) : resolve (run p1 ops) h = false := by
  have hp1 : Reachable p1 := by
    have := Reachable.step (p := p) (.release h) hp
    simpa [apply, hr] using this
  obtain ⟨s, a, hs, -, hg, hsl, ha⟩ := release_slots hr
  have hslot : p1.slots[h.index]? = some a := by
    rw [hsl]
    exact List.getElem?_set_self (lt_of_slot hs)
  rcases ha with ⟨ht, hag⟩ | ⟨ht, -⟩
  · obtain ⟨s', h1, g1⟩ := run_gen_mono ops p1 h.index _ hslot
    cases hres : resolve (run p1 ops) h with
    | false => rfl
    | true =>
      obtain ⟨s'', h2, -, h3⟩ := (resolve_iff _ _).mp hres
      rw [h1] at h2
      cases h2
      omega
  · exact retired_never_resolves hp1 h hslot ht ops

/-- 7. A handle never resolves as a kind other than its own. -/
theorem resolve_kind {p : Pool} {h : Handle} (hr : resolve p h = true) (k : Kind)
    (hk : k ≠ h.kind) : resolve p { h with kind := k } = false := by
  cases hx : resolve p { h with kind := k } with
  | false => rfl
  | true =>
    obtain ⟨s, h1, h2, -⟩ := (resolve_iff _ _).mp hr
    obtain ⟨s', h3, h4, -⟩ := (resolve_iff _ _).mp hx
    simp only at h3 h4
    rw [h1] at h3
    cases h3
    rw [h2] at h4
    cases h4
    exact absurd rfl hk

/-- 8. While the free slots do not exceed the reserve, an unprivileged claim is refused. -/
theorem reserve_blocks {p : Pool} (hle : p.available ≤ p.reserve) (k : Kind) :
    ∃ e, claim p k false = .error e := by
  cases hc : claim p k false with
  | error e => exact ⟨e, rfl⟩
  | ok r =>
    obtain ⟨p', hd⟩ := r
    have := (claim_guards hc).2.2
    simp at this
    omega

/-- 8. A privileged claim succeeds whenever a slot is available and the kind is under its
limit. -/
theorem privileged_succeeds {p : Pool} (hp : Reachable p) (k : Kind) (hav : 0 < p.available)
    (hl : p.live k < p.limit k) : ∃ r, claim p k true = .ok r := by
  have hv := hp.valid
  unfold claim
  have g1 : ¬ p.limit k ≤ p.live k := by omega
  have g2 : ¬ p.available = 0 := by omega
  simp only [g1, g2, ite_false, Bool.not_true, Bool.false_and]
  cases hh : p.freeHead with
  | some i =>
    obtain ⟨s, l, hs, -⟩ := head_info hv hh
    simp [hs]
  | none =>
    have hz : p.freeLen = 0 := by simp [Pool.freeLen, Pool.freeList, hh, free_walk_none]
    have : p.bump < p.capacity := by unfold Pool.available at hav; omega
    simp [this]

/-- 9. A refused operation returns the pool it was given. -/
theorem refused_unchanged {p p' : Pool} {o : Op} {e : Err}
    (h : apply p o = (p', .refused e)) : p' = p := by
  cases o with
  | claim k pr =>
    cases hc : claim p k pr with
    | ok r => obtain ⟨q, hd⟩ := r; simp [apply, hc] at h
    | error e' => simp [apply, hc] at h; exact h.1.symm
  | release hd =>
    cases hr : release p hd with
    | ok q => simp [apply, hr] at h
    | error e' => simp [apply, hr] at h; exact h.1.symm
  | resolve hd => simp [apply] at h
  | grow n =>
    cases hg : grow p n with
    | ok q => simp [apply, hg] at h
    | error e' => simp [apply, hg] at h; exact h.1.symm
  | setLimit k n => simp [apply] at h
  | setReserve n => simp [apply] at h

end NoirWire.Slab
