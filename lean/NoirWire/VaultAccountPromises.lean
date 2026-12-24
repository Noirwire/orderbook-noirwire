import NoirWire.VaultAccountProofs

/-!
# The vault account: the promises

Money first (the escrow seat and the two seats together, after every operation and any
sequence), then the table, the close (what it pays and to whom, the cutoff), withdrawals, the
value of a share, and what a first depositor or a donor can gain. The arithmetic of a single
seal is proved in `VaultProofs.lean` and `VaultPromises.lean`; this file lifts it to the
account and adds what the account changes: the strike, the cash bound, the table and the
window.
-/

namespace NoirWire.VaultAccount

open NoirWire.Vault

/-! ## Money -/

/-- The escrow seat holds exactly the deposits still pending and the claims not yet collected:
never less (every claim can be paid) and never more. -/
theorem reachable_escrow_eq {a : Acct} (h : Reachable a) :
    a.escrow = (a.core.pendDep : Int) + a.core.sumBy Holder.claim := by
  have hi := h.inv
  have h1 := hi.escrow
  have h2 := hi.valid.cashIn
  have h3 := hi.valid.cashOut
  omega

/-- The two seats together hold exactly what bootstraps and deposits brought in, less what
holders collected, plus the vault seat's trading result. -/
theorem reachable_assets {a : Acct} (h : Reachable a) :
    a.seat + a.escrow = (a.boot : Int) + a.core.depIn - a.core.collected + a.pnl := by
  have hi := h.inv
  have h1 := hi.escrow
  have h2 := hi.seat
  omega

