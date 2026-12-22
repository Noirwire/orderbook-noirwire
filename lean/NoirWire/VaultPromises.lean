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
  | sealEpoch e c => exact hv.sealEpoch e c
  | claim i => exact hv.claim i
  | limits a b m f => exact hv.limits a b m f

theorem Reachable.valid {v : Vault} (h : Reachable v) : Valid v := by
  induction h with
  | empty a b c d m => exact Valid.empty a b c d m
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

theorem pricing_price (v : Vault) (e c : Nat) :
    (v.pricing e c).T = v.total ∧ (v.pricing e c).e = e :=
  ⟨rfl, rfl⟩

/-- Two vaults with the same supply and holder cap, the same deposit gate and the same
withdrawal gate price an epoch the same whatever else is pending in them. -/
theorem pricing_congr {v w : Vault} (e c : Nat) (hT : v.total = w.total)
    (hc : v.capHolder = w.capHolder) (hg : (v.pricing e c).gate = (w.pricing e c).gate)
    (hw : (v.pricing e c).wgate = (w.pricing e c).wgate) :
    v.pricing e c = w.pricing e c := by
  have h1 : v.pricing e c = ⟨v.total, e, (v.pricing e c).gate, (v.pricing e c).wgate,
      v.capHolder⟩ := rfl
  have h2 : w.pricing e c = ⟨w.total, e, (w.pricing e c).gate, (w.pricing e c).wgate,
      w.capHolder⟩ := rfl
  rw [h1, h2, hT, hc, hg, hw]

/-- Requests, cancels, claims and admin steps never move the supply or the equity, so cash
that is only pending cannot move a price. -/
theorem apply_price_keep (v : Vault) (op : Op) (h1 : ∀ e c, op ≠ .sealEpoch e c)
    (h2 : ∀ e l, op ≠ .bootstrap e l) :
    (v.apply op).1.total = v.total ∧ (v.apply op).1.equity = v.equity := by
  cases op with
  | bootstrap e l => exact absurd rfl (h2 e l)
  | sealEpoch e c => exact absurd rfl (h1 e c)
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

theorem seal_cash_split (v : Vault) (e c : Nat) (h : Valid v) :
    v.flow e c Settled.refund + v.flow e c Settled.priced = v.pendDep := by
  rw [seal_sum_cash, h.pend]

/-- Payouts never exceed the equity the epoch was priced at; the cash requested in the
same epoch is not available to pay withdrawals. -/
theorem seal_pay_le {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c : Nat) :
    v.flow e c Settled.pay ≤ e := by
  have hw := pricing_wf ht e c
  have hT : 0 < v.total := hw.1
  have h1 : sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).pay * v.total)
      ≤ sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).burned * e) :=
    sumOver_mono (fun i _ => settle_pay_le (v.pricing e c) (v.hold i))
  rw [sumOver_mul_right, sumOver_mul_right] at h1
  have h2 := seal_burned_le v e c
  have h3 := hv.shares
  rw [sumBy_add] at h3
  have h4 : v.flow e c Settled.burned ≤ v.total := by omega
  have h5 : v.flow e c Settled.burned * e ≤ v.total * e := Nat.mul_le_mul_right e h4
  have h6 : v.flow e c Settled.pay * v.total ≤ e * v.total := by
    simp only [Vault.flow] at *
    rw [Nat.mul_comm e]
    exact Nat.le_trans h1 h5
  exact Nat.le_of_mul_le_mul_right h6 hT

/-- Cash paid at a seal never exceeds the cash the seal was given: when the withdrawal gate
is shut nothing is paid, and when it is open the sum of the rounded-down payouts is at most
the rounded-down sum, which the gate keeps within the cash. -/
theorem seal_pay_le_cash {v : Vault} (ht : v.total ≠ 0) (e c : Nat) :
    v.flow e c Settled.pay ≤ c := by
  have hT : 0 < v.total := Nat.pos_of_ne_zero ht
  cases hw : (v.pricing e c).wgate
  · have : v.flow e c Settled.pay = 0 :=
      sumOver_zero (fun i _ => (settle_wgate_shut _ _ hw).1)
    omega
  · have hle : v.sumBy Holder.pwd * e / v.total ≤ c := (pricing_wgate v e c).mp hw
    have h1 : sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).pay * v.total)
        ≤ sumOver v.ids (fun i => (v.hold i).pwd * e) :=
      sumOver_mono (fun i _ => by
        rw [settle_pay_eq]
        unfold payRaw
        simp only [hw, ite_true]
        exact Nat.div_mul_le_self _ _)
    rw [sumOver_mul_right] at h1
    rw [sumOver_mul_right] at h1
    have h2 : v.flow e c Settled.pay ≤ v.sumBy Holder.pwd * e / v.total :=
      (Nat.le_div_iff_mul_le hT).mpr h1
    omega

