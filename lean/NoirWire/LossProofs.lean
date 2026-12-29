import NoirWire.Loss

/-!
# Principal and the profit wait: the promises

Every reachable state keeps `Inv` (`reachable_inv`): each row's `settledAt` and publish
time are not in the future, a marked row's mark may not act, a wound-down row is open and
carries neither a debt mark nor an owing mark, each row's own page stamp is no later than
its `settledAt`, each page's `wide_at` is not in the future,
is zero or at most a stamp of a market on the page, and covers every row's own stamp, a
closed seat holds no principal, no spot and no bits, and each seat's owner has taken out,
plus the principal and spot it still holds, no more than it paid in plus the profit released
to it. From it:

- while a seat's profit waits, it can withdraw no more than its principal
  (`limit_waiting_le_principal`, `withdraw_waiting_le_principal`), nothing moves from its
  collateral to spot (`moveOut_refused_while_waiting`), and `limit` is exactly the largest
  withdrawal the checks pass (`withdrawOk_iff`);
- what an owner takes out never exceeds what it paid in plus the profit it held at a moment
  when its profit did not wait (`withdrawn_le_paid_and_released`), which only such a moment
  raises (`released_frozen_while_bound`, and with bit 15 closed
  `released_frozen_while_waiting`);
- value a seat realizes while a group waits (a trade result, a settlement, a vault claim,
  on any market) binds the seat to that group (`realize_binds`); the bit survives every step
  that starts while the group waits, unless the seat is given back (`bits_kept`); only the
  clock ends a group's wait (`waitG_kept`); so the seat's profit waits, and its `released`
  stays where it was, for as long as the group keeps waiting (`bound_while_group_waits`);
- every seat waits while any row has an incident (`incident_holds_every_seat`) or a record
  read at the moment (`record_holds_every_seat`, `marked_holds_every_seat`), so while an
  owing mark's mark may not act, a feed that stops writing nothing included
  (`owing_holds_every_seat`, `stopped_feed_holds_unbound_seat`); every seat waits for the
  wait after a page stamp (`wide_holds_every_seat`), so for the wait after a record is
  cleared (`step_clears_record`, `record_clear_holds_every_seat`) and after an arming
  (`owe_holds_every_seat`), whatever bit 15 holds (`stamped_holds_every_seat`); a page's
  `wide_at` gives the same answer as the rows' own stamps (`waitAll_pages_rows`,
  `wide_is_page_max`);
- a write stamps its page only when it leaves its row's `settledAt` at the moment
  (`stampsWide_settled`, `stamp_settles_row`), so a seat waits only while today's
  exchange-wide wait holds (`seatWaits_imp_waiting`), and with bit 15 open no withdrawal or
  move to spot is refused that bit 15 closed lets out (`open_never_stricter`); a seat bound
  to a group waits wherever today's wait would hold it on that group's markets
  (`seatWaits_of_bits`), and a seat bound to every group waits exactly when today's wait
  holds (`seatWaits_all_bits`); the check reads the trailing wait of each group only
  (`seatWaits_trailing`), since an incident or a record holds every seat;
- with bit 15 closed every seat waits on today's exchange-wide wait (`seatWaits_off`), so
  `limit`, the withdrawal, the move to spot and `released` follow today's rules (`limit_off`,
  `withdrawOk_off`, `moveOutOk_off`, `observe_off`) and no page byte is written
  (`step_off_wide`); bit 15 opens only while nothing waits (`gate_opens_only_when_settled`);
  and with it closed every operation of the model before the group wait gives the same
  result, or the same refusal, on two states that differ only in groups, stamps, bits and
  pages (`off_ignores_new_fields`), so the new fields change nothing while it stays closed;
- a seat given back, by itself or by the withdrawal that empties it, has no principal and no
  bits, and its next owner starts with none (`giveBack_no_principal`, `giveBack_no_bits`,
  `leave_gives_back`, `closed_no_principal`, `closed_no_bits`, `retake_no_principal`,
  `retake_no_bits`, `retake_waiting_limit`);
- a takeover is never refused, whatever the state of the markets it names, and it and a
  settlement mark every one of them whose mark may not act and that is not wound down,
  whether closed, paused, unhealthy or stale (`takeover_marks`, `settle_marks`); a mark is
  set only on such a market (`debt_marked_unpriced`), never on one whose mark may act or
  that is wound down (`markDebts_spares`); it makes profit wait (`marked_waits`), and is
  cleared only by a write after which its mark may act or by the start of its wind-down,
  and the write stamps the moment (`step_clears_debt`), from which profit waits its full
  wait (`wait_runs_from_clear`); a write that clears it, other than the start of the
  wind-down, leaves the owing mark in its place (`step_converts_debt`);
- no mark coexists with a mark that may act or a wound-down market (`live_no_debt`,
  `wound_no_debt`), so a mark is always clearable (`debt_clearable`) and never survives a
  run in which its market's mark keeps coming back able to act or it winds down
  (`debt_not_forever`);
- an owing mark makes profit wait at every moment its market's mark may not act, read at
  that moment with no write (`owing_waits`); it is never on a wound-down market
  (`wound_no_owing`); it clears only at the start of the wind-down or at a write that finds
  the stored row's mark acting `OWING_LAPSE` after its `settledAt` (`owing_lapses`), and it
  never survives a run in which its market keeps acting for that long with a price written
  (`owing_not_forever`).

Seven concrete runs, checked by `decide`, show why the rules are written as they are: a
seat bound only to the group of the market it trades lets out a profit a stock incident
backs (`market_group_binding_lets_out`); a mask of trailing waits alone, read at the trade,
does the same when the incident's last row write is older than the wait
(`trailing_mask_lets_out`); opening bit 15 inside the wait after a cleared record would let
an unbound seat's profit out, since no page was stamped while the bit was closed
(`unguarded_opening_lets_out`); a stock feed that stops after an arming holds a seat bound
to no group with no row written (`stopped_feed_holds_unbound_seat`); a price written on a
row that carries an owing mark after the second of its arming does not stamp the page, which
would hold every seat past today's wait (`owing_write_ends_with_todays_wait`); and a pause
past the lapse holds a record only before the stamp, so the stamp is read on the stamped row
(`lapsing_pause_does_not_stamp`); and with the wait removed, a seat that realizes a profit
while every seat waits would take out more than it paid in plus what was released to it
(`no_wait_breaks_paid_and_released`).

The loss bounds, rules that need no state (sections 13 to 15):

- the margin rule: a market `margin_deficit` passes keeps a seat that starts at maintenance
  holding at least the penalty at the mark after the keeper lags `k` prints of the largest
  accepted move either way, with every funding charge those prints reach
  (`margin_rule_keeps_the_penalty`; the fall is never worse than the rise, `fall_le_rise`);
- the group rule: a move of every market of a group within its planned gap, every seat
  holding the penalty on each of its legs and each side of a market within its open
  interest cap, costs the seats past their equity no more than the group's loss as the sizing
  check counts it (`gap_costs_at_most_group_loss`), so no more than the allowance of a group
  the check accepted (`gap_costs_at_most_allowance`); a change is refused as unfit only when a
  group gets worse past its allowance (`groupChange_unfit_only_worse`);
- the group cap: payments within the room and any money paid in keep every group's spend
  within its share of the fund since the last clear (`spend_never_above_share`);
- a shortfall's payment sums to the debt, the insurance seat paying no more than it may and
  has, the fee seat only once the insurance seat has paid all it may, and the debt left only
  once both have (`payShortfall_order`, `settleShortfall_sums`); under a room the insurance
  seat pays only this call's own loss (`settleShortfall_own_loss`); a cover pays no more
  than the seat owes and the market records, and no more than the room
  (`cover_within_record`); a sweep only lowers records, to the smaller of what they hold and
  what flat seats owe (`reconcile_to_owed`);
- the house: a full close at the bankruptcy price leaves the target at zero or fewer atoms
  below than it held lots (`bankruptcy_long`, `bankruptcy_short`), so the house pays no more
  than the deficit (`house_pays_at_most_deficit`), and its take keeps it at or above
  maintenance (`houseTake_keeps_maintenance`);
- the penalty, on any mark the takeover acts on, a settling one included: what the target pays
  is within its equity above zero and no lot pays more than the full penalty
  (`penalty_within_equity`), and the rest of a position finds the same penalty a lot, so no
  slicing pays a liquidator more (`penalty_same_for_the_rest`);
- a wind-down's settlement moves each seat's position into its collateral at the price
  (`settled_keeps_worth`), once however often and in whatever order seats are named
  (`settled_idem`, `settle_run`), and its credits sum to zero over a book whose lots and
  quotes do (`settle_zero_sum`);
- a leg no live mark confirms, valued at its edge, counts no more than at any price within
  its gap and never above zero, summed over any number of legs (`edgeValue_le`,
  `edge_equity_le`).
-/

namespace NoirWire.Loss

/-! ## Rows -/

structure RowOk (now : Nat) (r : Row) : Prop where
  settled : r.settledAt ≤ now
  published : r.published ≤ now
  debt : r.debt = true → r.mayAct now = false
  wound : r.wound = true → r.closed = false ∧ r.debt = false ∧ r.owing = false
  wide : r.wideAt ≤ r.settledAt

/-- What a write must give a row for the stamped row to keep `RowOk`. -/
structure Shape (now : Nat) (r : Row) : Prop where
  settled : r.settledAt ≤ now
  published : r.published ≤ now
  wound : r.wound = true → r.closed = false ∧ r.debt = false ∧ r.owing = false

theorem debt_unsettled {r : Row} (h : r.debt = true) : r.unsettled = true := by
  unfold Row.unsettled
  exact decide_eq_true (Or.inr (Or.inr h))

theorem unsettledAt_of {r : Row} {now : Nat} (h : r.unsettled = true) : r.unsettledAt now = true := by
  unfold Row.unsettledAt
  exact decide_eq_true (Or.inl h)

theorem incident_unsettled {r : Row} (h : r.incident = true) : r.unsettled = true := by
  unfold Row.incident at h
  unfold Row.unsettled
  exact decide_eq_true (Or.inl (of_decide_eq_true h))

theorem incident_unsettledAt {r : Row} {now : Nat} (h : r.incident = true) :
    r.unsettledAt now = true :=
  unsettledAt_of (incident_unsettled h)

theorem recordAt_unsettledAt {r : Row} {now : Nat} (h : r.recordAt now = true) :
    r.unsettledAt now = true := by
  unfold Row.recordAt at h
  unfold Row.unsettledAt Row.unsettled
  rcases of_decide_eq_true h with e | e | e
  · exact decide_eq_true (Or.inl (decide_eq_true (Or.inr (Or.inl e))))
  · exact decide_eq_true (Or.inl (decide_eq_true (Or.inr (Or.inr e))))
  · exact decide_eq_true (Or.inr e)

theorem unsettledAt_cases {r : Row} {now : Nat} (h : r.unsettledAt now = true) :
    r.incident = true ∨ r.recordAt now = true := by
  unfold Row.unsettledAt Row.unsettled at h
  unfold Row.incident Row.recordAt
  rcases of_decide_eq_true h with e | e
  · rcases of_decide_eq_true e with e | e | e
    · exact Or.inl (decide_eq_true e)
    · exact Or.inr (decide_eq_true (Or.inl e))
    · exact Or.inr (decide_eq_true (Or.inr (Or.inl e)))
  · exact Or.inr (decide_eq_true (Or.inr (Or.inr e)))

theorem debt_recordAt {r : Row} {now : Nat} (h : r.debt = true) : r.recordAt now = true := by
  unfold Row.recordAt
  exact decide_eq_true (Or.inr (Or.inl h))

theorem stamped_debt (r s : Row) (now : Nat) :
    (stamped r s now).debt = decide (r.debt = true ∧ r.mayAct now = false) :=
  rfl

theorem stamped_owing (r s : Row) (now : Nat) :
    (stamped r s now).owing = decide ((r.owing = true ∨ (r.debt = true ∧ r.mayAct now = true)) ∧
      lapses s (max s.settledAt r.settledAt) now = false) :=
  rfl

theorem stamped_settled (r s : Row) (now : Nat) :
    (stamped r s now).settledAt = now ∨
      (stamped r s now).settledAt = max s.settledAt r.settledAt := by
  unfold stamped
  dsimp only
  split
  · exact Or.inl rfl
  · exact Or.inr rfl

theorem stamped_settled_at {r s : Row} {now : Nat}
    (h : s.unsettledAt now = true ∨ (stamped r s now).unsettledAt now = true) :
    (stamped r s now).settledAt = now := by
  unfold stamped at h ⊢
  dsimp only at h ⊢
  exact ite_eq_left h

theorem stamped_settled_of (r s : Row) (now : Nat) (h : s.unsettledAt now = true) :
    (stamped r s now).settledAt = now :=
  stamped_settled_at (Or.inl h)

theorem stamped_mayAct (r s : Row) (now t : Nat) : (stamped r s now).mayAct t = r.mayAct t := rfl

/-- No lapse at a write whose stamp is not before it. -/
theorem lapses_now (s : Row) {since now : Nat} (h : now ≤ since) : lapses s since now = false := by
  unfold lapses
  apply decide_eq_false
  rintro ⟨_, h2⟩
  unfold OWING_LAPSE at h2
  omega

/-- No lapse at a write that finds the stored row's mark unable to act. -/
theorem lapses_idle {s : Row} {since now : Nat} (h : s.mayAct now = false) :
    lapses s since now = false := by
  unfold lapses
  apply decide_eq_false
  rintro ⟨e, _⟩
  rw [h] at e
  cases e

/-- A write that stamps its page leaves the row's `settledAt` at the moment of the write:
the stored row or the stamped one is unsettled then, or the written row carries an owing
mark stamped then. So a page stamp is never later than the `settledAt` of the row whose
write made it. -/
theorem stampsWide_settled {now : Nat} {r s : Row} (hs : s.settledAt ≤ now)
    (hr : r.settledAt ≤ now) (h : stampsWide r s now = true) :
    (stamped r s now).settledAt = now := by
  unfold stampsWide at h
  rw [Bool.or_eq_true, Bool.or_eq_true, Bool.and_eq_true] at h
  rcases h with (h | h) | ⟨_, h⟩
  · exact stamped_settled_of r s now (recordAt_unsettledAt h)
  · exact stamped_settled_at (Or.inr (recordAt_unsettledAt h))
  · have h := of_decide_eq_true h
    rcases stamped_settled r s now with e | e
    · exact e
    · rw [e]
      have := Nat.le_max_right s.settledAt r.settledAt
      have : max s.settledAt r.settledAt ≤ now := Nat.max_le.mpr ⟨hs, hr⟩
      omega

/-- What a write leaves is `stamped` in every field but `wideAt`. -/
theorem written_debt {on : Bool} (r s : Row) (now : Nat) :
    (written on r s now).debt = decide (r.debt = true ∧ r.mayAct now = false) :=
  rfl

theorem written_owing {on : Bool} (r s : Row) (now : Nat) :
    (written on r s now).owing = decide ((r.owing = true ∨ (r.debt = true ∧ r.mayAct now = true)) ∧
      lapses s (max s.settledAt r.settledAt) now = false) :=
  rfl

theorem written_settledAt {on : Bool} (r s : Row) (now : Nat) :
    (written on r s now).settledAt = (stamped r s now).settledAt :=
  rfl

theorem written_settled {on : Bool} (r s : Row) (now : Nat) :
    (written on r s now).settledAt = now ∨
      (written on r s now).settledAt = max s.settledAt r.settledAt :=
  stamped_settled r s now

theorem written_settled_of {on : Bool} (r s : Row) (now : Nat) (h : s.unsettledAt now = true) :
    (written on r s now).settledAt = now :=
  stamped_settled_of r s now h

theorem written_mayAct {on : Bool} (r s : Row) (now t : Nat) :
    (written on r s now).mayAct t = r.mayAct t :=
  rfl

theorem written_wideAt (on : Bool) (r s : Row) (now : Nat) :
    (written on r s now).wideAt =
      if on = true ∧ stampsWide r s now = true then now else s.wideAt :=
  rfl

theorem written_ok {on : Bool} {now : Nat} {r s : Row} (hs : s.settledAt ≤ now)
    (hw : s.wideAt ≤ s.settledAt) (h : Shape now r) : RowOk now (written on r s now) where
  settled := by
    have := h.settled
    rcases written_settled (on := on) r s now with e | e <;> rw [e] <;> omega
  published := h.published
  debt := by
    intro hd
    rw [written_debt] at hd
    rw [written_mayAct]
    exact (of_decide_eq_true hd).2
  wound := by
    intro hp
    have := h.wound hp
    refine ⟨this.1, ?_, ?_⟩
    · rw [written_debt]
      simp [this.2.1]
    · rw [written_owing]
      simp [this.2.1, this.2.2]
  wide := by
    rw [written_wideAt, written_settledAt]
    split
    · rename_i hc
      rw [stampsWide_settled hs h.settled hc.2]
      exact Nat.le_refl _
    · rcases stamped_settled r s now with e | e <;> rw [e]
      · exact Nat.le_trans hw hs
      · exact Nat.le_trans hw (Nat.le_max_left _ _)

theorem fresh_later {r : Row} {now d : Nat} (hp : r.published ≤ now) (hf : r.fresh now = false) :
    r.fresh (now + d) = false := by
  unfold Row.fresh at *
  rw [decide_eq_false_iff_not] at *
  intro ⟨h0, h1, h2, _, h4⟩
  exact hf ⟨h0, h1, h2, hp, by omega⟩

/-- A mark that may not act stays unable to act as time passes, until a write. -/
theorem mayAct_later {r : Row} {now d : Nat} (hp : r.published ≤ now) (ha : r.mayAct now = false) :
    r.mayAct (now + d) = false := by
  unfold Row.mayAct at *
  rw [decide_eq_false_iff_not] at *
  intro ⟨h1, h2, h3, h4, h5⟩
  cases e : r.fresh now
  · rw [fresh_later hp e] at h5; cases h5
  · exact ha ⟨h1, h2, h3, h4, e⟩

theorem rowOk_later {r : Row} {now : Nat} (h : RowOk now r) (d : Nat) : RowOk (now + d) r where
  settled := by have := h.settled; omega
  published := by have := h.published; omega
  debt := fun hd => mayAct_later h.published (h.debt hd)
  wound := h.wound
  wide := h.wide

def RowsOk (st : State) : Prop := ∀ m, RowOk st.now (st.row m)

/-- A page's `wide_at` is not in the future, and is zero or at most the `wideAt` of a market
on the page. -/
def PageOk (st : State) (p : Nat) : Prop :=
  st.wide p ≤ st.now ∧
    (st.wide p = 0 ∨ ∃ m, m < st.nM ∧ page m = p ∧ st.wide p ≤ (st.row m).wideAt)

def PagesOk (st : State) : Prop := ∀ p, PageOk st p

/-- Every row's `wideAt` is covered by its page's `wide_at`: the two are stamped together. -/
def WideOk (st : State) : Prop := ∀ m, (st.row m).wideAt ≤ st.wide (page m)

/-! ## The waits -/

theorem anyM_iff (p : Nat → Bool) (k : Nat) : anyM p k = true ↔ ∃ m, m < k ∧ p m = true := by
  induction k with
  | zero => simp [anyM]
  | succ k ih =>
    rw [anyM, Bool.or_eq_true, ih]
    constructor
    · rintro (⟨m, hm, hp⟩ | hp)
      · exact ⟨m, by omega, hp⟩
      · exact ⟨k, by omega, hp⟩
    · rintro ⟨m, hm, hp⟩
      by_cases e : m = k
      · subst e; exact Or.inr hp
      · exact Or.inl ⟨m, by omega, hp⟩

theorem within_iff {st : State} {t : Nat} : within st t = true ↔ st.now < t + st.wait := by
  unfold within
  exact decide_eq_true_iff

theorem waitAll_iff (st : State) : waitAll st = true ↔ ∃ m, m < st.nM ∧
    ((st.row m).incident = true ∨ (st.row m).recordAt st.now = true ∨
      within st (st.wide (page m)) = true) := by
  unfold waitAll
  rw [anyM_iff]
  simp only [Bool.or_eq_true, or_assoc]

theorem waitG_iff (st : State) (g : Nat) : waitG st g = true ↔ ∃ m, m < st.nM ∧
    (st.row m).group = g ∧ ((st.row m).incident = true ∨ (st.row m).recordAt st.now = true ∨
      within st (st.row m).settledAt = true) := by
  unfold waitG
  rw [anyM_iff]
  simp only [Bool.and_eq_true, Bool.or_eq_true, decide_eq_true_eq, or_assoc]

theorem bound_iff (st : State) (x : Seat) : bound st x = true ↔ ∃ m, m < st.nM ∧
    x.bits (st.row m).group = true ∧
      ((st.row m).incident = true ∨ (st.row m).recordAt st.now = true ∨
        within st (st.row m).settledAt = true) := by
  unfold bound
  rw [anyM_iff]
  simp only [Bool.and_eq_true, Bool.or_eq_true, or_assoc]

/-- A seat is bound to a waiting group exactly when one of its bits names a group that waits. -/
theorem bound_groups (st : State) (x : Seat) :
    bound st x = true ↔ ∃ g, x.bits g = true ∧ waitG st g = true := by
  rw [bound_iff]
  constructor
  · rintro ⟨m, hm, hb, hw⟩
    exact ⟨(st.row m).group, hb, (waitG_iff st _).mpr ⟨m, hm, rfl, hw⟩⟩
  · rintro ⟨g, hb, hw⟩
    obtain ⟨m, hm, hg, hw⟩ := (waitG_iff st g).mp hw
    exact ⟨m, hm, by rw [hg]; exact hb, hw⟩

theorem seatWaits_on {st : State} (s : Nat) (h : st.groupWait = true) :
    seatWaits st s = (waitAll st || bound st (st.seat s)) := by
  unfold seatWaits
  rw [h]

/-- With bit 15 closed, every seat waits exactly on today's exchange-wide wait. -/
theorem seatWaits_off {st : State} (s : Nat) (h : st.groupWait = false) :
    seatWaits st s = waiting st := by
  unfold seatWaits
  rw [h]

