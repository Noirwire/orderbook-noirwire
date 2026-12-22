import NoirWire.Vault

/-!
# The deposit vault: proofs

`Valid` is the invariant of every reachable vault (`Reachable.valid`). The promises that
need it are stated for a reachable vault; the per-holder rounding lemmas hold for any
price. See the README table for the plain-word statements.
-/

namespace NoirWire.Vault

/-! ## Sums over the holder list -/

theorem sumOver_cons (i : Nat) (l : List Nat) (f : Nat → Nat) :
    sumOver (i :: l) f = f i + sumOver l f := by
  simp [sumOver]

theorem sumOver_nil (f : Nat → Nat) : sumOver [] f = 0 := rfl

theorem sumOver_add (l : List Nat) (f g : Nat → Nat) :
    sumOver l (fun i => f i + g i) = sumOver l f + sumOver l g := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons j l ih => simp only [sumOver_cons, ih]; omega

theorem sumOver_congr {l : List Nat} {f g : Nat → Nat} (h : ∀ i ∈ l, f i = g i) :
    sumOver l f = sumOver l g := by
  induction l with
  | nil => rfl
  | cons j l ih =>
    simp only [sumOver_cons]
    rw [h j (by simp), ih (fun i hi => h i (by simp [hi]))]

theorem sumOver_mono {l : List Nat} {f g : Nat → Nat} (h : ∀ i ∈ l, f i ≤ g i) :
    sumOver l f ≤ sumOver l g := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons j l ih =>
    simp only [sumOver_cons]
    have := h j (by simp)
    have := ih (fun i hi => h i (by simp [hi]))
    omega

theorem sumOver_zero {l : List Nat} {f : Nat → Nat} (h : ∀ i ∈ l, f i = 0) :
    sumOver l f = 0 := by
  induction l with
  | nil => rfl
  | cons j l ih =>
    simp only [sumOver_cons]
    have := h j (by simp)
    have := ih (fun i hi => h i (by simp [hi]))
    omega

theorem sumOver_mul_right (l : List Nat) (f : Nat → Nat) (c : Nat) :
    sumOver l (fun i => f i * c) = sumOver l f * c := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons j l ih => simp only [sumOver_cons, ih, Nat.add_mul]

theorem sumOver_perm {l l' : List Nat} (h : l.Perm l') (f : Nat → Nat) :
    sumOver l f = sumOver l' f :=
  List.Perm.sum_nat (h.map f)

/-- Changing only the term at `i` in a list that holds `i` once. -/
theorem sumOver_set {l : List Nat} {i : Nat} {f g : Nat → Nat} (hnd : l.Nodup) (hm : i ∈ l)
    (hfg : ∀ j, j ≠ i → g j = f j) : sumOver l g + f i = sumOver l f + g i := by
  induction l with
  | nil => simp at hm
  | cons j l ih =>
    have hj : j ∉ l := (List.nodup_cons.mp hnd).1
    have hl : l.Nodup := (List.nodup_cons.mp hnd).2
    simp only [sumOver_cons]
    by_cases hji : j = i
    · subst hji
      have : sumOver l g = sumOver l f :=
        sumOver_congr (fun k hk => hfg k (fun h => hj (h ▸ hk)))
      omega
    · have him : i ∈ l := by simpa [Ne.symm hji] using hm
      have := ih hl him
      have := hfg j hji
      omega

theorem touch_mem (l : List Nat) (i : Nat) : i ∈ touch l i := by
  unfold touch; split <;> simp_all

theorem touch_nodup {l : List Nat} (h : l.Nodup) (i : Nat) : (touch l i).Nodup := by
  unfold touch; split
  · exact h
  · exact List.nodup_cons.mpr ⟨by assumption, h⟩

theorem mem_touch {l : List Nat} {i j : Nat} : j ∈ touch l i ↔ j = i ∨ j ∈ l := by
  unfold touch; split <;> simp_all <;> grind

/-! ## The invariant -/