theorem seal_equity {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c : Nat) :
    (v.sealed e c).equity + v.flow e c Settled.pay = e + v.flow e c Settled.priced := by
  have := seal_pay_le hv ht e c
  simp only [Vault.sealed]
  omega

theorem seal_supply {v : Vault} (hv : Valid v) (e c : Nat) :
    (v.sealed e c).total + v.flow e c Settled.burned = v.total + v.flow e c Settled.minted := by
  have h1 := seal_burned_le v e c
  have h3 := hv.shares
  rw [sumBy_add] at h3
  simp only [Vault.sealed]
  omega


/-- The rounding left with the vault: for each depositor what the cash priced was worth
less what the minted shares are worth, for each withdrawer what the burned shares were worth
less the cash paid, both in units of `1 / supply` atoms. -/
def Vault.dustIn (v : Vault) (e c : Nat) : Nat :=
  v.flow e c (fun s => s.priced * v.total - s.minted * e)

def Vault.dustOut (v : Vault) (e c : Nat) : Nat :=
  v.flow e c (fun s => s.burned * e - s.pay * v.total)

/-- Exact accounting of the rounding: the vault's equity after the seal, valued in
shares-before-the-seal units, is its new supply valued at the sealed price plus the dust, and
nothing else. Whatever the holders lost to rounding is exactly what the vault gained. -/
theorem seal_dust_identity {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c : Nat) :
    (v.sealed e c).equity * v.total
      = (v.sealed e c).total * e + v.dustIn e c + v.dustOut e c := by
  have hw := pricing_wf ht e c
  have a1 : sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).priced * v.total)
      = sumOver v.ids (fun i =>
          ((settle (v.pricing e c) (v.hold i)).priced * v.total
            - (settle (v.pricing e c) (v.hold i)).minted * e)
          + (settle (v.pricing e c) (v.hold i)).minted * e) :=
    sumOver_congr (fun i _ => by
      have : (settle (v.pricing e c) (v.hold i)).minted * e
          ≤ (settle (v.pricing e c) (v.hold i)).priced * v.total :=
        settle_mint_le (v.pricing e c) (v.hold i)
      omega)
  have a2 : sumOver v.ids (fun i => (settle (v.pricing e c) (v.hold i)).burned * e)
      = sumOver v.ids (fun i =>
          ((settle (v.pricing e c) (v.hold i)).burned * e
            - (settle (v.pricing e c) (v.hold i)).pay * v.total)
          + (settle (v.pricing e c) (v.hold i)).pay * v.total) :=
    sumOver_congr (fun i _ => by
      have : (settle (v.pricing e c) (v.hold i)).pay * v.total
          ≤ (settle (v.pricing e c) (v.hold i)).burned * e :=
        settle_pay_le (v.pricing e c) (v.hold i)
      omega)
  rw [sumOver_add, sumOver_mul_right, sumOver_mul_right] at a1 a2
  have hE := seal_equity hv ht e c
  have hS := seal_supply hv e c
  have m1 := congrArg (· * v.total) hE
  have m2 := congrArg (· * e) hS
  simp only [Nat.add_mul] at m1 m2
  have c' := Nat.mul_comm e v.total
  unfold Vault.dustIn Vault.dustOut
  simp only [Vault.flow] at *
  omega

/-- The price per share never falls at a seal: rounding goes to the vault, never out of it. -/
theorem seal_price_not_lower {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c : Nat) :
    (v.sealed e c).total * e ≤ (v.sealed e c).equity * v.total := by
  have := seal_dust_identity hv ht e c
  omega


theorem sumOver_const (l : List Nat) (c : Nat) : sumOver l (fun _ => c) = l.length * c := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons j l ih => simp only [sumOver_cons, ih, List.length_cons, Nat.add_mul]; omega

