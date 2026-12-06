import NoirWire.Trace

/-!
# Witnesses

Concrete states built by real `place` and `cancel` calls from the empty state, each
proved reachable, with concrete facts showing that the interesting branches of the
promises occur and that the hypotheses of the headline theorems can be met.

Seat 1 rests an ask of 3 lots at 10 (sequence number 0); seat 2 rests an ask of 2 lots
at 11 (sequence number 1).
-/

namespace NoirWire

/-- Seat 1 rests an ask of 3 lots at 10. -/
def w1 : State := (place State.empty .ask 10 3 1 .gtc).1

/-- Seat 2 adds an ask of 2 lots at 11 behind it. -/
def w2 : State := (place w1 .ask 11 2 2 .gtc).1

/-- Seat 3 adds an ask of 1 lot at 9 in front of both. -/
def w3 : State := (place w2 .ask 9 1 3 .gtc).1

/-- Seat 1 takes back its order, leaving seat 2's. -/
def w2c : State := ⟨⟨[], [⟨11, 2, 1, 2⟩]⟩, [], 2⟩

theorem w1_reachable : Reachable w1 := Reachable.empty.placed _ _ _ _ _

theorem w2_reachable : Reachable w2 := w1_reachable.placed _ _ _ _ _

theorem w3_reachable : Reachable w3 := w2_reachable.placed _ _ _ _ _

/-- Reachability through a successful cancel: seat 1 cancels its order from `w2`. -/
theorem w2c_reachable : Reachable w2c :=
  w2_reachable.cancelled 1 0 (by decide)

/-- The built book is what the story says. -/
theorem w2_book : w2.book = ⟨[], [⟨10, 3, 0, 1⟩, ⟨11, 2, 1, 2⟩]⟩ := by decide

/-- Witnesses `place_fills_shape` and `place_buy_taker`: a buy of 4 at 11 fills across two
makers at two prices, 3 lots at 10 and 1 lot at 11. -/
theorem witness_two_makers :
    (place w2 .bid 11 4 3 .gtc).2.fills = [⟨10, 3, 1, 0⟩, ⟨11, 1, 2, 1⟩] ∧
      (accountOf 3 (place w2 .bid 11 4 3 .gtc).1.ledger).cash = -41 := by decide

/-- Witnesses `place_makers`: the same buy leaves the second maker resting with 1 of its
2 lots, a partial fill, and the first maker is gone. -/
theorem witness_partial_fill :
    (place w2 .bid 11 4 3 .gtc).1.book.asks = [⟨11, 1, 1, 2⟩] := by decide

/-- Witnesses `place_best_execution`: a buy of 2 at 9 against asks at 10 and 11 stops at
the first, which does not reach the limit: nothing fills, both asks stay, and the 2 lots
rest as a bid. -/
theorem witness_no_cross :
    (place w2 .bid 9 2 3 .gtc).2.fills = [] ∧
      (place w2 .bid 9 2 3 .gtc).1.book = ⟨[⟨9, 2, 2, 3⟩], [⟨10, 3, 0, 1⟩, ⟨11, 2, 1, 2⟩]⟩ := by
  decide

/-- Witnesses `place_size`: a buy of 5 at 10 fills the 3 lots at 10, and the 2 left rest
as a bid at 10 (a good-till-cancelled remainder after a partial fill of the taker). -/
theorem witness_gtc_remainder :
    (place w2 .bid 10 5 3 .gtc).2.fills = [⟨10, 3, 1, 0⟩] ∧
      (place w2 .bid 10 5 3 .gtc).2.rested = 2 ∧
      (place w2 .bid 10 5 3 .gtc).1.book = ⟨[⟨10, 2, 2, 3⟩], [⟨11, 2, 1, 2⟩]⟩ := by
  decide

/-- Seat 1 rests a bid of 3 lots at 10. -/
def wb : State := (place State.empty .bid 10 3 1 .gtc).1

theorem wb_reachable : Reachable wb := Reachable.empty.placed _ _ _ _ _