theorem waiting_eq {st st' : State} (hr : st'.row = st.row) (hn : st'.now = st.now)
    (hm : st'.nM = st.nM) (hw : st'.wait = st.wait) : waiting st' = waiting st := by
  unfold waiting; rw [hr, hn, hm, hw]

theorem waitG_eq {st st' : State} (hr : st'.row = st.row) (hn : st'.now = st.now)
    (hm : st'.nM = st.nM) (hw : st'.wait = st.wait) (g : Nat) : waitG st' g = waitG st g := by
  unfold waitG within; rw [hr, hn, hm, hw]

theorem seatWaits_congr {st st' : State} {s s' : Nat} (hr : st'.row = st.row)
    (hn : st'.now = st.now) (hm : st'.nM = st.nM) (hw : st'.wait = st.wait)
    (hwd : st'.wide = st.wide) (hg : st'.groupWait = st.groupWait)
    (hb : (st'.seat s').bits = (st.seat s).bits) : seatWaits st' s' = seatWaits st s := by
  unfold seatWaits waitAll bound waiting within
  rw [hr, hn, hm, hw, hwd, hg, hb]

theorem anyUnsettled_eq (row : Nat → Row) (now k : Nat) :
    anyUnsettled row now k = anyM (fun m => (row m).unsettledAt now) k := by
  induction k with
  | zero => rfl
  | succ k ih => rw [anyUnsettled, anyM, ih]

theorem anyUnsettled_of (row : Nat → Row) (now : Nat) {m k : Nat} (hm : m < k)
    (hu : (row m).unsettledAt now = true) : anyUnsettled row now k = true := by
  rw [anyUnsettled_eq, anyM_iff]
  exact ⟨m, hm, hu⟩

theorem le_lastSettled (row : Nat → Row) {m k : Nat} (hm : m < k) :
    (row m).settledAt ≤ lastSettled row k := by
  induction k with
  | zero => omega
  | succ k ih =>
    unfold lastSettled
    by_cases e : m = k
    · subst e; omega
    · have := ih (by omega); omega

theorem lastSettled_attained (row : Nat → Row) (k : Nat) (hk : 0 < k) :
    ∃ m, m < k ∧ lastSettled row k ≤ (row m).settledAt := by
  induction k with
  | zero => omega
  | succ k ih =>
    show ∃ m, m < k + 1 ∧ max (lastSettled row k) (row k).settledAt ≤ (row m).settledAt
    rcases Nat.eq_zero_or_pos k with e | hpos
    · subst e
      exact ⟨0, by omega, by show max 0 (row 0).settledAt ≤ (row 0).settledAt; omega⟩
    · obtain ⟨m, hm, hle⟩ := ih hpos
      by_cases c : lastSettled row k ≤ (row k).settledAt
      · exact ⟨k, by omega, by omega⟩
      · exact ⟨m, by omega, by omega⟩

theorem waiting_of_unsettled (st : State) {m : Nat} (hm : m < st.nM)
    (hu : (st.row m).unsettledAt st.now = true) : waiting st = true := by
  unfold waiting
  rw [anyUnsettled_of st.row st.now hm hu, Bool.true_or]

theorem waiting_of_settled (st : State) {m : Nat} (hm : m < st.nM)
    (ht : st.now < (st.row m).settledAt + st.wait) : waiting st = true := by
  unfold waiting
  have := le_lastSettled st.row hm
  rw [decide_eq_true (by omega : st.now < lastSettled st.row st.nM + st.wait), Bool.or_true]

/-! ## Writes -/

theorem upd_eq {α : Type} (f : Nat → α) (i : Nat) (v : α) : upd f i v i = v := by
  simp [upd]

theorem upd_ne {α : Type} (f : Nat → α) {i j : Nat} (v : α) (h : j ≠ i) : upd f i v j = f j := by
  simp [upd, h]

theorem writeRow_now (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).now = st.now := by
  unfold writeRow; split <;> rfl

theorem writeRow_wait (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).wait = st.wait := by
  unfold writeRow; split <;> rfl

theorem writeRow_nS (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).nS = st.nS := by
  unfold writeRow; split <;> rfl

theorem writeRow_nM (st : State) (m : Nat) (f : Row → Row) : (writeRow st m f).nM = st.nM := by
  unfold writeRow; split <;> rfl

theorem writeRow_seat (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).seat = st.seat := by
  unfold writeRow; split <;> rfl

theorem writeRow_free (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).free = st.free := by
  unfold writeRow; split <;> rfl

theorem writeRow_groupWait (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).groupWait = st.groupWait := by
  unfold writeRow; split <;> rfl

theorem writeRow_ne (st : State) {m k : Nat} (f : Row → Row) (h : k ≠ m) :
    (writeRow st m f).row k = st.row k := by
  unfold writeRow; split
  · rfl
  · exact upd_ne _ _ h

theorem writeRow_eq (st : State) (m : Nat) (f : Row → Row) :
    (writeRow st m f).row m =
      if f (st.row m) = st.row m then st.row m
      else written st.groupWait (f (st.row m)) (st.row m) st.now := by
  unfold writeRow; split
  · rfl
  · exact upd_eq _ _ _

/-- With bit 15 closed a write leaves every page as it was. -/
theorem writeRow_wide_off {st : State} (m : Nat) (f : Row → Row) (h : st.groupWait = false) :
    (writeRow st m f).wide = st.wide := by
  unfold writeRow
  split
  · rfl
  · dsimp only
    rw [ite_eq_right (fun hc => by rw [h] at hc; cases hc.1)]

/-- A write leaves a page as it was, or stamps the page of the row it writes with the time of
the write, which is then the row's `wideAt`. -/
theorem writeRow_wide_cases (st : State) (m : Nat) (f : Row → Row) (p : Nat) :
    (writeRow st m f).wide p = st.wide p ∨
      ((writeRow st m f).wide p = st.now ∧ p = page m ∧
        ((writeRow st m f).row m).wideAt = st.now) := by
  unfold writeRow
  split
  · exact Or.inl rfl
  · dsimp only
    split
    · rename_i hc
      by_cases hp : p = page m
      · subst hp
        refine Or.inr ⟨upd_eq _ _ _, rfl, ?_⟩
        rw [upd_eq, written_wideAt, ite_eq_left hc]
      · exact Or.inl (upd_ne _ _ hp)
    · exact Or.inl rfl

theorem writeRow_wide_stamp {st : State} {m : Nat} {f : Row → Row}
    (hne : ¬f (st.row m) = st.row m) (hon : st.groupWait = true)
    (hs : stampsWide (f (st.row m)) (st.row m) st.now = true) :
    (writeRow st m f).wide (page m) = st.now := by
  unfold writeRow
  rw [ite_eq_right hne]
  dsimp only
  rw [ite_eq_left ⟨hon, hs⟩, upd_eq]

theorem writeRow_wide_ge {st : State} (m : Nat) (f : Row → Row) (hp : PagesOk st) (p : Nat) :
    st.wide p ≤ (writeRow st m f).wide p := by
  rcases writeRow_wide_cases st m f p with e | ⟨e, _⟩
  · rw [e]; exact Nat.le_refl _
  · rw [e]; exact (hp p).1

/-- The written row is `f` of the old one up to its mark and its stamps. -/
structure Like (r r' : Row) : Prop where
  mark : r'.mark = r.mark
  published : r'.published = r.published
  maxAge : r'.maxAge = r.maxAge
  imBps : r'.imBps = r.imBps
  health : r'.health = r.health
  shortfall : r'.shortfall = r.shortfall
  closed : r'.closed = r.closed
  halted : r'.halted = r.halted
  wound : r'.wound = r.wound
  group : r'.group = r.group

theorem Like.fresh {r r' : Row} (h : Like r r') (t : Nat) : r'.fresh t = r.fresh t := by
  unfold Row.fresh; rw [h.wound, h.mark, h.health, h.published, h.maxAge]

theorem Like.mayAct {r r' : Row} (h : Like r r') (t : Nat) : r'.mayAct t = r.mayAct t := by
  unfold Row.mayAct; rw [h.closed, h.halted, h.wound, h.health, h.fresh]

theorem writeRow_like (st : State) (m : Nat) (f : Row → Row) :
    Like (f (st.row m)) ((writeRow st m f).row m) := by
  rw [writeRow_eq]
  split
  · rename_i e; rw [e]; exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩
  · exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem writeRow_rowsOk {st : State} {m : Nat} {f : Row → Row} (h : RowsOk st)
    (hf : Shape st.now (f (st.row m))) : RowsOk (writeRow st m f) := by
  intro k
  rw [writeRow_now]
  by_cases hk : k = m
  · subst hk
    rw [writeRow_eq]
    split
    · exact h k
    · exact written_ok (h k).settled (h k).wide hf
  · rw [writeRow_ne _ _ hk]; exact h k

theorem writeRow_settled {st : State} {m : Nat} (f : Row → Row) (h : RowsOk st) (k : Nat) :
    (st.row k).settledAt ≤ ((writeRow st m f).row k).settledAt := by
  by_cases hk : k = m
  · subst hk
    rw [writeRow_eq]
    split
    · exact Nat.le_refl _
    · rcases written_settled (on := st.groupWait) (f (st.row k)) (st.row k) st.now with e | e <;>
        rw [e]
      · exact (h k).settled
      · exact Nat.le_max_left _ _
  · rw [writeRow_ne _ _ hk]; exact Nat.le_refl _

theorem writeRow_wideAt {st : State} {m : Nat} (f : Row → Row) (hp : PagesOk st) (hw : WideOk st)
    (k : Nat) : (st.row k).wideAt ≤ ((writeRow st m f).row k).wideAt := by
  by_cases hk : k = m
  · subst hk
    rw [writeRow_eq]
    split
    · exact Nat.le_refl _
    · rw [written_wideAt]
      split
      · exact Nat.le_trans (hw k) (hp (page k)).1
      · exact Nat.le_refl _
  · rw [writeRow_ne _ _ hk]; exact Nat.le_refl _

theorem writeRow_pagesOk {st : State} {m : Nat} {f : Row → Row} (hw : WideOk st)
    (hp : PagesOk st) (hm : m < st.nM) : PagesOk (writeRow st m f) := by
  intro p
  unfold PageOk
  rw [writeRow_now, writeRow_nM]
  rcases writeRow_wide_cases st m f p with e | ⟨e, hpm, hw'⟩
  · rw [e]
    obtain ⟨h1, h2⟩ := hp p
    refine ⟨h1, ?_⟩
    rcases h2 with z | ⟨k, hk, hkp, hle⟩
    · exact Or.inl z
    · exact Or.inr ⟨k, hk, hkp, Nat.le_trans hle (writeRow_wideAt f hp hw k)⟩
  · rw [e]
    exact ⟨Nat.le_refl _, Or.inr ⟨m, hm, hpm.symm, by rw [hw']; exact Nat.le_refl _⟩⟩

theorem writeRow_wideOk {st : State} {m : Nat} {f : Row → Row} (hp : PagesOk st)
    (hw : WideOk st) : WideOk (writeRow st m f) := by
  intro k
  have hge := writeRow_wide_ge m f hp (page k)
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq]
    split
    · exact Nat.le_trans (hw k) hge
    · rename_i hne
      rw [written_wideAt]
      split
      · rename_i hs
        rw [writeRow_wide_stamp hne hs.1 hs.2]
        exact Nat.le_refl _
      · exact Nat.le_trans (hw k) hge
  · rw [writeRow_ne _ _ hkm]
    exact Nat.le_trans (hw k) hge

/-- A write that keeps every mark clears one only at a row whose mark may act, leaves the
owing mark in its place, and stamps the moment. -/
theorem writeRow_clear {st : State} {m k : Nat} {f : Row → Row}
    (hk : ∀ r, r.debt = true → (f r).debt = true) (hr : RowOk st.now (st.row k))
    (hd : (st.row k).debt = true) (hd' : ((writeRow st m f).row k).debt = false) :
    k = m ∧ ((writeRow st m f).row k).mayAct st.now = true ∧
      ((writeRow st m f).row k).owing = true ∧ ((writeRow st m f).row k).settledAt = st.now := by
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq] at *
    split at hd'
    · rw [hd] at hd'; cases hd'
    · rename_i hne
      rw [ite_eq_right hne]
      rw [written_debt] at hd'
      have hd' := of_decide_eq_false hd'
      have hfd := hk _ hd
      have hma : (f (st.row k)).mayAct st.now = true := by
        cases e : (f (st.row k)).mayAct st.now
        · exact absurd ⟨hfd, e⟩ hd'
        · rfl
      refine ⟨rfl, ?_, ?_, ?_⟩
      · rw [written_mayAct]; exact hma
      · rw [written_owing]
        exact decide_eq_true ⟨Or.inr ⟨hfd, hma⟩, lapses_idle (hr.debt hd)⟩
      · exact written_settled_of _ _ _ (unsettledAt_of (debt_unsettled hd))
  · rw [writeRow_ne _ _ hkm, hd] at hd'; cases hd'

/-- A write that keeps the owing mark in what it writes clears it only by the lapse: at a
row whose stored mark acts `OWING_LAPSE` after its `settledAt`. -/
theorem writeRow_owing {st : State} {m k : Nat} {f : Row → Row}
    (hk : ∀ r, r.owing = true → (f r).owing = true) (ho : (st.row k).owing = true)
    (ho' : ((writeRow st m f).row k).owing = false) :
    k = m ∧ (st.row k).mayAct st.now = true ∧ OWING_LAPSE ≤ st.now - (st.row k).settledAt := by
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq] at ho'
    split at ho'
    · rw [ho] at ho'; cases ho'
    · rw [written_owing] at ho'
      have hl : lapses (st.row k) (max (st.row k).settledAt (f (st.row k)).settledAt) st.now =
          true := by
        cases e : lapses (st.row k) (max (st.row k).settledAt (f (st.row k)).settledAt) st.now
        · exact absurd ⟨Or.inl (hk _ ho), e⟩ (of_decide_eq_false ho')
        · rfl
      unfold lapses at hl
      obtain ⟨h1, h2⟩ := of_decide_eq_true hl
      refine ⟨rfl, h1, ?_⟩
      have := Nat.le_max_left (st.row k).settledAt (f (st.row k)).settledAt
      omega
  · rw [writeRow_ne _ _ hkm, ho] at ho'; cases ho'

/-- A changing write that keeps `settledAt` in what it writes, at a row whose stored mark
acts `OWING_LAPSE` after its `settledAt`, clears the owing mark. -/
theorem writeRow_lapses {st : State} {m : Nat} {f : Row → Row}
    (hs : ∀ r, (f r).settledAt = r.settledAt) (ha : (st.row m).mayAct st.now = true)
    (ht : (st.row m).settledAt + OWING_LAPSE ≤ st.now) (hne : (writeRow st m f).row m ≠ st.row m) :
    ((writeRow st m f).row m).owing = false := by
  rw [writeRow_eq] at hne ⊢
  by_cases hc : f (st.row m) = st.row m
  · rw [ite_eq_left hc] at hne; exact absurd rfl hne
  · rw [ite_eq_right hc, written_owing]
    apply decide_eq_false
    rintro ⟨_, hl⟩
    unfold lapses at hl
    rw [hs, Nat.max_self] at hl
    exact absurd ⟨ha, by omega⟩ (of_decide_eq_false hl)

theorem markDebts_fields (st : State) (ms : List Nat) :
    (markDebts st ms).now = st.now ∧ (markDebts st ms).wait = st.wait ∧
      (markDebts st ms).nS = st.nS ∧ (markDebts st ms).nM = st.nM ∧
      (markDebts st ms).seat = st.seat := by
  induction ms generalizing st with
  | nil => exact ⟨rfl, rfl, rfl, rfl, rfl⟩
  | cons m ms ih =>
    unfold markDebts
    obtain ⟨h1, h2, h3, h4, h5⟩ := ih (if m < st.nM ∧ (st.row m).wound = false ∧
        (st.row m).mayAct st.now = false then
      writeRow st m (fun r => { r with debt := true }) else st)
    rw [h1, h2, h3, h4, h5]
    split
    · exact ⟨writeRow_now .., writeRow_wait .., writeRow_nS .., writeRow_nM .., writeRow_seat ..⟩
    · exact ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem markDebts_groupWait (st : State) (ms : List Nat) :
    (markDebts st ms).groupWait = st.groupWait := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    rw [ih]
    split
    · exact writeRow_groupWait ..
    · rfl

theorem armOwing_groupWait (st : State) (ms : List Nat) :
    (armOwing st ms).groupWait = st.groupWait := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold armOwing
    rw [ih]
    split
    · exact writeRow_groupWait ..
    · rfl

theorem markDebts_free (st : State) (ms : List Nat) : (markDebts st ms).free = st.free := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    rw [ih]
    split
    · exact writeRow_free ..
    · rfl

theorem markDebts_rowsOk {st : State} (ms : List Nat) (h : RowsOk st) :
    RowsOk (markDebts st ms) := by
  induction ms generalizing st with
  | nil => exact h
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      apply writeRow_rowsOk h
      exact ⟨(h m).settled, (h m).published, fun hp => by
        have : (st.row m).wound = true := hp
        rw [hc.2.1] at this; cases this⟩
    · exact h

theorem markDebts_settled {st : State} (ms : List Nat) (h : RowsOk st) (k : Nat) :
    (st.row k).settledAt ≤ ((markDebts st ms).row k).settledAt := by
  induction ms generalizing st with
  | nil => exact Nat.le_refl _
  | cons m ms ih =>
    unfold markDebts
    split
    · exact Nat.le_trans (writeRow_settled _ h k)
        (ih (writeRow_rowsOk h ⟨(h m).settled, (h m).published, fun hp => by
          rename_i hc
          have : (st.row m).wound = true := hp
          rw [hc.2.1] at this; cases this⟩))
    · exact ih h

theorem markDebts_mayAct {st : State} (ms : List Nat) (k t : Nat) :
    ((markDebts st ms).row k).mayAct t = (st.row k).mayAct t := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    rw [ih]
    split
    · by_cases hkm : k = m
      · subst hkm; exact (writeRow_like st k _).mayAct t
      · rw [writeRow_ne _ _ hkm]
    · rfl

/-- `markDebts` never clears a mark. -/
theorem markDebts_keeps {st : State} (ms : List Nat) {k : Nat} (hd : (st.row k).debt = true) :
    ((markDebts st ms).row k).debt = true := by
  induction ms generalizing st with
  | nil => exact hd
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      by_cases hkm : k = m
      · subst hkm
        rw [writeRow_eq]
        split
        · exact hd
        · rw [written_debt]
          exact decide_eq_true ⟨rfl, hc.2.2⟩
      · rw [writeRow_ne _ _ hkm]; exact hd
    · exact hd

/-- `markDebts` never clears an owing mark: it writes only rows whose mark may not act. -/
theorem markDebts_keeps_owing {st : State} (ms : List Nat) {k : Nat}
    (ho : (st.row k).owing = true) : ((markDebts st ms).row k).owing = true := by
  induction ms generalizing st with
  | nil => exact ho
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      by_cases hkm : k = m
      · subst hkm
        rw [writeRow_eq]
        split
        · exact ho
        · rw [written_owing]
          exact decide_eq_true ⟨Or.inl ho, lapses_idle hc.2.2⟩
      · rw [writeRow_ne _ _ hkm]; exact ho
    · exact ho

theorem markDebts_shortfall {st : State} (ms : List Nat) (k : Nat) :
    ((markDebts st ms).row k).shortfall = (st.row k).shortfall := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    rw [ih]
    split
    · by_cases hkm : k = m
      · subst hkm; exact (writeRow_like st k _).shortfall
      · rw [writeRow_ne _ _ hkm]
    · rfl

/-- `markDebts` never clears a record. -/
theorem markDebts_keeps_record {st : State} (ms : List Nat) {k t : Nat}
    (hr : (st.row k).recordAt t = true) : ((markDebts st ms).row k).recordAt t = true := by
  unfold Row.recordAt at hr ⊢
  rcases of_decide_eq_true hr with e | e | ⟨e1, e2⟩
  · exact decide_eq_true (Or.inl (by rw [markDebts_shortfall]; exact e))
  · exact decide_eq_true (Or.inr (Or.inl (markDebts_keeps ms e)))
  · exact decide_eq_true (Or.inr (Or.inr ⟨markDebts_keeps_owing ms e1, by rw [markDebts_mayAct]; exact e2⟩))

/-- `markDebts` leaves a row whose mark may act, or that is wound down, as it was. -/
theorem markDebts_spares {st : State} (ms : List Nat) {k : Nat}
    (hc : (st.row k).wound = true ∨ (st.row k).mayAct st.now = true) :
    (markDebts st ms).row k = st.row k := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    split
    · rename_i hm
      have hkm : k ≠ m := by
        intro e; subst e
        rcases hc with e | e
        · rw [hm.2.1] at e; cases e
        · rw [hm.2.2] at e; cases e
      rw [ih (by rw [writeRow_ne _ _ hkm, writeRow_now]; exact hc), writeRow_ne _ _ hkm]
    · exact ih hc

/-- `markDebts` marks only a row whose mark may not act and that is not wound down. -/
theorem markDebts_marks_unpriced {st : State} (ms : List Nat) {k : Nat}
    (hd : (st.row k).debt = false) (hd' : ((markDebts st ms).row k).debt = true) :
    (st.row k).wound = false ∧ (st.row k).mayAct st.now = false := by
  cases hw : (st.row k).wound
  · cases ha : (st.row k).mayAct st.now
    · exact ⟨rfl, rfl⟩
    · rw [markDebts_spares ms (Or.inr ha), hd] at hd'; cases hd'
  · rw [markDebts_spares ms (Or.inl hw), hd] at hd'; cases hd'

/-- `markDebts` marks every row named whose mark may not act and that is not wound down,
whatever else its state. -/
theorem markDebts_marks {st : State} {ms : List Nat} {k : Nat} (hm : k ∈ ms) (hn : k < st.nM)
    (hw : (st.row k).wound = false) (ha : (st.row k).mayAct st.now = false) :
    ((markDebts st ms).row k).debt = true := by
  induction ms generalizing st with
  | nil => cases hm
  | cons m ms ih =>
    unfold markDebts
    by_cases hkm : k = m
    · subst hkm
      rw [ite_eq_left ⟨hn, hw, ha⟩]
      apply markDebts_keeps
      rw [writeRow_eq]
      split
      · rename_i e
        rw [← e]
      · rw [written_debt]
        exact decide_eq_true ⟨rfl, ha⟩
    · have hm' : k ∈ ms := by
        cases hm with
        | head => exact absurd rfl hkm
        | tail _ h => exact h
      split
      · exact ih hm' (by rw [writeRow_nM]; exact hn) (by rw [writeRow_ne _ _ hkm]; exact hw)
          (by rw [writeRow_ne _ _ hkm, writeRow_now]; exact ha)
      · exact ih hm' hn hw ha

theorem armOwing_fields (st : State) (ms : List Nat) :
    (armOwing st ms).now = st.now ∧ (armOwing st ms).wait = st.wait ∧
      (armOwing st ms).nS = st.nS ∧ (armOwing st ms).nM = st.nM ∧
      (armOwing st ms).seat = st.seat := by
  induction ms generalizing st with
  | nil => exact ⟨rfl, rfl, rfl, rfl, rfl⟩
  | cons m ms ih =>
    unfold armOwing
    obtain ⟨h1, h2, h3, h4, h5⟩ := ih (if m < st.nM ∧ (st.row m).wound = false then
      writeRow st m (fun r => r.owed st.now) else st)
    rw [h1, h2, h3, h4, h5]
    split
    · exact ⟨writeRow_now .., writeRow_wait .., writeRow_nS .., writeRow_nM .., writeRow_seat ..⟩
    · exact ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem shape_owed {now : Nat} {r : Row} (h : RowOk now r) (hu : r.wound = false) :
    Shape now (r.owed now) :=
  ⟨Nat.max_le.mpr ⟨h.settled, Nat.le_refl _⟩, h.published, fun e => by
    have e' : r.wound = true := e
    rw [hu] at e'; cases e'⟩

theorem armOwing_rowsOk {st : State} (ms : List Nat) (h : RowsOk st) : RowsOk (armOwing st ms) := by
  induction ms generalizing st with
  | nil => exact h
  | cons m ms ih =>
    unfold armOwing
    apply ih
    split
    · rename_i hc
      exact writeRow_rowsOk h (shape_owed (h m) hc.2)
    · exact h

theorem armOwing_settled {st : State} (ms : List Nat) (h : RowsOk st) (k : Nat) :
    (st.row k).settledAt ≤ ((armOwing st ms).row k).settledAt := by
  induction ms generalizing st with
  | nil => exact Nat.le_refl _
  | cons m ms ih =>
    unfold armOwing
    split
    · rename_i hc
      exact Nat.le_trans (writeRow_settled _ h k) (ih (writeRow_rowsOk h (shape_owed (h m) hc.2)))
    · exact ih h

/-- An arming never clears a debt mark: a marked row's mark may not act. -/
theorem armOwing_keeps_debt {st : State} (ms : List Nat) (h : RowsOk st) {k : Nat}
    (hd : (st.row k).debt = true) : ((armOwing st ms).row k).debt = true := by
  induction ms generalizing st with
  | nil => exact hd
  | cons m ms ih =>
    unfold armOwing
    split
    · rename_i hc
      refine ih (writeRow_rowsOk h (shape_owed (h m) hc.2)) ?_
      by_cases hkm : k = m
      · subst hkm
        rw [writeRow_eq]
        split
        · exact hd
        · rw [written_debt]
          exact decide_eq_true ⟨hd, (h k).debt hd⟩
      · rw [writeRow_ne _ _ hkm]; exact hd
    · exact ih h hd

/-- An arming never clears an owing mark: it stamps the moment, so nothing lapses. -/
theorem armOwing_keeps_owing {st : State} (ms : List Nat) {k : Nat}
    (ho : (st.row k).owing = true) : ((armOwing st ms).row k).owing = true := by
  induction ms generalizing st with
  | nil => exact ho
  | cons m ms ih =>
    unfold armOwing
    apply ih
    split
    · by_cases hkm : k = m
      · subst hkm
        rw [writeRow_eq]
        split
        · exact ho
        · rw [written_owing]
          refine decide_eq_true ⟨Or.inl rfl, lapses_now _ ?_⟩
          simp only [Row.owed]
          omega
      · rw [writeRow_ne _ _ hkm]; exact ho
    · exact ho

/-! ## Seats -/

/-- What the owner took out, with the principal and spot it still holds, is covered by what
it paid in and the profit released to it. -/
def Ledger (x : Seat) : Prop :=
  (x.withdrawn : Int) + x.principal + x.spot ≤ x.paidIn + x.released

/-- A closed seat holds no principal, no spot and no bits. -/
def ClosedOk (x : Seat) : Prop :=
  x.isOpen = false → x.principal = 0 ∧ x.spot = 0 ∧ ∀ g, x.bits g = false

structure Inv (st : State) : Prop where
  rows : RowsOk st
  closed : ∀ s, ClosedOk (st.seat s)
  ledger : ∀ s, Ledger (st.seat s)
  wait : MIN_WAIT ≤ st.wait
  pages : PagesOk st
  wide : WideOk st

/-- Before `observe`: a seat's ledger holds, or its profit does not wait and its wealth
covers its principal and spot, which `observe` then releases. -/
def Pending (st : State) (s : Nat) (x : Seat) : Prop :=
  Ledger x ∨ (seatWaits st s = false ∧ (x.principal : Int) + x.spot ≤ wealth st x)

structure Inv0 (st : State) : Prop where
  rows : RowsOk st
  closed : ∀ s, ClosedOk (st.seat s)
  ledger : ∀ s, Pending st s (st.seat s)
  wait : MIN_WAIT ≤ st.wait
  pages : PagesOk st
  wide : WideOk st

theorem Inv.inv0 {st : State} (h : Inv st) : Inv0 st :=
  ⟨h.rows, h.closed, fun s => Or.inl (h.ledger s), h.wait, h.pages, h.wide⟩

theorem observe_row (st : State) : (observe st).row = st.row := rfl

theorem observe_now (st : State) : (observe st).now = st.now := rfl

theorem observe_wait (st : State) : (observe st).wait = st.wait := rfl

theorem observe_nM (st : State) : (observe st).nM = st.nM := rfl

theorem observe_nS (st : State) : (observe st).nS = st.nS := rfl

theorem observe_free (st : State) : (observe st).free = st.free := rfl

theorem observe_wide (st : State) : (observe st).wide = st.wide := rfl

theorem observe_groupWait (st : State) : (observe st).groupWait = st.groupWait := rfl

theorem observe_waiting (st : State) : waiting (observe st) = waiting st := rfl

theorem observe_waitG (st : State) (g : Nat) : waitG (observe st) g = waitG st g := rfl

theorem observe_seat (st : State) (i : Nat) :
    ((observe st).seat i).isOpen = (st.seat i).isOpen ∧
      ((observe st).seat i).principal = (st.seat i).principal ∧
      ((observe st).seat i).collateral = (st.seat i).collateral ∧
      ((observe st).seat i).spot = (st.seat i).spot ∧
      ((observe st).seat i).paidIn = (st.seat i).paidIn ∧
      ((observe st).seat i).withdrawn = (st.seat i).withdrawn ∧
      ((observe st).seat i).bits = (st.seat i).bits := by
  unfold observe
  dsimp only
  split <;> exact ⟨rfl, rfl, rfl, rfl, rfl, rfl, rfl⟩

theorem observe_isOpen (st : State) (i : Nat) :
    ((observe st).seat i).isOpen = (st.seat i).isOpen := (observe_seat st i).1

theorem observe_principal (st : State) (i : Nat) :
    ((observe st).seat i).principal = (st.seat i).principal := (observe_seat st i).2.1

theorem observe_paidIn (st : State) (i : Nat) :
    ((observe st).seat i).paidIn = (st.seat i).paidIn := (observe_seat st i).2.2.2.2.1

theorem observe_withdrawn (st : State) (i : Nat) :
    ((observe st).seat i).withdrawn = (st.seat i).withdrawn := (observe_seat st i).2.2.2.2.2.1

theorem observe_bits (st : State) (i : Nat) :
    ((observe st).seat i).bits = (st.seat i).bits := (observe_seat st i).2.2.2.2.2.2

theorem observe_seatWaits (st : State) (i : Nat) : seatWaits (observe st) i = seatWaits st i :=
  seatWaits_congr rfl rfl rfl rfl rfl rfl (observe_bits st i)

theorem observe_seat_waits {st : State} {i : Nat} (hw : seatWaits st i = true) :
    (observe st).seat i = st.seat i := by
  unfold observe
  dsimp only
  rw [ite_eq_left hw]

theorem observe_inv {st : State} (h : Inv0 st) : Inv (observe st) where
  rows := h.rows
  closed := fun s => by
    show ClosedOk (if seatWaits st s = true then st.seat s else _)
    split
    · exact h.closed s
    · exact h.closed s
  ledger := fun s => by
    show Ledger (if seatWaits st s = true then st.seat s else _)
    split
    · rename_i hw
      rcases h.ledger s with hl | ⟨hw', _⟩
      · exact hl
      · rw [hw] at hw'; cases hw'
    · unfold Ledger Seat.observed
      dsimp only
      rcases h.ledger s with hl | ⟨_, hp⟩
      · unfold Ledger at hl; omega
      · omega
  wait := h.wait
  pages := h.pages
  wide := h.wide

theorem setSeat_eq (st : State) (s : Nat) (x : Seat) : (setSeat st s x).seat s = x := upd_eq _ _ _

theorem setSeat_ne (st : State) {s k : Nat} (x : Seat) (h : k ≠ s) :
    (setSeat st s x).seat k = st.seat k := upd_ne _ _ h

/-- A seat whose bits only shrink does not start to wait. -/
theorem seatWaits_setSeat_sub {st : State} {s : Nat} {x : Seat}
    (hb : ∀ g, x.bits g = true → (st.seat s).bits g = true) (hw : seatWaits st s = false) :
    seatWaits (setSeat st s x) s = false := by
  cases e : st.groupWait with
  | false =>
    rw [seatWaits_off s e] at hw
    rw [seatWaits_off (st := setSeat st s x) s e]
    exact hw
  | true =>
    rw [seatWaits_on s e, Bool.or_eq_false_iff] at hw
    rw [seatWaits_on (st := setSeat st s x) s e, Bool.or_eq_false_iff, setSeat_eq]
    refine ⟨hw.1, ?_⟩
    cases hbx : bound (setSeat st s x) x
    · rfl
    · exfalso
      obtain ⟨m, hm, hbm, hc⟩ := (bound_iff _ _).mp hbx
      have : bound st (st.seat s) = true := (bound_iff _ _).mpr ⟨m, hm, hb _ hbm, hc⟩
      rw [hw.2] at this; cases this

theorem keepWaiting_eq (st : State) (x : Seat) :
    ∃ b : Nat → Bool, keepWaiting st x = { x with bits := b } ∧
      ∀ g, b g = true → x.bits g = true := by
  unfold keepWaiting
  split
  · refine ⟨_, rfl, fun g e => ?_⟩
    rw [Bool.and_eq_true] at e
    exact e.1
  · exact ⟨x.bits, rfl, fun _ e => e⟩

theorem keepWaiting_bits {st : State} {x : Seat} {g : Nat} (hb : x.bits g = true)
    (hg : waitG st g = true) : (keepWaiting st x).bits g = true := by
  unfold keepWaiting
  split
  · show (x.bits g && waitG st g) = true
    rw [hb, hg]
    rfl
  · exact hb

theorem keepWaiting_isOpen (st : State) (x : Seat) : (keepWaiting st x).isOpen = x.isOpen := by
  unfold keepWaiting; split <;> rfl

theorem keepWaiting_released (st : State) (x : Seat) :
    (keepWaiting st x).released = x.released := by
  unfold keepWaiting; split <;> rfl

theorem req_nonneg (st : State) (x : Seat) : 0 ≤ req st x := by
  unfold req; split <;> omega

theorem seat_inv0 {st : State} {s : Nat} {x : Seat} (h : Inv st) (hcl : ClosedOk x)
    (hp : Pending (setSeat st s x) s x) : Inv0 (setSeat st s x) where
  rows := h.rows
  closed := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hcl
    · rw [setSeat_ne _ _ hk]; exact h.closed k
  ledger := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hp
    · rw [setSeat_ne _ _ hk]; exact Or.inl (h.ledger k)
  wait := h.wait
  pages := h.pages
  wide := h.wide

theorem seat_inv {st : State} {s : Nat} {x : Seat} (h : Inv st) (hcl : ClosedOk x)
    (hl : Ledger x) : Inv (setSeat st s x) where
  rows := h.rows
  closed := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hcl
    · rw [setSeat_ne _ _ hk]; exact h.closed k
  ledger := fun k => by
    by_cases hk : k = s
    · subst hk; rw [setSeat_eq]; exact hl
    · rw [setSeat_ne _ _ hk]; exact h.ledger k
  wait := h.wait
  pages := h.pages
  wide := h.wide

theorem open_closedOk {x : Seat} (h : x.isOpen = true) : ClosedOk x := by
  intro h'; rw [h] at h'; cases h'

theorem traded_fields (x : Seat) (m : Nat) (q : Int) (p : Nat) :
    (traded x m q p).isOpen = x.isOpen ∧ (traded x m q p).principal = x.principal ∧
      (traded x m q p).spot = x.spot ∧ (traded x m q p).paidIn = x.paidIn ∧
      (traded x m q p).withdrawn = x.withdrawn ∧ (traded x m q p).released = x.released := by
  unfold traded; split <;> exact ⟨rfl, rfl, rfl, rfl, rfl, rfl⟩

/-- A write of a market's row through `f` keeps `Inv` when `f` gives the row a `Shape`. -/
theorem writeRow_inv {st : State} {m : Nat} {f : Row → Row} (h : Inv st) (hm : m < st.nM)
    (hf : Shape st.now (f (st.row m))) : Inv (writeRow st m f) where
  rows := writeRow_rowsOk h.rows hf
  closed := fun k => by rw [writeRow_seat]; exact h.closed k
  ledger := fun k => by rw [writeRow_seat]; exact h.ledger k
  wait := by rw [writeRow_wait]; exact h.wait
  pages := writeRow_pagesOk h.wide h.pages hm
  wide := writeRow_wideOk h.pages h.wide

theorem markDebts_inv {st : State} (ms : List Nat) (h : Inv st) : Inv (markDebts st ms) := by
  induction ms generalizing st with
  | nil => exact h
  | cons m ms ih =>
    unfold markDebts
    apply ih
    split
    · rename_i hc
      exact writeRow_inv h hc.1 ⟨(h.rows m).settled, (h.rows m).published, fun hp => by
        have : (st.row m).wound = true := hp
        rw [hc.2.1] at this; cases this⟩
    · exact h

theorem armOwing_inv {st : State} (ms : List Nat) (h : Inv st) : Inv (armOwing st ms) := by
  induction ms generalizing st with
  | nil => exact h
  | cons m ms ih =>
    unfold armOwing
    apply ih
    split
    · rename_i hc
      exact writeRow_inv h hc.1 (shape_owed (h.rows m) hc.2)
    · exact h

theorem shape_kept {now : Nat} {r : Row} (h : RowOk now r) (f : Row → Row)
    (hs : (f r).settledAt = r.settledAt) (hp : (f r).published = r.published)
    (hpa : (f r).wound = r.wound) (hc : (f r).closed = r.closed) (hd : (f r).debt = r.debt)
    (ho : (f r).owing = r.owing) : Shape now (f r) :=
  ⟨by rw [hs]; exact h.settled, by rw [hp]; exact h.published, fun e => by
    rw [hpa] at e; rw [hc, hd, ho]; exact h.wound e⟩

theorem shape_unwound {now : Nat} {r : Row} (hs : r.settledAt ≤ now) (hp : r.published ≤ now)
    (hu : r.wound = false) : Shape now r :=
  ⟨hs, hp, fun e => by rw [hu] at e; cases e⟩

theorem shape_health {now : Nat} {r : Row} (h : RowOk now r) (hh : Health) :
    Shape now { r with health := hh } :=
  ⟨h.settled, h.published, fun e => h.wound e⟩

/-- Both writes of a wind-down's start keep every row in shape: the first pauses an open row
that is not wound down, the second winds it down with both marks cleared. -/
theorem windDown_rowsOk {st : State} {m : Nat} (hh : Health) (h : RowsOk st)
    (hw : (st.row m).wound = false) (hc : (st.row m).closed = false) :
    RowsOk (writeRow st m (fun r => { r with halted := true, health := hh })) ∧
      RowsOk (writeRow (writeRow st m (fun r => { r with halted := true, health := hh })) m
        (fun r => { r with wound := true, debt := false, owing := false })) := by
  have h1 : RowsOk (writeRow st m (fun r => { r with halted := true, health := hh })) :=
    writeRow_rowsOk h (shape_unwound (h m).settled (h m).published hw)
  refine ⟨h1, writeRow_rowsOk h1 ⟨(h1 m).settled, (h1 m).published, fun _ => ⟨?_, rfl, rfl⟩⟩⟩
  exact (writeRow_like st m (fun r => { r with halted := true, health := hh })).closed.trans hc

theorem inv_free {st : State} (h : Inv st) (l : List Nat) : Inv { st with free := l } :=
  ⟨h.rows, h.closed, h.ledger, h.wait, h.pages, h.wide⟩

theorem inv0_free {st : State} (h : Inv0 st) (l : List Nat) : Inv0 { st with free := l } :=
  ⟨h.rows, h.closed, h.ledger, h.wait, h.pages, h.wide⟩

theorem core_inv0 {st st1 : State} {op : Op} (h : Inv st) (hc : core st op = some st1) :
    Inv0 st1 := by
  cases op with
  | deposit s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).paid a) hg.2.1) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.paid, afterDeposit]
      omega
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).paidSpot a) hg.2.1) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.paidSpot]
      omega
    · cases hc
  | withdraw s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨ha, ho, hcap, _, hm1, hm2⟩ := hg.2
      obtain ⟨b, e, hb⟩ := keepWaiting_eq st ((st.seat s).took a)
      rw [e]
      refine seat_inv0 h (open_closedOk (x := { (st.seat s).took a with bits := b }) ho) ?_
      have hl := h.ledger s
      unfold Ledger at hl
      by_cases hle : a ≤ cap (st.seat s)
      · left
        unfold Ledger cap at *
        simp only [Seat.took, afterWithdrawal]
        omega
      · right
        have hw : seatWaits st s = false := by
          cases e : seatWaits st s
          · rfl
          · exact absurd (hcap e) hle
        refine ⟨seatWaits_setSeat_sub hb hw, ?_⟩
        have hr := req_nonneg st (st.seat s)
        show ((afterWithdrawal (st.seat s).principal (st.seat s).collateral a : Nat) : Int) +
            (st.seat s).spot ≤ ((st.seat s).collateral - a) + value st (st.seat s) + (st.seat s).spot
        unfold cap at hle
        unfold afterWithdrawal
        omega
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨_, ho, _, hs⟩ := hg.2
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).tookSpot a) ho) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.tookSpot]
      omega
    · cases hc
  | moveOut s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨ha, ho, hw, _, hm1, hm2⟩ := hg.2
      obtain ⟨b, e, hb⟩ := keepWaiting_eq st ((st.seat s).movedOut a)
      rw [e]
      refine seat_inv0 h (open_closedOk (x := { (st.seat s).movedOut a with bits := b }) ho) ?_
      have hl := h.ledger s
      unfold Ledger at hl
      by_cases hle : a ≤ cap (st.seat s)
      · left
        unfold Ledger cap at *
        simp only [Seat.movedOut, afterWithdrawal]
        omega
      · right
        refine ⟨seatWaits_setSeat_sub hb hw, ?_⟩
        have hr := req_nonneg st (st.seat s)
        show ((afterWithdrawal (st.seat s).principal (st.seat s).collateral a : Nat) : Int) +
            ((st.seat s).spot + a : Nat) ≤
              ((st.seat s).collateral - a) + value st (st.seat s) + ((st.seat s).spot + a : Nat)
        unfold cap at hle
        unfold afterWithdrawal
        omega
    · cases hc
  | moveIn s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨_, ho, _, hs⟩ := hg.2
      refine Inv.inv0 (seat_inv h (open_closedOk (x := (st.seat s).movedIn a) ho) ?_)
      have := h.ledger s
      unfold Ledger at *
      simp only [Seat.movedIn, afterDeposit]
      omega
    · cases hc
  | gain s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (seat_inv (x := ((st.seat s).credited a).boundTo (waitG st)) h
        (open_closedOk hg.2) (h.ledger s)).inv0
    · cases hc
  | lose s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (seat_inv (x := ((st.seat s).credited (-(a : Int))).boundTo (waitG st)) h
        (open_closedOk hg.2) (h.ledger s)).inv0
    · cases hc
  | trade s m q p =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨e1, e2, e3, e4, e5, e6⟩ := traded_fields (st.seat s) m q p
      refine Inv.inv0 (seat_inv (x := (traded (st.seat s) m q p).boundTo (waitG st)) h ?_ ?_)
      · apply open_closedOk
        show (traded (st.seat s) m q p).isOpen = true
        rw [e1]; exact hg.2.1
      · have := h.ledger s
        unfold Ledger at *
        show ((traded (st.seat s) m q p).withdrawn : Int) + (traded (st.seat s) m q p).principal +
            (traded (st.seat s) m q p).spot ≤
          (traded (st.seat s) m q p).paidIn + (traded (st.seat s) m q p).released
        rw [e2, e3, e4, e5, e6]
        exact this
    · cases hc
  | giveBack s =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      have hl := h.ledger s
      unfold Ledger at hl
      exact (inv_free (seat_inv (s := s) (x := (st.seat s).givenBack) h
        (fun _ => ⟨rfl, hg.2.2.2.1, fun _ => rfl⟩)
        (by unfold Ledger Seat.givenBack; dsimp only; omega)) _).inv0
    · cases hc
  | retake =>
    simp only [core] at hc
    split at hc
    · cases hc
    · rename_i hd rest _
      split at hc
      · rename_i ho
        cases hc
        have hz := h.closed hd ho
        exact (inv_free (seat_inv (s := hd) (x := (st.seat hd).retaken) h (fun e => by cases e)
          (by unfold Ledger Seat.retaken; dsimp only; rw [hz.1, hz.2.1]; omega)) _).inv0
      · cases hc
  | tick d =>
    simp only [core] at hc
    cases hc
    refine ⟨fun m => rowOk_later (h.rows m) d, h.closed, fun s => Or.inl (h.ledger s), h.wait,
      ?_, h.wide⟩
    intro p
    obtain ⟨h1, h2⟩ := h.pages p
    exact ⟨by show st.wide p ≤ st.now + d; omega, h2⟩
  | closeMarket m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2)).inv0
    · cases hc
  | openMarket m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2)).inv0
    · cases hc
  | halt m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2)).inv0
    · cases hc
  | resume m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2)).inv0
    · cases hc
  | price m x =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (Nat.le_refl _) hg.2.1)).inv0
    · cases hc
  | health m hh =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2)).inv0
    · cases hc
  | record m x =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg (shape_kept (h.rows m) _ rfl rfl rfl rfl rfl rfl)).inv0
    · cases hc
  | takeover ms =>
    simp only [core] at hc
    cases hc
    exact (markDebts_inv ms h).inv0
  | owe ms =>
    simp only [core] at hc
    cases hc
    exact (armOwing_inv ms h).inv0
  | windDown m =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      apply Inv.inv0
      have h1 := writeRow_inv
        (f := fun r =>
          { r with
            halted := true
            health := if held st m = true then Health.settling else Health.healthy })
        h hg.1 (shape_unwound (h.rows m).settled (h.rows m).published hg.2.1)
      refine writeRow_inv h1 (by rw [writeRow_nM]; exact hg.1)
        ⟨(h1.rows m).settled, (h1.rows m).published, fun _ => ⟨?_, rfl, rfl⟩⟩
      exact (writeRow_like st m _).closed.trans hg.2.2
    · cases hc
  | settle s ms =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      have h1 := seat_inv (s := s)
        (x := ((st.seat s).closedOut (value st (st.seat s))).boundTo (waitG st)) h
        (open_closedOk hg.2.1) (h.ledger s)
      apply Inv.inv0
      apply markDebts_inv
      apply writeRow_inv h1 hg.2.2.2.1
      exact shape_health (h1.rows _) _
    · cases hc
  | claim s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (seat_inv (x := ((st.seat s).credited a).boundTo everyGroup) h
        (open_closedOk hg.2.1) (h.ledger s)).inv0
    · cases hc
  | leave s a =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      obtain ⟨⟨ha, ho, hcap, _, hm1, hm2⟩, hca, hsp, hl0, hq0⟩ := hg.2
      have hl := h.ledger s
      unfold Ledger at hl
      apply inv0_free
      refine seat_inv0 h (fun _ => ⟨rfl, hsp, fun _ => rfl⟩) ?_
      by_cases hle : a ≤ cap (st.seat s)
      · left
        unfold Ledger
        show (((st.seat s).withdrawn + a : Nat) : Int) + ((0 : Nat) : Int) + ((st.seat s).spot : Int) ≤
          ((st.seat s).paidIn : Int) + (st.seat s).released
        rw [hsp] at hl ⊢
        unfold cap at hle
        omega
      · right
        have hw : seatWaits st s = false := by
          cases e : seatWaits st s
          · rfl
          · exact absurd (hcap e) hle
        refine ⟨seatWaits_setSeat_sub (fun _ e => by cases e) hw, ?_⟩
        have hv : value (setSeat st s ((st.seat s).took a).givenBack) ((st.seat s).took a).givenBack =
            0 := by
          unfold value
          exact ite_eq_left hl0
        unfold wealth
        rw [hv]
        show ((0 : Nat) : Int) + ((st.seat s).spot : Int) ≤
          ((st.seat s).collateral - (a : Int)) + 0 + ((st.seat s).spot : Int)
        rw [hsp]
        omega
    · cases hc
  | regroup m g =>
    simp only [core] at hc
    split at hc
    · rename_i hg
      cases hc
      exact (writeRow_inv h hg.1 (shape_kept (h.rows m) _ rfl rfl rfl rfl rfl rfl)).inv0
    · cases hc
  | gate on =>
    simp only [core] at hc
    split at hc
    · cases hc
    · rename_i hg
      cases hc
      exact Inv.inv0 ⟨h.rows, h.closed, h.ledger, h.wait, h.pages, h.wide⟩