/-- Per holder, for any holder of a vault that can seal: the shares minted are worth at most
the cash priced, the cash paid is at most the shares burned are worth, and each loses less
than one share (deposit) or one atom (withdrawal) to rounding. -/
theorem seal_holder_rounding {v : Vault} (ht : v.total ≠ 0) (e c : Nat) (i : Nat) :
    (settle (v.pricing e c) (v.hold i)).minted * e
        ≤ (settle (v.pricing e c) (v.hold i)).priced * v.total ∧
    (0 < e → (settle (v.pricing e c) (v.hold i)).priced * v.total
        < (settle (v.pricing e c) (v.hold i)).minted * e + e) ∧
    (settle (v.pricing e c) (v.hold i)).pay * v.total
        ≤ (settle (v.pricing e c) (v.hold i)).burned * e ∧
    (settle (v.pricing e c) (v.hold i)).burned * e
        < (settle (v.pricing e c) (v.hold i)).pay * v.total + v.total :=
  ⟨settle_mint_le _ _, fun he => settle_mint_dust _ _ he, settle_pay_le _ _,
    settle_pay_dust _ _ (Nat.pos_of_ne_zero ht)⟩

/-- The whole epoch's rounding is bounded by the number of holders: less than one share per
depositor and less than one atom per withdrawer (in units of `1 / supply`). -/
theorem seal_dust_bound {v : Vault} (ht : v.total ≠ 0) (e c : Nat) (he : 0 < e) :
    v.dustIn e c ≤ v.ids.length * e ∧ v.dustOut e c ≤ v.ids.length * v.total := by
  constructor
  · unfold Vault.dustIn Vault.flow
    rw [← sumOver_const v.ids e]
    refine sumOver_mono (fun i _ => ?_)
    have : (settle (v.pricing e c) (v.hold i)).priced * v.total
        < (settle (v.pricing e c) (v.hold i)).minted * e + e := settle_mint_dust _ _ he
    dsimp only
    omega
  · unfold Vault.dustOut Vault.flow
    rw [← sumOver_const v.ids v.total]
    refine sumOver_mono (fun i _ => ?_)
    have : (settle (v.pricing e c) (v.hold i)).burned * e
        < (settle (v.pricing e c) (v.hold i)).pay * v.total + v.total :=
      settle_pay_dust _ _ (Nat.pos_of_ne_zero ht)
    dsimp only
    omega

/-! ## (9) caps -/

