import NoirWire.VaultAccount

/-!
# The vault account: the invariant

`Inv` holds for every reachable account (`Reachable.inv`). Its money parts are the escrow
seat holding what came in less what was priced and collected plus what was paid out, and the
vault seat holding the bootstraps plus the priced deposits less the payouts plus the trading
result; its table parts say a free entry holds nothing, an entry in use holds something or
is allowed, and no two entries share an owner.
-/

namespace NoirWire.VaultAccount

open NoirWire.Vault

/-! ## The share model's operations, case by case -/

def cancelStep (v : Vault) (i : Nat) : Vault :=
  { v.update i (fun h => { h with pdep := 0, claim := h.claim + h.pdep }) with
      pendDep := v.pendDep - (v.hold i).pdep, cancelled := v.cancelled + (v.hold i).pdep }

def withdrawStep (v : Vault) (i s : Nat) : Vault :=
  v.update i (fun h => { h with shares := h.shares - s, pwd := h.pwd + s })

def claimStep (v : Vault) (i : Nat) : Vault :=
  { v.update i (fun h => { h with claim := 0 }) with collected := v.collected + (v.hold i).claim }

theorem deposit_cases (v : Vault) (i x : Nat) :
    (∃ r, v.apply (.requestDeposit i x) = (v, .refused r)) ∨
    v.apply (.requestDeposit i x) = (depositStep v i x, .done) := by
  cases h : (v.apply (.requestDeposit i x)).2 with
  | done => exact Or.inr (Prod.ext (apply_deposit_eq v i x h) h)
  | refused r => exact Or.inl ⟨r, Prod.ext (apply_refused v _ r h) h⟩
  | claimed n => simp only [Vault.apply] at h; (repeat' split at h) <;> simp at h
  | sealed _ _ _ _ _ => simp only [Vault.apply] at h; (repeat' split at h) <;> simp at h

theorem cancel_cases (v : Vault) (i : Nat) :
    (∃ r, v.apply (.cancelDeposit i) = (v, .refused r)) ∨
    ((v.hold i).pdep ≠ 0 ∧ v.apply (.cancelDeposit i) = (cancelStep v i, .done)) := by
  by_cases h : (v.hold i).pdep = 0
  · exact Or.inl ⟨.nothingPending, by simp [Vault.apply, h]⟩
  · exact Or.inr ⟨h, by simp [Vault.apply, h, cancelStep]⟩

theorem withdraw_cases (v : Vault) (i s : Nat) :
    (∃ r, v.apply (.requestWithdraw i s) = (v, .refused r)) ∨
    (1 ≤ s ∧ s ≤ (v.hold i).shares ∧
      v.apply (.requestWithdraw i s) = (withdrawStep v i s, .done)) := by
  by_cases h0 : s = 0
  · exact Or.inl ⟨.zeroAmount, by simp [Vault.apply, h0]⟩
  · by_cases h1 : (v.hold i).shares < s
    · exact Or.inl ⟨.insufficientShares, by simp [Vault.apply, h0, h1]⟩
    · exact Or.inr ⟨by omega, by omega, by simp [Vault.apply, h0, h1, withdrawStep]⟩

theorem claim_cases (v : Vault) (i : Nat) :
    (∃ r, v.apply (.claim i) = (v, .refused r)) ∨
    ((v.hold i).claim ≠ 0 ∧ v.apply (.claim i) = (claimStep v i, .claimed (v.hold i).claim)) := by
  by_cases h : (v.hold i).claim = 0
  · exact Or.inl ⟨.nothingToClaim, by simp [Vault.apply, h]⟩
  · exact Or.inr ⟨h, by simp [Vault.apply, h, claimStep]⟩

theorem seal_eq (v : Vault) (e c : Nat) (ht : v.total ≠ 0) :
    v.apply (.sealEpoch e c) = (v.sealed e c, .sealed (v.flow e c Settled.minted)
      (v.flow e c Settled.burned) (v.flow e c Settled.refund) (v.flow e c Settled.priced)
      (v.flow e c Settled.pay)) := by
  simp [Vault.apply, ht]

theorem bootstrap_cases (v : Vault) (e l : Nat) :
    (∃ r, v.apply (.bootstrap e l) = (v, .refused r)) ∨
    (l ≠ 0 ∧ v.apply (.bootstrap e l) = ({ v with total := l, locked := l, equity := e }, .done)) := by
  by_cases h1 : v.total ≠ 0
  · exact Or.inl ⟨.alreadyBootstrapped, by simp only [Vault.apply]; rw [ite_eq_left h1]⟩
  · by_cases h2 : l = 0 ∨ e = 0 ∨ e < v.floor ∨ v.shareMax < l
    · exact Or.inl ⟨.badBootstrap, by
        simp only [Vault.apply]
        rw [ite_eq_right h1, ite_eq_left h2]⟩
    · refine Or.inr ⟨fun h0 => h2 (Or.inl h0), ?_⟩
      simp only [Vault.apply]
      rw [ite_eq_right h1, ite_eq_right h2]

theorem limits_eq (v : Vault) (a b m f : Nat) :
    v.apply (.limits a b m f) = ({ v with capTotal := a, capHolder := b, minDep := m, floor := f },
      .done) := rfl

/-! ## The table -/

theorem find_some {a : Acct} {o i : Nat} (h : a.find o = some i) :
    o ≠ 0 ∧ i < a.cap ∧ a.owner i = o := by
  unfold Acct.find at h
  split at h
  · simp at h
  · rename_i ho
    refine ⟨ho, List.mem_range.mp (List.mem_of_find?_eq_some h), ?_⟩
    have := List.find?_some h
    simpa using this

theorem find_none {a : Acct} {o : Nat} (h : a.find o = none) (ho : o ≠ 0) :
    ∀ i, i < a.cap → a.owner i ≠ o := by
  unfold Acct.find at h
  rw [ite_eq_right ho] at h
  intro i hi heq
  have := List.find?_eq_none.mp h i (List.mem_range.mpr hi)
  simp [heq] at this

theorem firstFree_some {a : Acct} {i : Nat} (h : a.firstFree = some i) :
    i < a.cap ∧ a.owner i = 0 := by
  unfold Acct.firstFree at h
  refine ⟨List.mem_range.mp (List.mem_of_find?_eq_some h), ?_⟩
  have := List.find?_some h
  simpa using this

theorem mem_allowList {a : Acct} {i : Nat} : i ∈ a.allowList ↔ i < a.cap ∧ a.allowed i = true := by
  simp [Acct.allowList]

/-- The entry a deposit takes, when it is not `cap`: below `cap`, and either the owner's own
or a free one while the owner has none. -/
theorem idOf_spec {a : Acct} {o : Nat} (h : a.idOf o ≠ a.cap) :
    a.idOf o < a.cap ∧ (a.owner (a.idOf o) = o ∨ (a.find o = none ∧ a.owner (a.idOf o) = 0)) := by
  unfold Acct.idOf at h ⊢
  split
  · rename_i i hi
    have := find_some hi
    exact ⟨this.2.1, Or.inl this.2.2⟩
  · rename_i hn
    rw [hn] at h
    simp only at h
    cases hf : a.firstFree with
    | none => rw [hf] at h; simp at h
    | some i =>
      have := firstFree_some hf
      simp only [Option.getD_some]
      exact ⟨this.1, Or.inr ⟨hn, this.2⟩⟩

theorem existingId_of_find {a : Acct} {o i : Nat} (h : a.find o = some i) : a.existingId o = i := by
  simp [Acct.existingId, h]

theorem existingId_none {a : Acct} {o : Nat} (h : a.find o = none) : a.existingId o = a.cap := by
  simp [Acct.existingId, h]

/-! ## The invariant -/

structure Inv (a : Acct) : Prop where
  valid : Valid a.core
  escrow : a.escrow = (a.core.depIn : Int) - a.core.priced + a.core.paidOut - a.core.collected
  seat : a.seat = (a.boot : Int) + a.core.priced - a.core.paidOut + a.pnl
  door : a.core.mode ≠ .open
  free : ∀ i, a.owner i = 0 → a.core.hold i = Holder.zero ∧ a.allowed i = false
  inCap : ∀ i, a.owner i ≠ 0 → i < a.cap
  unique : ∀ i j, a.owner i = a.owner j → a.owner i ≠ 0 → i = j
  used : ∀ i, a.owner i ≠ 0 → ¬(a.core.hold i = Holder.zero ∧ a.allowed i = false)
  len : 1 ≤ a.epochLen
  lock : a.core.total = 0 ∨ 1 ≤ a.core.locked

/-- Everything of `Inv` but `used`, which `tidy` restores. -/
structure Pre (a : Acct) : Prop where
  valid : Valid a.core
  escrow : a.escrow = (a.core.depIn : Int) - a.core.priced + a.core.paidOut - a.core.collected
  seat : a.seat = (a.boot : Int) + a.core.priced - a.core.paidOut + a.pnl
  door : a.core.mode ≠ .open
  free : ∀ i, a.owner i = 0 → a.core.hold i = Holder.zero ∧ a.allowed i = false
  inCap : ∀ i, a.owner i ≠ 0 → i < a.cap
  unique : ∀ i j, a.owner i = a.owner j → a.owner i ≠ 0 → i = j
  len : 1 ≤ a.epochLen
  lock : a.core.total = 0 ∨ 1 ≤ a.core.locked

theorem Pre.tidy {a : Acct} (h : Pre a) : Inv a.tidy := by
  refine ⟨h.valid, h.escrow, h.seat, h.door, fun i hi => ?_, fun i hi => ?_, fun i j hij hi => ?_,
    fun i hi => ?_, h.len, h.lock⟩
  · simp only [Acct.tidy] at hi ⊢
    split at hi
    · rename_i hc; exact hc
    · exact h.free i hi
  · simp only [Acct.tidy] at hi ⊢
    split at hi
    · exact absurd rfl hi
    · exact h.inCap i hi
  · simp only [Acct.tidy] at hij hi
    by_cases ci : a.core.hold i = Holder.zero ∧ a.allowed i = false
    · rw [ite_eq_left ci] at hi; exact absurd rfl hi
    · rw [ite_eq_right ci] at hij hi
      by_cases cj : a.core.hold j = Holder.zero ∧ a.allowed j = false
      · rw [ite_eq_left cj] at hij; exact absurd hij hi
      · rw [ite_eq_right cj] at hij; exact h.unique i j hij hi
  · simp only [Acct.tidy] at hi ⊢
    split at hi
    · exact absurd rfl hi
    · rename_i hc; exact hc

theorem Inv.pre {a : Acct} (h : Inv a) : Pre a :=
  ⟨h.valid, h.escrow, h.seat, h.door, h.free, h.inCap, h.unique, h.len, h.lock⟩

theorem view_valid {a : Acct} (h : Valid a.core) : Valid a.view :=
  ⟨h.nodup, h.zero_off, h.shares, h.pend, h.cashIn, h.cashOut, h.supply⟩

/-- The entry `cap`, which no owner has, holds nothing. -/
theorem Inv.hold_cap {a : Acct} (h : Inv a) : a.core.hold a.cap = Holder.zero := by
  have : a.owner a.cap = 0 := by
    by_cases hc : a.owner a.cap = 0
    · exact hc
    · exact absurd (h.inCap _ hc) (Nat.lt_irrefl _)
  exact (h.free _ this).1

/-- An entry whose record is not all zero is in use. -/
theorem Inv.owner_of_hold {a : Acct} (h : Inv a) {i : Nat} (hh : a.core.hold i ≠ Holder.zero) :
    a.owner i ≠ 0 := fun h0 => hh (h.free i h0).1

theorem Inv.init {cap : Nat} {l : Limits} {now : Nat} {w : Int} (hl : l.ok) :
    Inv (Acct.init cap l now w) := by
  obtain ⟨_, _, _, _, h5, _⟩ := hl
  refine ⟨Valid.empty _ _ _ _ _, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, Or.inl rfl⟩
  · simp [Acct.init, Vault.empty]
  · simp [Acct.init, Vault.empty]
  · simp [Acct.init, Vault.empty]
  · intro i _; simp [Acct.init, Vault.empty]
  · intro i hi; simp [Acct.init] at hi
  · intro i j _ hi; simp [Acct.init] at hi
  · intro i hi; simp [Acct.init] at hi
  · simp only [Acct.init, epochMin] at h5 ⊢; omega

theorem Inv.apply {a : Acct} (h : Inv a) (op : Op) : Inv (a.apply op).1 := by
  cases op with
  | bootstrap e l =>
    rcases bootstrap_cases a.core e l with ⟨r, hr⟩ | ⟨hl0, hr⟩
    · simp only [Acct.apply, hr]; exact h
    · simp only [Acct.apply, hr]
      split
      · exact h
      · have hv := h.valid.apply (.bootstrap e l)
        rw [hr] at hv
        have he := h.escrow
        have hs := h.seat
        apply Pre.tidy
        refine ⟨hv, ?_, ?_, h.door, h.free, h.inCap, h.unique, h.len, Or.inr ?_⟩
        · simpa using he
        · simp only at hs ⊢; omega
        · show 1 ≤ l; omega
  | door m =>
    simp only [Acct.apply]
    split
    · exact h
    · rename_i hm
      exact ⟨⟨h.valid.nodup, h.valid.zero_off, h.valid.shares, h.valid.pend, h.valid.cashIn,
        h.valid.cashOut, h.valid.supply⟩, h.escrow, h.seat, hm, h.free, h.inCap, h.unique, h.used,
        h.len, h.lock⟩
  | allow o on =>
    simp only [Acct.apply]
    split
    · exact h
    · rename_i ho
      split
      · rename_i i hi
        obtain ⟨_, _, hio⟩ := find_some hi
        apply Pre.tidy
        refine ⟨h.valid, h.escrow, h.seat, h.door, fun k hk => ?_, h.inCap, h.unique, h.len,
          h.lock⟩
        have hki : k ≠ i := fun e => ho (by rw [← hio, ← e]; exact hk)
        have := h.free k hk
        simp only [upd, hki, ↓reduceIte]
        exact this
      · rename_i hn
        split
        · split
          · rename_i i hi
            obtain ⟨hic, hi0⟩ := firstFree_some hi
            apply Pre.tidy
            refine ⟨h.valid, h.escrow, h.seat, h.door, fun k hk => ?_, fun k hk => ?_,
              fun k j hkj hk => ?_, h.len, h.lock⟩
            · simp only [upd] at hk ⊢
              split at hk
              · exact absurd hk ho
              · rename_i hki
                simp only [hki, ↓reduceIte]
                exact h.free k hk
            · simp only [upd] at hk
              split at hk
              · rename_i hki; rw [hki]; exact hic
              · exact h.inCap k hk
            · simp only [upd] at hkj hk
              by_cases hki : k = i <;> by_cases hji : j = i
              · rw [hki, hji]
              · simp only [hki, hji, ↓reduceIte] at hkj
                exact absurd hkj.symm (find_none hn ho j (h.inCap j (by rw [← hkj]; exact ho)))
              · simp only [hki, hji, ↓reduceIte] at hkj hk
                exact absurd hkj (find_none hn ho k (h.inCap k hk))
              · simp only [hki, hji, ↓reduceIte] at hkj hk
                exact h.unique k j hkj hk
          · exact h
        · exact h
  | limits l =>
    simp only [Acct.apply]
    split
    · rename_i hl
      have hv := h.valid.apply (.limits l.capTotal l.capHolder l.minDep l.floor)
      obtain ⟨_, _, _, _, h5, _⟩ := hl
      refine ⟨hv, ?_, ?_, ?_, ?_, ?_, ?_, ?_, ?_, h.lock⟩
      · exact h.escrow
      · exact h.seat
      · exact h.door
      · exact h.free
      · exact h.inCap
      · exact h.unique
      · exact h.used
      · show 1 ≤ l.epochLen
        simp only [epochMin] at h5; omega
    · exact h
  | deposit now o x =>
    simp only [Acct.apply]
    split
    · exact h
    · rename_i ho
      split
      · exact h
      · rcases deposit_cases a.view (a.idOf o) x with ⟨r, hr⟩ | hr
        · simp only [hr]; exact h
        · simp only [hr]
          split
          · exact h
          · rename_i hcap
            obtain ⟨hlt, hown⟩ := idOf_spec hcap
            have hv := (view_valid h.valid).apply (.requestDeposit (a.idOf o) x)
            rw [hr] at hv
            have he := h.escrow
            apply Pre.tidy
            refine ⟨hv, ?_, h.seat, h.door, fun k hk => ?_, fun k hk => ?_, fun k j hkj hk => ?_,
              h.len, h.lock⟩
            · simp only [depositStep, Vault.update, Acct.view] at he ⊢; push_cast; omega
            · simp only [upd] at hk
              split at hk
              · exact absurd hk ho
              · rename_i hki
                have := h.free k hk
                simp only [depositStep, Vault.update, setH, hki, ↓reduceIte]
                exact this
            · simp only [upd] at hk
              split at hk
              · rename_i hki; rw [hki]; exact hlt
              · exact h.inCap k hk
            · simp only [upd] at hkj hk
              by_cases hki : k = a.idOf o <;> by_cases hji : j = a.idOf o
              · rw [hki, hji]
              · simp only [hki, hji, ↓reduceIte] at hkj
                have hj := h.inCap j (by rw [← hkj]; exact ho)
                rcases hown with hown | ⟨hn, _⟩
                · exact absurd (h.unique j (a.idOf o) (by rw [← hkj, hown]) (by rw [← hkj]; exact ho))
                    hji
                · exact absurd hkj.symm (find_none hn ho j hj)
              · simp only [hki, hji, ↓reduceIte] at hkj hk
                have hk' := h.inCap k hk
                rcases hown with hown | ⟨hn, _⟩
                · exact absurd (h.unique k (a.idOf o) (by rw [hkj, hown]) hk) hki
                · exact absurd hkj (find_none hn ho k hk')
              · simp only [hki, hji, ↓reduceIte] at hkj hk
                exact h.unique k j hkj hk
  | cancel now o =>
    simp only [Acct.apply]
    split
    · exact h
    · rcases cancel_cases a.view (a.existingId o) with ⟨r, hr⟩ | ⟨hp, hr⟩
      · simp only [hr]; exact h
      · simp only [hr]
        have hv := (view_valid h.valid).apply (.cancelDeposit (a.existingId o))
        rw [hr] at hv
        have hne : a.core.hold (a.existingId o) ≠ Holder.zero := fun e => hp (by
          show (a.core.hold (a.existingId o)).pdep = 0; rw [e]; rfl)
        have hown := h.owner_of_hold hne
        apply Pre.tidy
        refine ⟨hv, h.escrow, h.seat, h.door, fun k hk => ?_, h.inCap, h.unique, h.len, h.lock⟩
        have hki : k ≠ a.existingId o := fun e => hown (e ▸ hk)
        have := h.free k hk
        simp only [cancelStep, Vault.update, setH, hki, ↓reduceIte]
        exact this
  | withdraw now o s =>
    simp only [Acct.apply]
    split
    · exact h
    · rcases withdraw_cases a.view (a.existingId o) s with ⟨r, hr⟩ | ⟨h1, h2, hr⟩
      · simp only [hr]; exact h
      · simp only [hr]
        have hv := (view_valid h.valid).apply (.requestWithdraw (a.existingId o) s)
        rw [hr] at hv
        have hne : a.core.hold (a.existingId o) ≠ Holder.zero := fun e => by
          have : (a.core.hold (a.existingId o)).shares = 0 := by rw [e]; rfl
          simp only [Acct.view] at h2
          omega
        have hown := h.owner_of_hold hne
        apply Pre.tidy
        refine ⟨hv, h.escrow, h.seat, h.door, fun k hk => ?_, h.inCap, h.unique, h.len, h.lock⟩
        have hki : k ≠ a.existingId o := fun e => hown (e ▸ hk)
        have := h.free k hk
        simp only [withdrawStep, Vault.update, setH, hki, ↓reduceIte]
        exact this
  | claim o =>
    simp only [Acct.apply]
    rcases claim_cases a.view (a.existingId o) with ⟨r, hr⟩ | ⟨hp, hr⟩
    · simp only [hr]; exact h
    · simp only [hr]
      have hv := (view_valid h.valid).apply (.claim (a.existingId o))
      rw [hr] at hv
      have hne : a.core.hold (a.existingId o) ≠ Holder.zero := fun e => hp (by
        show (a.core.hold (a.existingId o)).claim = 0; rw [e]; rfl)
      have hown := h.owner_of_hold hne
      have he := h.escrow
      apply Pre.tidy
      refine ⟨hv, ?_, h.seat, h.door, fun k hk => ?_, h.inCap, h.unique, h.len, h.lock⟩
      · simp only [claimStep, Vault.update, Acct.view] at he ⊢; push_cast; omega
      · have hki : k ≠ a.existingId o := fun e => hown (e ▸ hk)
        have := h.free k hk
        simp only [claimStep, Vault.update, setH, hki, ↓reduceIte]
        exact this
  | close now s =>
    simp only [Acct.apply]
    split
    · exact h
    · rename_i ht
      split
      · exact h
      · split
        · exact h
        · rename_i e cash _
          rw [seal_eq a.view e cash ht]
          simp only
          have hv := (view_valid h.valid).apply (.sealEpoch e cash)
          rw [seal_eq a.view e cash ht] at hv
          have he := h.escrow
          have hs := h.seat
          apply Pre.tidy
          refine ⟨hv, ?_, ?_, h.door, fun k hk => ?_, h.inCap, h.unique, h.len,
            Or.inr (h.lock.resolve_left ht)⟩
          · simp only [Vault.sealed, Acct.view] at he ⊢; push_cast; omega
          · simp only [Vault.sealed, Acct.view] at hs ⊢; push_cast; omega
          · have := h.free k hk
            refine ⟨?_, this.2⟩
            show (settle (a.view.pricing e cash) (a.core.hold k)).holder = Holder.zero
            rw [this.1]
            exact settle_zero _
  | trade d =>
    have hs := h.seat
    refine ⟨h.valid, h.escrow, ?_, h.door, h.free, h.inCap, h.unique, h.used, h.len, h.lock⟩
    simp only [Acct.apply] at hs ⊢
    omega

theorem Reachable.inv {a : Acct} (h : Reachable a) : Inv a := by
  induction h with
  | init cap l now w hl => exact Inv.init hl
  | step op _ ih => exact ih.apply op

end NoirWire.VaultAccount