/-- Witnesses `place_sell_taker`: seat 2 sells 2 lots at 9 into that bid; it fills at the
bid's price, 10, so the seller receives 20 and gives 2 lots, and 1 lot of the bid stays. -/
theorem witness_sell_taker :
    (place wb .ask 9 2 2 .gtc).2.fills = [⟨10, 2, 1, 0⟩] ∧
      (accountOf 2 (place wb .ask 9 2 2 .gtc).1.ledger) = ⟨20, -2⟩ ∧
      (place wb .ask 9 2 2 .gtc).1.book = ⟨[⟨10, 1, 0, 1⟩], []⟩ := by
  decide

/-- Witnesses `place_self_cancel`: seat 1 buying against its own ask cancels that ask,
fills nothing, and rests what it asked for. -/
theorem witness_self_trade :
    (place w2 .bid 10 2 1 .gtc).2.selfCancelled = [⟨10, 3, 0, 1⟩] ∧
      (place w2 .bid 10 2 1 .gtc).2.fills = [] ∧
      (place w2 .bid 10 2 1 .gtc).2.rested = 2 := by decide

/-- Witnesses `place_size`: an immediate-or-cancel buy of 10 fills 5, rests nothing and
drops the 5 left over. -/
theorem witness_ioc_dropped :
    totalSize (place w2 .bid 11 10 3 .ioc).2.fills = 5 ∧
      (place w2 .bid 11 10 3 .ioc).2.rested = 0 ∧
      (place w2 .bid 11 10 3 .ioc).2.cancelled = 5 := by decide

/-- Witnesses `cancel_owner`: seat 2 cannot cancel seat 1's order, an unknown sequence
number is refused too, and seat 1 can cancel its own. -/
theorem witness_cancel_refused :
    cancel w2 2 0 = none ∧ cancel w2 1 7 = none ∧ cancel w2 1 0 = some w2c := by decide

/-- Witnesses `cancel_resting`: seat 2 can cancel its resting order of `w2`, and what is
left is seat 1's ask alone. -/
theorem witness_cancel_resting :
    ∃ st', cancel w2 2 1 = some st' ∧ st'.book = ⟨[], [⟨10, 3, 0, 1⟩]⟩ := by
  obtain ⟨st', h⟩ := cancel_resting w2 .ask ⟨11, 2, 1, 2⟩ (by decide)
  have hd : cancel w2 2 1 = some ⟨⟨[], [⟨10, 3, 0, 1⟩]⟩, [], 2⟩ := by decide
  rw [h] at hd
  cases hd
  exact ⟨_, h, rfl⟩

/-- Witnesses `place_first_fill`: seat 3 buys 2 lots against `w3`, where its own ask at 9
is in front; the first fill is still at the best order of another seat, price 10, for 2
lots, and 1 lot of that order stays under its sequence number. -/
theorem witness_first_fill :
    ∃ f fs, (place w3 .bid 11 2 3 .gtc).2.fills = f :: fs ∧
      f.price = 10 ∧ f.makerSeat = 1 ∧ f.makerSeq = 0 ∧ f.size = 2 ∧
      ∃ r ∈ (place w3 .bid 11 2 3 .gtc).1.book.asks, r.seq = 0 ∧ r.size = 1 := by
  obtain ⟨f, fs, h, h1, h2, h3, h4, -, h6, -⟩ :=
    place_first_fill w3_reachable .bid 11 2 3 .gtc [⟨9, 1, 2, 3⟩] ⟨10, 3, 0, 1⟩
      [⟨11, 2, 1, 2⟩] (by decide) (by decide) (by decide) (by decide) (by decide)
  obtain ⟨r, hr, a, b, -⟩ := h6 (by decide)
  refine ⟨f, fs, h, h1, h2, h3, by rw [h4]; rfl, r, hr, a, ?_⟩
  rw [b, h4]
  rfl

/-! ### A trace by other seats against a resting order of seat 1 -/

/-- Seat 3 buys 1 lot twice, seat 4 tries to cancel an order it does not own: seat 1 is
not involved. -/
def partialOps : List Op :=
  [.place .bid 10 1 3 .gtc, .cancel 4 0, .place .bid 10 1 4 .gtc]

/-- Seat 3 buys all 3 lots of seat 1's order. -/
def fullOps : List Op := [.place .bid 10 3 3 .gtc]

theorem partialOps_byOthers : ByOthers 1 partialOps := by unfold ByOthers; decide

theorem fullOps_byOthers : ByOthers 1 fullOps := by unfold ByOthers; decide

