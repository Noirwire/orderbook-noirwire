import NoirWire.VaultProofs

/-!
# The deposit vault: the promises

The theorems the README table cites, on top of the invariant and the per-holder lemmas of
`VaultProofs.lean`. Statements marked "reachable" hold for every vault built from a fresh one
by any operations; the rest are lemmas about one seal or one request.
-/

namespace NoirWire.Vault

theorem Valid.apply {v : Vault} (hv : Valid v) (op : Op) : Valid (v.apply op).1 := by
  cases op with
  | bootstrap e l => exact hv.bootstrap e l
  | setMode m => exact hv.setMode m
  | allow i => exact hv.allow i
  | requestDeposit i a => exact hv.requestDeposit i a
  | cancelDeposit i => exact hv.cancelDeposit i
  | requestWithdraw i a => exact hv.requestWithdraw i a
  | sealEpoch e => exact hv.sealEpoch e
  | claim i => exact hv.claim i

theorem Reachable.valid {v : Vault} (h : Reachable v) : Valid v := by
  induction h with
  | empty a b c d => exact Valid.empty a b c d
  | step op _ ih => exact ih.apply op

/-! ## (10) A refused operation changes nothing -/

theorem apply_refused (v : Vault) (op : Op) (e : Err) (h : (v.apply op).2 = .refused e) :
    (v.apply op).1 = v := by
  cases op <;> simp only [Vault.apply] at h ⊢ <;> (repeat' split) <;> simp_all

/-! ## (1) shares -/

theorem reachable_shares {v : Vault} (h : Reachable v) :
    v.sumBy Holder.shares + v.sumBy Holder.pwd + v.locked = v.total := by
  have := h.valid.shares
  rw [sumBy_add] at this
  exact this

theorem reachable_locked_le {v : Vault} (h : Reachable v) : v.locked ≤ v.total := by
  have := reachable_shares h
  omega

theorem apply_locked (v : Vault) (op : Op) (ht : v.total ≠ 0) :
    (v.apply op).1.locked = v.locked := by
  cases op <;> simp only [Vault.apply, Vault.update, Vault.sealed] <;> (repeat' split) <;> simp_all

/-! ## (2) cash -/

theorem reachable_cash_in {v : Vault} (h : Reachable v) :
    v.depIn = v.cancelled + v.refunded + v.priced + v.pendDep := h.valid.cashIn

theorem reachable_cash_out {v : Vault} (h : Reachable v) :
    v.sumBy Holder.claim + v.collected = v.cancelled + v.refunded + v.paidOut :=
  h.valid.cashOut

theorem reachable_pending {v : Vault} (h : Reachable v) : v.pendDep = v.sumBy Holder.pdep :=
  h.valid.pend

/-- The cash the vault owes or holds in escrow (pending deposits and unpaid claims) is
exactly what came in, less what was priced into equity and what holders collected, plus
what was paid out of equity. -/
theorem reachable_escrow {v : Vault} (h : Reachable v) :
    v.pendDep + v.sumBy Holder.claim + v.priced + v.collected = v.depIn + v.paidOut := by
  have := h.valid.cashIn
  have := h.valid.cashOut
  omega


/-! ## (6) pending cash never prices its own epoch -/

theorem pricing_price (v : Vault) (e : Nat) : (v.pricing e).T = v.total ∧ (v.pricing e).e = e :=
  ⟨rfl, rfl⟩

theorem pricing_gate (v : Vault) (e : Nat) :
    (v.pricing e).gate = true ↔ 1 ≤ e ∧ v.floor ≤ e ∧ e + v.pendDep ≤ v.capTotal := by
  simp [Vault.pricing]

/-- Two vaults with the same supply and holder cap, and the same gate, price an epoch the
same whatever else is pending in them. -/
theorem pricing_congr {v w : Vault} (e : Nat) (hT : v.total = w.total)
    (hc : v.capHolder = w.capHolder) (hg : (v.pricing e).gate = (w.pricing e).gate) :
    v.pricing e = w.pricing e := by
  simp only [Vault.pricing] at hg ⊢
  rw [hT, hc, hg]

/-- Requests, cancels, claims and admin steps never move the supply or the equity, so cash
that is only pending cannot move a price. -/
theorem apply_price_keep (v : Vault) (op : Op) (h1 : ∀ e, op ≠ .sealEpoch e)
    (h2 : ∀ e l, op ≠ .bootstrap e l) :
    (v.apply op).1.total = v.total ∧ (v.apply op).1.equity = v.equity := by
  cases op with
  | bootstrap e l => exact absurd rfl (h2 e l)
  | sealEpoch e => exact absurd rfl (h1 e)
  | _ => simp only [Vault.apply, Vault.update] <;> (repeat' split) <;> simp_all

/-! ## (7) exits always work -/

theorem withdraw_any_mode (v : Vault) (m : Mode) (i a : Nat) (ha : 0 < a)
    (hs : a ≤ (v.hold i).shares) :
    (({ v with mode := m } : Vault).apply (.requestWithdraw i a)).2 = .done := by
  simp only [Vault.apply]
  have : a ≠ 0 := by omega
  simp [this, Nat.not_lt.mpr hs]

/-! ## (8) deposits and the door -/

theorem deposit_refused_closed (v : Vault) (i a : Nat) (ht : v.total ≠ 0)
    (hm : v.mode = .closed) :
    (v.apply (.requestDeposit i a)).2 = .refused .closed := by
  simp [Vault.apply, ht, hm]

theorem deposit_refused_not_allowed (v : Vault) (i a : Nat) (ht : v.total ≠ 0)
    (hm : v.mode = .allowlist) (hi : i ∉ v.allow) :
    (v.apply (.requestDeposit i a)).2 = .refused .notAllowed := by
  simp [Vault.apply, ht, hm, hi]


/-! ## (2), (3) the seal: cash and rounding -/

theorem seal_cash_split (v : Vault) (e : Nat) (h : Valid v) :
    v.flow e Settled.refund + v.flow e Settled.priced = v.pendDep := by
  rw [seal_sum_cash, h.pend]

/-- Payouts never exceed the equity the epoch was priced at; the cash requested in the
same epoch is not available to pay withdrawals. -/
theorem seal_pay_le {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e : Nat) :
    v.flow e Settled.pay ≤ e := by
  have hw := pricing_wf ht e
  have hT : 0 < v.total := hw.1
  have h1 : sumOver v.ids (fun i => (settle (v.pricing e) (v.hold i)).pay * v.total)
      ≤ sumOver v.ids (fun i => (settle (v.pricing e) (v.hold i)).burned * e) :=
    sumOver_mono (fun i _ => settle_pay_le (v.pricing e) (v.hold i))
  rw [sumOver_mul_right, sumOver_mul_right] at h1
  have h2 := seal_burned_le v e
  have h3 := hv.shares
  rw [sumBy_add] at h3
  have h4 : v.flow e Settled.burned ≤ v.total := by omega
  have h5 : v.flow e Settled.burned * e ≤ v.total * e := Nat.mul_le_mul_right e h4
  have h6 : v.flow e Settled.pay * v.total ≤ e * v.total := by
    simp only [Vault.flow] at *
    rw [Nat.mul_comm e]
    exact Nat.le_trans h1 h5
  exact Nat.le_of_mul_le_mul_right h6 hT

theorem seal_equity {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e : Nat) :
    (v.sealed e).equity + v.flow e Settled.pay = e + v.flow e Settled.priced := by
  have := seal_pay_le hv ht e
  simp only [Vault.sealed]
  omega

theorem seal_supply {v : Vault} (hv : Valid v) (e : Nat) :
    (v.sealed e).total + v.flow e Settled.burned = v.total + v.flow e Settled.minted := by
  have h1 := seal_burned_le v e
  have h3 := hv.shares
  rw [sumBy_add] at h3
  simp only [Vault.sealed]
  omega


/-- The rounding left with the vault: for each depositor what the cash priced was worth
less what the minted shares are worth, for each withdrawer what the burned shares were worth
less the cash paid, both in units of `1 / supply` atoms. -/
def Vault.dustIn (v : Vault) (e : Nat) : Nat :=
  v.flow e (fun s => s.priced * v.total - s.minted * e)

def Vault.dustOut (v : Vault) (e : Nat) : Nat :=
  v.flow e (fun s => s.burned * e - s.pay * v.total)

/-- Exact accounting of the rounding: the vault's equity after the seal, valued in
shares-before-the-seal units, is its new supply valued at the sealed price plus the dust, and
nothing else. Whatever the holders lost to rounding is exactly what the vault gained. -/
theorem seal_dust_identity {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e : Nat) :
    (v.sealed e).equity * v.total = (v.sealed e).total * e + v.dustIn e + v.dustOut e := by
  have hw := pricing_wf ht e
  have a1 : sumOver v.ids (fun i => (settle (v.pricing e) (v.hold i)).priced * v.total)
      = sumOver v.ids (fun i =>
          ((settle (v.pricing e) (v.hold i)).priced * v.total
            - (settle (v.pricing e) (v.hold i)).minted * e)
          + (settle (v.pricing e) (v.hold i)).minted * e) :=
    sumOver_congr (fun i _ => by
      have : (settle (v.pricing e) (v.hold i)).minted * e
          ≤ (settle (v.pricing e) (v.hold i)).priced * v.total :=
        settle_mint_le (v.pricing e) (v.hold i)
      omega)
  have a2 : sumOver v.ids (fun i => (settle (v.pricing e) (v.hold i)).burned * e)
      = sumOver v.ids (fun i =>
          ((settle (v.pricing e) (v.hold i)).burned * e
            - (settle (v.pricing e) (v.hold i)).pay * v.total)
          + (settle (v.pricing e) (v.hold i)).pay * v.total) :=
    sumOver_congr (fun i _ => by
      have : (settle (v.pricing e) (v.hold i)).pay * v.total
          ≤ (settle (v.pricing e) (v.hold i)).burned * e :=
        settle_pay_le (v.pricing e) (v.hold i)
      omega)
  rw [sumOver_add, sumOver_mul_right, sumOver_mul_right] at a1 a2
  have hE := seal_equity hv ht e
  have hS := seal_supply hv e
  have m1 := congrArg (· * v.total) hE
  have m2 := congrArg (· * e) hS
  simp only [Nat.add_mul] at m1 m2
  have c := Nat.mul_comm e v.total
  unfold Vault.dustIn Vault.dustOut
  simp only [Vault.flow] at *
  omega

/-- The price per share never falls at a seal: rounding goes to the vault, never out of it. -/
theorem seal_price_not_lower {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e : Nat) :
    (v.sealed e).total * e ≤ (v.sealed e).equity * v.total := by
  have := seal_dust_identity hv ht e
  omega


theorem sumOver_const (l : List Nat) (c : Nat) : sumOver l (fun _ => c) = l.length * c := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons j l ih => simp only [sumOver_cons, ih, List.length_cons, Nat.add_mul]; omega

/-- Per holder, for any holder of a vault that can seal: the shares minted are worth at most
the cash priced, the cash paid is at most the shares burned are worth, and each loses less
than one share (deposit) or one atom (withdrawal) to rounding. -/
theorem seal_holder_rounding {v : Vault} (ht : v.total ≠ 0) (e : Nat) (i : Nat) :
    (settle (v.pricing e) (v.hold i)).minted * e
        ≤ (settle (v.pricing e) (v.hold i)).priced * v.total ∧
    (0 < e → (settle (v.pricing e) (v.hold i)).priced * v.total
        < (settle (v.pricing e) (v.hold i)).minted * e + e) ∧
    (settle (v.pricing e) (v.hold i)).pay * v.total
        ≤ (settle (v.pricing e) (v.hold i)).burned * e ∧
    (settle (v.pricing e) (v.hold i)).burned * e
        < (settle (v.pricing e) (v.hold i)).pay * v.total + v.total :=
  ⟨settle_mint_le _ _, fun he => settle_mint_dust _ _ he, settle_pay_le _ _,
    settle_pay_dust _ _ (Nat.pos_of_ne_zero ht)⟩

/-- The whole epoch's rounding is bounded by the number of holders: less than one share per
depositor and less than one atom per withdrawer (in units of `1 / supply`). -/
theorem seal_dust_bound {v : Vault} (ht : v.total ≠ 0) (e : Nat) (he : 0 < e) :
    v.dustIn e ≤ v.ids.length * e ∧ v.dustOut e ≤ v.ids.length * v.total := by
  constructor
  · unfold Vault.dustIn Vault.flow
    rw [← sumOver_const v.ids e]
    refine sumOver_mono (fun i _ => ?_)
    have : (settle (v.pricing e) (v.hold i)).priced * v.total
        < (settle (v.pricing e) (v.hold i)).minted * e + e := settle_mint_dust _ _ he
    dsimp only
    omega
  · unfold Vault.dustOut Vault.flow
    rw [← sumOver_const v.ids v.total]
    refine sumOver_mono (fun i _ => ?_)
    have : (settle (v.pricing e) (v.hold i)).burned * e
        < (settle (v.pricing e) (v.hold i)).pay * v.total + v.total :=
      settle_pay_dust _ _ (Nat.pos_of_ne_zero ht)
    dsimp only
    omega

/-! ## (9) caps -/

/-- A seal that prices any deposit leaves the equity within the total cap; one that prices
none leaves it at most the equity it was given (trading gains are the venue's, not the
vault's to refuse). -/
theorem seal_cap_total {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e : Nat) :
    (0 < v.flow e Settled.priced → (v.sealed e).equity ≤ v.capTotal) ∧
    (v.flow e Settled.priced = 0 → (v.sealed e).equity ≤ e) := by
  have hE := seal_equity hv ht e
  have hc := seal_cash_split v e hv
  constructor
  · intro hp
    have hg : (v.pricing e).gate = true := by
      cases hgate : (v.pricing e).gate
      · have hz : v.flow e Settled.priced = 0 := by
          refine sumOver_zero (fun i _ => ?_)
          rcases settle_priced_cases (v.pricing e) (v.hold i) with ⟨_, _, h3⟩ | ⟨h1, _, _⟩
          · exact h3
          · rcases settle_mint_cases (v.pricing e) (v.hold i) with h0 | ⟨_, hg, _⟩
            · exact absurd h0 h1
            · rw [hgate] at hg; exact absurd hg (by decide)
        omega
      · rfl
    have := (pricing_gate v e).mp hg
    omega
  · intro hp
    omega

/-- A holder whose deposit was priced ends the epoch, at the sealed price, within the
holder cap. -/
theorem seal_cap_holder {v : Vault} (e i : Nat) (hm : 0 < (settle (v.pricing e) (v.hold i)).minted) :
    ((v.sealed e).hold i).shares * e ≤ v.capHolder * v.total := by
  rcases settle_mint_cases (v.pricing e) (v.hold i) with h0 | ⟨_, _, _, hc⟩
  · omega
  · have hb := settle_burned_le (v.pricing e) (v.hold i)
    have e1 : ((v.sealed e).hold i).shares
        = (v.hold i).shares + (settle (v.pricing e) (v.hold i)).minted
          + ((v.hold i).pwd - (settle (v.pricing e) (v.hold i)).burned) := rfl
    have : ((v.sealed e).hold i).shares ≤
        (v.hold i).shares + (v.hold i).pwd + (settle (v.pricing e) (v.hold i)).minted := by omega
    exact Nat.le_trans (Nat.mul_le_mul_right e this) hc


/-! ## (5) the first-depositor attack -/

theorem mint_positive_iff {d T e : Nat} (he : 0 < e) : 1 ≤ d * T / e ↔ e ≤ d * T := by
  rw [Nat.le_div_iff_mul_le he]; omega

/-- A deposit that mints nothing is refunded in full and prices no cash: nobody's cash is
swallowed by rounding. -/
theorem seal_zero_mint_refunded (π : Pricing) (h : Holder)
    (hz : (settle π h).minted = 0) : (settle π h).refund = h.pdep ∧ (settle π h).priced = 0 := by
  rcases settle_priced_cases π h with ⟨_, h2, h3⟩ | ⟨h1, _, _⟩
  · exact ⟨h2, h3⟩
  · exact absurd hz h1

/-- The exact bound. With the locked minimum in place a deposit of at least the minimum
deposit mints at least one share whenever the sealed equity is at most the minimum deposit
times the locked shares (the supply is never below the locked shares, so this holds with
the supply as it is). Above that bound a lone locked supply can still mint zero, and the
deposit is then refunded (`seal_zero_mint_refunded`); `mint_bound_tight` shows the bound
cannot be raised. The holder cap is the only other reason a deposit is refunded. -/
theorem mintRaw_of_gate {π : Pricing} (h : Holder) (hg : π.gate = true) :
    mintRaw π h = h.pdep * π.T / π.e := by
  simp [mintRaw, hg]

theorem seal_mints_within_bound {v : Vault} (hv : Valid v) (e i : Nat)
    (hg : (v.pricing e).gate = true) (hd : v.minDep ≤ (v.hold i).pdep)
    (hb : e ≤ v.minDep * v.locked)
    (hcap : ((v.hold i).shares + (v.hold i).pwd + (v.hold i).pdep * v.total / e) * e
      ≤ v.capHolder * v.total) :
    1 ≤ (settle (v.pricing e) (v.hold i)).minted := by
  have he : 0 < e := ((pricing_gate v e).mp hg).1
  have hs := hv.shares
  have hl : v.locked ≤ v.total := by omega
  have h1 : e ≤ (v.hold i).pdep * v.total :=
    Nat.le_trans hb (Nat.le_trans (Nat.mul_le_mul_left _ hl) (Nat.mul_le_mul_right _ hd))
  have h3 : mintRaw (v.pricing e) (v.hold i) = (v.hold i).pdep * v.total / e :=
    mintRaw_of_gate _ hg
  have h2 : 1 ≤ mintRaw (v.pricing e) (v.hold i) := by
    rw [h3]
    exact (mint_positive_iff he).mpr h1
  have h4 : 1 ≤ mintRaw (v.pricing e) (v.hold i) ∧
      ((v.hold i).shares + (v.hold i).pwd + mintRaw (v.pricing e) (v.hold i)) * (v.pricing e).e
        ≤ (v.pricing e).capH * (v.pricing e).T := by
    refine ⟨h2, ?_⟩
    rw [h3]
    exact hcap
  have : (settle (v.pricing e) (v.hold i)).minted = mintRaw (v.pricing e) (v.hold i) := by
    simp only [settle, mintOf, h4, and_self, ite_true]
  rw [this]
  exact h2

/-- Rounding costs a depositor less than one share's worth, and within the bound that is
less than the minimum deposit in atoms: a donation or equity change of bounded size cannot
take more than that from any deposit. -/
theorem deposit_loss_le_mindep {v : Vault} (hv : Valid v) (e i : Nat) (he : 0 < e)
    (hb : e ≤ v.minDep * v.locked) :
    (settle (v.pricing e) (v.hold i)).priced * v.total
      < (settle (v.pricing e) (v.hold i)).minted * e + v.minDep * v.total := by
  have hs := hv.shares
  have hl : v.locked ≤ v.total := by omega
  have h1 := settle_mint_dust (v.pricing e) (v.hold i) he
  have h2 : e ≤ v.minDep * v.total := Nat.le_trans hb (Nat.mul_le_mul_left _ hl)
  have h1' : (settle (v.pricing e) (v.hold i)).priced * v.total
      < (settle (v.pricing e) (v.hold i)).minted * e + e := h1
  omega

/-- The bound is exact: one atom more equity than `minDep * locked`, with only the locked
shares outstanding, and a minimum deposit mints nothing. -/
theorem mint_bound_tight (minDep locked : Nat) :
    ¬ 1 ≤ minDep * locked / (minDep * locked + 1) := by
  intro h
  have := (mint_positive_iff (d := minDep) (T := locked) (Nat.succ_pos _)).mp h
  omega

/-! ## (4) order independence -/

theorem seal_holder_local (v : Vault) (e i : Nat) :
    (v.sealed e).hold i = (settle (v.pricing e) (v.hold i)).holder := rfl

/-- Sealing does not depend on the order the holders are listed in. -/
theorem seal_perm {v : Vault} {l : List Nat} (hp : v.ids.Perm l) (e : Nat) :
    ({ v with ids := l } : Vault).sealed e = { v.sealed e with ids := l } := by
  have h : ∀ f, sumOver l f = sumOver v.ids f := fun f => (sumOver_perm hp f).symm
  simp only [Vault.sealed, Vault.flow, Vault.pricing, h]

def Vault.Equiv (v w : Vault) : Prop := v.ids.Perm w.ids ∧ ({ v with ids := w.ids } : Vault) = w

theorem touch_swap (l : List Nat) {i j : Nat} (hij : i ≠ j) :
    (touch (touch l i) j).Perm (touch (touch l j) i) := by
  by_cases hi : i ∈ l <;> by_cases hj : j ∈ l
  · simp [touch, hi, hj]
  · simp [touch, hi, hj]
  · simp [touch, hi, hj]
  · simp [touch, hi, hj, hij, Ne.symm hij]
    exact List.Perm.swap _ _ _

theorem setH_comm (f : Nat → Holder) {i j : Nat} (hij : i ≠ j) (x y : Holder) :
    setH (setH f i x) j y = setH (setH f j y) i x := by
  funext k
  by_cases hk : k = i <;> by_cases hk' : k = j <;> simp [setH, hk, hk'] <;> omega

/-- Two deposit requests from different holders, each accepted in either order, give the
same vault in either order (up to the order of the holder list). Which requests are accepted
can still depend on the order when a cap binds; see `deposit_order_counterexample`. -/
def depositStep (v : Vault) (i a : Nat) : Vault :=
  { v.update i (fun h => { h with pdep := h.pdep + a }) with
      pendDep := v.pendDep + a, depIn := v.depIn + a }

theorem apply_deposit_eq (v : Vault) (i a : Nat)
    (h : (v.apply (.requestDeposit i a)).2 = .done) :
    (v.apply (.requestDeposit i a)).1 = depositStep v i a := by
  simp only [Vault.apply] at h ⊢
  (repeat' split) <;> simp_all [depositStep]

theorem setH_ne (f : Nat → Holder) {i j : Nat} (hij : j ≠ i) (x : Holder) :
    setH f j x i = f i := by simp [setH, Ne.symm hij]

theorem deposit_commute {v : Vault} {i j : Nat} (hij : i ≠ j) (a b : Nat)
    (h1 : (v.apply (.requestDeposit i a)).2 = .done)
    (h2 : ((v.apply (.requestDeposit i a)).1.apply (.requestDeposit j b)).2 = .done)
    (h3 : (v.apply (.requestDeposit j b)).2 = .done)
    (h4 : ((v.apply (.requestDeposit j b)).1.apply (.requestDeposit i a)).2 = .done) :
    Vault.Equiv ((v.apply (.requestDeposit i a)).1.apply (.requestDeposit j b)).1
      ((v.apply (.requestDeposit j b)).1.apply (.requestDeposit i a)).1 := by
  rw [apply_deposit_eq _ _ _ h2, apply_deposit_eq _ _ _ h1,
    apply_deposit_eq _ _ _ h4, apply_deposit_eq _ _ _ h3]
  refine ⟨touch_swap _ hij, ?_⟩
  simp only [depositStep, Vault.update, setH_ne _ hij, setH_ne _ (Ne.symm hij), setH_comm _ hij]
  simp only [Vault.mk.injEq, true_and, and_true]
  omega


/-! ## Zero and impaired equity -/

/-- With the gate shut (equity zero, below the floor, or the epoch's deposits past the total
cap) no deposit mints; every deposit is refunded in full. -/
theorem seal_gate_shut (π : Pricing) (h : Holder) (hg : π.gate = false) :
    (settle π h).minted = 0 ∧ (settle π h).refund = h.pdep ∧ (settle π h).priced = 0 := by
  rcases settle_priced_cases π h with ⟨h1, h2, h3⟩ | ⟨h1, _, _⟩
  · exact ⟨h1, h2, h3⟩
  · rcases settle_mint_cases π h with h0 | ⟨_, hg', _⟩
    · exact absurd h0 h1
    · rw [hg] at hg'; exact absurd hg' (by decide)

theorem pricing_gate_shut {v : Vault} {e : Nat} (h : e = 0 ∨ e < v.floor) :
    (v.pricing e).gate = false := by
  simp only [Vault.pricing, decide_eq_false_iff_not]
  omega

/-- At zero equity nothing is paid, nothing is burned, and every withdrawer gets the escrowed
shares back whole: an impaired vault never burns shares for no cash. -/
theorem seal_zero_equity (π : Pricing) (h : Holder) (hw : π.Wf) (he : π.e = 0) :
    (settle π h).pay = 0 ∧ (settle π h).burned = 0 ∧
      (settle π h).holder.shares = h.shares + h.pwd := by
  have hg : π.gate = false := by
    cases hgate : π.gate
    · rfl
    · have := hw.2 hgate; omega
  have hm := (seal_gate_shut π h hg).1
  have hp : payRaw π h = 0 := by simp [payRaw, he]
  have e1 : (settle π h).holder.shares
      = h.shares + (settle π h).minted + (h.pwd - (settle π h).burned) := rfl
  have hb : (settle π h).burned = 0 := by simp [settle, hp]
  have hy : (settle π h).pay = 0 := by simp [settle, hp]
  refine ⟨hy, hb, ?_⟩
  omega

theorem bootstrap_sets (v : Vault) (e l : Nat) (h : (v.apply (.bootstrap e l)).2 = .done) :
    (v.apply (.bootstrap e l)).1.total = l ∧ (v.apply (.bootstrap e l)).1.locked = l ∧ 0 < l := by
  simp only [Vault.apply] at h ⊢
  (repeat' split) <;> simp_all <;> omega

/-! ## Concrete runs and counterexamples -/

def Vault.run (v : Vault) : List Op → Vault
  | [] => v
  | op :: ops => (v.apply op).1.run ops

/-- A vault with an open door: total cap 100, holder cap 1000, minimum deposit 10, floor 1,
bootstrapped at equity 10 with 1000 locked shares. -/
def demoOpen : Vault :=
  (Vault.empty 100 1000 10 1).run [.bootstrap 10 1000, .setMode .open]

/-- What stronger statement is false: permuting requests can change which are accepted. With
a total cap that binds, whichever deposit arrives first is accepted and the other refused, so
the two orders end with different holders pending. Once the same set is accepted, the order
does not matter (`deposit_commute`). -/
theorem deposit_order_counterexample :
    ((demoOpen.run [.requestDeposit 1 60, .requestDeposit 2 60]).hold 1).pdep = 60 ∧
    ((demoOpen.run [.requestDeposit 1 60, .requestDeposit 2 60]).hold 2).pdep = 0 ∧
    ((demoOpen.run [.requestDeposit 2 60, .requestDeposit 1 60]).hold 1).pdep = 0 ∧
    ((demoOpen.run [.requestDeposit 2 60, .requestDeposit 1 60]).hold 2).pdep = 60 := by
  decide

def demoPrice : Vault :=
  (Vault.empty 100000000000 100000000000 1 1).run
    [.bootstrap 1000000 1000, .setMode .open, .requestDeposit 1 1999]

/-- Rounding is less than one share, not less than one atom: at 1000 atoms per share a
deposit of 1999 atoms mints one share, and the 999 atoms of rounding stay in the vault. -/
theorem dust_is_one_share :
    ((demoPrice.run [.sealEpoch 1000000]).hold 1).shares = 1 ∧
    (demoPrice.run [.sealEpoch 1000000]).equity = 1001999 := by
  decide

end NoirWire.Vault
