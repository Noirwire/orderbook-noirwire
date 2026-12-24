/-!
# Isolated margin

Model, in unbounded `Int`, of `crates/engine/src/isolated.rs`. A seat holds a market in
isolated margin on one of its slots; the slot's money is its bucket's `cash`, and the
margin rules judge the slot on its bucket alone, while the cross account counts the
collateral and the slots that are not isolated only (`Wide::focus`, `Wide::money`,
`Wide::in_focus`).

Two parts. `Seat` and its slots carry the health rules: `cross_equity_indep`,
`cross_req_indep` and `bucket_health_local` say the cross account never reads a bucket or
its slot, and a bucket's health reads nothing else. `Acct` carries the money: the trader's
collateral and bucket, the insurance and fee seats, every other seat together (`world`),
and the market's recorded shortfall, with the operations that move it: funding the bucket
and removing from it (`move_isolated`), results of fills, funding and liquidations on the
market, fees, the bucket shortfall paid at a liquidation (`settle_bucket_shortfall`),
closing the slot (`close_buckets`), covering a recorded shortfall (`cover_buckets`) and
going back to cross margin (`set_margin_mode`). The promises: money is conserved by every
operation (`step_conserves`); nothing on the market moves the collateral, so a trader's
collateral falls only by what it moved into the bucket (`market_keeps_collateral`,
`run_collateral_bound`); a removal never leaves a bucket in use under initial margin
(`remove_meets_initial`); a shortfall is paid only from the insurance and fee seats'
positive money, never more than the debt, and what they cannot pay is recorded
(`shortfall_split`); a cover pays no more than the debt or the record
(`cover_bounded`).

Requirements are compared multiplied by 10,000, unrounded, as the engine does. The model
is of one isolated slot; prices, freshness and the shortfall and incident holds enter as
flags the caller passes, as the engine reads them from its markets.
-/

namespace NoirWire.Isolated

def bps : Int := 10000

/-! ## Health -/

/-- One market slot: its position at a mark, its initial margin, its mode and, when
isolated, its bucket's cash. -/
structure Slot where
  base : Int
  quote : Int
  bids : Int
  asks : Int
  mark : Int
  im : Int
  isolated : Bool
  cash : Int
  deriving DecidableEq, Repr

def Slot.value (s : Slot) : Int := s.base * s.mark + s.quote

def Slot.worst (s : Slot) : Int := max 0 (max (s.base + s.bids) (s.asks - s.base))

/-- The initial requirement times 10,000: worst-case lots at the mark at `im` bps. -/
def Slot.req (s : Slot) : Int := s.worst * s.mark * s.im

structure Seat where
  collateral : Int
  slots : List Slot
  deriving DecidableEq, Repr

def sumBy (f : Slot → Int) : List Slot → Int
  | [] => 0
  | s :: rest => f s + sumBy f rest

def crossSlots (st : Seat) : List Slot := st.slots.filter (fun s => !s.isolated)

/-- The cross account's equity: collateral and the slots in cross margin. -/
def crossEquity (st : Seat) : Int := st.collateral + sumBy Slot.value (crossSlots st)

def crossReq (st : Seat) : Int := sumBy Slot.req (crossSlots st)

def crossMeetsInitial (st : Seat) : Bool := decide (crossReq st ≤ bps * crossEquity st)

/-- A bucket's equity: its cash and its own slot. -/
def bucketEquity (s : Slot) : Int := s.cash + s.value

def bucketMeetsInitial (s : Slot) : Bool := decide (s.req ≤ bps * bucketEquity s)