theorem seat1_rests : (⟨10, 3, 0, 1⟩ : Order) ∈ w2.book.own .ask := by decide

/-- Witnesses `trace_own_order`, resting branch: its hypotheses hold, and after the trace
seat 1's order rests with 1 lot, the 2 others having been filled. -/
theorem witness_trace_partial :
    (run w2 partialOps).1.book.asks = [⟨10, 1, 0, 1⟩, ⟨11, 2, 1, 2⟩] ∧
      filledByE 0 (run w2 partialOps).2 = 2 ∧
      ((∃ o ∈ (run w2 partialOps).1.book.own .ask, o.seq = 0 ∧ o.seat = 1 ∧ o.price = 10 ∧
          0 < o.size ∧ filledByE 0 (run w2 partialOps).2 + o.size = 3) ∨
        (filledByE 0 (run w2 partialOps).2 = 3 ∧
          ∀ o ∈ (run w2 partialOps).1.book.own .ask, o.seq ≠ 0)) :=
  ⟨by decide, by decide, trace_own_order w2_reachable seat1_rests partialOps partialOps_byOthers⟩

/-- Witnesses `trace_own_order`, filled branch: after seat 3 takes all 3 lots, seat 1's
order is gone and the fills against it add up to its size. -/
theorem witness_trace_full :
    (run w2 fullOps).1.book.asks = [⟨11, 2, 1, 2⟩] ∧
      filledByE 0 (run w2 fullOps).2 = 3 ∧
      ((∃ o ∈ (run w2 fullOps).1.book.own .ask, o.seq = 0 ∧ o.seat = 1 ∧ o.price = 10 ∧
          0 < o.size ∧ filledByE 0 (run w2 fullOps).2 + o.size = 3) ∨
        (filledByE 0 (run w2 fullOps).2 = 3 ∧
          ∀ o ∈ (run w2 fullOps).1.book.own .ask, o.seq ≠ 0)) :=
  ⟨by decide, by decide, trace_own_order w2_reachable seat1_rests fullOps fullOps_byOthers⟩

/-- Witnesses `trace_maker`: over the partial trace seat 1 gained exactly 2 times 10 in
cash and gave up 2 lots of base, and the formula's own sum says the same. -/
theorem witness_trace_maker :
    accountOf 1 (run w2 partialOps).1.ledger = ⟨20, -2⟩ ∧
      makerCash 1 (run w2 partialOps).2 = 20 ∧ makerBase 1 (run w2 partialOps).2 = -2 ∧
      (accountOf 1 (run w2 partialOps).1.ledger).cash
        = (accountOf 1 w2.ledger).cash + makerCash 1 (run w2 partialOps).2 :=
  ⟨by decide, by decide, by decide, (trace_maker 1 partialOps w2 partialOps_byOthers).1⟩

/-- Witnesses `trace_can_cancel`: after the partial trace the order still rests, and seat 1
can cancel it. -/
theorem witness_trace_cancel :
    ∃ st', cancel (run w2 partialOps).1 1 0 = some st' ∧
      st'.book.asks = [⟨11, 2, 1, 2⟩] := by
  obtain ⟨st', h⟩ := trace_can_cancel (m := ⟨10, 3, 0, 1⟩) w2_reachable seat1_rests partialOps
    ⟨⟨10, 1, 0, 1⟩, by decide, rfl⟩
  have hd : (cancel (run w2 partialOps).1 1 0).map (fun st => st.book.asks)
      = some [⟨11, 2, 1, 2⟩] := by decide
  rw [h] at hd
  exact ⟨st', h, by simpa using hd⟩

/-! ### The lifecycle of seat 1's order, including its own operations

Each trace starts from `w2`, where seat 1's order is the ask of 3 lots at 10 with sequence
number 0, and includes operations by seat 1 itself. -/

/-- Seat 1 places another ask, seat 3 buys 1 lot at 10, seat 1 cancels the other ask. -/
def restingOps : List Op :=
  [.place .ask 12 1 1 .gtc, .place .bid 10 1 3 .gtc, .cancel 1 2]

/-- Seat 1 places another ask, then seat 3 buys all 3 lots at 10. -/
def filledOps : List Op := [.place .ask 12 1 1 .gtc, .place .bid 10 3 3 .gtc]