/-- No operation creates or destroys money: what the vault seat, the escrow seat and every
other seat hold together is the same after any operation, accepted or refused. -/
theorem apply_ledger (a : Acct) (op : Op) :
    (a.apply op).1.seat + (a.apply op).1.escrow + (a.apply op).1.world
      = a.seat + a.escrow + a.world := by
  cases op <;> simp only [Acct.apply] <;> (repeat' split) <;> (try simp only [Acct.tidy]) <;> omega

theorem run_ledger (a : Acct) (ops : List Op) :
    (a.run ops).seat + (a.run ops).escrow + (a.run ops).world = a.seat + a.escrow + a.world := by
  induction ops generalizing a with
  | nil => rfl
  | cons op ops ih => simp only [Acct.run]; rw [ih, apply_ledger]

/-- The trading result is the only way the two seats' total moves other than holders' cash
in and out: a sequence of operations without `trade` leaves the vault's result unchanged. -/
theorem apply_pnl (a : Acct) (op : Op) (h : ∀ d, op ≠ .trade d) : (a.apply op).1.pnl = a.pnl := by
  cases op with
  | trade d => exact absurd rfl (h d)
  | _ => simp only [Acct.apply] <;> (repeat' split) <;> (try simp only [Acct.tidy])

/-- The door never opens to everyone. -/
theorem reachable_door_shut {a : Acct} (h : Reachable a) : a.core.mode ≠ .open := h.inv.door

/-! ## The table -/

/-- A free entry holds nothing and carries no allow flag. -/
theorem reachable_free_entry {a : Acct} (h : Reachable a) (i : Nat) (hi : a.owner i = 0) :
    a.core.hold i = Holder.zero ∧ a.allowed i = false :=
  h.inv.free i hi

/-- No two entries share an owner. -/
theorem reachable_owner_unique {a : Acct} (h : Reachable a) (i j : Nat)
    (he : a.owner i = a.owner j) (hi : a.owner i ≠ 0) : i = j :=
  h.inv.unique i j he hi

/-- A deposit by an owner with no entry takes a free entry, which held nothing: a new owner
never inherits a previous owner's shares, requests or claims. -/
theorem deposit_fresh_entry {a : Acct} (h : Reachable a) {now o x : Nat} (hn : a.find o = none)
    (hd : (a.apply (.deposit now o x)).2 = .done) :
    a.idOf o < a.cap ∧ a.owner (a.idOf o) = 0 ∧ a.core.hold (a.idOf o) = Holder.zero := by
  have hi := h.inv
  have hcap : a.idOf o ≠ a.cap := by
    intro hc
    simp only [Acct.apply] at hd
    split at hd
    · simp at hd
    · split at hd
      · simp at hd
      · split at hd
        · simp at hd
        · simp at hd
  have ho : o ≠ 0 := by
    intro h0
    simp [Acct.apply, h0] at hd
  obtain ⟨hlt, hown⟩ := idOf_spec hcap
  rcases hown with hown | ⟨_, h0⟩
  · exact absurd hown (find_none hn ho _ hlt)
  · exact ⟨hlt, h0, (hi.free _ h0).1⟩

/-! ## The close -/

/-- What an accepted close is: the strike, then the share model's seal of the table at the
struck equity and cash, the net cash moved once between the two seats, and the next cutoff. -/
theorem close_ok {a : Acct} {now : Nat} {s : Option (Int × Int)} {mi bu re pr pa st : Nat}
    (h : (a.apply (.close now s)).2 = .closed mi bu re pr pa st) :
    a.core.total ≠ 0 ∧ a.cutoff ≤ now ∧ ∃ cash, a.strikeOf now s = .ok (st, cash) ∧
      mi = a.view.flow st cash Settled.minted ∧ bu = a.view.flow st cash Settled.burned ∧
      re = a.view.flow st cash Settled.refund ∧ pr = a.view.flow st cash Settled.priced ∧
      pa = a.view.flow st cash Settled.pay ∧
      (a.apply (.close now s)).1 =
        { a with core := a.view.sealed st cash, seat := a.seat + pr - pa,
                 escrow := a.escrow - pr + pa,
                 cutoff := nextCutoff a.cutoff a.epochLen now }.tidy := by
  by_cases ht : a.core.total = 0
  · simp [Acct.apply, ht] at h
  by_cases hc : now < a.cutoff
  · simp [Acct.apply, ht, hc] at h
  refine ⟨ht, by omega, ?_⟩
  cases hs : a.strikeOf now s with
  | error r => simp [Acct.apply, ht, hc, hs] at h
  | ok p =>
    obtain ⟨e, cash⟩ := p
    have hseal := seal_eq a.view e cash ht
    simp only [Acct.apply, ht, hc, hs, hseal, ↓reduceIte] at h ⊢
    simp only [Outcome.closed.injEq] at h
    obtain ⟨h1, h2, h3, h4, h5, h6⟩ := h
    subst h6
    exact ⟨cash, rfl, h1.symm, h2.symm, h3.symm, h4.symm, h5.symm, by rw [h4, h5]⟩

/-- The cash a close may pay is never below zero and never above the vault seat's
collateral, when that is positive. -/
theorem cashOf_le (room seat : Int) : (cashOf room seat : Int) ≤ max 0 seat := by
  unfold cashOf
  omega

/-- A close pays every holder at most its share: each holder's payout is at most its
withdrawn shares valued at the struck equity, the payouts together are at most the struck
equity, and at most the cash the strike allows, which is at most the vault seat's collateral.
The vault seat never ends a close below zero unless it started there, and then the close pays
nothing out of it. -/
theorem close_pays_within_share {a : Acct} (h : Reachable a) {now : Nat} {s : Option (Int × Int)}
    {mi bu re pr pa st : Nat} (hc : (a.apply (.close now s)).2 = .closed mi bu re pr pa st) :
    ∃ cash, a.strikeOf now s = .ok (st, cash) ∧
      (∀ i, (settle (a.view.pricing st cash) (a.core.hold i)).pay * a.core.total
        ≤ (settle (a.view.pricing st cash) (a.core.hold i)).burned * st) ∧
      pa ≤ st ∧ pa ≤ cash ∧ (cash : Int) ≤ max 0 a.seat ∧
      min a.seat 0 ≤ (a.apply (.close now s)).1.seat := by
  obtain ⟨ht, _, cash, hs, _, _, _, hpr, hpa, heq⟩ := close_ok hc
  have hv := view_valid h.inv.valid
  have hpe : pa ≤ st := by rw [hpa]; exact seal_pay_le hv ht st cash
  have hpc : pa ≤ cash := by rw [hpa]; exact seal_pay_le_cash ht st cash
  have hcash : (cash : Int) ≤ max 0 a.seat := by
    simp only [Acct.strikeOf] at hs
    split at hs
    · simp only [Except.ok.injEq, Prod.mk.injEq] at hs; omega
    · split at hs
      · split at hs
        · simp at hs
        · simp only [Except.ok.injEq, Prod.mk.injEq] at hs
          rw [← hs.2]; exact cashOf_le _ _
      · split at hs
        · simp at hs
        · simp only [Except.ok.injEq, Prod.mk.injEq] at hs; omega
  refine ⟨cash, hs, fun i => settle_pay_le _ _, hpe, hpc, hcash, ?_⟩
  · rw [heq]
    simp only [Acct.tidy]
    omega

/-- A close with nothing pending reads no mark: it strikes the stored equity whatever marks
are given, or none. -/
theorem close_empty_reads_no_mark (a : Acct) (now : Nat) (s s' : Option (Int × Int))
    (hd : a.core.pendDep = 0) (hw : a.core.sumBy Holder.pwd = 0) :
    a.apply (.close now s) = a.apply (.close now s') := by
  simp [Acct.apply, Acct.strikeOf, hd, hw]

/-- With requests pending and a mark that cannot be used, the close waits: before the grace
is over it is refused and changes nothing. -/
theorem close_stale_refused (a : Acct) (now : Nat) (ht : a.core.total ≠ 0) (hc : a.cutoff ≤ now)
    (hp : ¬(a.core.pendDep = 0 ∧ a.core.sumBy Holder.pwd = 0)) (hg : now < a.cutoff + a.grace) :
    a.apply (.close now none) = (a, .refused .stalePrice) := by
  have h1 : ¬ now < a.cutoff := by omega
  simp only [Acct.apply, Acct.strikeOf, ht, h1, hp, hg, ↓reduceIte]

/-- Once the grace is over, a close with an unusable mark strikes zero: every pending deposit
is refunded in full, no share is minted or burned and nothing is paid; every withdrawal is
returned as shares. -/
theorem close_impaired (a : Acct) (h : Reachable a) (now : Nat) (ht : a.core.total ≠ 0)
    (hc : a.cutoff ≤ now) (hp : ¬(a.core.pendDep = 0 ∧ a.core.sumBy Holder.pwd = 0))
    (hg : a.cutoff + a.grace ≤ now) :
    (a.apply (.close now none)).2 = .closed 0 0 a.core.pendDep 0 0 0 := by
  have hv := view_valid h.inv.valid
  have h1 : ¬ now < a.cutoff := by omega
  have h2 : ¬ now < a.cutoff + a.grace := by omega
  have hw := pricing_wf (v := a.view) ht 0 0
  have hz : ∀ i ∈ a.view.ids, (settle (a.view.pricing 0 0) (a.view.hold i)).minted = 0 :=
    fun i _ => (seal_gate_shut _ _ (pricing_gate_shut (Or.inl rfl))).1
  have hpz : ∀ i ∈ a.view.ids, (settle (a.view.pricing 0 0) (a.view.hold i)).priced = 0 :=
    fun i _ => (seal_gate_shut _ _ (pricing_gate_shut (Or.inl rfl))).2.2
  have hbz : ∀ i ∈ a.view.ids, (settle (a.view.pricing 0 0) (a.view.hold i)).burned = 0 :=
    fun i _ => (seal_zero_equity _ _ hw rfl).2.1
  have hyz : ∀ i ∈ a.view.ids, (settle (a.view.pricing 0 0) (a.view.hold i)).pay = 0 :=
    fun i _ => (seal_zero_equity _ _ hw rfl).1
  have fm : a.view.flow 0 0 Settled.minted = 0 := sumOver_zero hz
  have fp : a.view.flow 0 0 Settled.priced = 0 := sumOver_zero hpz
  have fb : a.view.flow 0 0 Settled.burned = 0 := sumOver_zero hbz
  have fy : a.view.flow 0 0 Settled.pay = 0 := sumOver_zero hyz
  have fr : a.view.flow 0 0 Settled.refund = a.core.pendDep := by
    have := seal_cash_split a.view 0 0 hv
    simp only [Acct.view] at this fp ⊢
    omega
  simp only [Acct.apply, Acct.strikeOf, ht, h1, hp, h2, ↓reduceIte, seal_eq a.view 0 0 ht]
  rw [fm, fb, fr, fp, fy]

/-- The cadence: a close is accepted only at or after the cutoff, moves the cutoff to the
first boundary strictly after the close on the same cadence, and that is at most one epoch
length away. The epoch counter moves by one. -/
theorem close_cutoff {a : Acct} (h : Reachable a) {now : Nat} {s : Option (Int × Int)}
    {mi bu re pr pa st : Nat} (hc : (a.apply (.close now s)).2 = .closed mi bu re pr pa st) :
    a.cutoff ≤ now ∧ now < (a.apply (.close now s)).1.cutoff ∧
      (a.apply (.close now s)).1.cutoff ≤ now + a.epochLen ∧
      (a.apply (.close now s)).1.cutoff % a.epochLen = a.cutoff % a.epochLen ∧
      (a.apply (.close now s)).1.core.epoch = a.core.epoch + 1 := by
  obtain ⟨_, hle, cash, _, _, _, _, _, _, heq⟩ := close_ok hc
  have hl := h.inv.len
  rw [heq]
  have hd := Nat.div_add_mod (now - a.cutoff) a.epochLen
  have hm := Nat.mod_lt (now - a.cutoff) (show a.epochLen > 0 by omega)
  refine ⟨hle, ?_, ?_, ?_, rfl⟩
  · show now < nextCutoff a.cutoff a.epochLen now
    simp only [nextCutoff, Nat.mul_add, Nat.mul_one]; omega
  · show nextCutoff a.cutoff a.epochLen now ≤ now + a.epochLen
    simp only [nextCutoff, Nat.mul_add, Nat.mul_one]; omega
  · show nextCutoff a.cutoff a.epochLen now % a.epochLen = a.cutoff % a.epochLen
    simp only [nextCutoff]
    rw [Nat.add_mod, Nat.mul_mod_right, Nat.add_zero, Nat.mod_mod]

/-- Requests are taken only before the cutoff. -/
theorem request_before_cutoff (a : Acct) (now o x : Nat) :
    ((a.apply (.deposit now o x)).2 = .done → now < a.cutoff) ∧
    ((a.apply (.cancel now o)).2 = .done → now < a.cutoff) ∧
    ((a.apply (.withdraw now o x)).2 = .done → now < a.cutoff) := by
  refine ⟨fun hd => ?_, fun hd => ?_, fun hd => ?_⟩ <;>
  · apply Classical.byContradiction
    intro hn
    have : a.cutoff ≤ now := by omega
    by_cases ho : o = 0 <;> simp [Acct.apply, this, ho] at hd

/-! ## Withdrawals -/

/-- The shares an owner holds: those of its entry, none without one. -/
def Acct.sharesOf (a : Acct) (o : Nat) : Nat := (a.core.hold (a.existingId o)).shares

/-- A withdrawal request larger than the owner's shares, or by an owner with no entry, is
refused and changes nothing. -/
theorem withdraw_oversized_refused (a : Acct) (now o x : Nat)
    (hx : a.sharesOf o < x) : ∃ r, a.apply (.withdraw now o x) = (a, .refused r) := by
  by_cases hc : a.cutoff ≤ now
  · exact ⟨.cutoff, by simp [Acct.apply, hc]⟩
  · have hx0 : x ≠ 0 := by intro h0; rw [h0] at hx; omega
    refine ⟨.core .insufficientShares, ?_⟩
    simp only [Acct.sharesOf] at hx
    simp only [Acct.apply, hc, ↓reduceIte, Vault.apply, hx0, Acct.view, hx]

/-- An owner with no entry has no shares. -/
theorem sharesOf_none {a : Acct} (h : Reachable a) {o : Nat} (hn : a.find o = none) :
    a.sharesOf o = 0 := by
  simp [Acct.sharesOf, existingId_none hn, h.inv.hold_cap, Holder.zero]

/-- An accepted withdrawal moves the shares asked for, at most the owner's, from held to
withdrawing: the owner's shares plus pending withdrawal and the supply are unchanged. -/
theorem withdraw_moves_shares {a : Acct} {now o x : Nat}
    (hd : (a.apply (.withdraw now o x)).2 = .done) :
    1 ≤ x ∧ x ≤ a.sharesOf o ∧
      ((a.apply (.withdraw now o x)).1.core.hold (a.existingId o)).shares + x = a.sharesOf o ∧
      ((a.apply (.withdraw now o x)).1.core.hold (a.existingId o)).pwd
        = (a.core.hold (a.existingId o)).pwd + x ∧
      (a.apply (.withdraw now o x)).1.core.total = a.core.total := by
  have hc : ¬ a.cutoff ≤ now := by
    intro hc; simp [Acct.apply, hc] at hd
  rcases withdraw_cases a.view (a.existingId o) x with ⟨r, hr⟩ | ⟨h1, h2, hr⟩
  · simp [Acct.apply, hc, hr] at hd
  · simp only [Acct.apply, hc, ↓reduceIte, hr, Acct.tidy, withdrawStep, Vault.update, setH,
      Acct.sharesOf]
    simp only [Acct.view] at h2
    refine ⟨h1, h2, ?_, rfl, rfl⟩
    simp only [Acct.view]
    omega

/-! ## The value of a share -/

/-- One holder's deposit or withdrawal, struck at the epoch price `e / T`, never lowers the
price of a share: if a supply `N` is worth `E` with `E / N` at least the struck price, it still
is after adding that holder's minted shares and priced cash and taking out its burned shares
and payout. Rounding is against the caller, so this holds for each holder alone, in any order,
and not only for the epoch as a whole. -/
theorem settle_keeps_price (π : Pricing) (h : Holder) {N E : Nat} (hp : N * π.e ≤ E * π.T) :
    (N + (settle π h).minted) * π.e + (settle π h).pay * π.T
      ≤ (E + (settle π h).priced) * π.T + (settle π h).burned * π.e := by
  have h1 := settle_mint_le π h
  have h2 := settle_pay_le π h
  rw [Nat.add_mul, Nat.add_mul]
  omega

/-- After an accepted close, a share is worth at least the struck price: the new supply
valued at the struck equity per old share is at most the new equity. -/
theorem close_price_not_lower {a : Acct} (h : Reachable a) {now : Nat} {s : Option (Int × Int)}
    {mi bu re pr pa st : Nat} (hc : (a.apply (.close now s)).2 = .closed mi bu re pr pa st) :
    (a.apply (.close now s)).1.core.total * st
      ≤ (a.apply (.close now s)).1.core.equity * a.core.total := by
  obtain ⟨ht, _, cash, _, _, _, _, _, _, heq⟩ := close_ok hc
  rw [heq]
  exact seal_price_not_lower (view_valid h.inv.valid) ht st cash

theorem div_le_div_of_mul_le {a b c d : Nat} (hb : 0 < b) (hd : 0 < d) (h : a * d ≤ c * b) :
    a / b ≤ c / d := by
  rw [Nat.le_div_iff_mul_le hd]
  apply Nat.le_of_mul_le_mul_right _ hb
  have := Nat.div_mul_le_self a b
  calc a / b * d * b = (a / b * b) * d := by grind
    _ ≤ a * d := Nat.mul_le_mul_right _ this
    _ ≤ c * b := h

/-- A holder with nothing pending either way keeps its shares through a close, and what they
are worth, rounded down, never falls below what they were worth at the struck price. -/
theorem close_idle_value {a : Acct} (h : Reachable a) {now : Nat} {s : Option (Int × Int)}
    {mi bu re pr pa st : Nat} (hc : (a.apply (.close now s)).2 = .closed mi bu re pr pa st)
    (i : Nat) (hd : (a.core.hold i).pdep = 0) (hw : (a.core.hold i).pwd = 0) :
    ((a.apply (.close now s)).1.core.hold i).shares = (a.core.hold i).shares ∧
    (a.core.hold i).shares * st / a.core.total
      ≤ (a.core.hold i).shares * (a.apply (.close now s)).1.core.equity
          / (a.apply (.close now s)).1.core.total := by
  have hp := close_price_not_lower h hc
  obtain ⟨ht, _, cash, _, _, _, _, _, _, heq⟩ := close_ok hc
  have h' := Reachable.step (.close now s) h
  have hi := h.inv
  have hi' := h'.inv
  have hlk : 1 ≤ a.core.locked := hi.lock.resolve_left ht
  have hT' : 0 < (a.apply (.close now s)).1.core.total := by
    have hs := hi'.valid.shares
    have : (a.apply (.close now s)).1.core.locked = a.core.locked := by rw [heq]; rfl
    omega
  refine ⟨?_, ?_⟩
  · rw [heq]
    show (settle (a.view.pricing st cash) (a.core.hold i)).holder.shares = (a.core.hold i).shares
    have e1 := settle_shares_eq (a.view.pricing st cash) (a.core.hold i)
    have e2 := settle_burned_le (a.view.pricing st cash) (a.core.hold i)
    have e3 := (settle_no_deposit (a.view.pricing st cash) (a.core.hold i) hd).1
    omega
  · apply div_le_div_of_mul_le (Nat.pos_of_ne_zero ht) hT'
    have := Nat.mul_le_mul_left (a.core.hold i).shares hp
    grind

/-! ## What a first depositor or a donor can gain -/

theorem le_sumOver {l : List Nat} {f : Nat → Nat} {i : Nat} (hi : i ∈ l) : f i ≤ sumOver l f := by
  induction l with
  | nil => simp at hi
  | cons j l ih =>
    rw [sumOver_cons]
    rcases List.mem_cons.mp hi with rfl | hl
    · omega
    · have := ih hl; omega

theorem sumOver_le_one {l : List Nat} {f : Nat → Nat} {j : Nat} (hnd : l.Nodup)
    (hz : ∀ k ∈ l, k ≠ j → f k = 0) : sumOver l f ≤ f j := by
  induction l with
  | nil => simp [sumOver_nil]
  | cons k l ih =>
    rw [sumOver_cons]
    have hnd' := (List.nodup_cons.mp hnd)
    by_cases hk : k = j
    · subst hk
      have : sumOver l f = 0 := sumOver_zero (fun m hm => hz m (List.mem_cons_of_mem _ hm)
        (fun e => hnd'.1 (e ▸ hm)))
      omega
    · have h1 := hz k (List.mem_cons_self) hk
      have h2 := ih hnd'.2 (fun m hm => hz m (List.mem_cons_of_mem _ hm))
      omega

/-- No holder ever owns the whole supply: the locked shares of the bootstrap, at least one,
belong to nobody. A first depositor is never alone. -/
theorem holder_below_total {v : Vault} (hv : Valid v) (i : Nat) :
    (v.hold i).shares + (v.hold i).pwd + v.locked ≤ v.total := by
  have hs := hv.shares
  by_cases hi : i ∈ v.ids
  · have := le_sumOver (f := fun k => (v.hold k).shares + (v.hold k).pwd) hi
    simp only [Vault.sumBy] at hs
    omega
  · rw [hv.zero_off i hi]
    simp only [Holder.zero]
    omega

theorem reachable_holder_below_total {a : Acct} (h : Reachable a) (i : Nat)
    (ht : a.core.total ≠ 0) :
    1 ≤ a.core.locked ∧ (a.core.hold i).shares + (a.core.hold i).pwd + a.core.locked ≤ a.core.total :=
  ⟨h.inv.lock.resolve_left ht, holder_below_total h.inv.valid i⟩

/-- Exactly what a holder with nothing pending gains through a seal: its shares valued at the
new price exceed their value at the struck price by its part of the epoch's rounding,
`s * (dustIn + dustOut) / (T * T')`, and by nothing else. Whatever it gains, the holders who
deposited or withdrew lost to rounding. -/
theorem idle_gain_eq {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e c i : Nat)
    (hd : (v.hold i).pdep = 0) (hw : (v.hold i).pwd = 0) :
    ((v.sealed e c).hold i).shares = (v.hold i).shares ∧
    (v.hold i).shares * (v.sealed e c).equity * v.total
      = (v.hold i).shares * e * (v.sealed e c).total
        + (v.hold i).shares * (v.dustIn e c + v.dustOut e c) := by
  refine ⟨?_, ?_⟩
  · show (settle (v.pricing e c) (v.hold i)).holder.shares = (v.hold i).shares
    have e1 := settle_shares_eq (v.pricing e c) (v.hold i)
    have e2 := settle_burned_le (v.pricing e c) (v.hold i)
    have e3 := (settle_no_deposit (v.pricing e c) (v.hold i) hd).1
    omega
  · have := seal_dust_identity hv ht e c
    have h2 := congrArg ((v.hold i).shares * ·) this
    grind

/-- The same, for a holder that first moved `D` atoms into the vault seat so that the strike
is `e + D`: what it holds after the seal, plus the part of its donation that went to the other
`T - s` shares, equals what it held before (its shares at `e` and the `D` atoms) plus its part
of the rounding. A donation always pays `D * (T - s) / T` to the other shares, at least
`D * locked / T`. -/
theorem donor_gain_eq {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (e D c i : Nat)
    (hd : (v.hold i).pdep = 0) (hw : (v.hold i).pwd = 0) :
    (v.hold i).shares * (v.sealed (e + D) c).equity * v.total
        + D * (v.total - (v.hold i).shares) * (v.sealed (e + D) c).total
      = ((v.hold i).shares * e + D * v.total) * (v.sealed (e + D) c).total
        + (v.hold i).shares * (v.dustIn (e + D) c + v.dustOut (e + D) c) := by
  have hid := (idle_gain_eq hv ht (e + D) c i hd hw).2
  have hle := holder_below_total hv i
  generalize (v.hold i).shares = s at hid hle ⊢
  generalize (v.sealed (e + D) c).equity = E at hid ⊢
  generalize (v.sealed (e + D) c).total = T' at hid ⊢
  generalize v.dustIn (e + D) c + v.dustOut (e + D) c = du at hid ⊢
  obtain ⟨k, hk⟩ : ∃ k, v.total = s + k := ⟨v.total - s, by omega⟩
  rw [hk] at hid ⊢
  rw [show s + k - s = k by omega]
  grind

theorem gain_arith (s T T' e D E dI : Nat) (hid : s * E * T = s * (e + D) * T' + s * dI)
    (hdI : dI + 1 ≤ e + D) (hT : s + 1 ≤ T) (hT' : T ≤ T') :
    s * E * T + s + D ≤ (s * e + D * T) * T' + s * e := by
  have h1 : s * dI + s ≤ s * e + s * D := by
    have := Nat.mul_le_mul_left s hdI
    simp only [Nat.mul_add, Nat.mul_one] at this
    omega
  have h2 : s * T' + s + 1 ≤ T * T' := by
    have := Nat.mul_le_mul_right T' hT
    simp only [Nat.add_mul, Nat.one_mul] at this
    omega
  have h3 : D * (s * T' + s + 1) ≤ D * (T * T') := Nat.mul_le_mul_left D h2
  have e1 : s * (e + D) * T' = s * e * T' + s * D * T' := by grind
  have e2 : (s * e + D * T) * T' = s * e * T' + D * (T * T') := by grind
  have e3 : D * (s * T' + s + 1) = s * D * T' + s * D + D := by grind
  omega

/-- The exact bound with one depositor. When a single holder `j` deposits in an epoch and
nobody withdraws, a holder `i` with `s ≥ 1` shares and nothing pending, which may have moved
`D` atoms into the vault seat before the strike, ends with
`gain * T * T' ≤ s * (e - 1) - D`: less than `s / T` of one share at the struck price, and
every atom donated lowers the bound. Without a donation the bound is reached exactly when the
deposit's remainder is `e - 1`. -/
theorem one_depositor_gain_le {v : Vault} (hv : Valid v) (ht : v.total ≠ 0) (hl : 1 ≤ v.locked)
    (e D c i j : Nat) (hed : 1 ≤ e + D)
    (hidle : ∀ k, k ≠ j → (v.hold k).pdep = 0) (hnw : ∀ k, (v.hold k).pwd = 0) (hij : i ≠ j) :
    (v.hold i).shares * (v.sealed (e + D) c).equity * v.total + (v.hold i).shares + D
      ≤ ((v.hold i).shares * e + D * v.total) * (v.sealed (e + D) c).total
        + (v.hold i).shares * e := by
  have hid := (idle_gain_eq hv ht (e + D) c i (hidle i hij) (hnw i)).2
  have hle := holder_below_total hv i
  have hπ := pricing_wf (v := v) ht (e + D) c
  have hwd : ∀ k, (settle (v.pricing (e + D) c) (v.hold k)).burned = 0 ∧
      (settle (v.pricing (e + D) c) (v.hold k)).pay = 0 := by
    intro k
    have b1 := settle_burned_le (v.pricing (e + D) c) (v.hold k)
    have b2 := settle_pay_le (v.pricing (e + D) c) (v.hold k)
    rw [hnw k] at b1
    have hb : (settle (v.pricing (e + D) c) (v.hold k)).burned = 0 := by omega
    rw [hb, Nat.zero_mul] at b2
    have hT : 0 < (v.pricing (e + D) c).T := hπ.1
    refine ⟨hb, ?_⟩
    rcases Nat.eq_zero_or_pos (settle (v.pricing (e + D) c) (v.hold k)).pay with h0 | h0
    · exact h0
    · have := Nat.mul_le_mul h0 hT; omega
  have hout : v.dustOut (e + D) c = 0 := by
    apply sumOver_zero
    intro k _
    simp only [(hwd k).1, (hwd k).2, Nat.zero_mul, Nat.zero_sub]
  have hin : v.dustIn (e + D) c + 1 ≤ e + D := by
    have hone := sumOver_le_one (l := v.ids)
      (f := fun k => (settle (v.pricing (e + D) c) (v.hold k)).priced * v.total
        - (settle (v.pricing (e + D) c) (v.hold k)).minted * (e + D)) (j := j) hv.nodup
      (fun k _ hk => by
        have := settle_no_deposit (v.pricing (e + D) c) (v.hold k) (hidle k hk)
        rw [this.1]
        have hp := settle_cash_eq (v.pricing (e + D) c) (v.hold k)
        rw [hidle k hk] at hp
        have : (settle (v.pricing (e + D) c) (v.hold k)).priced = 0 := by omega
        rw [this]; simp)
    have hdj := settle_mint_dust (v.pricing (e + D) c) (v.hold j) hed
    simp only [Vault.dustIn, Vault.flow] at hone ⊢
    have : (v.pricing (e + D) c).T = v.total := rfl
    have : (v.pricing (e + D) c).e = e + D := rfl
    simp only [*] at hdj
    omega
  have hT' : v.total ≤ (v.sealed (e + D) c).total := by
    have hsup := seal_supply hv (e + D) c
    have : v.flow (e + D) c Settled.burned = 0 := sumOver_zero (fun k _ => (hwd k).1)
    omega
  rw [hout, Nat.add_zero] at hid
  exact gain_arith _ _ _ e D _ _ hid hin (by omega) hT'

/-! ## Stronger statements that are false -/

/-- Caps of 1000 atoms, minimum deposit and floor 1, one hour epochs, a table of 4 entries. -/
def demoLimits : Limits :=
  { capTotal := 1000, capHolder := 1000, minDep := 1, floor := 1, epochLen := 3600, grace := 240,
    markAge := 120 }

def demoAcct : Acct := Acct.init 4 demoLimits 0 1000000

theorem demoLimits_ok : demoLimits.ok := by decide

/-- Owner 7 holds 2 of 3 shares at equity 3 after the first close. -/
def twoOfThree : Acct :=
  demoAcct.run [.bootstrap 1 1, .door .allowlist, .allow 7 true, .allow 8 true,
    .deposit 0 7 2, .close 3600 (some (1, 1000))]

/-- "A holder with nothing pending gains nothing from another holder's deposit" is false.
After a loss of one atom the strike is 2 for 3 shares; owner 8 deposits 1 atom, which mints
1 share (`3 / 2` rounded down) and leaves 1 atom of rounding; owner 7's 2 shares go from
`2 * 2 / 3` to `2 * 3 / 4`. This is the smallest case: the gain is `s * r / (T * T')` with
`r` the remainder of `d * T` by `e` (`idle_gain_eq`), and `r = 0` whenever
`T + e + d ≤ 5` with at least 2 shares outstanding (`rounding_needs_six`). -/
theorem rounding_gain_counterexample :
    let a := twoOfThree.run [.trade (-1), .deposit 3601 8 1]
    let b := a.run [.close 7200 (some (2, 1000))]
    (a.core.hold 0).shares = 2 ∧ a.core.total = 3 ∧ (b.core.hold 0).shares = 2 ∧
      b.core.total = 4 ∧ b.core.equity = 3 ∧ 2 * 2 * b.core.total < 2 * b.core.equity * a.core.total := by
  decide

theorem rounding_needs_six :
    ∀ T < 6, ∀ e < 6, ∀ d < 6, (2 ≤ T ∧ 1 ≤ e ∧ T + e + d ≤ 5) → d * T % e = 0 := by
  decide

/-- "A deposit never lowers the value of the other holders' shares" is false when compared with
the same epoch without that deposit (it holds against the struck price,
`close_price_not_lower`). Owner 7's deposit of 2 at 3 atoms for 2 shares leaves 1 atom of
rounding; owner 8's deposit of 3 leaves none and dilutes it: the price is `8 / 5` with owner 8
and `5 / 3` without. -/
theorem counterfactual_counterexample :
    let base := demoAcct.run [.bootstrap 3 2, .door .allowlist, .allow 7 true, .allow 8 true,
      .deposit 0 7 2]
    let b1 := base.run [.deposit 0 8 3, .close 3600 (some (3, 1000))]
    let b0 := base.run [.close 3600 (some (3, 1000))]
    b1.core.total = 5 ∧ b1.core.equity = 8 ∧ b0.core.total = 3 ∧ b0.core.equity = 5 ∧
      b1.core.equity * b0.core.total < b0.core.equity * b1.core.total := by
  decide

/-- A seal with one deposit of `d` at strike `e` for `T` shares when no cap binds: the new
equity and supply. -/
def oneDeposit (T e d : Nat) : Nat × Nat :=
  if 1 ≤ d * T / e then (e + d, T + d * T / e) else (e, T)

/-- Whether a holder of `s` shares ends better off having moved `D` atoms into the vault seat
before the strike than not. -/
def donationPays (T s e d D : Nat) : Bool :=
  let p0 := oneDeposit T e d
  let p1 := oneDeposit T (e + D) d
  decide ((s * p0.1 + D * p0.2) * p1.2 < s * p1.1 * p0.2)

def noDonationPays (n : Nat) : Bool :=
  (List.range n).all fun T => (List.range (n - T)).all fun e => (List.range (n - T - e)).all
    fun d => (List.range (n - T - e - d)).all fun D => (List.range T).all fun s =>
      e = 0 || D = 0 || !donationPays T s e d D

/-- With one depositor, no donation pays while `T + e + d + D ≤ 10`: the case below, with
`T + e + d + D = 11`, is the smallest. -/
theorem donation_needs_eleven (T s e d D : Nat) (hs : s < T) (he : 1 ≤ e) (hD : 1 ≤ D)
    (hn : T + e + d + D ≤ 10) : donationPays T s e d D = false := by
  have h : noDonationPays 11 = true := by decide
  simp only [noDonationPays, List.all_eq_true, List.mem_range] at h
  have := h T (by omega) e (by omega) d (by omega) D (by omega) s hs
  have he0 : e ≠ 0 := by omega
  have hD0 : D ≠ 0 := by omega
  simpa [he0, hD0] using this

/-- "A donation never pays" is false, even with a single depositor. Owner 7 holds 2 of 3
shares at equity 4 and owner 8 deposits 3. Without a donation the close strikes 4, mints 2
shares and owner 7's shares are worth `2 * 7 / 5`. With 1 atom moved into the vault seat first
the close strikes 5, mints 1 share, and owner 7's shares are worth `2 * 8 / 4`, more than
`2 * 7 / 5` plus the atom. The gain stays within `one_depositor_gain_le`, and this is the
smallest such case (`donation_needs_eleven`). -/
theorem donation_counterexample :
    let a := twoOfThree.run [.trade 1, .deposit 3601 8 3]
    let b0 := a.run [.close 7200 (some (4, 1000))]
    let b1 := a.run [.trade 1, .close 7200 (some (5, 1000))]
    (b0.core.hold 0).shares = 2 ∧ (b1.core.hold 0).shares = 2 ∧ b0.core.total = 5 ∧
      b0.core.equity = 7 ∧ b1.core.total = 4 ∧ b1.core.equity = 8 ∧
      (2 * b0.core.equity + 1 * b0.core.total) * b1.core.total
        < 2 * b1.core.equity * b0.core.total ∧
      oneDeposit 3 4 3 = (7, 5) ∧ oneDeposit 3 5 3 = (8, 4) ∧ donationPays 3 2 4 3 1 = true := by
  decide

end NoirWire.VaultAccount