theorem crossSlots_swap (c : Int) (xs ys : List Slot) (b b' : Slot) (hb : b.isolated = true)
    (hb' : b'.isolated = true) :
    crossSlots { collateral := c, slots := xs ++ b :: ys } =
      crossSlots { collateral := c, slots := xs ++ b' :: ys } := by
  simp [crossSlots, List.filter_append, hb, hb']

/-- Whatever an isolated slot holds, in position or in its bucket, the cross equity is the
same. -/
theorem cross_equity_indep (c : Int) (xs ys : List Slot) (b b' : Slot) (hb : b.isolated = true)
    (hb' : b'.isolated = true) :
    crossEquity { collateral := c, slots := xs ++ b :: ys } =
      crossEquity { collateral := c, slots := xs ++ b' :: ys } := by
  unfold crossEquity
  rw [crossSlots_swap c xs ys b b' hb hb']

theorem cross_req_indep (c : Int) (xs ys : List Slot) (b b' : Slot) (hb : b.isolated = true)
    (hb' : b'.isolated = true) :
    crossReq { collateral := c, slots := xs ++ b :: ys } =
      crossReq { collateral := c, slots := xs ++ b' :: ys } := by
  unfold crossReq
  rw [crossSlots_swap c xs ys b b' hb hb']

/-- So the cross account's health does not depend on any bucket's contents. -/
theorem cross_health_indep (c : Int) (xs ys : List Slot) (b b' : Slot) (hb : b.isolated = true)
    (hb' : b'.isolated = true) :
    crossMeetsInitial { collateral := c, slots := xs ++ b :: ys } =
      crossMeetsInitial { collateral := c, slots := xs ++ b' :: ys } := by
  unfold crossMeetsInitial
  rw [cross_equity_indep c xs ys b b' hb hb', cross_req_indep c xs ys b b' hb hb']

/-- And a bucket's health reads its own slot only: two slots that agree on position, mark,
margin and cash are equally healthy, whatever seat holds them. -/
theorem bucket_health_local (s s' : Slot) (h1 : s.base = s'.base) (h2 : s.quote = s'.quote)
    (h3 : s.bids = s'.bids) (h4 : s.asks = s'.asks) (h5 : s.mark = s'.mark) (h6 : s.im = s'.im)
    (h7 : s.cash = s'.cash) : bucketMeetsInitial s = bucketMeetsInitial s' := by
  unfold bucketMeetsInitial bucketEquity Slot.value Slot.req Slot.worst
  rw [h1, h2, h3, h4, h5, h6, h7]

/-! ## Money -/

/-- The trader's collateral and bucket, the bucket's slot as the margin rules see it, the
cross account's slots, the insurance and fee seats, every other seat together, and the
market's recorded shortfall. `req` and `crossReq` are times 10,000. -/
structure Acct where
  collateral : Int
  cash : Int
  inUse : Bool
  value : Int
  req : Int
  crossValue : Int
  crossReq : Int
  insurance : Int
  fees : Int
  world : Int
  recorded : Int
  isolated : Bool
  deriving DecidableEq, Repr

inductive Refusal where
  | zeroAmount
  | notIsolated
  | inflowClosed
  | shortfallOutstanding
  | oracleIncident
  | insufficientCollateral
  | insufficientMargin
  | bucketShort
  | stalePrice
  | marginModeLocked
  | debtOutstanding
  deriving DecidableEq, Repr

inductive Op where
  /-- `move_isolated` with a positive amount, the flags being: inflow open, a shortfall
  recorded on some market, an unhealthy price source on some market. -/
  | fund (amount : Int) (inflowOpen shortfall incident : Bool)
  /-- `move_isolated` with a negative amount `-amount`, the flag being a usable mark. -/
  | remove (amount : Int) (markUsable : Bool)
  /-- A fill, a funding payment or a takeover on the market moves `x` into the bucket from
  other seats (negative: out of it), and leaves the slot as given. -/
  | trade (x : Int) (inUse : Bool) (value req : Int)
  /-- A fee of `f` from the bucket to the fee seat. -/
  | fee (f : Int)
  /-- A liquidation left the slot flat: the shortfall is paid into the bucket. -/
  | shortfall
  /-- The slot went from in use to flat and idle: its positive cash joins collateral. -/
  | close
  /-- `cover_shortfall` of the bucket. -/
  | cover
  /-- `set_margin_mode` back to cross. -/
  | join
  deriving DecidableEq, Repr

def total (a : Acct) : Int := a.collateral + a.cash + a.insurance + a.fees + a.world

def pos (x : Int) : Int := max 0 x

/-- The debt of a flat slot's bucket below zero. -/
def debt (a : Acct) : Int := if a.inUse then 0 else pos (-a.cash)

def step (a : Acct) : Op → Except Refusal Acct
  | .fund amount inflowOpen shortfall incident =>
    if amount = 0 then .error .zeroAmount
    else if amount < 0 then .error .zeroAmount
    else if !a.isolated then .error .notIsolated
    else
      let repays := decide (a.cash + amount ≤ 0)
      if !inflowOpen && !repays then .error .inflowClosed
      else if !repays && shortfall then .error .shortfallOutstanding
      else if !repays && incident then .error .oracleIncident
      else if a.collateral < amount then .error .insufficientCollateral
      else if a.crossReq > bps * (a.collateral - amount + a.crossValue) then
        .error .insufficientMargin
      else .ok { a with collateral := a.collateral - amount, cash := a.cash + amount }
  | .remove amount markUsable =>
    if amount ≤ 0 then .error .zeroAmount
    else if !a.isolated then .error .notIsolated
    else if a.cash - amount < 0 then .error .bucketShort
    else if a.inUse && !markUsable then .error .stalePrice
    else if a.inUse && a.req > bps * (a.cash - amount + a.value) then .error .bucketShort
    else .ok { a with collateral := a.collateral + amount, cash := a.cash - amount }
  | .trade x inUse value req =>
    .ok { a with cash := a.cash + x, world := a.world - x, inUse := inUse, value := value,
                 req := req }
  | .fee f => .ok { a with cash := a.cash - f, fees := a.fees + f }
  | .shortfall =>
    if a.inUse || 0 ≤ a.cash then .ok a
    else
      let owed := -a.cash
      let fromInsurance := min owed (pos a.insurance)
      let fromFees := min (owed - fromInsurance) (pos a.fees)
      .ok { a with insurance := a.insurance - fromInsurance, fees := a.fees - fromFees,
                   cash := a.cash + fromInsurance + fromFees,
                   recorded := a.recorded + (owed - fromInsurance - fromFees) }
  | .close =>
    if a.inUse || a.cash ≤ 0 then .ok { a with inUse := false }
    else .ok { a with inUse := false, collateral := a.collateral + a.cash, cash := 0 }
  | .cover =>
    let owed := min (debt a) (pos a.recorded)
    let fromInsurance := min owed (pos a.insurance)
    let fromFees := min (owed - fromInsurance) (pos a.fees)
    .ok { a with insurance := a.insurance - fromInsurance, fees := a.fees - fromFees,
                 cash := a.cash + fromInsurance + fromFees,
                 recorded := a.recorded - fromInsurance - fromFees }
  | .join =>
    if !a.isolated then .ok a
    else if a.inUse then .error .marginModeLocked
    else if a.cash < 0 then .error .debtOutstanding
    else .ok { a with collateral := a.collateral + a.cash, cash := 0, isolated := false }

/-- The account after an operation; a refused one leaves it as it was. -/
def apply (a : Acct) (o : Op) : Acct :=
  match step a o with
  | .ok b => b
  | .error _ => a

def run (a : Acct) (ops : List Op) : Acct := ops.foldl apply a

/-- Every operation conserves money: collateral, bucket, insurance, fees and every other
seat together hold the same total before and after, accepted or refused. -/
theorem step_conserves (a b : Acct) (o : Op) (h : step a o = .ok b) : total b = total a := by
  cases o <;> simp only [step] at h <;> (repeat' split at h) <;>
    first
    | (simp only [Except.ok.injEq] at h; subst h; simp only [total] <;> omega)
    | (simp at h)

theorem apply_conserves (a : Acct) (o : Op) : total (apply a o) = total a := by
  unfold apply
  split
  · rename_i b h
    exact step_conserves a b o h
  · rfl

theorem run_conserves (a : Acct) (ops : List Op) : total (run a ops) = total a := by
  induction ops generalizing a with
  | nil => rfl
  | cons o ops ih =>
    simp only [run, List.foldl_cons] at ih ⊢
    rw [ih, apply_conserves]

/-- Operations on the market: fills, funding, takeovers, fees, the shortfall at a
liquidation and its cover. -/
def Op.onMarket : Op → Bool
  | .trade .. | .fee _ | .shortfall | .cover => true
  | _ => false

/-- Nothing on the market moves the collateral: the bucket is all a position can lose. -/
theorem step_market_collateral (a b : Acct) (o : Op) (hm : o.onMarket = true)
    (h : step a o = .ok b) : b.collateral = a.collateral := by
  cases o <;> simp only [Op.onMarket] at hm <;> simp only [step] at h <;>
    (repeat' split at h) <;>
    first
    | (exact absurd hm (by decide))
    | (simp only [Except.ok.injEq] at h; subst h; rfl)
    | (simp at h)

theorem market_keeps_collateral (a : Acct) (o : Op) (h : o.onMarket = true) :
    (apply a o).collateral = a.collateral := by
  unfold apply
  split
  · rename_i b hs
    exact step_market_collateral a b o h hs
  · rfl

/-- The money a run moved into the bucket from collateral: what was funded. -/
def funded : List Op → Int
  | [] => 0
  | .fund amount _ _ _ :: rest => max 0 amount + funded rest
  | _ :: rest => funded rest

theorem step_collateral_bound (a b : Acct) (o : Op) (h : step a o = .ok b) :
    a.collateral - funded [o] ≤ b.collateral := by
  cases o <;> simp only [step] at h <;> (repeat' split at h) <;>
    first
    | (simp only [Except.ok.injEq] at h; subst h; simp only [funded] <;> simp_all <;> omega)
    | (simp at h)

theorem apply_collateral_bound (a : Acct) (o : Op) :
    a.collateral - funded [o] ≤ (apply a o).collateral := by
  unfold apply
  split
  · rename_i b hs
    exact step_collateral_bound a b o hs
  · have : 0 ≤ funded [o] := by cases o <;> simp [funded] <;> omega
    omega

/-- Over any run, the collateral falls by at most what was moved into the bucket: losses
on an isolated market never reach the cross account. -/
theorem run_collateral_bound (a : Acct) (ops : List Op) :
    a.collateral - funded ops ≤ (run a ops).collateral := by
  induction ops generalizing a with
  | nil => simp [run, funded]
  | cons o ops ih =>
    simp only [run, List.foldl_cons] at ih ⊢
    have h1 := ih (apply a o)
    have h2 := apply_collateral_bound a o
    have e : funded (o :: ops) = funded [o] + funded ops := by
      cases o <;> simp [funded]
    rw [e]
    omega

/-- A removal never leaves a bucket in use under initial margin, and never below zero. -/
theorem remove_meets_initial (a b : Acct) (amount : Int) (m : Bool)
    (h : step a (.remove amount m) = .ok b) :
    0 ≤ b.cash ∧ (b.inUse = true → b.req ≤ bps * (b.cash + b.value)) := by
  simp only [step] at h
  repeat' split at h
  all_goals first | (simp at h) | skip
  cases h
  constructor
  · simp
    omega
  · intro hu
    simp_all <;> omega

/-- A funding leaves the cross account meeting initial margin. -/
theorem fund_cross_initial (a b : Acct) (amount : Int) (f1 f2 f3 : Bool)
    (h : step a (.fund amount f1 f2 f3) = .ok b) : b.crossReq ≤ bps * (b.collateral + b.crossValue) := by
  simp only [step] at h
  repeat' split at h
  all_goals first | (simp at h) | skip
  cases h
  simp_all <;> omega

/-- At a liquidation that leaves the slot flat below zero, the insurance seat then the fee
seat pay into the bucket from their positive money, together never more than the debt, and
the rest is recorded: debt = paid + recorded rise, and the bucket ends at minus the
recorded rise. -/
theorem shortfall_split (a b : Acct) (h : step a .shortfall = .ok b) (hu : a.inUse = false)
    (hc : a.cash < 0) :
    0 ≤ a.insurance - b.insurance ∧ a.insurance - b.insurance ≤ pos a.insurance ∧
      0 ≤ a.fees - b.fees ∧ a.fees - b.fees ≤ pos a.fees ∧
      (a.insurance - b.insurance) + (a.fees - b.fees) + (b.recorded - a.recorded) = -a.cash ∧
      b.cash = -(b.recorded - a.recorded) ∧ b.collateral = a.collateral := by
  simp only [step, hu, Bool.false_or, decide_eq_true_eq] at h
  have hn : ¬ (0 ≤ a.cash) := by omega
  simp only [hn, ↓reduceIte, Except.ok.injEq] at h
  cases h
  simp only [pos]
  refine ⟨?_, ?_, ?_, ?_, ?_, ?_, trivial⟩ <;> omega

/-- A cover pays into a flat bucket no more than its debt and no more than the record, and
lowers the record by exactly what it paid. -/
theorem cover_bounded (a b : Acct) (h : step a .cover = .ok b) :
    0 ≤ b.cash - a.cash ∧ b.cash - a.cash ≤ debt a ∧ b.cash - a.cash ≤ pos a.recorded ∧
      a.recorded - b.recorded = b.cash - a.cash ∧ b.collateral = a.collateral := by
  simp only [step, Except.ok.injEq] at h
  cases h
  have hd : 0 ≤ debt a := by unfold debt pos; split <;> omega
  simp only [pos] at hd ⊢
  refine ⟨?_, ?_, ?_, ?_, trivial⟩ <;> omega

end NoirWire.Isolated