/-- A seal that prices any deposit leaves the equity within the total cap; one that prices
none leaves it at most the equity it was given (trading gains are the venue's, not the
vault's to refuse). -/
theorem seal_cap_total {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c : Nat) :
    (0 < v.flow e c Settled.priced → (v.sealed e c).equity ≤ v.capTotal) ∧
    (v.flow e c Settled.priced = 0 → (v.sealed e c).equity ≤ e) := by
  have hE := seal_equity hv ht e c
  have hc := seal_cash_split v e c hv
  constructor
  · intro hp
    have hg : (v.pricing e c).gate = true := by
      cases hgate : (v.pricing e c).gate
      · have hz : v.flow e c Settled.priced = 0 := by
          refine sumOver_zero (fun i _ => ?_)
          rcases settle_priced_cases (v.pricing e c) (v.hold i) with ⟨_, _, h3⟩ | ⟨h1, _, _⟩
          · exact h3
          · rcases settle_mint_cases (v.pricing e c) (v.hold i) with h0 | ⟨_, hg, _⟩
            · exact absurd h0 h1
            · rw [hgate] at hg; exact absurd hg (by decide)
        omega
      · rfl
    obtain ⟨_, _, h3, _, _⟩ := (pricing_gate v e c).mp hg
    omega
  · intro hp
    omega

/-- A holder whose deposit was priced ends the epoch, at the sealed price, within the
holder cap. -/
theorem seal_cap_holder {v : Vault} (e c i : Nat)
    (hm : 0 < (settle (v.pricing e c) (v.hold i)).minted) :
    ((v.sealed e c).hold i).shares * e ≤ v.capHolder * v.total := by
  rcases settle_mint_cases (v.pricing e c) (v.hold i) with h0 | ⟨_, _, _, hc⟩
  · omega
  · have hb := settle_burned_le (v.pricing e c) (v.hold i)
    have e1 : ((v.sealed e c).hold i).shares
        = (v.hold i).shares + (settle (v.pricing e c) (v.hold i)).minted
          + ((v.hold i).pwd - (settle (v.pricing e c) (v.hold i)).burned) := rfl
    have : ((v.sealed e c).hold i).shares ≤
        (v.hold i).shares + (v.hold i).pwd + (settle (v.pricing e c) (v.hold i)).minted := by
      omega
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

theorem seal_mints_within_bound {v : Vault} (hv : Valid v) (e c i : Nat)
    (hg : (v.pricing e c).gate = true) (hd : v.minDep ≤ (v.hold i).pdep)
    (hb : e ≤ v.minDep * v.locked)
    (hcap : ((v.hold i).shares + (v.hold i).pwd + (v.hold i).pdep * v.total / e) * e
      ≤ v.capHolder * v.total) :
    1 ≤ (settle (v.pricing e c) (v.hold i)).minted := by
  have he : 0 < e := ((pricing_gate v e c).mp hg).1
  have hs := hv.shares
  have hl : v.locked ≤ v.total := by omega
  have h1 : e ≤ (v.hold i).pdep * v.total :=
    Nat.le_trans hb (Nat.le_trans (Nat.mul_le_mul_left _ hl) (Nat.mul_le_mul_right _ hd))
  have h3 : mintRaw (v.pricing e c) (v.hold i) = (v.hold i).pdep * v.total / e :=
    mintRaw_of_gate _ hg
  have h2 : 1 ≤ mintRaw (v.pricing e c) (v.hold i) := by
    rw [h3]
    exact (mint_positive_iff he).mpr h1
  have h4 : 1 ≤ mintRaw (v.pricing e c) (v.hold i) ∧
      ((v.hold i).shares + (v.hold i).pwd + mintRaw (v.pricing e c) (v.hold i))
          * (v.pricing e c).e
        ≤ (v.pricing e c).capH * (v.pricing e c).T := by
    refine ⟨h2, ?_⟩
    rw [h3]
    exact hcap
  have : (settle (v.pricing e c) (v.hold i)).minted = mintRaw (v.pricing e c) (v.hold i) := by
    simp only [settle, mintOf, h4, and_self, ite_true]
  rw [this]
  exact h2

/-- Rounding costs a depositor less than one share's worth, and within the bound that is
less than the minimum deposit in atoms: a donation or equity change of bounded size cannot
take more than that from any deposit. -/
theorem deposit_loss_le_mindep {v : Vault} (hv : Valid v) (e c i : Nat) (he : 0 < e)
    (hb : e ≤ v.minDep * v.locked) :
    (settle (v.pricing e c) (v.hold i)).priced * v.total
      < (settle (v.pricing e c) (v.hold i)).minted * e + v.minDep * v.total := by
  have hs := hv.shares
  have hl : v.locked ≤ v.total := by omega
  have h1 := settle_mint_dust (v.pricing e c) (v.hold i) he
  have h2 : e ≤ v.minDep * v.total := Nat.le_trans hb (Nat.mul_le_mul_left _ hl)
  have h1' : (settle (v.pricing e c) (v.hold i)).priced * v.total
      < (settle (v.pricing e c) (v.hold i)).minted * e + e := h1
  omega

/-- The bound is exact: one atom more equity than `minDep * locked`, with only the locked
shares outstanding, and a minimum deposit mints nothing. -/
theorem mint_bound_tight (minDep locked : Nat) :
    ¬ 1 ≤ minDep * locked / (minDep * locked + 1) := by
  intro h
  have := (mint_positive_iff (d := minDep) (T := locked) (Nat.succ_pos _)).mp h
  omega

/-! ## (4) order independence -/

theorem seal_holder_local (v : Vault) (e c i : Nat) :
    (v.sealed e c).hold i = (settle (v.pricing e c) (v.hold i)).holder := rfl

/-- Sealing does not depend on the order the holders are listed in. -/
theorem seal_perm {v : Vault} {l : List Nat} (hp : v.ids.Perm l) (e c : Nat) :
    ({ v with ids := l } : Vault).sealed e c = { v.sealed e c with ids := l } := by
  have h : ∀ f, sumOver l f = sumOver v.ids f := fun f => (sumOver_perm hp f).symm
  simp only [Vault.sealed, Vault.flow, Vault.pricing, Vault.sumBy, h]
  rfl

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

theorem pricing_gate_shut {v : Vault} {e c : Nat} (h : e = 0 ∨ e < v.floor) :
    (v.pricing e c).gate = false := by
  simp only [Vault.pricing, decide_eq_false_iff_not]
  intro hh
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

/-- The seal of the demos is given more cash than any equity, so no withdrawal is held. -/
def plentyCash : Nat := 1000000000000000000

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
    ((demoPrice.run [.sealEpoch 1000000 plentyCash]).hold 1).shares = 1 ∧
    (demoPrice.run [.sealEpoch 1000000 plentyCash]).equity = 1001999 := by
  decide

/-! ## Withdrawals held for lack of cash (the seal's cash check) -/

/-- Deposits are priced the same whether or not the withdrawal gate is open. -/
theorem settle_minted_wgate_indep (π : Pricing) (h : Holder) (b : Bool) :
    (settle { π with wgate := b } h).minted = (settle π h).minted := rfl

/-- A holder with nothing pending to deposit mints nothing and is refunded nothing. -/
theorem settle_no_deposit (π : Pricing) (h : Holder) (hd : h.pdep = 0) :
    (settle π h).minted = 0 ∧ (settle π h).refund = 0 := by
  have hr : mintRaw π h = 0 := by simp [mintRaw, hd]
  simp [settle, mintOf, hr, hd]

/-- With the withdrawal gate shut (the epoch's withdrawals, priced together, exceed the cash
given to the seal) nothing is burned, nothing is paid, and every holder's escrowed shares go
back to free shares; deposits are priced as usual. -/
theorem seal_wgate_shut {v : Vault} (e c : Nat) (hw : (v.pricing e c).wgate = false) :
    v.flow e c Settled.burned = 0 ∧ v.flow e c Settled.pay = 0 ∧
    ∀ i, ((v.sealed e c).hold i).shares
        = (v.hold i).shares + (settle (v.pricing e c) (v.hold i)).minted + (v.hold i).pwd ∧
      ((v.sealed e c).hold i).claim
        = (v.hold i).claim + (settle (v.pricing e c) (v.hold i)).refund := by
  refine ⟨sumOver_zero (fun i _ => (settle_wgate_shut _ _ hw).2.1),
    sumOver_zero (fun i _ => (settle_wgate_shut _ _ hw).1), fun i => ?_⟩
  exact ⟨(settle_wgate_shut _ _ hw).2.2.1, (settle_wgate_shut _ _ hw).2.2.2⟩

/-- A withdrawal returned at the seal leaves the holder's shares exactly as before the
request: a holder with no deposit pending who requested a withdrawal (accepted) and whose
epoch was sealed with the withdrawal gate shut ends with the free plus escrowed shares it
had before the request, and the same claim. -/
theorem withdraw_returned {v v1 : Vault} (i a e c : Nat)
    (h : v.apply (.requestWithdraw i a) = (v1, .done))
    (hw : (v1.pricing e c).wgate = false) (hd : (v.hold i).pdep = 0) :
    ((v1.sealed e c).hold i).shares = (v.hold i).shares + (v.hold i).pwd ∧
    ((v1.sealed e c).hold i).claim = (v.hold i).claim := by
  simp only [Vault.apply] at h
  split at h
  · simp at h
  · split at h
    · simp at h
    · rename_i _ hs
      simp only [Prod.mk.injEq, and_true] at h
      subst h
      have f1 : ((v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })).hold i).shares
          = (v.hold i).shares - a := by simp [Vault.update, setH]
      have f2 : ((v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })).hold i).pwd
          = (v.hold i).pwd + a := by simp [Vault.update, setH]
      have f3 : ((v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })).hold i).pdep
          = 0 := by simpa [Vault.update, setH] using hd
      have f4 : ((v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })).hold i).claim
          = (v.hold i).claim := by simp [Vault.update, setH]
      have hh := (seal_wgate_shut (v := v.update i
        (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })) e c hw).2.2 i
      have hnd := settle_no_deposit
        ((v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a })).pricing e c)
        _ f3
      have hs' : ¬ (v.hold i).shares < a := hs
      constructor
      · omega
      · omega