theorem step_inv {st st' : State} {op : Op} (h : Inv st) (hs : step st op = some st') :
    Inv st' := by
  unfold step at hs
  cases hc : core st op with
  | none => rw [hc] at hs; cases hs
  | some st1 =>
    rw [hc] at hs
    cases hs
    exact observe_inv (core_inv0 h hc)

theorem init_inv (nS nM setting now : Nat) (cfg : Nat → MarketConfig) :
    Inv (init nS nM setting now cfg) where
  rows := fun _ => ⟨Nat.zero_le _, Nat.le_refl _, (fun e => by simp [init, initRow] at e),
    (fun e => by simp [init, initRow] at e), Nat.zero_le _⟩
  closed := fun _ e => by cases e
  ledger := fun _ => by unfold Ledger; simp [init, Seat.blank]
  wait := Nat.le_max_right _ _
  pages := fun _ => ⟨Nat.zero_le _, Or.inl rfl⟩
  wide := fun _ => Nat.zero_le _

theorem reachable_inv {st : State} (h : Reachable st) : Inv st := by
  induction h with
  | init nS nM setting now cfg => exact init_inv nS nM setting now cfg
  | step op _ hs ih => exact step_inv ih hs

theorem step_core {st st' : State} {op : Op} (h : step st op = some st') :
    ∃ st1, core st op = some st1 ∧ st' = observe st1 := by
  unfold step at h
  cases hc : core st op with
  | none => rw [hc] at h; cases h
  | some st1 => rw [hc] at h; cases h; exact ⟨st1, rfl, rfl⟩

/-! ## 1. What a seat can withdraw while its profit waits -/

/-- While a seat's profit waits, its largest withdrawal is at most its principal. -/
theorem limit_waiting_le_principal (st : State) (s : Nat) (hw : seatWaits st s = true) :
    limit st s ≤ (st.seat s).principal := by
  unfold limit
  dsimp only
  split
  · first
      | (unfold cap; omega)
      | (rw [ite_eq_left hw]; unfold cap; omega)
  · exact Nat.zero_le _

/-- `limit` is exactly the largest collateral withdrawal the checks pass. -/
theorem withdrawOk_iff (st : State) (s a : Nat) :
    withdrawOk st s a ↔ 0 < a ∧ a ≤ limit st s := by
  unfold withdrawOk limit marginOk marginFree cap
  dsimp only
  constructor
  · rintro ⟨ha, ho, hcap, hv, hm1, hm2⟩
    refine ⟨ha, ?_⟩
    rw [ite_eq_left ⟨ho, hv⟩]
    cases hw : seatWaits st s
    · rw [ite_eq_right (by simp)]; omega
    · have := hcap hw; rw [ite_eq_left rfl]; omega
  · rintro ⟨ha, hl⟩
    by_cases hc : (st.seat s).isOpen = true ∧ valued st (st.seat s) = true
    · rw [ite_eq_left hc] at hl
      refine ⟨ha, hc.1, ?_, hc.2, ?_⟩
      · intro hw; rw [ite_eq_left hw] at hl; omega
      · cases hw : seatWaits st s
        · rw [hw, ite_eq_right (by simp)] at hl; omega
        · rw [hw, ite_eq_left rfl] at hl; omega
    · rw [ite_eq_right hc] at hl; omega

/-- A collateral withdrawal made while the seat's profit waits is at most its principal. -/
theorem withdraw_waiting_le_principal {st st' : State} {s a : Nat}
    (h : step st (.withdraw s a) = some st') (hw : seatWaits st s = true) :
    a ≤ (st.seat s).principal := by
  obtain ⟨st1, hc, _⟩ := step_core h
  simp only [core] at hc
  split at hc
  · rename_i hg
    have := hg.2.2.2.1 hw
    unfold cap at this; omega
  · cases hc

/-! ## 2. What leaves never exceeds what was paid in and profit that finished waiting -/

/-- Over any run, what a seat's owner has taken out of custody, by collateral or spot
withdrawals, never exceeds what it paid in plus `released`, the most profit it held at a
moment when its profit did not wait. -/
theorem withdrawn_le_paid_and_released {st : State} (h : Reachable st) (s : Nat) :
    ((st.seat s).withdrawn : Int) ≤ (st.seat s).paidIn + (st.seat s).released := by
  have := (reachable_inv h).ledger s
  unfold Ledger at this
  omega

theorem setSeat_released {st : State} {s : Nat} {x : Seat} (hx : x.released = (st.seat s).released)
    (i : Nat) : ((setSeat st s x).seat i).released = (st.seat i).released := by
  by_cases hi : i = s
  · subst hi; rw [setSeat_eq]; exact hx
  · rw [setSeat_ne _ _ hi]

/-- No operation raises `released`; a retake resets the retaken seat's to zero. -/
theorem core_released {st st1 : State} {op : Op} (hc : core st op = some st1) (i : Nat) :
    (st1.seat i).released = (st.seat i).released ∨
      (op = .retake ∧ (st.seat i).isOpen = false ∧ (st1.seat i).released = 0) := by
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc
      obtain ⟨b, e, _⟩ := keepWaiting_eq st ((st.seat s).took a)
      rw [e]
      exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc
      obtain ⟨b, e, _⟩ := keepWaiting_eq st ((st.seat s).movedOut a)
      rw [e]
      exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc
      exact Or.inl (setSeat_released
        (show ((traded (st.seat s) k q p).boundTo (waitG st)).released = _ from
          (traded_fields (st.seat s) k q p).2.2.2.2.2) i)
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · rename_i k rest _
      split at hc
      · rename_i ho
        cases hc
        by_cases hi : i = k
        · subst hi
          right
          refine ⟨rfl, ho, ?_⟩
          show ((setSeat st i (st.seat i).retaken).seat i).released = 0
          rw [setSeat_eq]; rfl
        · left
          show ((setSeat st k (st.seat k).retaken).seat i).released = _
          rw [setSeat_ne _ _ hi]
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc; exact Or.inl rfl
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact Or.inl (by rw [(markDebts_fields st ms).2.2.2.2])
  | owe ms =>
    simp only [core] at hc; cases hc
    exact Or.inl (by rw [(armOwing_fields st ms).2.2.2.2])
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat, writeRow_seat])
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      left
      rw [(markDebts_fields _ ms).2.2.2.2, writeRow_seat]
      exact setSeat_released (by rfl) i
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (setSeat_released (by rfl) i)
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inl (by rw [writeRow_seat])
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact Or.inl rfl