structure Valid (v : Vault) : Prop where
  nodup : v.ids.Nodup
  zero_off : ∀ i, i ∉ v.ids → v.hold i = Holder.zero
  shares : v.sumBy (fun h => h.shares + h.pwd) + v.locked = v.total
  pend : v.pendDep = v.sumBy Holder.pdep
  cashIn : v.depIn = v.cancelled + v.refunded + v.priced + v.pendDep
  cashOut : v.sumBy Holder.claim + v.collected = v.cancelled + v.refunded + v.paidOut
  supply : v.total ≤ v.shareMax

theorem sumBy_add (v : Vault) (g g' : Holder → Nat) :
    v.sumBy (fun h => g h + g' h) = v.sumBy g + v.sumBy g' :=
  sumOver_add v.ids (fun i => g (v.hold i)) (fun i => g' (v.hold i))

theorem Valid.empty (a b c d m : Nat) : Valid (Vault.empty a b c d m) := by
  refine ⟨List.nodup_nil, fun _ _ => rfl, ?_, ?_, ?_, ?_, ?_⟩ <;>
    simp [Vault.empty, Vault.sumBy, sumOver_nil]

/-! ## Updating one holder -/

theorem update_sumBy {v : Vault} (hnd : v.ids.Nodup)
    (hz : ∀ j, j ∉ v.ids → v.hold j = Holder.zero) (i : Nat) (f : Holder → Holder)
    (g : Holder → Nat) (hg : g Holder.zero = 0) :
    (v.update i f).sumBy g + g (v.hold i) = v.sumBy g + g (f (v.hold i)) := by
  simp only [Vault.sumBy, Vault.update]
  by_cases hi : i ∈ v.ids
  · have ht : touch v.ids i = v.ids := by simp [touch, hi]
    rw [ht]
    have := sumOver_set (f := fun j => g (v.hold j))
      (g := fun j => g (setH v.hold i (f (v.hold i)) j)) hnd hi
      (fun j hj => by simp [setH, hj])
    simpa [setH] using this
  · have ht : touch v.ids i = i :: v.ids := by simp [touch, hi]
    rw [ht, sumOver_cons]
    have h0 : g (v.hold i) = 0 := by rw [hz i hi]; exact hg
    have : sumOver v.ids (fun j => g (setH v.hold i (f (v.hold i)) j))
        = sumOver v.ids (fun j => g (v.hold j)) :=
      sumOver_congr (fun j hj => by simp [setH, show j ≠ i from fun h => hi (h ▸ hj)])
    have hi' : setH v.hold i (f (v.hold i)) i = f (v.hold i) := by simp [setH]
    rw [hi']
    omega

theorem update_wf {v : Vault} (hnd : v.ids.Nodup)
    (hz : ∀ j, j ∉ v.ids → v.hold j = Holder.zero) (i : Nat) (f : Holder → Holder) :
    (v.update i f).ids.Nodup ∧ ∀ j, j ∉ (v.update i f).ids → (v.update i f).hold j = Holder.zero := by
  refine ⟨touch_nodup hnd i, fun j hj => ?_⟩
  have hj' : ¬(j = i ∨ j ∈ v.ids) := fun h => hj (mem_touch.mpr h)
  have hne : j ≠ i := fun h => hj' (Or.inl h)
  simp only [Vault.update, setH, hne, ite_false]
  exact hz j (fun h => hj' (Or.inr h))

/-! ## Each operation keeps the invariant -/

/-- Split every `if` of an operation; the refused branches return the vault, closed by `h`. -/
macro "peel " h:ident : tactic => `(tactic| repeat' (first | exact $h | split))

/-- The four sums an update changes, as one fact per column. -/
theorem update_sums {v : Vault} (hv : Valid v) (i : Nat) (f : Holder → Holder) :
    (v.update i f).ids.Nodup ∧
    (∀ j, j ∉ (v.update i f).ids → (v.update i f).hold j = Holder.zero) ∧
    ((v.update i f).sumBy (fun h => h.shares + h.pwd) + (v.hold i).shares + (v.hold i).pwd
      = v.sumBy (fun h => h.shares + h.pwd) + (f (v.hold i)).shares + (f (v.hold i)).pwd) ∧
    ((v.update i f).sumBy Holder.pdep + (v.hold i).pdep
      = v.sumBy Holder.pdep + (f (v.hold i)).pdep) ∧
    ((v.update i f).sumBy Holder.claim + (v.hold i).claim
      = v.sumBy Holder.claim + (f (v.hold i)).claim) := by
  have hwf := update_wf hv.nodup hv.zero_off i f
  have s1 := update_sumBy hv.nodup hv.zero_off i f (fun h => h.shares + h.pwd) rfl
  have s2 := update_sumBy hv.nodup hv.zero_off i f Holder.pdep rfl
  have s3 := update_sumBy hv.nodup hv.zero_off i f Holder.claim rfl
  exact ⟨hwf.1, hwf.2, by omega, s2, s3⟩

theorem Valid.bootstrap {v : Vault} (hv : Valid v) (e l : Nat) :
    Valid (v.apply (.bootstrap e l)).1 := by
  simp only [Vault.apply]
  peel hv
  rename_i h1 h2
  have h0 : v.total = 0 := by simpa using h1
  have := hv.shares
  have hs : v.sumBy (fun h => h.shares + h.pwd) = 0 := by omega
  refine ⟨hv.nodup, hv.zero_off, ?_, hv.pend, hv.cashIn, hv.cashOut, ?_⟩
  · simp only [Vault.sumBy] at *
    omega
  · show l ≤ v.shareMax
    omega

theorem Valid.setMode {v : Vault} (hv : Valid v) (m : Mode) :
    Valid (v.apply (.setMode m)).1 :=
  ⟨hv.nodup, hv.zero_off, hv.shares, hv.pend, hv.cashIn, hv.cashOut, hv.supply⟩

theorem Valid.allow {v : Vault} (hv : Valid v) (i : Nat) : Valid (v.apply (.allow i)).1 :=
  ⟨hv.nodup, hv.zero_off, hv.shares, hv.pend, hv.cashIn, hv.cashOut, hv.supply⟩

theorem Valid.limits {v : Vault} (hv : Valid v) (a b m f : Nat) :
    Valid (v.apply (.limits a b m f)).1 :=
  ⟨hv.nodup, hv.zero_off, hv.shares, hv.pend, hv.cashIn, hv.cashOut, hv.supply⟩

theorem Valid.requestDeposit {v : Vault} (hv : Valid v) (i a : Nat) :
    Valid (v.apply (.requestDeposit i a)).1 := by
  simp only [Vault.apply]
  peel hv
  obtain ⟨hn, hzo, s1, s2, s3⟩ := update_sums hv i (fun h => { h with pdep := h.pdep + a })
  have := hv.shares
  have := hv.pend
  have := hv.cashIn
  have := hv.cashOut
  refine ⟨hn, hzo, ?_, ?_, ?_, ?_, hv.supply⟩ <;> (simp only [Vault.sumBy, Vault.update] at *; (try dsimp only at *); omega)

theorem Valid.cancelDeposit {v : Vault} (hv : Valid v) (i : Nat) :
    Valid (v.apply (.cancelDeposit i)).1 := by
  simp only [Vault.apply]
  peel hv
  obtain ⟨hn, hzo, s1, s2, s3⟩ :=
    update_sums hv i (fun h => { h with pdep := 0, claim := h.claim + h.pdep })
  have := hv.shares
  have := hv.pend
  have := hv.cashIn
  have := hv.cashOut
  refine ⟨hn, hzo, ?_, ?_, ?_, ?_, hv.supply⟩ <;> (simp only [Vault.sumBy, Vault.update] at *; (try dsimp only at *); omega)

theorem Valid.requestWithdraw {v : Vault} (hv : Valid v) (i a : Nat) :
    Valid (v.apply (.requestWithdraw i a)).1 := by
  simp only [Vault.apply]
  peel hv
  obtain ⟨hn, hzo, s1, s2, s3⟩ :=
    update_sums hv i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })
  have := hv.shares
  have := hv.pend
  have := hv.cashIn
  have := hv.cashOut
  refine ⟨hn, hzo, ?_, ?_, ?_, ?_, hv.supply⟩ <;> (simp only [Vault.sumBy, Vault.update] at *; (try dsimp only at *); omega)

theorem Valid.claim {v : Vault} (hv : Valid v) (i : Nat) : Valid (v.apply (.claim i)).1 := by
  simp only [Vault.apply]
  peel hv
  obtain ⟨hn, hzo, s1, s2, s3⟩ := update_sums hv i (fun h => { h with claim := 0 })
  have := hv.shares
  have := hv.pend
  have := hv.cashIn
  have := hv.cashOut
  refine ⟨hn, hzo, ?_, ?_, ?_, ?_, hv.supply⟩ <;> (simp only [Vault.sumBy, Vault.update] at *; (try dsimp only at *); omega)

/-! ## One holder at the seal -/

theorem mintRaw_gate {π : Pricing} {h : Holder} (hm : 1 ≤ mintRaw π h) : π.gate = true := by
  unfold mintRaw at hm
  cases hg : π.gate <;> simp [hg] at hm ⊢

theorem settle_mint_cases (π : Pricing) (h : Holder) :
    (settle π h).minted = 0 ∨
    ((settle π h).minted = h.pdep * π.T / π.e ∧ π.gate = true ∧ 1 ≤ (settle π h).minted ∧
      (h.shares + h.pwd + (settle π h).minted) * π.e ≤ π.capH * π.T) := by
  simp only [settle, mintOf]
  split
  · rename_i hc
    have hg := mintRaw_gate hc.1
    have hr : mintRaw π h = h.pdep * π.T / π.e := by simp [mintRaw, hg]
    exact Or.inr ⟨hr, hg, hc.1, hc.2⟩
  · exact Or.inl rfl

theorem settle_priced_cases (π : Pricing) (h : Holder) :
    ((settle π h).minted = 0 ∧ (settle π h).refund = h.pdep ∧ (settle π h).priced = 0) ∨
    ((settle π h).minted ≠ 0 ∧ (settle π h).refund = 0 ∧ (settle π h).priced = h.pdep) := by
  by_cases hm : mintOf π h = 0
  · left; simp [settle, hm]
  · right; simp [settle, hm]

theorem settle_wd_cases (π : Pricing) (h : Holder) :
    ((settle π h).burned = 0 ∧ (settle π h).pay = 0 ∧ payRaw π h = 0) ∨
    ((settle π h).burned = h.pwd ∧ (settle π h).pay = payRaw π h ∧ 1 ≤ (settle π h).pay) := by
  by_cases hp : 1 ≤ payRaw π h
  · right; simp [settle, hp]
  · left
    have h0 : payRaw π h = 0 := by omega
    simp [settle, h0]

/-- A withdrawal that pays anything was priced with the withdrawal gate open. -/
theorem payRaw_of_pos {π : Pricing} {h : Holder} (hp : 1 ≤ payRaw π h) :
    π.wgate = true ∧ payRaw π h = h.pwd * π.e / π.T := by
  unfold payRaw at hp ⊢
  cases hw : π.wgate <;> simp_all

theorem settle_pay_eq (π : Pricing) (h : Holder) : (settle π h).pay = payRaw π h := by
  rcases settle_wd_cases π h with ⟨_, h2, h3⟩ | ⟨_, h2, _⟩ <;> omega

/-- A price the vault can actually produce: supply positive, and deposits priced only
at positive equity. -/
def Pricing.Wf (π : Pricing) : Prop := 0 < π.T ∧ (π.gate = true → 1 ≤ π.e)

theorem settle_burned_le (π : Pricing) (h : Holder) : (settle π h).burned ≤ h.pwd := by
  rcases settle_wd_cases π h with ⟨h1, _⟩ | ⟨h1, _⟩ <;> omega

theorem settle_shares_eq (π : Pricing) (h : Holder) :
    (settle π h).holder.shares + (settle π h).burned = h.shares + (settle π h).minted + h.pwd := by
  have e1 : (settle π h).holder.shares
      = h.shares + (settle π h).minted + (h.pwd - (settle π h).burned) := rfl
  have := settle_burned_le π h
  omega

theorem settle_cash_eq (π : Pricing) (h : Holder) :
    (settle π h).refund + (settle π h).priced = h.pdep := by
  rcases settle_priced_cases π h with ⟨_, h1, h2⟩ | ⟨_, h1, h2⟩ <;> omega

theorem settle_claim_eq (π : Pricing) (h : Holder) :
    (settle π h).holder.claim = h.claim + (settle π h).refund + (settle π h).pay := rfl

/-- Rounding never favours the depositor: the shares minted are worth, at the sealed price,
at most the cash that was priced. -/
theorem settle_mint_le (π : Pricing) (h : Holder) :
    (settle π h).minted * π.e ≤ (settle π h).priced * π.T := by
  rcases settle_priced_cases π h with ⟨h1, _, h3⟩ | ⟨h1, _, h3⟩
  · simp [h1]
  · rcases settle_mint_cases π h with h0 | ⟨hm, _⟩
    · exact absurd h0 h1
    · rw [h3, hm]; exact Nat.div_mul_le_self _ _

/-- The depositor loses less than one share's value to rounding. -/
theorem settle_mint_dust (π : Pricing) (h : Holder) (he : 0 < π.e) :
    (settle π h).priced * π.T < (settle π h).minted * π.e + π.e := by
  rcases settle_priced_cases π h with ⟨h1, _, h3⟩ | ⟨h1, _, h3⟩
  · simp [h1, h3]; exact he
  · rcases settle_mint_cases π h with h0 | ⟨hm, _⟩
    · exact absurd h0 h1
    · rw [h3, hm]; exact Nat.lt_div_mul_add he

/-- Rounding never favours the withdrawer: the cash paid is at most the value of the shares
burned at the sealed price. -/
theorem settle_pay_le (π : Pricing) (h : Holder) :
    (settle π h).pay * π.T ≤ (settle π h).burned * π.e := by
  rcases settle_wd_cases π h with ⟨h1, h2, _⟩ | ⟨h1, h2, _⟩
  · simp [h1, h2]
  · have hp : 1 ≤ payRaw π h := by omega
    rw [h1, h2, (payRaw_of_pos hp).2]; exact Nat.div_mul_le_self _ _

/-- The withdrawer loses less than one atom to rounding. -/
theorem settle_pay_dust (π : Pricing) (h : Holder) (hT : 0 < π.T) :
    (settle π h).burned * π.e < (settle π h).pay * π.T + π.T := by
  rcases settle_wd_cases π h with ⟨h1, h2, _⟩ | ⟨h1, h2, h3⟩
  · simp [h1, h2]; exact hT
  · have hp : 1 ≤ payRaw π h := by omega
    rw [h1, h2, (payRaw_of_pos hp).2]; exact Nat.lt_div_mul_add hT

/-- With the withdrawal gate shut nothing is paid, nothing is burned, and every withdrawer
gets the escrowed shares back; the holder's cash claim grows by the refund only. -/
theorem settle_wgate_shut (π : Pricing) (h : Holder) (hw : π.wgate = false) :
    (settle π h).pay = 0 ∧ (settle π h).burned = 0 ∧
      (settle π h).holder.shares = h.shares + (settle π h).minted + h.pwd ∧
      (settle π h).holder.claim = h.claim + (settle π h).refund := by
  have hp : payRaw π h = 0 := by simp [payRaw, hw]
  refine ⟨by simp [settle, hp], by simp [settle, hp], ?_, ?_⟩
  · have e1 : (settle π h).holder.shares
        = h.shares + (settle π h).minted + (h.pwd - (settle π h).burned) := rfl
    have hb : (settle π h).burned = 0 := by simp [settle, hp]
    omega
  · have hy : (settle π h).pay = 0 := by simp [settle, hp]
    have := settle_claim_eq π h
    omega

/-! ## The seal -/

theorem pricing_wf {v : Vault} (ht : v.total ≠ 0) (e c : Nat) : (v.pricing e c).Wf := by
  refine ⟨Nat.pos_of_ne_zero ht, fun hg => ?_⟩
  simp [Vault.pricing] at hg
  exact hg.1

theorem pricing_gate (v : Vault) (e c : Nat) :
    (v.pricing e c).gate = true ↔ 1 ≤ e ∧ v.floor ≤ e ∧ e + v.pendDep ≤ v.capTotal ∧
      v.total ≤ v.shareMax ∧ v.pendDep * v.total ≤ (v.shareMax - v.total) * e := by
  simp only [Vault.pricing, decide_eq_true_eq]

theorem pricing_wgate (v : Vault) (e c : Nat) :
    (v.pricing e c).wgate = true ↔ v.sumBy Holder.pwd * e / v.total ≤ c := by
  simp only [Vault.pricing, decide_eq_true_eq]

/-- With the gate shut (equity zero, below the floor, the epoch's deposits past the total
cap, or past the share ceiling) no deposit mints; every deposit is refunded in full. -/
theorem seal_gate_shut (π : Pricing) (h : Holder) (hg : π.gate = false) :
    (settle π h).minted = 0 ∧ (settle π h).refund = h.pdep ∧ (settle π h).priced = 0 := by
  rcases settle_priced_cases π h with ⟨h1, h2, h3⟩ | ⟨h1, _, _⟩
  · exact ⟨h1, h2, h3⟩
  · rcases settle_mint_cases π h with h0 | ⟨_, hg', _⟩
    · exact absurd h0 h1
    · rw [hg] at hg'; exact absurd hg' (by decide)

theorem seal_sum_shares (v : Vault) (e c : Nat) :
    (v.sealed e c).sumBy Holder.shares + v.flow e c Settled.burned
      = v.sumBy Holder.shares + v.flow e c Settled.minted + v.sumBy Holder.pwd := by
  have h := sumOver_congr (l := v.ids)
    (f := fun i => (settle (v.pricing e c) (v.hold i)).holder.shares
      + (settle (v.pricing e c) (v.hold i)).burned)
    (g := fun i => ((v.hold i).shares + (settle (v.pricing e c) (v.hold i)).minted)
      + (v.hold i).pwd) (fun i _ => settle_shares_eq _ _)
  rw [sumOver_add, sumOver_add, sumOver_add] at h
  exact h

theorem seal_sum_cash (v : Vault) (e c : Nat) :
    v.flow e c Settled.refund + v.flow e c Settled.priced = v.sumBy Holder.pdep := by
  have h := sumOver_congr (l := v.ids)
    (f := fun i => (settle (v.pricing e c) (v.hold i)).refund
      + (settle (v.pricing e c) (v.hold i)).priced)
    (g := fun i => (v.hold i).pdep) (fun i _ => settle_cash_eq _ _)
  rw [sumOver_add] at h
  exact h

theorem seal_sum_claim (v : Vault) (e c : Nat) :
    (v.sealed e c).sumBy Holder.claim
      = v.sumBy Holder.claim + v.flow e c Settled.refund + v.flow e c Settled.pay := by
  have h := sumOver_congr (l := v.ids)
    (f := fun i => (settle (v.pricing e c) (v.hold i)).holder.claim)
    (g := fun i => ((v.hold i).claim + (settle (v.pricing e c) (v.hold i)).refund)
      + (settle (v.pricing e c) (v.hold i)).pay) (fun i _ => settle_claim_eq _ _)
  rw [sumOver_add, sumOver_add] at h
  exact h

theorem seal_burned_le (v : Vault) (e c : Nat) :
    v.flow e c Settled.burned ≤ v.sumBy Holder.pwd :=
  sumOver_mono (fun _ _ => settle_burned_le _ _)

theorem seal_sum_pdep (v : Vault) (e c : Nat) : (v.sealed e c).sumBy Holder.pdep = 0 :=
  sumOver_zero (fun _ _ => rfl)

theorem seal_sum_pwd (v : Vault) (e c : Nat) : (v.sealed e c).sumBy Holder.pwd = 0 :=
  sumOver_zero (fun _ _ => rfl)

theorem settle_zero (π : Pricing) : (settle π Holder.zero).holder = Holder.zero := by
  simp [settle, Holder.zero, mintOf, mintRaw, payRaw]

/-- The shares an epoch mints are worth, at the sealed price, at most the deposits pending. -/
theorem seal_minted_bound (v : Vault) (e c : Nat) (hp : v.pendDep = v.sumBy Holder.pdep) :
    v.flow e c Settled.minted * e ≤ v.pendDep * v.total := by
  have h1 : sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).minted * e)
      ≤ sumOver v.ids (fun i => (v.hold i).pdep * v.total) :=
    sumOver_mono (fun i _ => by
      have a := settle_mint_le (v.pricing e c) (v.hold i)
      have b := settle_cash_eq (v.pricing e c) (v.hold i)
      have hle : (settle (v.pricing e c) (v.hold i)).priced ≤ (v.hold i).pdep := by omega
      exact Nat.le_trans a (Nat.mul_le_mul_right _ hle))
  rw [sumOver_mul_right, sumOver_mul_right] at h1
  rw [hp]
  exact h1

/-- The share supply stays within `shareMax` at a seal. -/
theorem seal_supply_le_max {v : Vault} (hp : v.pendDep = v.sumBy Holder.pdep)
    (hT : v.total ≤ v.shareMax) (e c : Nat) : (v.sealed e c).total ≤ v.shareMax := by
  have hb := seal_minted_bound v e c hp
  simp only [Vault.sealed]
  by_cases hz : v.flow e c Settled.minted = 0
  · omega
  · have hg : (v.pricing e c).gate = true := by
      cases hgate : (v.pricing e c).gate
      · exfalso
        apply hz
        exact sumOver_zero (fun i _ => (seal_gate_shut _ _ hgate).1)
      · rfl
    obtain ⟨he, _, _, _, hroom⟩ := (pricing_gate v e c).mp hg
    have h2 : v.flow e c Settled.minted * e ≤ (v.shareMax - v.total) * e :=
      Nat.le_trans hb hroom
    have h3 := Nat.le_of_mul_le_mul_right h2 he
    omega

theorem Valid.sealEpoch {v : Vault} (hv : Valid v) (e c : Nat) :
    Valid (v.apply (.sealEpoch e c)).1 := by
  simp only [Vault.apply]
  split
  · exact hv
  · have h1 := seal_sum_shares v e c
    have h2 := seal_sum_cash v e c
    have h3 := seal_sum_claim v e c
    have h4 := seal_burned_le v e c
    have h5 := seal_sum_pdep v e c
    have h6 := seal_sum_pwd v e c
    have hs := hv.shares
    have hp := hv.pend
    have hi := hv.cashIn
    have ho := hv.cashOut
    have hsum := sumBy_add v Holder.shares Holder.pwd
    have hsum' := sumBy_add (v.sealed e c) Holder.shares Holder.pwd
    refine ⟨hv.nodup, fun i hi' => ?_, ?_, ?_, ?_, ?_, seal_supply_le_max hv.pend hv.supply e c⟩
    · show (settle (v.pricing e c) (v.hold i)).holder = Holder.zero
      rw [hv.zero_off i hi']
      exact settle_zero _
    · simp only [Vault.sumBy, Vault.sealed] at *
      omega
    · simp only [Vault.sumBy, Vault.sealed] at *
      omega
    · simp only [Vault.sumBy, Vault.sealed] at *
      omega
    · simp only [Vault.sumBy, Vault.sealed] at *
      omega

end NoirWire.Vault