/-- The supply never passes the ceiling. -/
theorem apply_shareMax (v : Vault) (op : Op) : (v.apply op).1.shareMax = v.shareMax := by
  cases op <;> simp only [Vault.apply, Vault.update, Vault.sealed] <;> (repeat' split) <;>
    simp_all

theorem reachable_total_le_max {v : Vault} (h : Reachable v) : v.total ≤ v.shareMax :=
  h.valid.supply

/-- A seal that would take the supply past the ceiling (supply already past it, or pending
deposits worth more shares than the room left) prices no deposit: every pending deposit is
refunded in full and no share is minted. -/
theorem seal_over_max_refunds {v : Vault} (hv : Valid v) (e c : Nat)
    (hover : v.shareMax < v.total ∨ (v.shareMax - v.total) * e < v.pendDep * v.total) :
    v.flow e c Settled.minted = 0 ∧ v.flow e c Settled.priced = 0 ∧
      v.flow e c Settled.refund = v.pendDep := by
  have hg : (v.pricing e c).gate = false := by
    simp only [Vault.pricing, decide_eq_false_iff_not]
    intro hh
    omega
  refine ⟨sumOver_zero (fun i _ => (seal_gate_shut _ _ hg).1),
    sumOver_zero (fun i _ => (seal_gate_shut _ _ hg).2.2), ?_⟩
  have h := seal_cash_split v e c hv
  have hz : v.flow e c Settled.priced = 0 :=
    sumOver_zero (fun i _ => (seal_gate_shut _ _ hg).2.2)
  omega

/-! ## Limits between epochs -/

/-- A limits change is always accepted and touches no holder, the supply, the equity, the
pending cash or the ledger: every holder's shares and claim, and the share price, are as they
were. Only the caps, the minimum deposit and the floor change, and they act on later requests
and the next seal's gate. -/
theorem limits_keeps (v : Vault) (a b m f : Nat) :
    (v.apply (.limits a b m f)).2 = .done ∧
    (v.apply (.limits a b m f)).1.hold = v.hold ∧
    (v.apply (.limits a b m f)).1.ids = v.ids ∧
    (v.apply (.limits a b m f)).1.total = v.total ∧
    (v.apply (.limits a b m f)).1.locked = v.locked ∧
    (v.apply (.limits a b m f)).1.equity = v.equity ∧
    (v.apply (.limits a b m f)).1.pendDep = v.pendDep ∧
    (v.apply (.limits a b m f)).1.shareMax = v.shareMax ∧
    (v.apply (.limits a b m f)).1.epoch = v.epoch := by
  simp [Vault.apply]

/-- After a limits change, every holder's shares and claim and the share price
(`equity` per `total`) are unchanged, whatever the vault held, sealed or pending. -/
theorem limits_holders_unchanged (v : Vault) (a b m f i : Nat) :
    ((v.apply (.limits a b m f)).1.hold i).shares = (v.hold i).shares ∧
    ((v.apply (.limits a b m f)).1.hold i).claim = (v.hold i).claim ∧
    (v.apply (.limits a b m f)).1.equity = v.equity ∧
    (v.apply (.limits a b m f)).1.total = v.total := by
  simp [Vault.apply]

/-- A limits change right after a seal leaves every sealed record as the seal wrote it. -/
theorem limits_after_seal (v : Vault) (e c a b m f : Nat) :
    ((v.sealed e c).apply (.limits a b m f)).1.hold = (v.sealed e c).hold := by
  simp [Vault.apply]

/-! ## Conservation across every operation -/

/-- Whatever the operation, accepted or refused, the money identities hold afterwards: cash
in is cancelled plus refunded plus priced plus pending; cash owed plus collected is cancelled
plus refunded plus paid out; and the cash the vault holds for holders is what came in less
what was priced and collected plus what was paid. -/
theorem apply_conserves {v : Vault} (h : Reachable v) (op : Op) :
    (v.apply op).1.depIn = (v.apply op).1.cancelled + (v.apply op).1.refunded
        + (v.apply op).1.priced + (v.apply op).1.pendDep ∧
    (v.apply op).1.sumBy Holder.claim + (v.apply op).1.collected
        = (v.apply op).1.cancelled + (v.apply op).1.refunded + (v.apply op).1.paidOut ∧
    (v.apply op).1.pendDep + (v.apply op).1.sumBy Holder.claim + (v.apply op).1.priced
        + (v.apply op).1.collected = (v.apply op).1.depIn + (v.apply op).1.paidOut :=
  ⟨reachable_cash_in (h.step op), reachable_cash_out (h.step op), reachable_escrow (h.step op)⟩

end NoirWire.Vault