/-- `released` of a seat rises only at a moment when its profit does not wait: across a step
after which seat `i` waits, it keeps its `released`, except that a retake resets the
retaken seat's, a seat given back, to zero. -/
theorem released_frozen_while_bound {st st' : State} {op : Op} (h : step st op = some st')
    {i : Nat} (hw : seatWaits st' i = true) :
    (st'.seat i).released = (st.seat i).released ∨
      (op = .retake ∧ (st.seat i).isOpen = false ∧ (st'.seat i).released = 0) := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  rw [observe_seatWaits] at hw
  rw [observe_seat_waits hw]
  exact core_released hc i

/-- With bit 15 closed, `released` rises only at a moment when nothing waits. -/
theorem released_frozen_while_waiting {st st' : State} {op : Op} (h : step st op = some st')
    (hoff : st'.groupWait = false) (hw : waiting st' = true) (i : Nat) :
    (st'.seat i).released = (st.seat i).released ∨
      (op = .retake ∧ (st.seat i).isOpen = false ∧ (st'.seat i).released = 0) :=
  released_frozen_while_bound h (by rw [seatWaits_off i hoff]; exact hw)

/-- While a seat's profit waits, nothing moves from its collateral to spot. -/
theorem moveOut_refused_while_waiting (st : State) (s a : Nat) (hw : seatWaits st s = true) :
    step st (.moveOut s a) = none := by
  unfold step
  simp only [core]
  rw [ite_eq_right (fun hg => by have := hg.2.2.2.1; rw [hw] at this; cases this)]
  rfl

/-! ## 3. A seat given back carries no principal and no bits into its next owner -/

theorem giveBack_no_principal {st st' : State} {s : Nat} (h : step st (.giveBack s) = some st') :
    (st'.seat s).isOpen = false ∧ (st'.seat s).principal = 0 := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
    rw [observe_isOpen, observe_principal]
    dsimp only
    rw [setSeat_eq]
    exact ⟨rfl, rfl⟩
  · cases hc

/-- A seat given back holds no bits, so its wait binds nobody. -/
theorem giveBack_no_bits {st st' : State} {s : Nat} (h : step st (.giveBack s) = some st')
    (g : Nat) : (st'.seat s).bits g = false := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
    rw [observe_bits]
    dsimp only
    rw [setSeat_eq]
    rfl
  · cases hc

/-- The withdrawal that empties its seat gives the seat back: closed, with no principal and
no bits. -/
theorem leave_gives_back {st st' : State} {s a : Nat} (h : step st (.leave s a) = some st') :
    (st'.seat s).isOpen = false ∧ (st'.seat s).principal = 0 ∧ ∀ g, (st'.seat s).bits g = false := by
  obtain ⟨st1, hc, e⟩ := step_core h
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
    rw [observe_isOpen, observe_principal, observe_bits]
    dsimp only
    rw [setSeat_eq]
    exact ⟨rfl, rfl, fun _ => rfl⟩
  · cases hc

theorem closed_no_principal {st : State} (h : Reachable st) {s : Nat}
    (hc : (st.seat s).isOpen = false) : (st.seat s).principal = 0 :=
  ((reachable_inv h).closed s hc).1

theorem closed_no_bits {st : State} (h : Reachable st) {s : Nat}
    (hc : (st.seat s).isOpen = false) (g : Nat) : (st.seat s).bits g = false :=
  ((reachable_inv h).closed s hc).2.2 g

/-- A retake opens the seat given back last for a new owner, with no principal and nothing
paid in or taken out yet. -/
theorem retake_no_principal {st st' : State} (h : Reachable st) (hs : step st .retake = some st') :
    ∃ k rest, st.free = k :: rest ∧ st'.free = rest ∧ (st.seat k).isOpen = false ∧
      (st'.seat k).isOpen = true ∧ (st'.seat k).principal = 0 ∧ (st'.seat k).paidIn = 0 ∧
      (st'.seat k).withdrawn = 0 := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
  · rename_i k rest hf
    split at hc
    · rename_i ho
      cases hc
      have hz := closed_no_principal h ho
      refine ⟨k, rest, hf, by rw [observe_free], ho, ?_, ?_, ?_, ?_⟩
      · rw [observe_isOpen]; dsimp only; rw [setSeat_eq]; rfl
      · rw [observe_principal]; dsimp only; rw [setSeat_eq]; exact hz
      · rw [observe_paidIn]; dsimp only; rw [setSeat_eq]; rfl
      · rw [observe_withdrawn]; dsimp only; rw [setSeat_eq]; rfl
    · cases hc

/-- The new owner of a seat starts bound to no group. -/
theorem retake_no_bits {st st' : State} (h : Reachable st) (hs : step st .retake = some st')
    {k : Nat} (hk : st.free.head? = some k) (g : Nat) : (st'.seat k).bits g = false := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  simp only [core] at hc
  split at hc
  · cases hc
  · rename_i k' rest hf
    rw [hf] at hk
    have e : k' = k := Option.some.inj hk
    subst e
    split at hc
    · rename_i ho
      cases hc
      rw [observe_bits]
      dsimp only
      rw [setSeat_eq]
      exact closed_no_bits h ho g
    · cases hc

/-- The new owner of a seat can withdraw nothing while its profit waits until it pays in. -/
theorem retake_waiting_limit {st st' : State} (h : Reachable st) (hs : step st .retake = some st')
    {k : Nat} (hk : st.free.head? = some k) (hw : seatWaits st' k = true) : limit st' k = 0 := by
  obtain ⟨k', rest, hf, _, _, _, hp, _⟩ := retake_no_principal h hs
  rw [hf] at hk
  have e : k' = k := Option.some.inj hk
  rw [← e] at hw ⊢
  have := limit_waiting_le_principal st' k' hw
  omega

/-! ## 4. Debt marks -/

/-- While a market of the book carries a mark, profit waits exchange-wide. -/
theorem marked_waits (st : State) {m : Nat} (hm : m < st.nM) (hd : (st.row m).debt = true) :
    waiting st = true := by
  unfold waiting
  rw [anyUnsettled_of st.row st.now hm (unsettledAt_of (debt_unsettled hd)), Bool.true_or]

/-- While a market of the book carries an owing mark and its mark may not act, profit waits,
read at that moment: a feed that stops writes nothing. -/
theorem owing_waits (st : State) {m : Nat} (hm : m < st.nM) (ho : (st.row m).owing = true)
    (ha : (st.row m).mayAct st.now = false) : waiting st = true := by
  unfold waiting
  rw [anyUnsettled_of st.row st.now hm (by
      unfold Row.unsettledAt
      exact decide_eq_true (Or.inr ⟨ho, ha⟩)),
    Bool.true_or]

theorem keeps_closed (r : Row) : r.debt = true → ({ r with closed := true }).debt = true := id
theorem keeps_open (r : Row) : r.debt = true → ({ r with closed := false }).debt = true := id

theorem writeRow_clear_at {st : State} {k m : Nat} {f : Row → Row}
    (hd' : ((writeRow st k f).row m).debt = false) (hd : (st.row m).debt = true) :
    m = k ∧ ((writeRow st k f).row m).settledAt = st.now := by
  by_cases hkm : m = k
  · subst hkm
    refine ⟨rfl, ?_⟩
    rw [writeRow_eq] at hd' ⊢
    by_cases hne : f (st.row m) = st.row m
    · rw [ite_eq_left hne, hd] at hd'; cases hd'
    · rw [ite_eq_right hne]
      exact written_settled_of _ _ _ (unsettledAt_of (debt_unsettled hd))
  · rw [writeRow_ne _ _ hkm, hd] at hd'; cases hd'

/-- The first write of a wind-down pauses the row, so a mark on it stays. -/
theorem pause_keeps_debt {st : State} {m : Nat} (hh : Health) (hd : (st.row m).debt = true) :
    ((writeRow st m (fun r => { r with halted := true, health := hh })).row m).debt = true := by
  rw [writeRow_eq]
  split
  · exact hd
  · rw [written_debt]
    exact decide_eq_true ⟨hd, by simp [Row.mayAct]⟩

theorem markDebts_write_clear {st : State} {k m : Nat} {f : Row → Row} {ms : List Nat}
    (hd' : ((markDebts (writeRow st k f) ms).row m).debt = false) (hd : (st.row m).debt = true) :
    m = k := by
  cases hw : ((writeRow st k f).row m).debt
  · exact (writeRow_clear_at hw hd).1
  · rw [markDebts_keeps ms hw] at hd'; cases hd'

/-- A mark is cleared only by the start of the market's wind-down, or by a write after which
its market's mark may act and which leaves the owing mark in its place; either way the write
stamps `settledAt` at that moment. -/
theorem step_converts_debt {st st' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (hd : (st.row m).debt = true) (hd' : (st'.row m).debt = false) :
    (op = .windDown m ∨ ((st'.row m).mayAct st'.now = true ∧ (st'.row m).owing = true)) ∧
      (st'.row m).settledAt = st'.now := by
  have hi := reachable_inv h
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row] at hd' ⊢
  rw [observe_now]
  have seat_case : ∀ {st0 : State}, (st0.row m).debt = false → st0.row = st.row → False := by
    intro st0 e r
    rw [r, hd] at e; cases e
  have write_case : ∀ {k : Nat} {f : Row → Row}, st1 = writeRow st k f →
      (∀ r, r.debt = true → (f r).debt = true) →
      (Or (op = .windDown m) ((st1.row m).mayAct st1.now = true ∧ (st1.row m).owing = true)) ∧
        (st1.row m).settledAt = st1.now := by
    intro k f e hk
    subst e
    rw [writeRow_now]
    obtain ⟨_, h2, h3, h4⟩ := writeRow_clear hk (hi.rows m) hd hd'
    exact ⟨Or.inr ⟨h2, h3⟩, h4⟩
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact (seat_case hd' rfl).elim
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc
    change (st.row m).debt = false at hd'
    rw [hd] at hd'; cases hd'
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl keeps_closed
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl keeps_open
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    rw [markDebts_keeps ms hd] at hd'; cases hd'
  | owe ms =>
    simp only [core] at hc; cases hc
    rw [armOwing_keeps_debt ms hi.rows hd] at hd'; cases hd'
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      by_cases hkm : m = k
      · subst hkm
        refine ⟨Or.inl rfl, ?_⟩
        rw [writeRow_now]
        exact (writeRow_clear_at hd' (pause_keeps_debt _ hd)).2
      · rw [writeRow_ne _ _ hkm, writeRow_ne _ _ hkm, hd] at hd'; cases hd'
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exfalso
      have hk := markDebts_write_clear hd' hd
      subst hk
      have := ((hi.rows (st.seat s).pm).wound hg.2.2.2.2).2.1
      rw [hd] at this; cases this
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_case rfl (fun r e => e)
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact (seat_case hd' rfl).elim

/-- A mark is cleared only by a write after which its market's mark may act, or by the start
of the market's wind-down; either way the write stamps `settledAt` at that moment. -/
theorem step_clears_debt {st st' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (hd : (st.row m).debt = true) (hd' : (st'.row m).debt = false) :
    (op = .windDown m ∨ (st'.row m).mayAct st'.now = true) ∧
      (st'.row m).settledAt = st'.now :=
  have c := step_converts_debt h hs hd hd'
  ⟨c.1.imp_right And.left, c.2⟩

theorem writeRow_no_mark {st : State} {m k : Nat} {f : Row → Row}
    (hk : ∀ r, r.debt = false → (f r).debt = false) (hd : (st.row k).debt = false) :
    ((writeRow st m f).row k).debt = false := by
  by_cases hkm : k = m
  · subst hkm
    rw [writeRow_eq]
    split
    · exact hd
    · rw [written_debt, hk _ hd]; rfl
  · rw [writeRow_ne _ _ hkm]; exact hd

/-- The start of a wind-down sets no debt mark. -/
theorem windDown_no_mark {st : State} {m k : Nat} (hh : Health) (hd : (st.row k).debt = false) :
    ((writeRow (writeRow st m (fun r => { r with halted := true, health := hh })) m
      (fun r => { r with wound := true, debt := false, owing := false })).row k).debt = false :=
  writeRow_no_mark (fun _ _ => rfl) (writeRow_no_mark (fun _ e => e) hd)

/-- An arming sets no debt mark. -/
theorem armOwing_no_mark {st : State} (ms : List Nat) {k : Nat} (hd : (st.row k).debt = false) :
    ((armOwing st ms).row k).debt = false := by
  induction ms generalizing st with
  | nil => exact hd
  | cons m ms ih =>
    unfold armOwing
    apply ih
    split
    · exact writeRow_no_mark (fun r e => e) hd
    · exact hd

/-- A write of a wound-down row `k` followed by marks marks only a row that, before the
write, was not wound down and whose mark could not act. -/
theorem markDebts_write_marks {st0 st : State} {k m : Nat} {f : Row → Row} {ms : List Nat}
    (hd' : ((markDebts (writeRow st0 k f) ms).row m).debt = true) (hr : st0.row = st.row)
    (hn : st0.now = st.now) (hd : (st.row m).debt = false) (hkw : (st.row k).wound = true)
    (hk : ∀ r, (f r).debt = r.debt ∧ (f r).wound = r.wound := by intro r; exact ⟨rfl, rfl⟩) :
    (st.row m).wound = false ∧ (st.row m).mayAct st.now = false := by
  have hd0 : (st0.row m).debt = false := by rw [hr]; exact hd
  have h1 := markDebts_marks_unpriced ms (writeRow_no_mark (fun r e => (hk r).1.trans e) hd0) hd'
  by_cases hkm : m = k
  · subst hkm
    have e := (writeRow_like st0 m f).wound
    rw [(hk _).2, hr, hkw] at e
    rw [e] at h1; cases h1.1
  · rw [writeRow_ne _ _ hkm, writeRow_now, hr, hn] at h1
    exact h1

/-- A mark appears only on a market that is not wound down and whose mark may not act. -/
theorem debt_marked_unpriced {st st' : State} {op : Op} {m : Nat}
    (hs : step st op = some st') (hd : (st.row m).debt = false) (hd' : (st'.row m).debt = true) :
    (st.row m).wound = false ∧ (st.row m).mayAct st.now = false := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row] at hd'
  have seat_case : ∀ {st0 : State}, (st0.row m).debt = true → st0.row = st.row → False := by
    intro st0 e r
    rw [r, hd] at e; cases e
  have keep : ∀ {k : Nat} {f : Row → Row}, ((writeRow st k f).row m).debt = true →
      (∀ r, r.debt = false → (f r).debt = false) → False := by
    intro k f e hk
    rw [writeRow_no_mark hk hd] at e; cases e
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact (seat_case hd' rfl).elim
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc
    change (st.row m).debt = true at hd'
    rw [hd] at hd'; cases hd'
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact markDebts_marks_unpriced ms hd hd'
  | owe ms =>
    simp only [core] at hc; cases hc
    rw [armOwing_no_mark ms hd] at hd'; cases hd'
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      rw [windDown_no_mark _ hd] at hd'
      cases hd'
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exact markDebts_write_marks hd' rfl rfl hd hg.2.2.2.2
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case hd' rfl).elim
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc; exact (keep hd' (fun r e => e)).elim
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact (seat_case hd' rfl).elim

/-- A takeover is never refused, whatever the state of the markets it names, and marks every
one of them that is a market of the book, not wound down and whose mark may not act. -/
theorem takeover_marks (st : State) (ms : List Nat) :
    ∃ st', step st (.takeover ms) = some st' ∧
      ∀ k ∈ ms, k < st.nM → (st.row k).wound = false → (st.row k).mayAct st.now = false →
        (st'.row k).debt = true :=
  ⟨observe (markDebts st ms), rfl, fun _ hk hn hw ha => by
    rw [observe_row]; exact markDebts_marks hk hn hw ha⟩

/-- A settlement marks the markets it names the same way: its own guard reads none of them. -/
theorem settle_marks {st st' : State} {s : Nat} {ms : List Nat}
    (hs : step st (.settle s ms) = some st') {k : Nat} (hk : k ∈ ms) (hn : k < st.nM)
    (hw : (st.row k).wound = false) (ha : (st.row k).mayAct st.now = false) :
    (st'.row k).debt = true := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row]
  simp only [core] at hc
  split at hc
  · rename_i hg
    cases hc
    have hkp : k ≠ (st.seat s).pm := by
      intro e; rw [e, hg.2.2.2.2] at hw; cases hw
    exact markDebts_marks hk (by rw [writeRow_nM]; exact hn)
      (by rw [writeRow_ne _ _ hkp]; exact hw)
      (by rw [writeRow_ne _ _ hkp, writeRow_now]; exact ha)
  · cases hc

/-- How a step moves the clock and the stamps: the book's size and the wait never change,
time never goes back, and no `settledAt` ever decreases. -/
structure Grows (st st' : State) : Prop where
  nM : st'.nM = st.nM
  wait : st'.wait = st.wait
  now : st.now ≤ st'.now
  settled : ∀ k, (st.row k).settledAt ≤ (st'.row k).settledAt

theorem Grows.refl (st : State) : Grows st st :=
  ⟨rfl, rfl, Nat.le_refl _, fun _ => Nat.le_refl _⟩

theorem Grows.trans {a b c : State} (h1 : Grows a b) (h2 : Grows b c) : Grows a c :=
  ⟨by rw [h2.nM, h1.nM], by rw [h2.wait, h1.wait], Nat.le_trans h1.now h2.now,
    fun k => Nat.le_trans (h1.settled k) (h2.settled k)⟩

theorem Grows.same {st st' : State} (hr : st'.row = st.row) (hn : st'.now = st.now)
    (hm : st'.nM = st.nM) (hw : st'.wait = st.wait) : Grows st st' :=
  ⟨hm, hw, by rw [hn]; exact Nat.le_refl _, fun k => by rw [hr]; exact Nat.le_refl _⟩

theorem writeRow_grows {st : State} (m : Nat) (f : Row → Row) (h : RowsOk st) :
    Grows st (writeRow st m f) :=
  ⟨writeRow_nM .., writeRow_wait .., by rw [writeRow_now]; exact Nat.le_refl _,
    writeRow_settled f h⟩

theorem markDebts_grows {st : State} (ms : List Nat) (h : RowsOk st) : Grows st (markDebts st ms) :=
  ⟨(markDebts_fields st ms).2.2.2.1, (markDebts_fields st ms).2.1,
    by rw [(markDebts_fields st ms).1]; exact Nat.le_refl _, markDebts_settled ms h⟩

theorem armOwing_grows {st : State} (ms : List Nat) (h : RowsOk st) : Grows st (armOwing st ms) :=
  ⟨(armOwing_fields st ms).2.2.2.1, (armOwing_fields st ms).2.1,
    by rw [(armOwing_fields st ms).1]; exact Nat.le_refl _, armOwing_settled ms h⟩

theorem write_marks_grows {st st0 : State} {k : Nat} {hh : Health} (ms : List Nat) (h : RowsOk st)
    (hr : st0.row = st.row) (hn : st0.now = st.now) (hm : st0.nM = st.nM)
    (hw : st0.wait = st.wait) :
    Grows st (markDebts (writeRow st0 k (fun r => { r with health := hh })) ms) := by
  have h0 : RowsOk st0 := by intro j; rw [hr, hn]; exact h j
  exact Grows.trans (Grows.trans (Grows.same hr hn hm hw) (writeRow_grows k _ h0))
    (markDebts_grows ms (writeRow_rowsOk h0 (shape_health (h0 k) hh)))

theorem core_grows {st st1 : State} {op : Op} (h : Inv st) (hc : core st op = some st1) :
    Grows st st1 := by
  cases op with
  | tick d =>
    simp only [core] at hc; cases hc
    exact ⟨rfl, rfl, Nat.le_add_right _ _, fun _ => Nat.le_refl _⟩
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact markDebts_grows ms h.rows
  | owe ms =>
    simp only [core] at hc; cases hc
    exact armOwing_grows ms h.rows
  | windDown k =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exact Grows.trans (writeRow_grows _ _ h.rows)
        (writeRow_grows _ _ (writeRow_rowsOk h.rows
          (shape_unwound (h.rows k).settled (h.rows k).published hg.2.1)))
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      exact write_marks_grows ms h.rows rfl rfl rfl rfl
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_grows _ _ h.rows
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact Grows.same rfl rfl rfl rfl
      · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact Grows.same rfl rfl rfl rfl
    · cases hc

theorem step_grows {st st' : State} {op : Op} (h : Inv st) (hs : step st op = some st') :
    Grows st st' := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  exact Grows.trans (core_grows h hc) (Grows.same rfl rfl rfl rfl)

theorem steps_grows {st st' : State} (h : Inv st) (hs : Steps st st') : Grows st st' ∧ Inv st' := by
  induction hs with
  | refl => exact ⟨Grows.refl _, h⟩
  | cons op hs1 _ ih =>
    have h1 := step_inv h hs1
    obtain ⟨g, hi⟩ := ih h1
    exact ⟨Grows.trans (step_grows h hs1) g, hi⟩

/-- Once a step clears a mark at time `t`, profit waits exchange-wide at every later state
before `t + wait`, whatever happens in between. -/
theorem wait_runs_from_clear {st st' st'' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (hm : m < st.nM) (hd : (st.row m).debt = true)
    (hd' : (st'.row m).debt = false) (hss : Steps st' st'') (ht : st''.now < st'.now + st'.wait) :
    waiting st'' = true := by
  have hi := reachable_inv h
  have hstamp := (step_clears_debt h hs hd hd').2
  have g1 := step_grows hi hs
  obtain ⟨g2, _⟩ := steps_grows (step_inv hi hs) hss
  apply waiting_of_settled st'' (m := m)
  · rw [g2.nM, g1.nM]; exact hm
  · have := g2.settled m
    rw [g2.wait]
    omega

/-! ## 5. No mark survives forever -/

/-- No reachable state has a mark on a market whose mark may act. -/
theorem live_no_debt {st : State} (h : Reachable st) {m : Nat}
    (ha : (st.row m).mayAct st.now = true) : (st.row m).debt = false := by
  cases hd : (st.row m).debt
  · rfl
  · have e := ((reachable_inv h).rows m).debt hd
    rw [ha] at e; cases e

/-- No reachable state has a mark on a wound-down market. -/
theorem wound_no_debt {st : State} (h : Reachable st) {m : Nat} (hp : (st.row m).wound = true) :
    (st.row m).debt = false :=
  (((reachable_inv h).rows m).wound hp).2.1

/-- No reachable state has an owing mark on a wound-down market. -/
theorem wound_no_owing {st : State} (h : Reachable st) {m : Nat} (hp : (st.row m).wound = true) :
    (st.row m).owing = false :=
  (((reachable_inv h).rows m).wound hp).2.2

theorem steps_reachable {st st' : State} (h : Reachable st) (hs : Steps st st') : Reachable st' := by
  induction hs with
  | refl => exact h
  | cons op hs1 _ ih => exact ih (Reachable.step op h hs1)

theorem step_write {st : State} {op : Op} {m : Nat} {f : Row → Row}
    (hc : core st op = some (writeRow st m f)) :
    ∃ st', step st op = some st' ∧ Like (f (st.row m)) (st'.row m) ∧ st'.nM = st.nM ∧
      st'.now = st.now := by
  refine ⟨observe (writeRow st m f), ?_, ?_, ?_, ?_⟩
  · unfold step; rw [hc]; rfl
  · rw [observe_row]; exact writeRow_like st m f
  · rw [observe_nM, writeRow_nM]
  · rw [observe_now, writeRow_now]

/-- Every mark can be cleared: a healthy feed, the resume, the open and a fresh price clear
it, and a wound-down market carries none. -/
theorem debt_clearable {st : State} (h : Reachable st) {m : Nat} (hm : m < st.nM) :
    ∃ st', Steps st st' ∧ (st'.row m).debt = false := by
  cases hp : (st.row m).wound
  · have c1 : core st (.health m .healthy) =
        some (writeRow st m (fun r => { r with health := .healthy })) := by
      simp only [core]; rw [ite_eq_left ⟨hm, hp⟩]
    obtain ⟨s1, e1, l1, n1, _⟩ := step_write c1
    have p1 : (s1.row m).wound = false := l1.wound.trans hp
    have m1 : m < s1.nM := by rw [n1]; exact hm
    have c2 : core s1 (.resume m) =
        some (writeRow s1 m (fun r => { r with halted := false })) := by
      simp only [core]; rw [ite_eq_left ⟨m1, p1⟩]
    obtain ⟨s2, e2, l2, n2, _⟩ := step_write c2
    have p2 : (s2.row m).wound = false := l2.wound.trans p1
    have m2 : m < s2.nM := by rw [n2]; exact m1
    have c3 : core s2 (.openMarket m) =
        some (writeRow s2 m (fun r => { r with closed := false })) := by
      simp only [core]; rw [ite_eq_left ⟨m2, p2⟩]
    obtain ⟨s3, e3, l3, n3, _⟩ := step_write c3
    have p3 : (s3.row m).wound = false := l3.wound.trans p2
    have m3 : m < s3.nM := by rw [n3]; exact m2
    have c4 : core s3 (.price m 1) =
        some (writeRow s3 m (fun r => { r with mark := 1, published := s3.now })) := by
      simp only [core]; rw [ite_eq_left ⟨m3, p3, Nat.one_pos⟩]
    obtain ⟨s4, e4, l4, _, t4⟩ := step_write c4
    have hr4 : Reachable s4 :=
      Reachable.step _ (Reachable.step _ (Reachable.step _ (Reachable.step _ h e1) e2) e3) e4
    refine ⟨s4, Steps.cons _ e1 (Steps.cons _ e2 (Steps.cons _ e3 (Steps.cons _ e4
      (Steps.refl _)))), ?_⟩
    have hh4 : (s4.row m).health = .healthy :=
      l4.health.trans (l3.health.trans (l2.health.trans l1.health))
    have mk4 : (s4.row m).mark = 1 := l4.mark
    have pb4 : (s4.row m).published = s4.now := l4.published.trans t4.symm
    have cl4 : (s4.row m).closed = false := l4.closed.trans l3.closed
    have hl4 : (s4.row m).halted = false := l4.halted.trans (l3.halted.trans l2.halted)
    have w4 : (s4.row m).wound = false := l4.wound.trans p3
    apply live_no_debt hr4
    unfold Row.mayAct Row.fresh
    rw [mk4, hh4, pb4, cl4, hl4, w4]
    apply decide_eq_true
    refine ⟨rfl, rfl, rfl, rfl, ?_⟩
    apply decide_eq_true
    exact ⟨rfl, Nat.one_pos, by decide, Nat.le_refl _, by omega⟩
  · exact ⟨st, Steps.refl _, wound_no_debt h hp⟩

theorem run_reachable (f : Nat → State) (h0 : Reachable (f 0))
    (hstep : ∀ k, ∃ op, step (f k) op = some (f (k + 1))) (k : Nat) : Reachable (f k) := by
  induction k with
  | zero => exact h0
  | succ k ih =>
    obtain ⟨op, e⟩ := hstep k
    exact Reachable.step op ih e

/-- The liveness form: in an endless run where market `m`'s mark keeps coming back able to
act, or the market is wound down, its mark never survives, since from any moment a later one
carries none. -/
theorem debt_not_forever (f : Nat → State) (m : Nat) (h0 : Reachable (f 0))
    (hstep : ∀ k, ∃ op, step (f k) op = some (f (k + 1)))
    (hfair : ∀ k, ∃ j, k ≤ j ∧ (((f j).row m).wound = true ∨
      ((f j).row m).mayAct (f j).now = true)) :
    ∀ k, ∃ j, k ≤ j ∧ ((f j).row m).debt = false := by
  intro k
  obtain ⟨j, hj, hc⟩ := hfair k
  refine ⟨j, hj, ?_⟩
  have hr := run_reachable f h0 hstep j
  rcases hc with hp | ha
  · exact wound_no_debt hr hp
  · exact live_no_debt hr ha

/-! ## 6. The owing mark -/

/-- An owing mark clears only at the start of the market's wind-down, or at a write that
finds the stored row's mark acting `OWING_LAPSE` after its `settledAt`. -/
theorem owing_lapses {st st' : State} {op : Op} {m : Nat} (h : Reachable st)
    (hs : step st op = some st') (ho : (st.row m).owing = true) (ho' : (st'.row m).owing = false) :
    op = .windDown m ∨
      ((st.row m).mayAct st.now = true ∧ OWING_LAPSE ≤ st.now - (st.row m).settledAt) := by
  have hi := reachable_inv h
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_row] at ho'
  have seat_case : ∀ {st0 : State}, (st0.row m).owing = false → st0.row = st.row → False := by
    intro st0 e r
    rw [r, ho] at e; cases e
  have write_case : ∀ {k : Nat} {f : Row → Row}, st1 = writeRow st k f →
      (∀ r, r.owing = true → (f r).owing = true) →
      (st.row m).mayAct st.now = true ∧ OWING_LAPSE ≤ st.now - (st.row m).settledAt := by
    intro k f e hk
    subst e
    exact (writeRow_owing hk ho ho').2
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact (seat_case ho' rfl).elim
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc
    change (st.row m).owing = false at ho'
    rw [ho] at ho'; cases ho'
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    rw [markDebts_keeps_owing ms ho] at ho'; cases ho'
  | owe ms =>
    simp only [core] at hc; cases hc
    rw [armOwing_keeps_owing ms ho] at ho'; cases ho'
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      by_cases hkm : m = k
      · subst hkm; exact Or.inl rfl
      · rw [writeRow_ne _ _ hkm, writeRow_ne _ _ hkm, ho] at ho'; cases ho'
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · rename_i hg
      cases hc
      exfalso
      have hkp : m ≠ (st.seat s).pm := by
        intro e
        have := ((hi.rows (st.seat s).pm).wound hg.2.2.2.2).2.2
        rw [← e, ho] at this; cases this
      rw [markDebts_keeps_owing ms (by rw [writeRow_ne _ _ hkp]; exact ho)] at ho'
      cases ho'
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact (seat_case ho' rfl).elim
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc; exact Or.inr (write_case rfl (fun r e => e))
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact (seat_case ho' rfl).elim

/-- The liveness form: in an endless run where market `m` is wound down, or keeps coming to a
moment at which its mark acts `OWING_LAPSE` after its `settledAt` and a price is written that
changes its row, its owing mark never survives, since from any moment a later one carries
none. -/
theorem owing_not_forever (f : Nat → State) (m : Nat) (h0 : Reachable (f 0))
    (hstep : ∀ k, ∃ op, step (f k) op = some (f (k + 1)))
    (hfair : ∀ k, ∃ j, k ≤ j ∧ (((f j).row m).wound = true ∨
      (((f j).row m).mayAct (f j).now = true ∧ ((f j).row m).settledAt + OWING_LAPSE ≤ (f j).now ∧
        (∃ x, step (f j) (.price m x) = some (f (j + 1))) ∧ (f (j + 1)).row m ≠ (f j).row m))) :
    ∀ k, ∃ j, k ≤ j ∧ ((f j).row m).owing = false := by
  intro k
  obtain ⟨j, hj, hc⟩ := hfair k
  rcases hc with hp | ⟨ha, ht, ⟨x, hx⟩, hne⟩
  · exact ⟨j, hj, wound_no_owing (run_reachable f h0 hstep j) hp⟩
  · refine ⟨j + 1, Nat.le_succ_of_le hj, ?_⟩
    obtain ⟨st1, hc, e⟩ := step_core hx
    simp only [core] at hc
    split at hc
    · cases hc
      rw [e, observe_row] at hne ⊢
      exact writeRow_lapses (fun _ => rfl) ha ht hne
    · cases hc


/-! ## 7. The group wait against today's -/

theorem anyM_congr {p q : Nat → Bool} {k : Nat} (h : ∀ m, m < k → p m = q m) :
    anyM p k = anyM q k := by
  induction k with
  | zero => rfl
  | succ k ih => rw [anyM, anyM, ih (fun m hm => h m (by omega)), h k (by omega)]

theorem within_mono {st : State} {t t' : Nat} (hw : within st t = true) (ht : t ≤ t') :
    within st t' = true := by
  rw [within_iff] at *; omega

theorem within_now {st : State} (h : MIN_WAIT ≤ st.wait) : within st st.now = true := by
  rw [within_iff]; unfold MIN_WAIT at h; omega

/-- While a group waits, today's exchange-wide wait holds. -/
theorem waiting_of_waitG {st : State} {g : Nat} (hg : waitG st g = true) : waiting st = true := by
  obtain ⟨m, hm, _, hw⟩ := (waitG_iff st g).mp hg
  rcases hw with hi | hr | ht
  · exact waiting_of_unsettled st hm (incident_unsettledAt hi)
  · exact waiting_of_unsettled st hm (recordAt_unsettledAt hr)
  · exact waiting_of_settled st hm (within_iff.mp ht)

/-- The scoped wait is never stricter than today's: a seat whose profit waits, whatever bit
15 holds, would wait under today's exchange-wide wait. A page stamp is at most a row's own
stamp, which is at most its `settledAt` (`stampsWide_settled`). -/
theorem seatWaits_imp_waiting {st : State} (h : Inv st) {s : Nat} (hw : seatWaits st s = true) :
    waiting st = true := by
  cases e : st.groupWait with
  | false => rw [seatWaits_off s e] at hw; exact hw
  | true =>
    rw [seatWaits_on s e, Bool.or_eq_true] at hw
    rcases hw with ha | hb
    · obtain ⟨m, hm, hc⟩ := (waitAll_iff st).mp ha
      rcases hc with hi | hr | ht
      · exact waiting_of_unsettled st hm (incident_unsettledAt hi)
      · exact waiting_of_unsettled st hm (recordAt_unsettledAt hr)
      · have ht := within_iff.mp ht
        rcases (h.pages (page m)).2 with z | ⟨k, hk, _, hle⟩
        · apply waiting_of_settled st hm
          rw [z] at ht
          omega
        · apply waiting_of_settled st hk
          have := (h.rows k).wide
          omega
    · obtain ⟨g, _, hg⟩ := (bound_groups st _).mp hb
      exact waiting_of_waitG hg

/-- The same state with bit 15 closed reads today's exchange-wide wait. -/
theorem seatWaits_closed (st : State) (s : Nat) :
    seatWaits { st with groupWait := false } s = waiting st :=
  rfl

/-- With bit 15 open the waits never refuse what bit 15 closed lets out: a collateral
withdrawal or a move to spot that passes on the same state with bit 15 closed passes, and
`limit` is never smaller. -/
theorem open_never_stricter {st : State} (h : Inv st) (s a : Nat) :
    (withdrawOk { st with groupWait := false } s a → withdrawOk st s a) ∧
      (moveOutOk { st with groupWait := false } s a → moveOutOk st s a) ∧
      limit { st with groupWait := false } s ≤ limit st s := by
  have hw : seatWaits st s = true → seatWaits { st with groupWait := false } s = true :=
    fun hs => by rw [seatWaits_closed]; exact seatWaits_imp_waiting h hs
  refine ⟨fun ⟨h1, h2, h3, h4, h5⟩ => ⟨h1, h2, fun hs => h3 (hw hs), h4, h5⟩,
    fun ⟨h1, h2, h3, h4, h5⟩ => ⟨h1, h2, ?_, h4, h5⟩, ?_⟩
  · cases e : seatWaits st s
    · rfl
    · rw [hw e] at h3; cases h3
  · have e : limit { st with groupWait := false } s =
        if (st.seat s).isOpen = true ∧ valued st (st.seat s) = true then
          (if seatWaits { st with groupWait := false } s = true then
            min (marginFree st (st.seat s)).toNat (cap (st.seat s))
          else (marginFree st (st.seat s)).toNat) else 0 := rfl
    rw [e]
    unfold limit
    dsimp only
    split
    · cases hs : seatWaits st s
      · simp only [Bool.false_eq_true, ↓reduceIte]
        split
        · exact Nat.min_le_left _ _
        · exact Nat.le_refl _
      · simp only [hw hs, ↓reduceIte]
        exact Nat.le_refl _
    · exact Nat.le_refl _

/-- A seat whose bits hold `g` waits whenever `g` waits, whatever bit 15 holds. -/
theorem seatWaits_of_waitG {st : State} {s g : Nat} (hb : (st.seat s).bits g = true)
    (hg : waitG st g = true) : seatWaits st s = true := by
  cases e : st.groupWait with
  | false => rw [seatWaits_off s e]; exact waiting_of_waitG hg
  | true => rw [seatWaits_on s e, (bound_groups st _).mpr ⟨g, hb, hg⟩, Bool.or_true]

/-- A seat bound to a group waits wherever today's wait would hold it on one of that group's
markets: while the market has an incident or a record, and for `wait` after its
`settledAt`. -/
theorem seatWaits_of_bits {st : State} {s m : Nat} (hm : m < st.nM)
    (hb : (st.seat s).bits (st.row m).group = true)
    (hw : (st.row m).unsettledAt st.now = true ∨ st.now < (st.row m).settledAt + st.wait) :
    seatWaits st s = true := by
  refine seatWaits_of_waitG hb ((waitG_iff st _).mpr ⟨m, hm, rfl, ?_⟩)
  rcases hw with hu | ht
  · rcases unsettledAt_cases hu with hi | hr
    · exact Or.inl hi
    · exact Or.inr (Or.inl hr)
  · exact Or.inr (Or.inr (within_iff.mpr ht))

/-- For a seat whose bits are all set, the group wait is today's: a seat bound to every
group waits exactly when today's exchange-wide wait holds. -/
theorem seatWaits_all_bits {st : State} (h : Inv st) (hn : 0 < st.nM) {s : Nat}
    (hb : ∀ g, (st.seat s).bits g = true) : seatWaits st s = waiting st := by
  cases e : st.groupWait with
  | false => exact seatWaits_off s e
  | true =>
    cases hw : waiting st
    · cases hs : seatWaits st s
      · rfl
      · rw [seatWaits_imp_waiting h hs] at hw; cases hw
    · rw [seatWaits_on s e, Bool.or_eq_true]
      unfold waiting at hw
      rw [Bool.or_eq_true] at hw
      rcases hw with hu | ht
      · rw [anyUnsettled_eq, anyM_iff] at hu
        obtain ⟨m, hm, hu⟩ := hu
        left
        exact (waitAll_iff st).mpr
          ⟨m, hm, (unsettledAt_cases hu).elim Or.inl (fun r => Or.inr (Or.inl r))⟩
      · right
        obtain ⟨m, hm, hle⟩ := lastSettled_attained st.row st.nM hn
        have ht := of_decide_eq_true ht
        exact (bound_iff st _).mpr ⟨m, hm, hb _, Or.inr (Or.inr (within_iff.mpr (by omega)))⟩

/-- With bit 15 open the check reads, besides the exchange-wide wait, only the trailing wait
of each group the seat is bound to: an open incident or a record already holds every
seat. -/
theorem seatWaits_trailing {st : State} (s : Nat) (hon : st.groupWait = true) :
    seatWaits st s = (waitAll st || anyM (fun m => (st.seat s).bits (st.row m).group &&
      within st (st.row m).settledAt) st.nM) := by
  rw [seatWaits_on s hon]
  cases ha : waitAll st
  · rw [Bool.false_or, Bool.false_or]
    unfold bound
    apply anyM_congr
    intro m hm
    have hi : (st.row m).incident = false := by
      cases e : (st.row m).incident
      · rfl
      · have := (waitAll_iff st).mpr ⟨m, hm, Or.inl e⟩
        rw [ha] at this; cases this
    have hr : (st.row m).recordAt st.now = false := by
      cases e : (st.row m).recordAt st.now
      · rfl
      · have := (waitAll_iff st).mpr ⟨m, hm, Or.inr (Or.inl e)⟩
        rw [ha] at this; cases this
    rw [hi, hr, Bool.false_or, Bool.false_or]
  · rfl

/-- The page stamp gives the exchange-wide wait the rows' own stamps give: `waitAll` read
from each page's `wide_at` equals the same check read from each row's `wideAt`. -/
theorem waitAll_pages_rows {st : State} (h : Inv st) :
    waitAll st = anyM (fun m => (st.row m).incident || (st.row m).recordAt st.now ||
      within st (st.row m).wideAt) st.nM := by
  apply Bool.eq_iff_iff.mpr
  rw [waitAll_iff, anyM_iff]
  simp only [Bool.or_eq_true]
  constructor
  · rintro ⟨m, hm, hi | hr | ht⟩
    · exact ⟨m, hm, Or.inl (Or.inl hi)⟩
    · exact ⟨m, hm, Or.inl (Or.inr hr)⟩
    · rcases (h.pages (page m)).2 with z | ⟨k, hk, _, hle⟩
      · rw [z] at ht
        exact ⟨m, hm, Or.inr (within_mono ht (Nat.zero_le _))⟩
      · exact ⟨k, hk, Or.inr (within_mono ht hle)⟩
  · rintro ⟨m, hm, (hi | hr) | ht⟩
    · exact ⟨m, hm, Or.inl hi⟩
    · exact ⟨m, hm, Or.inr (Or.inl hr)⟩
    · exact ⟨m, hm, Or.inr (Or.inr (within_mono ht (h.wide m)))⟩

/-- A page's `wide_at` is zero or at most the `wideAt` of a market on the page, and never
earlier than any of its rows' `wideAt`: it is the latest of them. -/
theorem wide_is_page_max {st : State} (h : Inv st) (p : Nat) :
    (st.wide p = 0 ∨ ∃ m, m < st.nM ∧ page m = p ∧ st.wide p ≤ (st.row m).wideAt) ∧
      ∀ m, page m = p → (st.row m).wideAt ≤ st.wide p :=
  ⟨(h.pages p).2, fun m hp => hp ▸ h.wide m⟩

/-! ## 8. What holds every seat -/

/-- An open incident on any market holds every seat, whatever bit 15 holds. -/
theorem incident_holds_every_seat {st : State} {m : Nat} (hm : m < st.nM)
    (hi : (st.row m).incident = true) (s : Nat) : seatWaits st s = true := by
  cases e : st.groupWait with
  | false => rw [seatWaits_off s e]; exact waiting_of_unsettled st hm (incident_unsettledAt hi)
  | true => rw [seatWaits_on s e, (waitAll_iff st).mpr ⟨m, hm, Or.inl hi⟩, Bool.true_or]

/-- A record on any market at the moment (a shortfall, a debt mark, or an owing mark while
the mark may not act) holds every seat, whatever bit 15 holds. -/
theorem record_holds_every_seat {st : State} {m : Nat} (hm : m < st.nM)
    (hr : (st.row m).recordAt st.now = true) (s : Nat) : seatWaits st s = true := by
  cases e : st.groupWait with
  | false => rw [seatWaits_off s e]; exact waiting_of_unsettled st hm (recordAt_unsettledAt hr)
  | true => rw [seatWaits_on s e, (waitAll_iff st).mpr ⟨m, hm, Or.inr (Or.inl hr)⟩, Bool.true_or]

/-- A debt mark on any market holds every seat. -/
theorem marked_holds_every_seat {st : State} {m : Nat} (hm : m < st.nM)
    (hd : (st.row m).debt = true) (s : Nat) : seatWaits st s = true :=
  record_holds_every_seat hm (debt_recordAt hd) s

/-- An owing mark on any market holds every seat at every moment its mark may not act, read
at that moment with no write: a feed that stops holds every seat. -/
theorem owing_holds_every_seat {st : State} {m : Nat} (hm : m < st.nM)
    (ho : (st.row m).owing = true) (ha : (st.row m).mayAct st.now = false) (s : Nat) :
    seatWaits st s = true := by
  refine record_holds_every_seat hm ?_ s
  unfold Row.recordAt
  exact decide_eq_true (Or.inr (Or.inr ⟨ho, ha⟩))

/-- With bit 15 open, every seat waits for `wait` after the `wide_at` of a page that holds a
market. -/
theorem wide_holds_every_seat {st : State} {m : Nat} (hm : m < st.nM)
    (hon : st.groupWait = true) (ht : st.now < st.wide (page m) + st.wait) (s : Nat) :
    seatWaits st s = true := by
  rw [seatWaits_on s hon, (waitAll_iff st).mpr ⟨m, hm, Or.inr (Or.inr (within_iff.mpr ht))⟩,
    Bool.true_or]

/-- Bit 15 opens only at a moment when today's exchange-wide wait does not hold. -/
theorem gate_opens_only_when_settled {st st' : State} (hs : step st (.gate true) = some st')
    (hoff : st.groupWait = false) : waiting st = false := by
  obtain ⟨st1, hc, _⟩ := step_core hs
  simp only [core] at hc
  split at hc
  · cases hc
  · rename_i hg
    cases e : waiting st
    · rfl
    · exact (hg ⟨trivial, hoff, e⟩).elim

/-! ## 9. Value realized while a group waits stays bound to it -/

/-- The operations that realize value into seat `i`: a trade result, a settlement, a vault
claim. -/
def Op.realizes : Op → Nat → Bool
  | .gain s _, i => decide (s = i)
  | .lose s _, i => decide (s = i)
  | .trade s _ _ _, i => decide (s = i)
  | .settle s _, i => decide (s = i)
  | .claim s _, i => decide (s = i)
  | _, _ => false

/-- The operations that give seat `i` back: by itself, or by the withdrawal that empties it. -/
def Op.givesBack : Op → Nat → Bool
  | .giveBack s, i => decide (s = i)
  | .leave s _, i => decide (s = i)
  | _, _ => false

/-- Value a seat realizes while group `g` waits, on any market, binds the seat to `g`. -/
theorem realize_binds {st st' : State} {op : Op} {s g : Nat} (hs : step st op = some st')
    (hr : op.realizes s = true) (hg : waitG st g = true) : (st'.seat s).bits g = true := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_bits]
  cases op with
  | gain k a =>
    have e : k = s := of_decide_eq_true hr
    subst e
    simp only [core] at hc; split at hc
    · cases hc; rw [setSeat_eq]; exact hg
    · cases hc
  | lose k a =>
    have e : k = s := of_decide_eq_true hr
    subst e
    simp only [core] at hc; split at hc
    · cases hc; rw [setSeat_eq]; exact hg
    · cases hc
  | trade k m q p =>
    have e : k = s := of_decide_eq_true hr
    subst e
    simp only [core] at hc; split at hc
    · cases hc; rw [setSeat_eq]; exact hg
    · cases hc
  | settle k ms =>
    have e : k = s := of_decide_eq_true hr
    subst e
    simp only [core] at hc; split at hc
    · cases hc
      rw [(markDebts_fields _ ms).2.2.2.2, writeRow_seat, setSeat_eq]
      exact hg
    · cases hc
  | claim k a =>
    have e : k = s := of_decide_eq_true hr
    subst e
    simp only [core] at hc; split at hc
    · cases hc; rw [setSeat_eq]; rfl
    · cases hc
  | _ => simp [Op.realizes] at hr

/-- A bit of a seat survives every step that starts while its group waits, unless the step
gives the seat back. -/
theorem bits_kept {st st' : State} {op : Op} {s g : Nat} (hs : step st op = some st')
    (hb : (st.seat s).bits g = true) (hg : waitG st g = true) (hgb : op.givesBack s = false) :
    (st'.seat s).bits g = true := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_bits]
  have set_case : ∀ {k : Nat} {x : Seat}, (k = s → x.bits g = true) →
      ((setSeat st k x).seat s).bits g = true := by
    intro k x hx
    by_cases e : s = k
    · subst e; rw [setSeat_eq]; exact hx rfl
    · rw [setSeat_ne _ _ e]; exact hb
  cases op with
  | deposit k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => by subst e; exact hb)
    · cases hc
  | depositSpot k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => by subst e; exact hb)
    · cases hc
  | withdraw k a =>
    simp only [core] at hc; split at hc
    · cases hc
      exact set_case (fun e => by subst e; refine keepWaiting_bits ?_ hg; exact hb)
    · cases hc
  | withdrawSpot k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => by subst e; exact hb)
    · cases hc
  | moveOut k a =>
    simp only [core] at hc; split at hc
    · cases hc
      exact set_case (fun e => by subst e; refine keepWaiting_bits ?_ hg; exact hb)
    · cases hc
  | moveIn k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => by subst e; exact hb)
    · cases hc
  | gain k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun _ => hg)
    · cases hc
  | lose k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun _ => hg)
    · cases hc
  | trade k m q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun _ => hg)
    · cases hc
  | giveBack k =>
    have hks : k ≠ s := of_decide_eq_false hgb
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => absurd e hks)
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact set_case (fun e => by subst e; exact hb)
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc; exact hb
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    rw [(markDebts_fields st ms).2.2.2.2]; exact hb
  | owe ms =>
    simp only [core] at hc; cases hc
    rw [(armOwing_fields st ms).2.2.2.2]; exact hb
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat, writeRow_seat]; exact hb
    · cases hc
  | settle k ms =>
    simp only [core] at hc; split at hc
    · cases hc
      rw [(markDebts_fields _ ms).2.2.2.2, writeRow_seat]
      exact set_case (fun _ => hg)
    · cases hc
  | claim k a =>
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun _ => rfl)
    · cases hc
  | leave k a =>
    have hks : k ≠ s := of_decide_eq_false hgb
    simp only [core] at hc; split at hc
    · cases hc; exact set_case (fun e => absurd e hks)
    · cases hc
  | regroup k g' =>
    simp only [core] at hc; split at hc
    · cases hc; rw [writeRow_seat]; exact hb
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact hb

theorem within_writeRow (st : State) (m : Nat) (f : Row → Row) (t : Nat) :
    within (writeRow st m f) t = within st t := by
  unfold within; rw [writeRow_now, writeRow_wait]

/-- A row that is settled and carries no owing mark holds no record at any moment. -/
theorem recordAt_false_of {r : Row} {now : Nat} (hu : r.unsettled = false) (ho : r.owing = false) :
    r.recordAt now = false := by
  cases e : r.recordAt now
  · rfl
  · have hu' := recordAt_unsettledAt e
    unfold Row.unsettledAt at hu'
    rw [hu, ho] at hu'
    simp at hu'

/-- A write of a row keeps every group's wait, as long as it leaves the row's group, or moves
a row that holds no group's wait. -/
theorem writeRow_waitG {st : State} {m : Nat} {f : Row → Row} (hw : MIN_WAIT ≤ st.wait)
    (hf : (f (st.row m)).group = (st.row m).group ∨
      ((st.row m).incident = false ∧ (st.row m).recordAt st.now = false ∧
        within st (st.row m).settledAt = false))
    {g : Nat} (hg : waitG st g = true) : waitG (writeRow st m f) g = true := by
  obtain ⟨k, hk, hkg, hc⟩ := (waitG_iff st g).mp hg
  apply (waitG_iff _ g).mpr
  rw [writeRow_nM]
  refine ⟨k, hk, ?_⟩
  rw [within_writeRow, writeRow_now]
  by_cases hkm : k = m
  · subst hkm
    have hgrp : (f (st.row k)).group = (st.row k).group := by
      rcases hf with e | ⟨hi, hr, ht⟩
      · exact e
      · exfalso
        rcases hc with e | e | e
        · rw [hi] at e; cases e
        · rw [hr] at e; cases e
        · rw [ht] at e; cases e
    rw [writeRow_eq]
    split
    · exact ⟨hkg, hc⟩
    · refine ⟨hgrp.trans hkg, Or.inr (Or.inr ?_)⟩
      rcases hc with hi | hr | ht
      · rw [written_settled_of _ _ _ (incident_unsettledAt hi)]
        exact within_now hw
      · rw [written_settled_of _ _ _ (recordAt_unsettledAt hr)]
        exact within_now hw
      · rcases written_settled (on := st.groupWait) (f (st.row k)) (st.row k) st.now with e | e <;>
          rw [e]
        · exact within_now hw
        · exact within_mono ht (Nat.le_max_left _ _)
  · rw [writeRow_ne _ _ hkm]
    exact ⟨hkg, hc⟩

theorem markDebts_waitG {st : State} (ms : List Nat) (hw : MIN_WAIT ≤ st.wait) {g : Nat}
    (hg : waitG st g = true) : waitG (markDebts st ms) g = true := by
  induction ms generalizing st with
  | nil => exact hg
  | cons m ms ih =>
    unfold markDebts
    split
    · exact ih (by rw [writeRow_wait]; exact hw) (writeRow_waitG hw (Or.inl rfl) hg)
    · exact ih hw hg

theorem armOwing_waitG {st : State} (ms : List Nat) (hw : MIN_WAIT ≤ st.wait) {g : Nat}
    (hg : waitG st g = true) : waitG (armOwing st ms) g = true := by
  induction ms generalizing st with
  | nil => exact hg
  | cons m ms ih =>
    unfold armOwing
    split
    · exact ih (by rw [writeRow_wait]; exact hw) (writeRow_waitG hw (Or.inl rfl) hg)
    · exact ih hw hg

/-- Only the clock ends a group's wait: a step that is not a tick keeps `waitG`. -/
theorem waitG_kept {st st' : State} {op : Op} (h : Inv st) (hs : step st op = some st')
    (ht : ∀ d, op ≠ .tick d) {g : Nat} (hg : waitG st g = true) : waitG st' g = true := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_waitG]
  have same : ∀ {st0 : State}, st0.row = st.row → st0.now = st.now → st0.nM = st.nM →
      st0.wait = st.wait → waitG st0 g = true := by
    intro st0 h1 h2 h3 h4; rw [waitG_eq h1 h2 h3 h4]; exact hg
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact same rfl rfl rfl rfl
      · cases hc
  | tick d => exact absurd rfl (ht d)
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact writeRow_waitG h.wait (Or.inl rfl) hg
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact markDebts_waitG ms h.wait hg
  | owe ms =>
    simp only [core] at hc; cases hc
    exact armOwing_waitG ms h.wait hg
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      exact writeRow_waitG (by rw [writeRow_wait]; exact h.wait) (Or.inl rfl)
        (writeRow_waitG h.wait (Or.inl rfl) hg)
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      refine markDebts_waitG ms ?_ (writeRow_waitG ?_ (Or.inl rfl) (same rfl rfl rfl rfl))
      · rw [writeRow_wait]; exact h.wait
      · exact h.wait
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact same rfl rfl rfl rfl
    · cases hc
  | regroup k g' =>
    simp only [core] at hc; split at hc
    · rename_i hgd
      cases hc
      rcases hgd.2 with hsame | hgd
      · exact writeRow_waitG h.wait (Or.inl hsame.symm) hg
      have hi : (st.row k).incident = false := by
        cases e : (st.row k).incident
        · rfl
        · have := incident_unsettled e
          rw [hgd.1] at this; cases this
      exact writeRow_waitG h.wait (Or.inr ⟨hi, recordAt_false_of hgd.1 hgd.2.1, hgd.2.2⟩) hg
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact same rfl rfl rfl rfl

/-- A run from `st` to `st''` in which group `g` waits at the start of every step and no step
gives seat `s` back. -/
inductive Held (s g : Nat) : State → State → Prop where
  | refl (st : State) : Held s g st st
  | cons {st st' st'' : State} (op : Op) : step st op = some st' → waitG st g = true →
      op.givesBack s = false → Held s g st' st'' → Held s g st st''

theorem Held.first {s g : Nat} {st st'' : State} (hh : Held s g st st'')
    (hg'' : waitG st'' g = true) : waitG st g = true := by
  cases hh with
  | refl => exact hg''
  | cons _ _ hg _ _ => exact hg

/-- Along such a run, a bit the seat holds for `g` stays set and its `released` does not
move. -/
theorem held_kept {s g : Nat} {st st'' : State} (hh : Held s g st st'') (h : Reachable st)
    (hb : (st.seat s).bits g = true) (hg'' : waitG st'' g = true) :
    (st''.seat s).bits g = true ∧ (st''.seat s).released = (st.seat s).released ∧
      Reachable st'' := by
  induction hh with
  | refl => exact ⟨hb, rfl, h⟩
  | cons op hs hg hgb hh' ih =>
    have hb' := bits_kept hs hb hg hgb
    obtain ⟨b'', r'', h''⟩ := ih (Reachable.step op h hs) hb' hg''
    refine ⟨b'', ?_, h''⟩
    rw [r'']
    rcases released_frozen_while_bound hs (seatWaits_of_waitG hb' (hh'.first hg'')) with
      e | ⟨_, ho, _⟩
    · exact e
    · exfalso
      have := ((reachable_inv h).closed s ho).2.2 g
      rw [hb] at this; cases this

/-- No ordering lets profit backed by an unbooked loss of a group leave while the group
waits: value a seat realizes while group `g` waits, on any market, by a trade result, a
settlement or a vault claim, binds the seat to `g`; across any later run in which `g` keeps
waiting and the seat is not given back, the seat's profit waits, its `released` stays what
it was before the realization, so what its owner has taken out stays within what it paid in
plus that, and it can withdraw no more than its principal. -/
theorem bound_while_group_waits {st st1 st'' : State} {op : Op} {s g : Nat} (h : Reachable st)
    (hs : step st op = some st1) (hr : op.realizes s = true) (hg : waitG st g = true)
    (hh : Held s g st1 st'') (hg'' : waitG st'' g = true) :
    seatWaits st'' s = true ∧ (st''.seat s).released = (st.seat s).released ∧
      ((st''.seat s).withdrawn : Int) ≤ (st''.seat s).paidIn + (st.seat s).released ∧
      limit st'' s ≤ (st''.seat s).principal := by
  have hb1 := realize_binds hs hr hg
  obtain ⟨b'', r'', h''⟩ := held_kept hh (Reachable.step op h hs) hb1 hg''
  have hw'' := seatWaits_of_waitG b'' hg''
  have hr1 : (st1.seat s).released = (st.seat s).released := by
    rcases released_frozen_while_bound hs (seatWaits_of_waitG hb1 (hh.first hg'')) with
      e | ⟨e, _, _⟩
    · exact e
    · subst e; simp [Op.realizes] at hr
  have hrel : (st''.seat s).released = (st.seat s).released := r''.trans hr1
  refine ⟨hw'', hrel, ?_, limit_waiting_le_principal st'' s hw''⟩
  rw [← hrel]
  exact withdrawn_le_paid_and_released h'' s

/-! ## 10. With bit 15 closed: today's wait, and the model before the group wait -/

/-- With bit 15 closed, `limit` reads today's exchange-wide wait. -/
theorem limit_off {st : State} (s : Nat) (hoff : st.groupWait = false) :
    limit st s = if (st.seat s).isOpen = true ∧ valued st (st.seat s) = true then
      (if waiting st = true then min (marginFree st (st.seat s)).toNat (cap (st.seat s))
        else (marginFree st (st.seat s)).toNat) else 0 := by
  unfold limit
  rw [seatWaits_off s hoff]

/-- With bit 15 closed, the collateral withdrawal reads today's exchange-wide wait. -/
theorem withdrawOk_off {st : State} (s a : Nat) (hoff : st.groupWait = false) :
    withdrawOk st s a ↔ 0 < a ∧ (st.seat s).isOpen = true ∧
      (waiting st = true → a ≤ cap (st.seat s)) ∧ valued st (st.seat s) = true ∧
      marginOk st (st.seat s) a := by
  unfold withdrawOk
  rw [seatWaits_off s hoff]

/-- With bit 15 closed, the move to spot reads today's exchange-wide wait. -/
theorem moveOutOk_off {st : State} (s a : Nat) (hoff : st.groupWait = false) :
    moveOutOk st s a ↔ 0 < a ∧ (st.seat s).isOpen = true ∧ waiting st = false ∧
      valued st (st.seat s) = true ∧ marginOk st (st.seat s) a := by
  unfold moveOutOk
  rw [seatWaits_off s hoff]

/-- With bit 15 closed, `observe` is today's: every seat's `released` rises only at a moment
when nothing waits exchange-wide. -/
theorem observe_off {st : State} (hoff : st.groupWait = false) :
    observe st = if waiting st = true then st else { st with seat := (fun i =>
      (st.seat i).observed (wealth st (st.seat i) + (st.seat i).withdrawn - (st.seat i).paidIn)) } := by
  unfold observe
  simp only [seatWaits_off _ hoff]
  cases waiting st <;> rfl

theorem markDebts_wide_off {st : State} (ms : List Nat) (hoff : st.groupWait = false) :
    (markDebts st ms).wide = st.wide := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold markDebts
    split
    · rw [ih (by rw [writeRow_groupWait]; exact hoff), writeRow_wide_off _ _ hoff]
    · exact ih hoff

theorem armOwing_wide_off {st : State} (ms : List Nat) (hoff : st.groupWait = false) :
    (armOwing st ms).wide = st.wide := by
  induction ms generalizing st with
  | nil => rfl
  | cons m ms ih =>
    unfold armOwing
    split
    · rw [ih (by rw [writeRow_groupWait]; exact hoff), writeRow_wide_off _ _ hoff]
    · exact ih hoff

/-- With bit 15 closed no operation writes a page, and only opening the gate opens it. -/
theorem core_off {st st1 : State} {op : Op} (hoff : st.groupWait = false)
    (hc : core st op = some st1) :
    st1.wide = st.wide ∧ ((∀ on, op ≠ .gate on) → st1.groupWait = false) := by
  have row_case : ∀ {k : Nat} {f : Row → Row},
      (writeRow st k f).wide = st.wide ∧
        ((∀ on, op ≠ .gate on) → (writeRow st k f).groupWait = false) :=
    ⟨writeRow_wide_off _ _ hoff, fun _ => by rw [writeRow_groupWait]; exact hoff⟩
  cases op with
  | deposit s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | depositSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | withdraw s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | withdrawSpot s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | moveOut s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | moveIn s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | gain s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | lose s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | trade s k q p =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | giveBack s =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | retake =>
    simp only [core] at hc; split at hc
    · cases hc
    · split at hc
      · cases hc; exact ⟨rfl, fun _ => hoff⟩
      · cases hc
  | tick d =>
    simp only [core] at hc; cases hc; exact ⟨rfl, fun _ => hoff⟩
  | closeMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | openMarket k =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | halt k =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | resume k =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | price k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | health k hh =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | record k x =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | takeover ms =>
    simp only [core] at hc; cases hc
    exact ⟨markDebts_wide_off ms hoff, fun _ => by rw [markDebts_groupWait]; exact hoff⟩
  | owe ms =>
    simp only [core] at hc; cases hc
    exact ⟨armOwing_wide_off ms hoff, fun _ => by rw [armOwing_groupWait]; exact hoff⟩
  | windDown k =>
    simp only [core] at hc; split at hc
    · cases hc
      refine ⟨?_, fun _ => ?_⟩
      · rw [writeRow_wide_off _ _ (by rw [writeRow_groupWait]; exact hoff),
          writeRow_wide_off _ _ hoff]
      · rw [writeRow_groupWait, writeRow_groupWait]; exact hoff
    · cases hc
  | settle s ms =>
    simp only [core] at hc; split at hc
    · cases hc
      refine ⟨?_, fun _ => ?_⟩
      · rw [markDebts_wide_off, writeRow_wide_off]
        all_goals first
          | rfl
          | exact hoff
          | (rw [writeRow_groupWait]; exact hoff)
      · rw [markDebts_groupWait, writeRow_groupWait]; exact hoff
    · cases hc
  | claim s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | leave s a =>
    simp only [core] at hc; split at hc
    · cases hc; exact ⟨rfl, fun _ => hoff⟩
    · cases hc
  | regroup k g =>
    simp only [core] at hc; split at hc
    · cases hc; exact row_case
    · cases hc
  | gate on =>
    simp only [core] at hc; split at hc
    · cases hc
    · cases hc; exact ⟨rfl, fun hg => absurd rfl (hg on)⟩

/-- With bit 15 closed no step writes a page byte. -/
theorem step_off_wide {st st' : State} {op : Op} (hs : step st op = some st')
    (hoff : st.groupWait = false) : st'.wide = st.wide := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_wide]
  exact (core_off hoff hc).1

/-- Bit 15 stays closed until the gate opens it. -/
theorem step_off_stays_off {st st' : State} {op : Op} (hs : step st op = some st')
    (hoff : st.groupWait = false) (hg : ∀ on, op ≠ .gate on) : st'.groupWait = false := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  rw [observe_groupWait]
  exact (core_off hoff hc).2 hg

/-- A row without what only the group wait reads: its group and `wideAt`. -/
def Row.erase (r : Row) : Row := { r with group := 0, wideAt := 0 }

/-- A seat without its wait bits. -/
def Seat.erase (x : Seat) : Seat := { x with bits := fun _ => false }

/-- A state without what the model before the group wait does not hold: the groups, the
rows' `wideAt`, the seats' bits and the pages. -/
def State.erase (st : State) : State :=
  { st with
    row := fun m => (st.row m).erase
    seat := fun i => (st.seat i).erase
    wide := fun _ => 0 }

/-- The operations of the model before the group wait: all but a vault claim, the withdrawal
that empties its seat, a group change and the gate. -/
def Op.old : Op → Bool
  | .claim _ _ => false
  | .leave _ _ => false
  | .regroup _ _ => false
  | .gate _ => false
  | _ => true

theorem erase_ext {a b : State} (h1 : a.now = b.now) (h2 : a.wait = b.wait) (h3 : a.nS = b.nS)
    (h4 : a.nM = b.nM) (h5 : a.free = b.free) (h6 : a.groupWait = b.groupWait)
    (hr : ∀ m, (a.row m).erase = (b.row m).erase)
    (hs : ∀ i, (a.seat i).erase = (b.seat i).erase) : a.erase = b.erase := by
  unfold State.erase
  rw [h1, h2, h3, h4, h5, h6, funext hr, funext hs]

theorem erase_idem (st : State) : st.erase.erase = st.erase :=
  erase_ext rfl rfl rfl rfl rfl rfl (fun _ => rfl) (fun _ => rfl)

theorem Row.eq_of_erase {r r' : Row} (h : r.erase = r'.erase) (hg : r.group = r'.group)
    (hw : r.wideAt = r'.wideAt) : r = r' := by
  cases r
  cases r'
  injection h
  subst_vars
  rfl

theorem anyUnsettled_erase (row : Nat → Row) (now k : Nat) :
    anyUnsettled (fun m => (row m).erase) now k = anyUnsettled row now k := by
  induction k with
  | zero => rfl
  | succ k ih => rw [anyUnsettled, anyUnsettled, ih] <;> rfl

theorem lastSettled_erase (row : Nat → Row) (k : Nat) :
    lastSettled (fun m => (row m).erase) k = lastSettled row k := by
  induction k with
  | zero => rfl
  | succ k ih => rw [lastSettled, lastSettled, ih] <;> rfl

theorem waiting_erase (st : State) : waiting st.erase = waiting st := by
  show (anyUnsettled (fun m => (st.row m).erase) st.now st.nM ||
    decide (st.now < lastSettled (fun m => (st.row m).erase) st.nM + st.wait)) = waiting st
  rw [anyUnsettled_erase, lastSettled_erase] <;> rfl

theorem holds_erase (st : State) (m k : Nat) : holds st.erase m k = holds st m k := by
  induction k with
  | zero => rfl
  | succ k ih => rw [holds, holds, ih] <;> rfl

theorem held_erase (st : State) (m : Nat) : held st.erase m = held st m :=
  holds_erase st m st.nS

theorem seatWaits_erase {st : State} (hoff : st.groupWait = false) (s : Nat) :
    seatWaits st.erase s = seatWaits st s := by
  rw [seatWaits_off s hoff, seatWaits_off (st := st.erase) s hoff, waiting_erase]

theorem withdrawOk_erase {st : State} (hoff : st.groupWait = false) (s a : Nat) :
    withdrawOk st.erase s a ↔ withdrawOk st s a := by
  unfold withdrawOk
  rw [seatWaits_erase hoff]
  exact Iff.rfl

theorem moveOutOk_erase {st : State} (hoff : st.groupWait = false) (s a : Nat) :
    moveOutOk st.erase s a ↔ moveOutOk st s a := by
  unfold moveOutOk
  rw [seatWaits_erase hoff]
  exact Iff.rfl

theorem keepWaiting_off {st : State} (hoff : st.groupWait = false) (x : Seat) :
    keepWaiting st x = x := by
  unfold keepWaiting; rw [hoff]

theorem upd_erase (f g : Nat → Seat) (hfg : ∀ i, (f i).erase = (g i).erase) (s : Nat)
    (x y : Seat) (hx : x.erase = y.erase) (i : Nat) : (upd f s x i).erase = (upd g s y i).erase := by
  by_cases e : i = s
  · subst e; rw [upd_eq, upd_eq]; exact hx
  · rw [upd_ne _ _ e, upd_ne _ _ e]; exact hfg i

theorem erase_setSeat {st : State} {s : Nat} {x y : Seat} (hx : x.erase = y.erase) :
    (setSeat st s x).erase = (setSeat st.erase s y).erase := by
  apply erase_ext
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · intro _; rfl
  · intro i
    show (upd st.seat s x i).erase = (upd st.erase.seat s y i).erase
    exact upd_erase st.seat st.erase.seat (fun _ => rfl) s x y hx i

theorem erase_setSeat_free {st : State} {s : Nat} {x y : Seat} (hx : x.erase = y.erase)
    (l : List Nat) :
    ({ setSeat st s x with free := l } : State).erase =
      ({ setSeat st.erase s y with free := l } : State).erase := by
  apply erase_ext
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · intro _; rfl
  · intro i
    show (upd st.seat s x i).erase = (upd st.erase.seat s y i).erase
    exact upd_erase st.seat st.erase.seat (fun _ => rfl) s x y hx i

theorem traded_erase (x : Seat) (m : Nat) (q : Int) (p : Nat) :
    (traded x m q p).erase = (traded x.erase m q p).erase := by
  unfold traded
  by_cases e : x.lots + q = 0
  · rw [ite_eq_left e, ite_eq_left (show x.erase.lots + q = 0 from e)] <;> rfl
  · rw [ite_eq_right e, ite_eq_right (show ¬x.erase.lots + q = 0 from e)] <;> rfl

theorem erase_writeRow (st : State) (m : Nat) {f f' : Row → Row}
    (hf : ∀ r, f' r.erase = (f r).erase) (hg : ∀ r, (f r).group = r.group)
    (hw : ∀ r, (f r).wideAt = r.wideAt) :
    (writeRow st m f).erase = (writeRow st.erase m f').erase := by
  by_cases e : f (st.row m) = st.row m
  · have e' : f' (st.erase.row m) = st.erase.row m := by
      show f' (st.row m).erase = (st.row m).erase
      rw [hf, e]
    unfold writeRow
    rw [ite_eq_left e, ite_eq_left e', erase_idem]
  · have e' : ¬f' (st.erase.row m) = st.erase.row m := by
      intro h'
      apply e
      apply Row.eq_of_erase _ (hg _) (hw _)
      rw [← hf]
      exact h'
    unfold writeRow
    rw [ite_eq_right e, ite_eq_right e']
    apply erase_ext
    · rfl
    · rfl
    · rfl
    · rfl
    · rfl
    · rfl
    rotate_left
    · intro _; rfl
    intro k
    show (upd st.row m (written st.groupWait (f (st.row m)) (st.row m) st.now) k).erase =
      (upd st.erase.row m (written st.groupWait (f' (st.erase.row m)) (st.erase.row m) st.now)
        k).erase
    by_cases hk : k = m
    · subst hk
      rw [upd_eq, upd_eq]
      have e2 : f' (st.erase.row k) = (f (st.row k)).erase := hf (st.row k)
      rw [e2] <;> rfl
    · rw [upd_ne _ _ hk, upd_ne _ _ hk] <;> rfl

theorem erase_writeRow2 {a b : State} (h : a.erase = b.erase) (m : Nat) {f f' : Row → Row}
    (hf : ∀ r, f' r.erase = (f r).erase) (hg : ∀ r, (f r).group = r.group)
    (hw : ∀ r, (f r).wideAt = r.wideAt) (hf' : ∀ r, f' r.erase = (f' r).erase)
    (hg' : ∀ r, (f' r).group = r.group) (hw' : ∀ r, (f' r).wideAt = r.wideAt) :
    (writeRow a m f).erase = (writeRow b m f').erase := by
  rw [erase_writeRow a m hf hg hw, erase_writeRow b m hf' hg' hw', h]

theorem ite_erase {c c' : Prop} [Decidable c] [Decidable c'] (hc : c ↔ c') {a b a' b' : State}
    (h1 : c → a.erase = b.erase) (h2 : ¬c → a'.erase = b'.erase) :
    (if c then a else a').erase = (if c' then b else b').erase := by
  by_cases h : c
  · rw [ite_eq_left h, ite_eq_left (hc.mp h)]; exact h1 h
  · rw [ite_eq_right h, ite_eq_right (fun h' => h (hc.mpr h'))]; exact h2 h

theorem markDebts_cons (st : State) (m : Nat) (ms : List Nat) :
    markDebts st (m :: ms) = markDebts (if m < st.nM ∧ (st.row m).wound = false ∧
      (st.row m).mayAct st.now = false then writeRow st m (fun r => { r with debt := true })
      else st) ms := rfl

theorem erase_markDebts (ms : List Nat) : ∀ {a b : State}, a.erase = b.erase →
    (markDebts a ms).erase = (markDebts b ms).erase := by
  induction ms with
  | nil => intro a b h; exact h
  | cons m ms ih =>
    intro a b h
    rw [markDebts_cons, markDebts_cons]
    apply ih
    have hn : a.nM = b.nM := by
      have := congrArg State.nM h
      exact this
    have hw : (a.row m).wound = (b.row m).wound := by
      have := congrArg (fun st => (st.row m).wound) h
      exact this
    have ha : (a.row m).mayAct a.now = (b.row m).mayAct b.now := by
      have := congrArg (fun st => (st.row m).mayAct st.now) h
      exact this
    exact ite_erase (by rw [hn, hw, ha])
      (fun _ => erase_writeRow2 h m (fun _ => rfl) (fun _ => rfl) (fun _ => rfl) (fun _ => rfl)
        (fun _ => rfl) (fun _ => rfl))
      (fun _ => h)

theorem armOwing_cons (st : State) (m : Nat) (ms : List Nat) :
    armOwing st (m :: ms) = armOwing (if m < st.nM ∧ (st.row m).wound = false then
      writeRow st m (fun r => r.owed st.now) else st) ms := rfl

theorem erase_armOwing (ms : List Nat) : ∀ {a b : State}, a.erase = b.erase →
    (armOwing a ms).erase = (armOwing b ms).erase := by
  induction ms with
  | nil => intro a b h; exact h
  | cons m ms ih =>
    intro a b h
    rw [armOwing_cons, armOwing_cons]
    apply ih
    have hn : a.nM = b.nM := by
      have := congrArg State.nM h
      exact this
    have hw : (a.row m).wound = (b.row m).wound := by
      have := congrArg (fun st => (st.row m).wound) h
      exact this
    have ht : a.now = b.now := by
      have := congrArg State.now h
      exact this
    exact ite_erase (by rw [hn, hw])
      (fun _ => erase_writeRow2 h m (fun _ => by rw [ht]; rfl) (fun _ => rfl) (fun _ => rfl)
        (fun _ => rfl) (fun _ => rfl) (fun _ => rfl))
      (fun _ => h)

theorem erase_settle_write {a b : State} (h : a.erase = b.erase) (m : Nat) :
    (writeRow a m (fun r =>
      { r with health := (if held a m = true then Health.settling else Health.healthy) })).erase =
      (writeRow b m (fun r =>
        { r with health := (if held b m = true then Health.settling else Health.healthy) })).erase := by
  have hh : held b m = held a m := by
    rw [← held_erase b, ← h, held_erase]
  apply erase_writeRow2 h m
  · intro r; rw [hh] <;> rfl
  all_goals intro r; rfl

theorem erase_wind_write {a b : State} (h : a.erase = b.erase) (m : Nat) :
    (writeRow (writeRow a m (fun r =>
        { r with
          halted := true
          health := if held a m = true then Health.settling else Health.healthy }))
      m (fun r => { r with wound := true, debt := false, owing := false })).erase =
    (writeRow (writeRow b m (fun r =>
        { r with
          halted := true
          health := if held b m = true then Health.settling else Health.healthy }))
      m (fun r => { r with wound := true, debt := false, owing := false })).erase := by
  have hh : held b m = held a m := by
    rw [← held_erase b, ← h, held_erase]
  have h1 : (writeRow a m (fun r =>
        { r with
          halted := true
          health := if held a m = true then Health.settling else Health.healthy })).erase =
      (writeRow b m (fun r =>
        { r with
          halted := true
          health := if held b m = true then Health.settling else Health.healthy })).erase := by
    apply erase_writeRow2 h m
    · intro r; rw [hh] <;> rfl
    all_goals intro r; rfl
  apply erase_writeRow2 h1 m
  all_goals intro r; rfl

theorem ite_map_erase {c c' : Prop} [Decidable c] [Decidable c'] (hc : c ↔ c') {a b : State}
    (hab : c → a.erase = b.erase) :
    (if c then some a else none).map State.erase = (if c' then some b else none).map State.erase := by
  by_cases h : c
  · rw [ite_eq_left h, ite_eq_left (hc.mp h)]
    show some a.erase = some b.erase
    rw [hab h]
  · rw [ite_eq_right h, ite_eq_right (fun h' => h (hc.mpr h'))]

theorem map_some_erase {a b : State} (h : a.erase = b.erase) :
    (some a).map State.erase = (some b).map State.erase := by
  show some a.erase = some b.erase
  rw [h]

theorem core_erase {st : State} (hoff : st.groupWait = false) {op : Op} (ho : op.old = true) :
    (core st op).map State.erase = (core st.erase op).map State.erase := by
  cases op with
  | deposit s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | depositSpot s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | withdraw s a =>
    simp only [core]
    refine ite_map_erase (and_congr Iff.rfl (withdrawOk_erase hoff s a).symm) (fun _ => ?_)
    apply erase_setSeat
    rw [keepWaiting_off hoff, keepWaiting_off (st := st.erase) hoff] <;> rfl
  | withdrawSpot s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | moveOut s a =>
    simp only [core]
    refine ite_map_erase (and_congr Iff.rfl (moveOutOk_erase hoff s a).symm) (fun _ => ?_)
    apply erase_setSeat
    rw [keepWaiting_off hoff, keepWaiting_off (st := st.erase) hoff] <;> rfl
  | moveIn s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | gain s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | lose s a =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    rfl
  | trade s m q p =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat
    exact traded_erase (st.seat s) m q p
  | giveBack s =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_setSeat_free
    rfl
  | retake =>
    simp only [core]
    have hf : st.erase.free = st.free := rfl
    rw [hf]
    cases e : st.free with
    | nil => rfl
    | cons k rest =>
      dsimp only
      refine ite_map_erase Iff.rfl (fun _ => ?_)
      apply erase_setSeat_free
      rfl
  | tick d =>
    simp only [core]
    refine map_some_erase ?_
    apply erase_ext
    all_goals first
      | rfl
      | (intro _; rfl)
  | closeMarket m =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | openMarket m =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | halt m =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | resume m =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | price m x =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | health m hh =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | record m x =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_writeRow
    all_goals (intro _; rfl)
  | takeover ms =>
    simp only [core]
    refine map_some_erase ?_
    apply erase_markDebts ms
    exact (erase_idem st).symm
  | owe ms =>
    simp only [core]
    refine map_some_erase ?_
    apply erase_armOwing ms
    exact (erase_idem st).symm
  | windDown m =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_wind_write
    exact (erase_idem st).symm
  | settle s ms =>
    simp only [core]
    refine ite_map_erase Iff.rfl (fun _ => ?_)
    apply erase_markDebts ms
    apply erase_settle_write
    apply erase_setSeat
    rfl
  | claim s a => simp [Op.old] at ho
  | leave s a => simp [Op.old] at ho
  | regroup m g => simp [Op.old] at ho
  | gate on => simp [Op.old] at ho

theorem observe_erase {st : State} (hoff : st.groupWait = false) :
    (observe st).erase = (observe st.erase).erase := by
  apply erase_ext
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · rfl
  · intro _; rfl
  intro i
  unfold observe
  dsimp only
  rw [seatWaits_erase hoff]
  by_cases e : seatWaits st i = true
  · rw [ite_eq_left e, ite_eq_left e] <;> rfl
  · rw [ite_eq_right e, ite_eq_right e] <;> rfl

theorem step_erase {st : State} (hoff : st.groupWait = false) {op : Op} (ho : op.old = true) :
    (step st op).map State.erase = (step st.erase op).map State.erase := by
  have hce := core_erase hoff ho
  have hg : ∀ on, op ≠ .gate on := fun on e => by subst e; simp [Op.old] at ho
  unfold step
  cases h1 : core st op with
  | none =>
    cases h2 : core st.erase op with
    | none => rfl
    | some y => rw [h1, h2] at hce; cases hce
  | some x =>
    cases h2 : core st.erase op with
    | none => rw [h1, h2] at hce; cases hce
    | some y =>
      rw [h1, h2] at hce
      have hxy : x.erase = y.erase := Option.some.inj hce
      have hx := (core_off hoff h1).2 hg
      have hy := (core_off (st := st.erase) hoff h2).2 hg
      show some (observe x).erase = some (observe y).erase
      rw [observe_erase hx, observe_erase hy, hxy]

/-- Bit 15 closed is the model before the group wait. Every check reads today's wait
(`seatWaits_off`, `limit_off`, `withdrawOk_off`, `moveOutOk_off`, `observe_off`), no page is
written (`step_off_wide`), and the groups, the rows' `wideAt`, the seats' bits and the pages
change nothing an operation of that model does: two states that differ only there are refused
together or step to states that again differ only there. -/
theorem off_ignores_new_fields {a b : State} (h : a.erase = b.erase)
    (hoff : a.groupWait = false) {op : Op} (ho : op.old = true) :
    (step a op).map State.erase = (step b op).map State.erase := by
  have hoff' : b.groupWait = false := by
    have := congrArg State.groupWait h
    exact this.symm.trans hoff
  rw [step_erase hoff ho, step_erase hoff' ho, h]

/-! ## 11. A cleared record, an arming, and a stamp later than its row's `settledAt` -/

/-- A record stays as time passes, until a write: a mark that may not act stays unable to. -/
theorem recordAt_later {r : Row} {now : Nat} (hp : r.published ≤ now)
    (hr : r.recordAt now = true) (d : Nat) : r.recordAt (now + d) = true := by
  unfold Row.recordAt at *
  rcases of_decide_eq_true hr with e | e | ⟨e1, e2⟩
  · exact decide_eq_true (Or.inl e)
  · exact decide_eq_true (Or.inr (Or.inl e))
  · exact decide_eq_true (Or.inr (Or.inr ⟨e1, mayAct_later hp e2⟩))

/-- `t` is no later than row `m`'s `settledAt`, nor, while bit 15 is open, than its page's
`wide_at`. -/
def StampedAt (t m : Nat) (st : State) : Prop :=
  t ≤ (st.row m).settledAt ∧ (st.groupWait = true → t ≤ st.wide (page m))

/-- Row `m` still meets `q` at time `t`, or it is stamped at `t`. -/
def Clr (q : Row → Prop) (t m : Nat) (st : State) : Prop :=
  (q (st.row m) ∧ st.now = t) ∨ StampedAt t m st

theorem writeRow_clr {q : Row → Prop} {t m k : Nat} {f : Row → Row} {st : State} (h : Inv st)
    (hq : ∀ r, q r → r.recordAt t = true) (hc : Clr q t m st) : Clr q t m (writeRow st k f) := by
  rcases hc with ⟨hp, hn⟩ | ⟨hs, hw⟩
  · by_cases hkm : m = k
    · subst hkm
      by_cases e : f (st.row m) = st.row m
      · left
        refine ⟨?_, by rw [writeRow_now]; exact hn⟩
        rw [writeRow_eq, ite_eq_left e]
        exact hp
      · right
        have hr := hq _ hp
        rw [← hn] at hr
        refine ⟨?_, fun hon => ?_⟩
        · rw [writeRow_eq, ite_eq_right e, written_settled_of _ _ _ (recordAt_unsettledAt hr), hn]
          exact Nat.le_refl _
        · rw [writeRow_groupWait] at hon
          rw [writeRow_wide_stamp e hon (by unfold stampsWide; rw [hr, Bool.true_or, Bool.true_or]),
            hn]
          exact Nat.le_refl _
    · left
      refine ⟨?_, by rw [writeRow_now]; exact hn⟩
      rw [writeRow_ne _ _ hkm]
      exact hp
  · right
    refine ⟨Nat.le_trans hs (writeRow_settled f h.rows m), fun hon => ?_⟩
    rw [writeRow_groupWait] at hon
    exact Nat.le_trans (hw hon) (writeRow_wide_ge k f h.pages (page m))

theorem markDebts_clr {q : Row → Prop} {t m : Nat} (ms : List Nat) {st : State} (h : Inv st)
    (hq : ∀ r, q r → r.recordAt t = true) (hc : Clr q t m st) : Clr q t m (markDebts st ms) := by
  induction ms generalizing st with
  | nil => exact hc
  | cons k ms ih =>
    unfold markDebts
    split
    · rename_i hg
      exact ih (writeRow_inv h hg.1 ⟨(h.rows k).settled, (h.rows k).published, fun hp => by
        have : (st.row k).wound = true := hp
        rw [hg.2.1] at this; cases this⟩) (writeRow_clr h hq hc)
    · exact ih h hc

theorem armOwing_clr {q : Row → Prop} {t m : Nat} (ms : List Nat) {st : State} (h : Inv st)
    (hq : ∀ r, q r → r.recordAt t = true) (hc : Clr q t m st) : Clr q t m (armOwing st ms) := by
  induction ms generalizing st with
  | nil => exact hc
  | cons k ms ih =>
    unfold armOwing
    split
    · rename_i hg
      exact ih (writeRow_inv h hg.1 (shape_owed (h.rows k) hg.2)) (writeRow_clr h hq hc)
    · exact ih h hc

/-- An operation other than a tick keeps row `m` meeting `q` or stamped at its moment, unless
it opens bit 15 on a row that no longer meets `q`. -/
theorem core_clr {q : Row → Prop} {st st1 : State} {op : Op} {t m : Nat} (h : Inv st)
    (hc' : core st op = some st1) (hnt : ∀ d, op ≠ .tick d)
    (hq : ∀ r, q r → r.recordAt t = true) (hc : Clr q t m st)
    (hgate : op = .gate true → st.groupWait = true ∨ (q (st.row m) ∧ st.now = t)) :
    st1.now = st.now ∧ Clr q t m st1 := by
  cases op with
  | deposit s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | depositSpot s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | withdraw s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | withdrawSpot s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | moveOut s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | moveIn s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | gain s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | lose s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | trade s k q p =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | giveBack s =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | retake =>
    simp only [core] at hc'; split at hc'
    · cases hc'
    · split at hc'
      · cases hc'; exact ⟨rfl, hc⟩
      · cases hc'
  | tick d => exact absurd rfl (hnt d)
  | closeMarket k =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | openMarket k =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | halt k =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | resume k =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | price k x =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | health k hh =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | record k x =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | takeover ms =>
    simp only [core] at hc'; cases hc'
    exact ⟨(markDebts_fields st ms).1, markDebts_clr ms h hq hc⟩
  | owe ms =>
    simp only [core] at hc'; cases hc'
    exact ⟨(armOwing_fields st ms).1, armOwing_clr ms h hq hc⟩
  | windDown k =>
    simp only [core] at hc'; split at hc'
    · rename_i hg
      cases hc'
      have h1 := writeRow_inv
        (f := fun r =>
          { r with
            halted := true
            health := if held st k = true then Health.settling else Health.healthy })
        h hg.1 (shape_unwound (h.rows k).settled (h.rows k).published hg.2.1)
      exact ⟨by rw [writeRow_now, writeRow_now], writeRow_clr h1 hq (writeRow_clr h hq hc)⟩
    · cases hc'
  | settle s ms =>
    simp only [core] at hc'; split at hc'
    · rename_i hg
      cases hc'
      have h1 := seat_inv (s := s)
        (x := ((st.seat s).closedOut (value st (st.seat s))).boundTo (waitG st)) h
        (open_closedOk hg.2.1) (h.ledger s)
      refine ⟨by rw [(markDebts_fields _ ms).1, writeRow_now]; rfl, ?_⟩
      exact markDebts_clr ms (writeRow_inv h1 hg.2.2.2.1 (shape_health (h1.rows _) _)) hq
        (writeRow_clr h1 hq hc)
    · cases hc'
  | claim s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | leave s a =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨rfl, hc⟩
    · cases hc'
  | regroup k g =>
    simp only [core] at hc'; split at hc'
    · cases hc'; exact ⟨writeRow_now .., writeRow_clr h hq hc⟩
    · cases hc'
  | gate on =>
    simp only [core] at hc'; split at hc'
    · cases hc'
    · cases hc'
      refine ⟨rfl, ?_⟩
      cases on with
      | false => exact hc.imp id (fun hd => ⟨hd.1, fun e => by cases e⟩)
      | true =>
        rcases hgate rfl with e | hp
        · exact hc.imp id (fun hd => ⟨hd.1, fun _ => hd.2 e⟩)
        · exact Or.inl hp

/-- A step that clears a record, read at the moment before and after it, stamps the row: its
`settledAt` becomes the moment of the step, and, while bit 15 is open, its page's `wide_at`
too. A record never clears with the clock alone. -/
theorem step_clears_record {st st' : State} {op : Op} {m : Nat} (h : Inv st)
    (hs : step st op = some st') (hr : (st.row m).recordAt st.now = true)
    (hr' : (st'.row m).recordAt st'.now = false) : st'.now = st.now ∧ StampedAt st.now m st' := by
  obtain ⟨st1, hc, e⟩ := step_core hs
  subst e
  by_cases ht : ∃ d, op = .tick d
  · obtain ⟨d, rfl⟩ := ht
    simp only [core] at hc
    cases hc
    change (st.row m).recordAt (st.now + d) = false at hr'
    rw [recordAt_later (h.rows m).published hr d] at hr'
    cases hr'
  · obtain ⟨hn, hc2⟩ := core_clr (q := fun r => r.recordAt st.now = true) (t := st.now) h hc
      (fun d e => ht ⟨d, e⟩) (fun _ e => e) (Or.inl ⟨hr, rfl⟩) (fun _ => Or.inr ⟨hr, rfl⟩)
    refine ⟨hn, ?_⟩
    rcases hc2 with ⟨hp, _⟩ | hd
    · change (st1.row m).recordAt st1.now = false at hr'
      rw [hn, hp] at hr'
      cases hr'
    · exact hd

/-- A row stamped at `t` holds every seat until `wait` after `t`, whatever happens in between
and whatever bit 15 holds: no step undoes the stamp, and bit 15 opens only once today's
wait, which the row's `settledAt` keeps until `t + wait`, is over. -/
theorem stamped_holds_every_seat {st st' : State} {m t : Nat} (h : Inv st) (hm : m < st.nM)
    (hs : StampedAt t m st) (hss : Steps st st') (ht : st'.now < t + st'.wait) (s : Nat) :
    seatWaits st' s = true := by
  induction hss with
  | refl st0 =>
    cases e : st0.groupWait with
    | true => exact wide_holds_every_seat hm e (by have := hs.2 e; omega) s
    | false =>
      rw [seatWaits_off s e]
      exact waiting_of_settled st0 hm (by have := hs.1; omega)
  | @cons st0 st1 st2 op hstep hrest ih =>
    have h1 := step_inv h hstep
    have g := step_grows h hstep
    obtain ⟨g2, _⟩ := steps_grows h1 hrest
    refine ih h1 (by rw [g.nM]; exact hm) ?_ ht
    by_cases hop : op = .gate true ∧ st0.groupWait = false
    · exfalso
      obtain ⟨e, hoff⟩ := hop
      subst e
      have hw := gate_opens_only_when_settled hstep hoff
      unfold waiting at hw
      rw [Bool.or_eq_false_iff] at hw
      have h2 := of_decide_eq_false hw.2
      have h3 := le_lastSettled st0.row hm
      have h4 := hs.1
      have h5 := g.now
      have h6 := g2.now
      have h7 := g.wait
      have h8 := g2.wait
      omega
    · obtain ⟨st3, hc, e⟩ := step_core hstep
      subst e
      by_cases ht0 : ∃ d, op = .tick d
      · obtain ⟨d, rfl⟩ := ht0
        simp only [core] at hc
        cases hc
        exact hs
      · have hgate : op = .gate true → st0.groupWait = true ∨ (False ∧ st0.now = t) := by
          intro e
          left
          cases e' : st0.groupWait
          · exact absurd ⟨e, e'⟩ hop
          · rfl
        rcases (core_clr (q := fun _ => False) h hc (fun d e => ht0 ⟨d, e⟩)
          (fun _ e => e.elim) (Or.inr hs) hgate).2 with ⟨e, _⟩ | hd
        · exact e.elim
        · exact hd

/-- Once a step clears a record, every seat waits until `wait` after that step, whatever
happens in between and whatever bit 15 holds. -/
theorem record_clear_holds_every_seat {st st' st'' : State} {op : Op} {m : Nat}
    (h : Reachable st) (hs : step st op = some st') (hm : m < st.nM)
    (hr : (st.row m).recordAt st.now = true) (hr' : (st'.row m).recordAt st'.now = false)
    (hss : Steps st' st'') (ht : st''.now < st'.now + st'.wait) (s : Nat) :
    seatWaits st'' s = true := by
  have hi := reachable_inv h
  obtain ⟨hn, hst⟩ := step_clears_record hi hs hr hr'
  have g1 := step_grows hi hs
  obtain ⟨g2, _⟩ := steps_grows (step_inv hi hs) hss
  exact stamped_holds_every_seat (step_inv hi hs) (by rw [g1.nM]; exact hm) hst hss
    (by rw [g2.wait, ← hn]; exact ht) s

/-- An arming of a market whose row carries no owing mark stamps the row, and its page while
bit 15 is open: every seat waits until `wait` after it, whatever happens in between and
whatever bit 15 holds. -/
theorem owe_holds_every_seat {st st' st'' : State} {m : Nat} (h : Reachable st)
    (hs : step st (.owe [m]) = some st') (hm : m < st.nM) (hw : (st.row m).wound = false)
    (ho : (st.row m).owing = false) (hss : Steps st' st'') (ht : st''.now < st.now + st''.wait)
    (s : Nat) : seatWaits st'' s = true := by
  have hi := reachable_inv h
  obtain ⟨st1, hc, e⟩ := step_core hs
  simp only [core] at hc
  cases hc
  have e2 : armOwing st [m] = writeRow st m (fun r => r.owed st.now) := by
    show armOwing (if m < st.nM ∧ (st.row m).wound = false then _ else st) [] = _
    rw [ite_eq_left ⟨hm, hw⟩]
    rfl
  have hne : ¬(st.row m).owed st.now = st.row m := fun e => by
    have := congrArg Row.owing e
    simp only [Row.owed] at this
    rw [ho] at this
    cases this
  have hst : StampedAt st.now m st' := by
    rw [e, e2]
    refine ⟨?_, fun hon => ?_⟩
    · show st.now ≤ ((writeRow st m (fun r => r.owed st.now)).row m).settledAt
      rw [writeRow_eq, ite_eq_right hne]
      rcases written_settled (on := st.groupWait) ((st.row m).owed st.now) (st.row m) st.now
        with e3 | e3 <;> rw [e3]
      · exact Nat.le_refl _
      · simp only [Row.owed]
        omega
    · change (writeRow st m (fun r => r.owed st.now)).groupWait = true at hon
      rw [writeRow_groupWait] at hon
      show st.now ≤ (writeRow st m (fun r => r.owed st.now)).wide (page m)
      rw [writeRow_wide_stamp hne hon ?_]
      · exact Nat.le_refl _
      · unfold stampsWide
        rw [Bool.or_eq_true, Bool.and_eq_true]
        exact Or.inr ⟨rfl, decide_eq_true (Nat.le_max_right _ _)⟩
  have g1 := step_grows hi hs
  exact stamped_holds_every_seat (step_inv hi hs) (by rw [g1.nM]; exact hm) hst hss ht s

/-- A write that stamps its page leaves its row's `settledAt` at the moment of the write, so
no page stamp outlasts today's wait (`seatWaits_imp_waiting`). -/
theorem stamp_settles_row {st : State} (h : Inv st) {m : Nat} {f : Row → Row}
    (hf : (f (st.row m)).settledAt ≤ st.now) (hne : ¬f (st.row m) = st.row m)
    (hon : st.groupWait = true) (hst : stampsWide (f (st.row m)) (st.row m) st.now = true) :
    (writeRow st m f).wide (page m) = st.now ∧ ((writeRow st m f).row m).settledAt = st.now := by
  refine ⟨writeRow_wide_stamp hne hon hst, ?_⟩
  rw [writeRow_eq, ite_eq_right hne, written_settledAt]
  exact stampsWide_settled (h.rows m).settled hf hst

/-! ## 12. Seven runs that show why the rules are written as they are

The first three and the seventh: two seats, two markets, market 0 in group 0 and market 1 in
group 1, at time 10,000 with the shortest wait (3,600). The fourth to the sixth: one seat,
and market 1 a stock market whose mark may be 5,000 seconds old. -/

def twoGroups : Nat → MarketConfig := fun m =>
  { maxAge := 100, imBps := 1000, mark := 10, group := m }

def exampleStart : State := init 2 2 0 10000 twoGroups

/-- The mask a rule keyed on the traded market would write: that market's group, if it
waits. -/
def marketMask (st : State) (m : Nat) : Nat → Bool := fun g =>
  decide (g = (st.row m).group) && waitG st g

/-- The mask the trailing waits alone would write: the groups within `wait` of a row's
`settledAt`, with no count of open incidents. -/
def trailingMask (st : State) : Nat → Bool := fun g =>
  anyM (fun m => decide ((st.row m).group = g) && within st (st.row m).settledAt) st.nM

/-- Bit 15 open, seat 0 pays in 1,000. Market 1 (group 1) dislocates; seat 0 buys one lot of
market 0 (group 0) at 10 and sells it at 20, a profit of 10 that a stock counterparty's
unbooked loss may back; market 1 turns healthy, and group 1's trailing wait runs. -/
def openingA : List Op := [.gate true, .deposit 0 1000, .health 1 .dislocated, .trade 0 0 1 10]

def closingA : List Op := [.trade 0 0 (-1) 20, .health 1 .healthy]

/-- In that run group 1 still waits, seat 0 holds 1,010 on a principal of 1,000 and its
profit waits, so the withdrawal of 1,010 is refused. Had the closing trade bound the seat only
to the traded market's group, the same withdrawal would pass. -/
theorem market_group_binding_lets_out :
    ((runOps exampleStart openingA).bind fun st => (runOps st closingA).map fun st' =>
      (waitG st' 1, (st'.seat 0).collateral, (st'.seat 0).principal, seatWaits st' 0,
        decide (withdrawOk st' 0 1010),
        decide (withdrawOk (setSeat st' 0 ((st'.seat 0).boundTo (marketMask st 0))) 0 1010))) =
      some (true, 1010, 1000, true, false, true) := by
  decide

/-- The same, but the trades come 4,000 after market 1 dislocates, when no row of group 1
has been written for longer than the wait. -/
def openingB : List Op :=
  [.gate true, .deposit 0 1000, .health 1 .dislocated, .tick 4000, .trade 0 0 1 10]

def closingB : List Op := [.trade 0 0 (-1) 20, .health 1 .healthy]

/-- The model's mask counts the open incident, so the withdrawal of 1,010 is refused while
group 1's trailing wait runs. A mask of trailing waits alone, read at the closing trade,
holds nothing, and the same withdrawal would pass. -/
theorem trailing_mask_lets_out :
    ((runOps exampleStart openingB).bind fun st => (runOps st closingB).map fun st' =>
      (trailingMask st 1, waitG st 1, waitG st' 1, seatWaits st' 0,
        decide (withdrawOk st' 0 1010),
        decide (withdrawOk (setSeat st' 0 ((st'.seat 0).boundTo (trailingMask st))) 0 1010))) =
      some (false, true, true, true, false, true) := by
  decide

/-- Bit 15 closed, seat 1 pays in 1,000 and realizes 10 while nothing waits. Market 1
records a shortfall of 5, then the shortfall is covered. -/
def runC : List Op := [.deposit 1 1000, .gain 1 10, .record 1 5, .record 1 0]

/-- After the cover today's wait holds every seat for the wait, and bit 15 may not open. Had
it opened, no page would carry the cover's stamp (none is written while the bit is closed),
so seat 1, bound to no group, would take out 1,010 while the row's `settledAt` says every
seat still waits. -/
theorem unguarded_opening_lets_out :
    (runOps exampleStart runC).map (fun st =>
      (waiting st, (step st (.gate true)).isNone, st.wide (page 1),
        within st (st.row 1).settledAt,
        decide (withdrawOk { st with groupWait := true } 1 1010))) =
      some (true, true, 0, true, true) := by
  decide

def stockFeed : Nat → MarketConfig := fun m =>
  { maxAge := if m = 1 then 5000 else 100000, imBps := 1000, mark := 10, group := m }

def feedStart : State := init 1 2 0 10000 stockFeed

/-- Bit 15 open, seat 0 pays in 1,000 and realizes 10 on market 0 while nothing waits, so it
is bound to no group. A takeover leaves a debt on stock market 1 whose mark still acts, which
arms its owing mark; the wait passes with the mark still fresh. -/
def runD : List Op := [.gate true, .deposit 0 1000, .gain 0 10, .owe [1], .tick 3600]

/-- Once the wait has passed, seat 0 may take out its 1,010. Then the stock feed stops: 1,401
seconds later, with no row written, the mark is stale, the owing mark is a record read at
that moment, every seat waits, and the seat, still bound to no group, may take out its
principal of 1,000 but not the 1,010. -/
theorem stopped_feed_holds_unbound_seat :
    ((runOps feedStart runD).bind fun st => (step st (.tick 1401)).map fun st' =>
      ((seatWaits st 0, decide (withdrawOk st 0 1010),
        decide (st'.row 0 = st.row 0 ∧ st'.row 1 = st.row 1)),
        ((st'.seat 0).bits 0 || (st'.seat 0).bits 1 || (st'.seat 0).bits 2,
          waitAll st', seatWaits st' 0, decide (withdrawOk st' 0 1010),
          decide (withdrawOk st' 0 1000)))) =
      some ((false, true, true), (false, true, true, false, true)) := by
  decide

/-- The same arming, then a price written 600 seconds later while the stock mark acts. -/
def runE : List Op :=
  [.gate true, .deposit 0 1000, .gain 0 10, .owe [1], .tick 600, .price 1 10, .tick 3000]

/-- The price write carries the owing mark but leaves the row's `settledAt` at the arming, so
it does not stamp the page. 3,600 seconds after the arming today's wait is over, and seat 0
takes out its 1,010 with bit 15 open as with it closed. Had the write stamped, the page
stamp of 10,600 would hold every seat past today's wait. -/
theorem owing_write_ends_with_todays_wait :
    (runOps feedStart runE).map (fun st =>
      ((waiting st, seatWaits st 0, decide (withdrawOk st 0 1010),
        decide (withdrawOk { st with groupWait := false } 0 1010)),
        ((st.row 1).settledAt, st.wide (page 1),
          decide (withdrawOk { st with wide := upd st.wide (page 1) 10600 } 0 1010)))) =
      some ((false, false, true, true), (10000, 10000, false)) := by
  decide

/-- After the arming of `runD` and the wait, the stock market is paused at 13,600 while its
mark still acts. The row the pause writes holds a record before the stamp, an owing mark
whose mark may not act; the stamp ends the mark, since the stored mark has acted
`OWING_LAPSE` past the arming, and leaves `settledAt` at the arming, so the row it leaves
holds none and the write does not stamp the page. Seat 0 takes out its 1,010 as today's
wait lets it; a stamp read on the row before the stamp would hold every seat until 17,200. -/
theorem lapsing_pause_does_not_stamp :
    ((runOps feedStart runD).bind fun st => (step st (.halt 1)).map fun st' =>
      ((({ st.row 1 with halted := true } : Row).recordAt st.now,
        (stamped { st.row 1 with halted := true } (st.row 1) st.now).recordAt st.now),
        ((st'.row 1).owing, (st'.row 1).settledAt, st'.wide (page 1)),
        (waiting st', seatWaits st' 0, decide (withdrawOk st' 0 1010),
          decide (withdrawOk { st' with wide := upd st'.wide (page 1) st'.now } 0 1010)))) =
      some ((true, false), (false, 10000, 10000), (false, false, true, false)) := by
  decide

/-- Bit 15 closed, seat 0 pays in 1,000; market 1 dislocates, and seat 0 realizes 10 while
every seat waits. -/
def runF : List Op := [.deposit 0 1000, .health 1 .dislocated, .gain 0 10]

/-- With the wait, seat 0 may take out its principal of 1,000 but not the 1,010 it holds.
Without the wait the seat's own checks pass the 1,010, and the seat would have taken out
1,010 against 1,000 paid in and nothing released, past the bound
`withdrawn_le_paid_and_released` keeps. -/
theorem no_wait_breaks_paid_and_released :
    (runOps exampleStart runF).map (fun st =>
      ((seatWaits st 0, decide (withdrawOk st 0 1010), decide (withdrawOk st 0 1000),
        decide ((st.seat 0).isOpen = true ∧ valued st (st.seat 0) = true ∧
          marginOk st (st.seat 0) 1010)),
        (((st.seat 0).took 1010).withdrawn, (st.seat 0).paidIn, (st.seat 0).released))) =
      some ((true, false, true, true), (1010, 1000, 0)) := by
  decide

/-! ## 13. The margin rule -/

theorem pow_pos_bps (k : Nat) : 0 < BPS ^ k := Nat.pow_pos (by decide)

/-- A path that rises by at most `m` basis points a step stays under `(BPS + m) ^ t`. -/
theorem path_up (price : Nat → Nat) (m k : Nat)
    (hup : ∀ t, t < k → price (t + 1) * BPS ≤ price t * (BPS + m)) :
    ∀ t, t ≤ k → price t * BPS ^ t ≤ price 0 * (BPS + m) ^ t := by
  intro t
  induction t with
  | zero => intro _; simp
  | succ t ih =>
    intro ht
    have h1 := ih (by omega)
    have h2 := hup t (by omega)
    calc price (t + 1) * BPS ^ (t + 1) = (price (t + 1) * BPS) * BPS ^ t := by
          rw [Nat.pow_succ]; ac_rfl
      _ ≤ (price t * (BPS + m)) * BPS ^ t := Nat.mul_le_mul_right _ h2
      _ = (price t * BPS ^ t) * (BPS + m) := by ac_rfl
      _ ≤ (price 0 * (BPS + m) ^ t) * (BPS + m) := Nat.mul_le_mul_right _ h1
      _ = price 0 * (BPS + m) ^ (t + 1) := by rw [Nat.pow_succ]; ac_rfl

/-- Every price of the path, at the scale of the last step. -/
theorem path_up_at (price : Nat → Nat) (m k : Nat)
    (hup : ∀ t, t < k → price (t + 1) * BPS ≤ price t * (BPS + m)) :
    ∀ t, t ≤ k → price t * BPS ^ k ≤ price 0 * (BPS + m) ^ k := by
  intro t ht
  have h1 := path_up price m k hup t ht
  have hsplit : ∀ x : Nat, x ^ k = x ^ t * x ^ (k - t) := by
    intro x; rw [← Nat.pow_add]; congr 1; omega
  have hle : BPS ^ (k - t) ≤ (BPS + m) ^ (k - t) := Nat.pow_le_pow_left (by omega) _
  calc price t * BPS ^ k = (price t * BPS ^ t) * BPS ^ (k - t) := by rw [hsplit]; ac_rfl
    _ ≤ (price 0 * (BPS + m) ^ t) * (BPS + m) ^ (k - t) := Nat.mul_le_mul h1 hle
    _ = price 0 * (BPS + m) ^ k := by rw [hsplit (BPS + m)]; ac_rfl

/-- A path that falls by at most `m` basis points a step stays over `(BPS - m) ^ t`. -/
theorem path_down (price : Nat → Nat) (m k : Nat)
    (hdown : ∀ t, t < k → price t * (BPS - m) ≤ price (t + 1) * BPS) :
    ∀ t, t ≤ k → price 0 * (BPS - m) ^ t ≤ price t * BPS ^ t := by
  intro t
  induction t with
  | zero => intro _; simp
  | succ t ih =>
    intro ht
    have h1 := ih (by omega)
    have h2 := hdown t (by omega)
    calc price 0 * (BPS - m) ^ (t + 1) = (price 0 * (BPS - m) ^ t) * (BPS - m) := by
          rw [Nat.pow_succ]; ac_rfl
      _ ≤ (price t * BPS ^ t) * (BPS - m) := Nat.mul_le_mul_right _ h1
      _ = (price t * (BPS - m)) * BPS ^ t := by ac_rfl
      _ ≤ (price (t + 1) * BPS) * BPS ^ t := Nat.mul_le_mul_right _ h2
      _ = price (t + 1) * BPS ^ (t + 1) := by rw [Nat.pow_succ]; ac_rfl

/-- A fall of `k` steps costs no more than a rise: `BPS^k - (BPS - m)^k <= (BPS + m)^k -
BPS^k`, which is why the short is the worse side. -/
theorem fall_le_rise (m k : Nat) (hm : m ≤ BPS) :
    2 * BPS ^ k ≤ (BPS + m) ^ k + (BPS - m) ^ k := by
  induction k with
  | zero => simp
  | succ k ih =>
    have hac : (BPS - m) ^ k ≤ (BPS + m) ^ k := Nat.pow_le_pow_left (by omega) _
    have hm1 : m * (BPS - m) ^ k ≤ m * (BPS + m) ^ k := Nat.mul_le_mul_left _ hac
    have e1 : (BPS + m) ^ (k + 1) = BPS * (BPS + m) ^ k + m * (BPS + m) ^ k := by
      rw [Nat.pow_succ, Nat.mul_comm, Nat.add_mul]
    have e2 : (BPS - m) ^ (k + 1) + m * (BPS - m) ^ k = BPS * (BPS - m) ^ k := by
      rw [Nat.pow_succ, Nat.mul_comm, ← Nat.add_mul]; congr 1; omega
    have e3 : 2 * BPS ^ (k + 1) = BPS * (2 * BPS ^ k) := by rw [Nat.pow_succ]; ac_rfl
    have e4 : BPS * ((BPS + m) ^ k + (BPS - m) ^ k) =
        BPS * (BPS + m) ^ k + BPS * (BPS - m) ^ k := Nat.mul_add _ _ _
    have h5 : BPS * (2 * BPS ^ k) ≤ BPS * ((BPS + m) ^ k + (BPS - m) ^ k) :=
      Nat.mul_le_mul_left _ ih
    omega

theorem sumOf_le {α : Type} (f : α → Nat) (b : Nat) :
    ∀ xs : List α, (∀ x ∈ xs, f x ≤ b) → sumOf f xs ≤ xs.length * b
  | [], _ => by simp [sumOf]
  | x :: xs, h => by
    have h1 := h x (by simp)
    have h2 := sumOf_le f b xs (fun y hy => h y (by simp [hy]))
    simp only [sumOf, List.length_cons, Nat.succ_mul]
    omega

theorem sumOf_mul {α : Type} (f : α → Nat) (c : Nat) :
    ∀ xs : List α, sumOf f xs * c = sumOf (fun x => f x * c) xs
  | [] => by simp [sumOf]
  | x :: xs => by simp only [sumOf, Nat.add_mul, sumOf_mul f c xs]

/-- The arithmetic of the margin rule, every product an opaque number: a seat at
maintenance (`h4`) whose move loss (`h1`), funding (`h2`) and penalty (`h3`) are bounded at
the scale `P * BK` by a market that fits (`h5`) still holds its penalty. -/
theorem margin_rule_arith (pen NK N0 e0 loss C B P BK G L n f mm : Int)
    (h1 : loss * BK ≤ N0 * L) (h2 : C * (B * P * BK) ≤ n * (f * N0 * G))
    (h3 : NK * BK ≤ N0 * G) (h4 : mm * N0 ≤ e0 * B)
    (h5 : P * B * L + n * f * G + pen * P * G + 1 ≤ mm * P * BK)
    (hpos : 0 < P * BK) (hN0 : 0 ≤ N0) (hpen : 0 ≤ pen) (hB : 0 ≤ B) (hP : 0 ≤ P) :
    pen * NK ≤ (e0 - loss - C) * B := by
  have a1 := Int.mul_le_mul_of_nonneg_right h4 (Int.le_of_lt hpos)
  have a2 := Int.mul_le_mul_of_nonneg_left h5 hN0
  have a3 := Int.mul_le_mul_of_nonneg_right h1 (Int.mul_nonneg hB hP)
  have a4 := Int.mul_le_mul_of_nonneg_left h3 (Int.mul_nonneg hpen hP)
  apply Int.le_of_mul_le_mul_right _ hpos
  simp only [Int.mul_add, Int.mul_sub, Int.mul_one, Int.mul_comm, Int.mul_left_comm] at *
  omega

/-- The move a position loses over the path, at the scale of the last print: never more
than the rise of `k` maximal moves on its starting notional, long or short. -/
theorem move_loss_le (price : Nat → Nat) (m k : Nat) (hm : m ≤ BPS)
    (hup : ∀ t, t < k → price (t + 1) * BPS ≤ price t * (BPS + m))
    (hdown : ∀ t, t < k → price t * (BPS - m) ≤ price (t + 1) * BPS) (z : Int) :
    -(z * ((price k : Int) - price 0)) * ((BPS ^ k : Nat) : Int) ≤
      ((z.natAbs * price 0 : Nat) : Int) * (((BPS + m) ^ k - BPS ^ k : Nat) : Int) := by
  have hGB : BPS ^ k ≤ (BPS + m) ^ k := Nat.pow_le_pow_left (by omega) _
  have hTop := Int.ofNat_le.mpr (path_up_at price m k hup k (Nat.le_refl _))
  have hBot := Int.ofNat_le.mpr (path_down price m k hdown k (Nat.le_refl _))
  have hConv := Int.ofNat_le.mpr (fall_le_rise m k hm)
  rw [Int.natCast_sub hGB]
  push_cast at hTop hBot hConv ⊢
  have hp0 : (0 : Int) ≤ (price 0 : Int) := Int.natCast_nonneg _
  generalize (BPS : Int) ^ k = BK at *
  generalize ((BPS : Int) + (m : Int)) ^ k = G at *
  generalize ((BPS - m : Nat) : Int) ^ k = D at *
  generalize (price k : Int) = pk at *
  generalize (price 0 : Int) = p0 at *
  rcases Int.le_total 0 z with hz | hz
  · rw [Int.natAbs_of_nonneg hz]
    rw [Int.two_mul] at hConv
    have a1 := Int.mul_le_mul_of_nonneg_left hBot hz
    have a2 := Int.mul_le_mul_of_nonneg_left hConv (Int.mul_nonneg hz hp0)
    simp only [Int.mul_add, Int.mul_sub, Int.neg_sub, Int.mul_comm, Int.mul_left_comm] at *
    omega
  · have ha : (z.natAbs : Int) = -z := by
      have := Int.natAbs_of_nonneg (Int.neg_nonneg_of_nonpos hz)
      rw [Int.natAbs_neg] at this; exact this
    rw [ha]
    have a1 := Int.mul_le_mul_of_nonneg_left hTop (Int.neg_nonneg_of_nonpos hz)
    simp only [Int.mul_sub, Int.mul_neg, Int.neg_sub, Int.mul_comm, Int.mul_left_comm] at *
    omega

/-- The margin rule (`margin_deficit`): a market that fits keeps every seat that starts
at maintenance holding at least its liquidation penalty after the keeper lags `k` prints of
the largest accepted move in either direction (`further_than`), with every funding charge
of the steps the window can reach (each at most `fundingCap * interval` of the notional at
its moment, over `FUNDING_PERIOD`), and the penalty charged on the notional at the last
print. `z` is the seat's signed position in lots, `e0` its equity at the first print,
`charges` the funding it pays, each with the print it is charged at. -/
theorem margin_rule_keeps_the_penalty (p : MarginSettings) (k : Nat)
    (hfit : marginDeficit p k = some 0) (hm : p.maxMove ≤ BPS)
    (price : Nat → Nat)
    (hup : ∀ t, t < k → price (t + 1) * BPS ≤ price t * (BPS + p.maxMove))
    (hdown : ∀ t, t < k → price t * (BPS - p.maxMove) ≤ price (t + 1) * BPS)
    (z e0 : Int) (hmaint : ((p.mmBps * (z.natAbs * price 0) : Nat) : Int) ≤ e0 * BPS)
    (charges : List (Nat × Nat)) (hn : charges.length ≤ p.fundingSteps k)
    (hc : ∀ c ∈ charges, c.1 ≤ k ∧
      c.2 * (BPS * FUNDING_PERIOD) ≤ p.fundingCap * p.interval * (z.natAbs * price c.1)) :
    ((p.penaltyBps * (z.natAbs * price k) : Nat) : Int) ≤
      (e0 + z * ((price k : Int) - price 0) - (sumOf Prod.snd charges : Nat)) * BPS := by
  unfold marginDeficit at hfit
  split at hfit
  · exact absurd hfit (by simp)
  have hfit' : p.worst k + 1 ≤ p.room k := by
    have := Option.some.inj hfit; omega
  unfold MarginSettings.worst MarginSettings.room at hfit'
  have hTop : price k * BPS ^ k ≤ price 0 * (BPS + p.maxMove) ^ k :=
    path_up_at price p.maxMove k hup k (Nat.le_refl _)
  have hEach : ∀ c ∈ charges, c.2 * (BPS * FUNDING_PERIOD * BPS ^ k) ≤
      p.fundingCap * p.interval * (z.natAbs * price 0) * (BPS + p.maxMove) ^ k := by
    intro c hc'
    obtain ⟨ht, hcap⟩ := hc c hc'
    have h1 := Nat.mul_le_mul_right (BPS ^ k) hcap
    have h2 := Nat.mul_le_mul_left (p.fundingCap * p.interval * z.natAbs)
      (path_up_at price p.maxMove k hup c.1 ht)
    calc c.2 * (BPS * FUNDING_PERIOD * BPS ^ k)
        = c.2 * (BPS * FUNDING_PERIOD) * BPS ^ k := by ac_rfl
      _ ≤ p.fundingCap * p.interval * (z.natAbs * price c.1) * BPS ^ k := h1
      _ = p.fundingCap * p.interval * z.natAbs * (price c.1 * BPS ^ k) := by ac_rfl
      _ ≤ p.fundingCap * p.interval * z.natAbs * (price 0 * (BPS + p.maxMove) ^ k) := h2
      _ = p.fundingCap * p.interval * (z.natAbs * price 0) * (BPS + p.maxMove) ^ k := by ac_rfl
  have hFund : sumOf Prod.snd charges * (BPS * FUNDING_PERIOD * BPS ^ k) ≤
      p.fundingSteps k * (p.fundingCap * p.interval * (z.natAbs * price 0) *
        (BPS + p.maxMove) ^ k) := by
    rw [sumOf_mul]
    exact Nat.le_trans (sumOf_le _ _ charges hEach) (Nat.mul_le_mul_right _ hn)
  have hPen : z.natAbs * price k * BPS ^ k ≤ z.natAbs * price 0 * (BPS + p.maxMove) ^ k := by
    have := Nat.mul_le_mul_left z.natAbs hTop
    calc z.natAbs * price k * BPS ^ k = z.natAbs * (price k * BPS ^ k) := by ac_rfl
      _ ≤ z.natAbs * (price 0 * (BPS + p.maxMove) ^ k) := this
      _ = z.natAbs * price 0 * (BPS + p.maxMove) ^ k := by ac_rfl
  have hMove := move_loss_le price p.maxMove k hm hup hdown z
  have hpos : 0 < FUNDING_PERIOD * BPS ^ k := Nat.mul_pos (by decide) (pow_pos_bps k)
  have hFund' := Int.ofNat_le.mpr hFund
  have hFit' := Int.ofNat_le.mpr hfit'
  have hPen' := Int.ofNat_le.mpr hPen
  have hpos' := Int.ofNat_lt.mpr hpos
  generalize hL : (BPS + p.maxMove) ^ k - BPS ^ k = L at *
  generalize (BPS + p.maxMove) ^ k = G at *
  generalize BPS ^ k = BK at *
  generalize z.natAbs * price 0 = N0 at *
  generalize z.natAbs * price k = NK at *
  generalize sumOf Prod.snd charges = C at *
  generalize p.fundingSteps k = n at *
  generalize p.fundingCap * p.interval = f at *
  push_cast at hFund' hFit' hPen' hpos' hmaint hMove ⊢
  have key := margin_rule_arith (p.penaltyBps : Int) (NK : Int) (N0 : Int) e0
    (-(z * ((price k : Int) - price 0))) (C : Int) (BPS : Int) (FUNDING_PERIOD : Int)
    (BK : Int) (G : Int) (L : Int) (n : Int) (f : Int) (p.mmBps : Int)
    hMove hFund' hPen' hmaint hFit' (by simpa [Int.mul_comm] using hpos')
    (Int.natCast_nonneg _) (Int.natCast_nonneg _) (Int.natCast_nonneg _) (Int.natCast_nonneg _)
  have heq : e0 + z * ((price k : Int) - price 0) - (C : Int) =
      e0 - -(z * ((price k : Int) - price 0)) - (C : Int) := by omega
  rw [heq]
  exact key

/-! ## 14. The group rule -/

theorem sumZ_succ (n : Nat) (f : Nat → Int) : sumZ (n + 1) f = sumZ n f + f n := rfl

theorem sumZ_le (n : Nat) (f g : Nat → Int) (h : ∀ i, i < n → f i ≤ g i) :
    sumZ n f ≤ sumZ n g := by
  induction n with
  | zero => simp [sumZ]
  | succ n ih =>
    have h1 := ih (fun i hi => h i (by omega))
    have h2 := h n (by omega)
    simp only [sumZ_succ]; omega

theorem sumZ_zero (n : Nat) : sumZ n (fun _ => (0 : Int)) = 0 := by
  induction n with
  | zero => rfl
  | succ n ih => simp [sumZ_succ, ih]

theorem sumZ_nonneg (n : Nat) (f : Nat → Int) (h : ∀ i, i < n → 0 ≤ f i) :
    0 ≤ sumZ n f := by
  have := sumZ_le n (fun _ => 0) f h
  rw [sumZ_zero] at this
  exact this

theorem sumZ_neg_mul (n : Nat) (c : Int) (f : Nat → Int) :
    sumZ n (fun i => -(f i) * c) = -(sumZ n f) * c := by
  induction n with
  | zero => simp [sumZ]
  | succ n ih => simp only [sumZ_succ, ih, Int.neg_add, Int.add_mul]

theorem sumZ_add (n : Nat) (f g : Nat → Int) :
    sumZ n (fun i => f i + g i) = sumZ n f + sumZ n g := by
  induction n with
  | zero => simp [sumZ]
  | succ n ih => simp only [sumZ_succ, ih]; omega

theorem sumZ_sub (n : Nat) (f g : Nat → Int) :
    sumZ n (fun i => f i - g i) = sumZ n f - sumZ n g := by
  induction n with
  | zero => simp [sumZ]
  | succ n ih => simp only [sumZ_succ, ih]; omega

theorem sumZ_mul (n : Nat) (c : Int) (f : Nat → Int) :
    sumZ n (fun i => c * f i) = c * sumZ n f := by
  induction n with
  | zero => simp [sumZ]
  | succ n ih => simp only [sumZ_succ, ih, Int.mul_add]

theorem sumZ_swap (S k : Nat) (f : Nat → Nat → Int) :
    sumZ S (fun s => sumZ k (fun i => f s i)) = sumZ k (fun i => sumZ S (fun s => f s i)) := by
  induction S with
  | zero =>
    simp only [sumZ]
    induction k with
    | zero => rfl
    | succ k ih => simp [sumZ_succ, ← ih]
  | succ S ih =>
    simp only [sumZ_succ, ih]
    rw [← sumZ_add]

/-- A ceiling division times its divisor covers the dividend. -/
theorem le_ceil_mul (x : Nat) : x ≤ (x + (BPS - 1)) / BPS * BPS := by
  have := Nat.lt_div_mul_add (a := x + (BPS - 1)) (b := BPS) (by decide)
  have h : BPS = 10000 := rfl
  omega

/-- The losing side's lots of a position `l` under a move `d`: all of them when the move is
against it, none otherwise. -/
def losing (l d : Int) : Nat := if l * d < 0 then l.natAbs else 0

/-- One leg of one seat: what a move of at most `gap` (at the scale `BPS`) beyond the
penalty the seat holds on that leg can cost, against the leg's share of the seat's
equity. -/
theorem leg_cost_le (l d : Int) (mark pen gap : Nat)
    (hmove : d.natAbs * BPS ≤ mark * gap) :
    -(l * d) * BPS - (pen * l.natAbs * mark : Nat) ≤
      ((losing l d * mark * (gap - pen) : Nat) : Int) := by
  unfold losing
  split
  · rename_i hneg
    have hlt : l * d = -((l.natAbs * d.natAbs : Nat) : Int) := by
      rw [Int.natCast_mul]
      rcases Int.le_total 0 l with hl | hl <;> rcases Int.le_total 0 d with hd | hd
      · have := Int.mul_nonneg hl hd; omega
      · rw [Int.natAbs_of_nonneg hl]
        have : (d.natAbs : Int) = -d := by
          have := Int.natAbs_of_nonneg (Int.neg_nonneg_of_nonpos hd)
          rwa [Int.natAbs_neg] at this
        rw [this, Int.mul_neg, Int.neg_neg]
      · rw [Int.natAbs_of_nonneg hd]
        have : (l.natAbs : Int) = -l := by
          have := Int.natAbs_of_nonneg (Int.neg_nonneg_of_nonpos hl)
          rwa [Int.natAbs_neg] at this
        rw [this, Int.neg_mul, Int.neg_neg]
      · have := Int.mul_nonneg (Int.neg_nonneg_of_nonpos hl) (Int.neg_nonneg_of_nonpos hd)
        rw [Int.neg_mul_neg] at this; omega
    rw [hlt, Int.neg_neg]
    have h1 : l.natAbs * d.natAbs * BPS ≤ l.natAbs * (mark * gap) := by
      rw [Nat.mul_assoc]; exact Nat.mul_le_mul_left _ hmove
    have h2 :
        l.natAbs * (mark * gap) ≤ l.natAbs * mark * (gap - pen) + pen * l.natAbs * mark := by
      have e : l.natAbs * (mark * gap) = l.natAbs * mark * gap := by ac_rfl
      have e2 : pen * l.natAbs * mark = l.natAbs * mark * pen := by ac_rfl
      rw [e, e2, ← Nat.mul_add]
      exact Nat.mul_le_mul_left _ (by omega)
    have h3 := Int.ofNat_le.mpr (Nat.le_trans h1 h2)
    push_cast at h3 ⊢
    omega
  · rename_i hnn
    have : (0 : Int) ≤ l * d := by omega
    have h0 : (0 : Int) ≤ ((pen * l.natAbs * mark : Nat) : Int) := Int.natCast_nonneg _
    have h1 : -(l * d) * BPS ≤ 0 := by
      have := Int.mul_nonneg this (Int.natCast_nonneg BPS)
      rw [Int.neg_mul]; omega
    simp only [Nat.zero_mul, Int.natCast_zero]
    omega

/-- One seat: its deficit after the move, at the scale `BPS`, is at most what its losing
legs of the group lose beyond their penalties. A market outside the group does not move. -/
theorem seat_cost_le (k g gap : Nat) (ex : Nat → Exposure) (d : Nat → Int) (l : Nat → Int)
    (e : Int)
    (hmove : ∀ i, i < k → (ex i).group = g → (d i).natAbs * BPS ≤ (ex i).mark * gap)
    (hstill : ∀ i, i < k → (ex i).group ≠ g → d i = 0)
    (hmargin :
      sumZ k (fun i => ((ex i).penaltyBps * (l i).natAbs * (ex i).mark : Nat)) ≤ e * BPS) :
    ((-(e + sumZ k (fun i => l i * d i))).toNat : Int) * BPS ≤
      sumZ k (fun i => if (ex i).group = g then
        ((losing (l i) (d i) * (ex i).mark * (gap - (ex i).penaltyBps) : Nat) : Int) else 0) := by
  have hleg : ∀ i, i < k →
      -(l i * d i) * BPS - ((ex i).penaltyBps * (l i).natAbs * (ex i).mark : Nat) ≤
      (if (ex i).group = g then
        ((losing (l i) (d i) * (ex i).mark * (gap - (ex i).penaltyBps) : Nat) : Int) else 0) := by
    intro i hi
    split
    · rename_i hg; exact leg_cost_le (l i) (d i) _ _ _ (hmove i hi hg)
    · rename_i hg
      rw [hstill i hi hg]
      have := Int.natCast_nonneg ((ex i).penaltyBps * (l i).natAbs * (ex i).mark)
      simp only [Int.mul_zero, Int.neg_zero, Int.zero_mul]
      omega
  have hsum := sumZ_le k _ _ hleg
  rw [sumZ_sub] at hsum
  have hmul := sumZ_neg_mul k (BPS : Int) (fun i => l i * d i)
  rw [hmul] at hsum
  have hrhs : 0 ≤ sumZ k (fun i => if (ex i).group = g then
      ((losing (l i) (d i) * (ex i).mark * (gap - (ex i).penaltyBps) : Nat) : Int) else 0) := by
    apply sumZ_nonneg
    intro i _
    split
    · exact Int.natCast_nonneg _
    · exact Int.le_refl 0
  generalize sumZ k (fun i => l i * d i) = T at *
  generalize sumZ k (fun i => if (ex i).group = g then
      ((losing (l i) (d i) * (ex i).mark * (gap - (ex i).penaltyBps) : Nat) : Int) else 0) = R at *
  generalize sumZ k (fun i => ((ex i).penaltyBps * (l i).natAbs * (ex i).mark : Nat)) = M at *
  rcases Int.le_total 0 (-(e + T)) with h | h
  · rw [Int.toNat_of_nonneg h]
    simp only [Int.neg_add, Int.add_mul, Int.neg_mul] at *
    omega
  · have : (-(e + T)).toNat = 0 := Int.toNat_of_nonpos h
    rw [this]; simp only [Int.natCast_zero, Int.zero_mul]; exact hrhs

theorem losing_up (l d : Int) (hd : 0 < d) : (losing l d : Int) ≤ ((-l).toNat : Int) := by
  unfold losing
  split
  · rename_i h
    have hl : l < 0 := by
      rcases Int.le_total 0 l with hl | hl
      · have := Int.mul_nonneg hl (Int.le_of_lt hd); omega
      · rcases Int.lt_or_eq_of_le hl with hl | hl
        · exact hl
        · subst hl; simp at h
    have h1 : (l.natAbs : Int) = -l := by
      have := Int.natAbs_of_nonneg (Int.neg_nonneg_of_nonpos (Int.le_of_lt hl))
      rwa [Int.natAbs_neg] at this
    rw [h1, Int.toNat_of_nonneg (by omega)]
    exact Int.le_refl _
  · simp only [Int.natCast_zero]; exact Int.natCast_nonneg _

theorem losing_down (l d : Int) (hd : d < 0) : (losing l d : Int) ≤ (l.toNat : Int) := by
  unfold losing
  split
  · rename_i h
    have hl : 0 < l := by
      rcases Int.le_total l 0 with hl | hl
      · have := Int.mul_nonneg (Int.neg_nonneg_of_nonpos hl)
          (Int.neg_nonneg_of_nonpos (Int.le_of_lt hd))
        rw [Int.neg_mul_neg] at this; omega
      · rcases Int.lt_or_eq_of_le hl with hl | hl
        · exact hl
        · subst hl; simp at h
    rw [Int.natAbs_of_nonneg (Int.le_of_lt hl), Int.toNat_of_nonneg (Int.le_of_lt hl)]
    exact Int.le_refl _
  · simp only [Int.natCast_zero]; exact Int.natCast_nonneg _

theorem losing_still (l : Int) : losing l 0 = 0 := by simp [losing]

/-- What the seats lose on one market of the group: never more than the cap's lots, each
losing at most the move beyond its penalty. -/
theorem market_cost_le (S : Nat) (l : Nat → Int) (d : Int) (cap M : Nat)
    (hlong : sumZ S (fun s => ((l s).toNat : Int)) ≤ cap)
    (hshort : sumZ S (fun s => ((-(l s)).toNat : Int)) ≤ cap) :
    sumZ S (fun s => ((losing (l s) d * M : Nat) : Int)) ≤ ((cap * M : Nat) : Int) := by
  have hm : sumZ S (fun s => ((losing (l s) d * M : Nat) : Int)) =
      (M : Int) * sumZ S (fun s => (losing (l s) d : Int)) := by
    rw [← sumZ_mul]; congr 1; funext s; push_cast; exact Int.mul_comm _ _
  rw [hm]
  have hside : sumZ S (fun s => (losing (l s) d : Int)) ≤ cap := by
    rcases Int.lt_trichotomy d 0 with hd | hd | hd
    · exact Int.le_trans (sumZ_le S _ _ (fun s _ => losing_down (l s) d hd)) hlong
    · subst hd
      simp only [losing_still, Int.natCast_zero, sumZ_zero]
      exact Int.natCast_nonneg _
    · exact Int.le_trans (sumZ_le S _ _ (fun s _ => losing_up (l s) d hd)) hshort
  have := Int.mul_le_mul_of_nonneg_left hside (Int.natCast_nonneg M)
  push_cast
  rw [Int.mul_comm (cap : Int)]
  exact this

/-- The group rule (`group_losses`): when a group's markets move at most its planned
gap each (`d`, at the scale `BPS` of the mark) and every other market stands still, every
seat holds at least the penalty on each of its legs at the mark (what the margin rule
leaves it after the keeper's lag), and no side of a market holds more lots than its open
interest cap, the seats' deficits after the move sum to no more than the group's loss as
the sizing check counts it. `l s i` is seat `s`'s lots on market `i`, `e s` its equity. -/
theorem gap_costs_at_most_group_loss (k S g gap : Nat) (ex : Nat → Exposure)
    (d : Nat → Int) (l : Nat → Nat → Int) (e : Nat → Int)
    (hmove : ∀ i, i < k → (ex i).group = g → (d i).natAbs * BPS ≤ (ex i).mark * gap)
    (hstill : ∀ i, i < k → (ex i).group ≠ g → d i = 0)
    (hmargin : ∀ s, s < S →
      sumZ k (fun i => ((ex i).penaltyBps * (l s i).natAbs * (ex i).mark : Nat)) ≤ e s * BPS)
    (hlong : ∀ i, i < k → sumZ S (fun s => ((l s i).toNat : Int)) ≤ (ex i).cap)
    (hshort : ∀ i, i < k → sumZ S (fun s => ((-(l s i)).toNat : Int)) ≤ (ex i).cap) :
    sumZ S (fun s => ((-(e s + sumZ k (fun i => l s i * d i))).toNat : Int)) ≤
      groupLoss (fun _ => gap) ex k g := by
  have hseat : ∀ s, s < S →
      ((-(e s + sumZ k (fun i => l s i * d i))).toNat : Int) * BPS ≤
        sumZ k (fun i => if (ex i).group = g then
          ((losing (l s i) (d i) * ((ex i).mark * (gap - (ex i).penaltyBps)) : Nat) : Int)
          else 0) := by
    intro s hs
    have := seat_cost_le k g gap ex d (l s) (e s) hmove hstill (hmargin s hs)
    simp only [Nat.mul_assoc] at this
    exact this
  have hsum := sumZ_le S _ _ hseat
  rw [sumZ_swap] at hsum
  have hmkt : ∀ i, i < k →
      sumZ S (fun s => if (ex i).group = g then
        ((losing (l s i) (d i) * ((ex i).mark * (gap - (ex i).penaltyBps)) : Nat) : Int) else 0) ≤
      (BPS : Int) * (if (ex i).group = g then (((ex i).loss gap : Nat) : Int) else 0) := by
    intro i hi
    split
    · have h1 := market_cost_le S (fun s => l s i) (d i) (ex i).cap
        ((ex i).mark * (gap - (ex i).penaltyBps)) (hlong i hi) (hshort i hi)
      have h2 := le_ceil_mul ((ex i).cap * ((ex i).mark * (gap - (ex i).penaltyBps)))
      have h3 := Int.ofNat_le.mpr h2
      unfold Exposure.loss
      have e1 : (ex i).cap * ((ex i).mark * (gap - (ex i).penaltyBps)) =
          (ex i).cap * (ex i).mark * (gap - (ex i).penaltyBps) := by ac_rfl
      rw [e1] at h1 h3
      push_cast at h1 h3 ⊢
      rw [Int.mul_comm (BPS : Int)]
      exact Int.le_trans h1 h3
    · rw [sumZ_zero, Int.mul_zero]; exact Int.le_refl 0
  have hall := sumZ_le k _ _ hmkt
  rw [sumZ_mul] at hall
  have hmulS : sumZ S (fun s => ((-(e s + sumZ k (fun i => l s i * d i))).toNat : Int) * BPS) =
      (BPS : Int) * sumZ S (fun s => ((-(e s + sumZ k (fun i => l s i * d i))).toNat : Int)) := by
    rw [← sumZ_mul]; congr 1; funext s; exact Int.mul_comm _ _
  rw [hmulS] at hsum
  have hnn :
      0 ≤ sumZ k (fun i => if (ex i).group = g then (((ex i).loss gap : Nat) : Int) else 0) :=
    sumZ_nonneg k _ (fun i _ => by split <;> simp)
  unfold groupLoss
  rw [Int.toNat_of_nonneg hnn]
  have hB : (0 : Int) < BPS := by decide
  exact Int.le_of_mul_le_mul_left (Int.le_trans hsum hall) hB

/-- So a group whose loss fits its allowance (`check_group_change`'s rule) costs the fund
no more than its share of insurance on a move within its gap. -/
theorem gap_costs_at_most_allowance (k S g gap share insurance : Nat) (ex : Nat → Exposure)
    (d : Nat → Int) (l : Nat → Nat → Int) (e : Nat → Int)
    (hfits : groupLoss (fun _ => gap) ex k g ≤ allowance share insurance)
    (hmove : ∀ i, i < k → (ex i).group = g → (d i).natAbs * BPS ≤ (ex i).mark * gap)
    (hstill : ∀ i, i < k → (ex i).group ≠ g → d i = 0)
    (hmargin : ∀ s, s < S →
      sumZ k (fun i => ((ex i).penaltyBps * (l s i).natAbs * (ex i).mark : Nat)) ≤ e s * BPS)
    (hlong : ∀ i, i < k → sumZ S (fun s => ((l s i).toNat : Int)) ≤ (ex i).cap)
    (hshort : ∀ i, i < k → sumZ S (fun s => ((-(l s i)).toNat : Int)) ≤ (ex i).cap) :
    sumZ S (fun s => ((-(e s + sumZ k (fun i => l s i * d i))).toNat : Int)) ≤
      allowance share insurance :=
  Int.le_trans
    (gap_costs_at_most_group_loss k S g gap ex d l e hmove hstill hmargin hlong hshort)
    (Int.ofNat_le.mpr hfits)

/-- `check_group_change` refuses with `unfit` only a change after which some group's loss
is above both its allowance and its loss before, so lowering a cap is never refused for
the group rule. -/
theorem groupChange_unfit_only_worse (gaps shares : Nat → Nat) (others : Nat → Exposure)
    (k : Nat) (before after : Exposure) (insurance : Nat)
    (h : groupChange gaps shares others k before after insurance = .unfit) :
    ∃ g, g < 3 ∧
      groupLoss gaps (withMarket others k before) (k + 1) g <
        groupLoss gaps (withMarket others k after) (k + 1) g ∧
      allowance (shares g) insurance < groupLoss gaps (withMarket others k after) (k + 1) g := by
  unfold groupChange at h
  split at h
  · exact absurd h (by decide)
  split at h
  · rename_i hany
    rw [List.any_eq_true] at hany
    obtain ⟨g, hg, hd⟩ := hany
    exact ⟨g, List.mem_range.mp hg, of_decide_eq_true hd⟩
  · exact absurd h (by decide)

/-! ## 15. The group cap, shortfalls, the house, the penalty, the wind-down and the edge -/

/-- No group has spent more than its share of the fund. -/
def WithinShare (share : Nat → Nat) (st : Int × (Nat → Nat)) : Prop :=
  ∀ g, g < 3 → st.2 g ≤ fundBase st.1 st.2 * share g / BPS

theorem spendStep_within (share : Nat → Nat) (st st' : Int × (Nat → Nat)) (e : Spend)
    (hinv : WithinShare share st) (h : spendStep share st e = some st') :
    WithinShare share st' := by
  obtain ⟨I, spent⟩ := st
  cases e with
  | pay g x =>
    simp only [spendStep] at h
    split at h
    · rename_i hc
      obtain ⟨hg, hroom, hI⟩ := hc
      cases h
      simp only [WithinShare] at hinv ⊢
      have hbase : fundBase (I - x) (fun h => if h = g then spent h + x else spent h) =
          fundBase I spent := by
        unfold fundBase
        have h1 : (I - x).toNat = I.toNat - x := by omega
        rw [h1]
        rcases (by omega : g = 0 ∨ g = 1 ∨ g = 2) with rfl | rfl | rfl <;> simp <;> omega
      intro g' hg'
      simp only [hbase]
      by_cases hgg : g' = g
      · subst hgg
        rw [ite_eq_left rfl]
        have := hinv g' hg'
        unfold groupRoom at hroom
        omega
      · rw [ite_eq_right hgg]; exact hinv g' hg'
    · exact absurd h (by simp)
  | income a =>
    simp only [spendStep, Option.some.injEq] at h
    subst h
    intro g hg
    have h1 := hinv g hg
    have hmono : fundBase I spent ≤ fundBase (I + a) spent := by unfold fundBase; omega
    exact Nat.le_trans h1 (Nat.div_le_div_right (Nat.mul_le_mul_right _ hmono))

/-- The group cap (08, 3.1): from a state where no group has spent above its share, every
run of payments within the room and incomes keeps every group's spend within its share of
the fund as it stood before any spend. -/
theorem spend_never_above_share (share : Nat → Nat) :
    ∀ (es : List Spend) (st st' : Int × (Nat → Nat)), WithinShare share st →
      spendRun share st es = some st' → WithinShare share st'
  | [], st, st', hinv, h => by
    simp only [spendRun, Option.some.injEq] at h; subst h; exact hinv
  | e :: es, st, st', hinv, h => by
    simp only [spendRun] at h
    cases hs : spendStep share st e with
    | none => rw [hs] at h; exact absurd h (by simp)
    | some mid =>
      rw [hs] at h
      exact spend_never_above_share share es mid st' (spendStep_within share st mid e hinv hs) h

/-- RULES 8.5's order of payment (`pay_shortfall`): the parts sum to the debt, the insurance
seat pays no more than it may and has, the fee seat no more than it has and only once the
insurance seat has paid all it may, and a debt is left uncovered only once both have. -/
theorem payShortfall_order (owed insurable : Nat) (insurance fee : Int) :
    let p := payShortfall owed insurable insurance fee
    p.1 + p.2.1 + p.2.2 = owed ∧ p.1 ≤ insurable ∧ p.1 ≤ insurance.toNat ∧
      p.2.1 ≤ fee.toNat ∧ (0 < p.2.1 → p.1 = min insurable insurance.toNat) ∧
      (0 < p.2.2 → p.2.1 = fee.toNat ∧ p.1 = min insurable insurance.toNat) := by
  simp only [payShortfall]
  generalize insurance.toNat = I
  generalize fee.toNat = F
  omega

/-- Under a room (08, 3.1) the insurance seat pays a flat account's debt only up to the
room and up to what the account lost in this call, so no group's room pays a loss made on
another group's market in an earlier call. -/
theorem settleShortfall_own_loss (before after : Int) (r : Nat) (insurance fee : Int) :
    (settleShortfall before after (some r) insurance fee).1 ≤ min r (before - after).toNat := by
  unfold settleShortfall
  split
  · simp
  · simp only [payShortfall]
    omega

/-- A takeover's shortfall payment moves the debt, never makes it: what the payers give
and what is left uncovered is the account's debt. -/
theorem settleShortfall_sums (before after : Int) (room : Option Nat) (insurance fee : Int)
    (h : after < 0) :
    let p := settleShortfall before after room insurance fee
    p.1 + p.2.1 + p.2.2 = (-after).toNat := by
  unfold settleShortfall
  rw [ite_eq_right (by omega)]
  exact (payShortfall_order _ _ _ _).1

/-- RULES 8.6 `cover_shortfall`: a cover pays no more than the seat owes and the market
records, the insurance seat no more than its room, the fee seat only what the insurance
seat could not; under a room of zero, the record a group cap left is paid by the fee seat
alone. -/
theorem cover_within_record (debt record : Nat) (room : Option Nat) (insurance fee : Int) :
    let c := coverShortfall debt record room insurance fee
    c.1 + c.2 ≤ min debt record ∧ c.2 ≤ fee.toNat ∧
      (∀ r, room = some r → c.1 ≤ r) ∧ (room = some 0 → c.1 = 0) := by
  simp only [coverShortfall]
  cases room with
  | none => simp only [reduceCtorEq, false_implies, implies_true, and_true]; omega
  | some r =>
    simp only [Option.some.injEq]
    refine ⟨by omega, by omega, fun r' h => by subst h; omega, fun h => by subst h; omega⟩

theorem cutRecords_total : ∀ (t : Nat) (rs : List Nat),
    sumOf id (cutRecords t rs) = sumOf id rs - t
  | _, [] => by simp [cutRecords, sumOf]
  | t, r :: rs => by
    simp only [cutRecords, sumOf, id, cutRecords_total (t - min r t) rs]
    omega

theorem cutRecords_le : ∀ (t : Nat) (rs : List Nat) (i : Nat),
    (cutRecords t rs).getD i 0 ≤ rs.getD i 0
  | _, [], i => by simp [cutRecords]
  | t, r :: rs, 0 => by simp [cutRecords]
  | t, r :: rs, i + 1 => by
    simp only [cutRecords, List.getD_cons_succ]
    exact cutRecords_le _ rs i

/-- RULES 8.6 `reconcile_shortfall`: a sweep that read every seat lowers each record, never
raises one, and leaves them summing to the smaller of what they held and what the seats with
no position owe, so a record is never lowered below a debt still owed. -/
theorem reconcile_to_owed (owed : Nat) (rs : List Nat) :
    sumOf id (reconcile owed rs) = min (sumOf id rs) owed ∧
      ∀ i, (reconcile owed rs).getD i 0 ≤ rs.getD i 0 := by
  unfold reconcile
  refine ⟨?_, cutRecords_le _ rs⟩
  rw [cutRecords_total]
  omega

/-- 08 5.1, the house first: at the bankruptcy price a full close leaves a long target at
zero or fewer than its lots below zero, and the house pays at the mark no more than the
deficit. -/
theorem bankruptcy_long (mark deficit lots p : Nat) (hl : 0 < lots)
    (h : bankruptcyPrice mark deficit lots true = some p) :
    lots * (p - mark) ≤ deficit ∧ deficit - lots * (p - mark) < lots := by
  simp only [bankruptcyPrice, ite_eq_left, Option.some.injEq] at h
  subst h
  rw [Nat.add_sub_cancel_left]
  have h1 := Nat.div_add_mod deficit lots
  have h2 := Nat.mod_lt deficit hl
  generalize deficit / lots = q at *
  generalize deficit % lots = r at *
  omega

/-- The same for a short target, whose price stays above zero. -/
theorem bankruptcy_short (mark deficit lots p : Nat) (hl : 0 < lots)
    (h : bankruptcyPrice mark deficit lots false = some p) :
    lots * (mark - p) ≤ deficit ∧ deficit - lots * (mark - p) < lots ∧ 0 < p := by
  simp only [bankruptcyPrice, Bool.false_eq_true, ite_false] at h
  split at h
  · rename_i hlt
    simp only [Option.some.injEq] at h
    subst h
    rw [Nat.sub_sub_self (Nat.le_of_lt hlt)]
    have h1 := Nat.div_add_mod deficit lots
    have h2 := Nat.mod_lt deficit hl
    generalize deficit / lots = q at *
    generalize deficit % lots = r at *
    omega
  · exact absurd h (by simp)

/-- A part of the position taken at the bankruptcy price costs the house no more than the
deficit, so it never pays the target more than it owes. -/
theorem house_pays_at_most_deficit (deficit lots q : Nat) (hq : q ≤ lots) :
    q * (deficit / lots) ≤ deficit :=
  Nat.le_trans (Nat.mul_le_mul_right _ hq) (Nat.mul_div_le deficit lots)

/-- 08 5.1: the take never leaves the house below maintenance. Taking `q` lots costs the
house `q * perLot` of its equity above maintenance (times `BPS`): the loss at the mark less
the maintenance the closed lots free. -/
theorem houseTake_keeps_maintenance (lots houseLots : Nat) (room perLot : Int) :
    houseTake lots houseLots room perLot ≤ lots ∧
      houseTake lots houseLots room perLot ≤ houseLots ∧
      (0 < houseTake lots houseLots room perLot →
        0 ≤ room - (houseTake lots houseLots room perLot : Int) * perLot) := by
  unfold houseTake
  split
  · simp
  · rename_i hr
    split
    · rename_i hp
      have hdiv : (room / perLot).toNat * perLot ≤ room := by
        rw [Int.toNat_of_nonneg (Int.ediv_nonneg (by omega) (Int.le_of_lt hp))]
        exact Int.ediv_mul_le room (by omega)
      refine ⟨by omega, by omega, fun _ => ?_⟩
      have hle : ((min (min lots houseLots) (room / perLot).toNat : Nat) : Int) ≤
          ((room / perLot).toNat : Int) := Int.ofNat_le.mpr (Nat.min_le_right _ _)
      have := Int.mul_le_mul_of_nonneg_right hle (Int.le_of_lt hp)
      omega
    · rename_i _hp
      refine ⟨by omega, by omega, fun _ => ?_⟩
      have : ((min lots houseLots : Nat) : Int) * perLot ≤ 0 :=
        Int.mul_nonpos_of_nonneg_of_nonpos (Int.natCast_nonneg _) (by omega)
      omega

/-- RULES 8.3 on any mark the takeover acts on, a settling one included: the target never
pays more penalty, with what the rounding leaves to the insurance seat, than its equity
above zero, so the insurance seat pays no part of a liquidator's bonus; and no lot pays more
than the full penalty. -/
theorem penalty_within_equity (mark penBps position : Nat) (equity : Int) :
    let c := penaltyOf mark penBps equity position
    c.1 * position + c.2 ≤ equity.toNat ∧ c.1 ≤ bpsCeil mark penBps := by
  simp only [penaltyOf]
  generalize bpsCeil mark penBps = full
  generalize equity.toNat = E
  have h1 := Nat.div_mul_le_self E position
  split
  · rename_i hf
    dsimp only
    have := Nat.mul_le_mul_right position hf
    generalize E / position = q at *
    omega
  · dsimp only
    generalize E / position = q at *
    omega

/-- A takeover of part of the position leaves the rest with the same penalty per lot and
nothing left over, so no slicing of a position into calls pays a liquidator more. -/
theorem penalty_same_for_the_rest (mark penBps position size : Nat) (equity : Int)
    (hsp : size < position) :
    let c := penaltyOf mark penBps equity position
    penaltyOf mark penBps (equity - (c.1 * size : Nat) - (c.2 : Nat)) (position - size) =
      (c.1, 0) := by
  intro c
  have hrest : 0 < position - size := by omega
  have hsub : size ≤ position := Nat.le_of_lt hsp
  by_cases hf : bpsCeil mark penBps ≤ equity.toNat / position
  · have hc : c = (bpsCeil mark penBps, 0) := by
      simp only [c, penaltyOf]; exact ite_eq_left hf
    rw [hc]
    dsimp only
    have hge : bpsCeil mark penBps * position ≤ equity.toNat := by
      have := Nat.mul_le_mul_right position hf
      exact Nat.le_trans this (Nat.div_mul_le_self _ _)
    have hm : bpsCeil mark penBps * size ≤ bpsCeil mark penBps * position :=
      Nat.mul_le_mul_left _ hsub
    have hs' : bpsCeil mark penBps * (position - size) =
        bpsCeil mark penBps * position - bpsCeil mark penBps * size := Nat.mul_sub _ _ _
    have hle : bpsCeil mark penBps * (position - size) ≤
        (equity - ((bpsCeil mark penBps * size : Nat) : Int) - ((0 : Nat) : Int)).toNat := by
      generalize bpsCeil mark penBps * (position - size) = a at *
      generalize bpsCeil mark penBps * position = b at *
      generalize bpsCeil mark penBps * size = d at *
      omega
    have hdiv : bpsCeil mark penBps ≤
        (equity - ((bpsCeil mark penBps * size : Nat) : Int) - ((0 : Nat) : Int)).toNat /
          (position - size) :=
      (Nat.le_div_iff_mul_le hrest).mpr hle
    simp only [penaltyOf]
    exact ite_eq_left hdiv
  · have hc :
        c = (equity.toNat / position, equity.toNat - equity.toNat / position * position) := by
      simp only [c, penaltyOf]; exact ite_eq_right hf
    rw [hc]
    dsimp only
    have hq := Nat.div_mul_le_self equity.toNat position
    have hm : equity.toNat / position * size ≤ equity.toNat / position * position :=
      Nat.mul_le_mul_left _ hsub
    have hs' : equity.toNat / position * (position - size) =
        equity.toNat / position * position - equity.toNat / position * size := Nat.mul_sub _ _ _
    have heq : (equity - ((equity.toNat / position * size : Nat) : Int) -
        ((equity.toNat - equity.toNat / position * position : Nat) : Int)).toNat =
        equity.toNat / position * (position - size) := by
      generalize equity.toNat / position * (position - size) = a at *
      generalize equity.toNat / position * position = b at *
      generalize equity.toNat / position * size = d at *
      omega
    simp only [penaltyOf]
    rw [heq, Nat.mul_div_cancel _ hrest, Nat.sub_self]
    exact ite_eq_right hf

/-- A wind-down's settlement (05 7.9) moves each seat's position into its collateral at the
settlement price, nothing divided: what the seat is worth at that price does not change. -/
theorem settled_keeps_worth (x : Holding) (price : Nat) :
    (x.settled price).worth price = x.worth price := by
  unfold Holding.settled Holding.worth
  split <;> simp only [Int.add_zero] <;> omega

/-- Settling a seat twice is settling it once. -/
theorem settled_idem (x : Holding) (price : Nat) :
    (x.settled price).settled price = x.settled price := by
  unfold Holding.settled
  split
  · simp
  · rfl

/-- Any run of settlements, in any order and naming a seat any number of times, leaves
every seat it names settled once and every other seat as it was. -/
theorem settle_run (price : Nat) :
    ∀ (ns : List Nat) (hs : Nat → Holding),
      ns.foldl (settleAt price) hs = fun j => if j ∈ ns then (hs j).settled price else hs j
  | [], hs => by funext j; simp
  | n :: ns, hs => by
    simp only [List.foldl_cons]
    rw [settle_run price ns]
    funext j
    simp only [settleAt, List.mem_cons]
    by_cases hj : j = n
    · subst hj; simp [settled_idem]
    · simp [hj]

/-- What the settlement credits a seat's collateral. -/
def Holding.credit (x : Holding) (price : Nat) : Int := (x.settled price).collateral - x.collateral

/-- The sum of `f` over a list of holdings. -/
def sumH (f : Holding → Int) : List Holding → Int
  | [] => 0
  | x :: xs => f x + sumH f xs

/-- The settlement is zero-sum: over every seat of the book, where the lots and the quotes
of the positions each sum to zero and a seat with no lots or that is not open carries no
quote, the settlement credits sum to zero, whatever the price. -/
theorem settle_zero_sum (price : Nat) (xs : List Holding)
    (hlots : sumH Holding.lots xs = 0) (hquote : sumH Holding.quote xs = 0)
    (hflat : ∀ x ∈ xs, (x.isOpen = false ∨ x.lots = 0) → x.lots = 0 ∧ x.quote = 0) :
    sumH (fun x => x.credit price) xs = 0 := by
  have key : ∀ ys : List Holding,
      (∀ x ∈ ys, (x.isOpen = false ∨ x.lots = 0) → x.lots = 0 ∧ x.quote = 0) →
      sumH (fun x => x.credit price) ys = sumH Holding.quote ys + sumH Holding.lots ys * price := by
    intro ys
    induction ys with
    | nil => intro _; simp [sumH]
    | cons y ys ih =>
      intro hy
      have hrest := ih (fun x hx => hy x (by simp [hx]))
      have hcredit : y.credit price = y.quote + y.lots * price := by
        unfold Holding.credit Holding.settled
        split
        · simp only; omega
        · rename_i hc
          have := hy y (by simp) (by
            by_cases ho : y.isOpen = true
            · right
              by_cases hl : y.lots = 0
              · exact hl
              · exact absurd ⟨ho, hl⟩ hc
            · left; simpa using ho)
          rw [this.1, this.2]; simp
      simp only [sumH, hcredit, hrest, Int.add_mul]
      omega
  rw [key xs hflat, hlots, hquote]
  simp

theorem le_bpsCeil (a p gap : Nat) (h : a * BPS ≤ p * gap) : a ≤ bpsCeil p gap := by
  unfold bpsCeil
  exact (Nat.le_div_iff_mul_le (by decide)).mpr (by omega)

/-- A leg valued at its edge counts no more than its value at any price within the gap of
the unconfirmed one, and never more than zero: a frozen leg never shields a seat. -/
theorem edgeValue_le (p gap q : Nat) (lots quote : Int)
    (hq : ((q : Int) - p).natAbs * BPS ≤ p * gap) :
    edgeValue p gap lots quote ≤ lots * q + quote ∧ edgeValue p gap lots quote ≤ 0 := by
  unfold edgeValue
  refine ⟨?_, Int.min_le_left _ _⟩
  have hmul : lots * (edgePrice p gap lots : Int) ≤ lots * q := by
    unfold edgePrice
    by_cases hl : 0 < lots
    · rw [ite_eq_left hl]
      have hc := le_bpsCeil (p - q) p gap (by
        have : p - q ≤ ((q : Int) - p).natAbs := by omega
        exact Nat.le_trans (Nat.mul_le_mul_right _ this) hq)
      have : ((p - bpsCeil p gap : Nat) : Int) ≤ q := by omega
      exact Int.mul_le_mul_of_nonneg_left this (by omega)
    · rw [ite_eq_right hl]
      have hc := le_bpsCeil (q - p) p gap (by
        have : q - p ≤ ((q : Int) - p).natAbs := by omega
        exact Nat.le_trans (Nat.mul_le_mul_right _ this) hq)
      have : (q : Int) ≤ ((p + bpsCeil p gap : Nat) : Int) := by omega
      exact Int.mul_le_mul_of_nonpos_left (by omega) this
  exact Int.le_trans (Int.min_le_right _ _) (by omega)

/-- Over every leg of a seat: the equity its unconfirmed legs count at their edges is no more
than its equity at any prices within their gaps. -/
theorem edge_equity_le (k : Nat) (p gap q : Nat → Nat) (lots quote : Nat → Int)
    (hq : ∀ i, i < k → ((q i : Int) - p i).natAbs * BPS ≤ p i * gap i) :
    sumZ k (fun i => edgeValue (p i) (gap i) (lots i) (quote i)) ≤
      sumZ k (fun i => lots i * q i + quote i) :=
  sumZ_le k _ _ (fun i hi => (edgeValue_le (p i) (gap i) (q i) (lots i) (quote i) (hq i hi)).1)

end NoirWire.Loss