/-- Seat 3 buys 1 lot, then seat 1 cancels what is left of its order. -/
def cancelOps : List Op := [.place .bid 10 1 3 .gtc, .cancel 1 0]

/-- Seat 3 buys 1 lot, then seat 1 buys 2 lots at 10 against its own ask. -/
def selfOps : List Op := [.place .bid 10 1 3 .gtc, .place .bid 10 2 1 .gtc]

/-- Witnesses `trace_lifecycle`, still resting: with seat 1's own placing and cancelling
in the trace, its order rests with 2 of its 3 lots, 1 having been filled, and nothing of it
was taken off. -/
theorem witness_life_resting :
    (run w2 restingOps).1.book.asks = [⟨10, 2, 0, 1⟩, ⟨11, 2, 1, 2⟩] ∧
      filledByE 0 (run w2 restingOps).2 = 1 ∧ restingSize 0 (removals w2 restingOps) = 0 ∧
      Lifecycle w2 .ask ⟨10, 3, 0, 1⟩ restingOps :=
  ⟨by decide, by decide, by decide, trace_lifecycle w2_reachable seat1_rests restingOps⟩

/-- Witnesses `trace_lifecycle`, filled: all 3 lots are filled, nothing was taken off,
and the order is gone. -/
theorem witness_life_filled :
    (run w2 filledOps).1.book.asks = [⟨11, 2, 1, 2⟩, ⟨12, 1, 2, 1⟩] ∧
      filledByE 0 (run w2 filledOps).2 = 3 ∧ restingSize 0 (removals w2 filledOps) = 0 ∧
      Lifecycle w2 .ask ⟨10, 3, 0, 1⟩ filledOps :=
  ⟨by decide, by decide, by decide, trace_lifecycle w2_reachable seat1_rests filledOps⟩

/-- Witnesses `trace_lifecycle`, owner cancel: 1 lot is filled, seat 1 cancels the 2 left,
and 1 plus 2 is 3. -/
theorem witness_life_cancelled :
    (run w2 cancelOps).1.book.asks = [⟨11, 2, 1, 2⟩] ∧
      filledByE 0 (run w2 cancelOps).2 = 1 ∧ restingSize 0 (removals w2 cancelOps) = 2 ∧
      Lifecycle w2 .ask ⟨10, 3, 0, 1⟩ cancelOps :=
  ⟨by decide, by decide, by decide, trace_lifecycle w2_reachable seat1_rests cancelOps⟩

/-- Witnesses `trace_lifecycle`, self-trade: 1 lot is filled, seat 1's buy cancels the 2
left of its own ask, and 1 plus 2 is 3; the buy rests. -/
theorem witness_life_self_trade :
    (run w2 selfOps).1.book = ⟨[⟨10, 2, 3, 1⟩], [⟨11, 2, 1, 2⟩]⟩ ∧
      filledByE 0 (run w2 selfOps).2 = 1 ∧ restingSize 0 (removals w2 selfOps) = 2 ∧
      Lifecycle w2 .ask ⟨10, 3, 0, 1⟩ selfOps :=
  ⟨by decide, by decide, by decide, trace_lifecycle w2_reachable seat1_rests selfOps⟩

/-- Witnesses `seq_never_returns`: after the self-trade, sequence number 0 is not resting,
and after seat 4 places an ask at 12 and seat 5 buys 5 at 11, taking seat 2's 2 lots and
resting 3, it still is not. -/
theorem witness_never_returns :
    (run (run w2 selfOps).1 [.place .ask 12 1 4 .gtc, .place .bid 11 5 5 .gtc]).1.book.bids
        = [⟨11, 3, 5, 5⟩, ⟨10, 2, 3, 1⟩] ∧
      ∀ r, ∀ o ∈ (run (run w2 selfOps).1
          [.place .ask 12 1 4 .gtc, .place .bid 11 5 5 .gtc]).1.book.own r, o.seq ≠ 0 := by
  refine ⟨by decide, seq_never_returns _ _ (by decide) ?_⟩
  intro r o ho
  have hb : (run w2 selfOps).1.book = ⟨[⟨10, 2, 3, 1⟩], [⟨11, 2, 1, 2⟩]⟩ := by decide
  cases r <;> simp only [Book.own, hb, List.mem_singleton] at ho <;> subst ho <;> decide

end NoirWire
