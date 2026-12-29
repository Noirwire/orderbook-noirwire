/-!
# Exit firing

Model, in `Int` and `Nat`, of how the exits of one perpetual market fire
(`crates/engine/src/exits.rs`: `set_exits`, `check_attached`, `attach_exits`,
`credit_parent_fills`, `judge` and `fire_exits`). Each seat has one position on the market,
its lots and its generation, which rises when a nonzero position ends or flips. An exit is a
take profit or a stop loss with a trigger, firing when the mark is at or below it (`below`)
or at or above it. It closes the whole position, a fixed size, or, riding a resting order,
a share of the lots that order's fills open. It is bound to the generation it was made in.

An exit is judged as the engine judges it (`judge`): stale once its generation is gone, its
position is open on the other side, or it is spent; waiting while it rides an order that
still rests and has nothing left to close; live otherwise. Stale exits are dropped after
every step (`clean`): the engine leaves them for a later pass, reap or set to release, and
shows and counts none of them, so nothing it reports depends on when they go.

A pass (`pass`) takes up to `max` steps at one mark. Each step fires the live exit in the
heap the mark crosses most deeply, the oldest first among equals, and closes the lots it
covers (`armed`) in full: the model assumes every close fills. After the step the exit is
released, parked while its order rests and it has closed all its fills gave it, or tried
again `delay` seconds later.

The promises, for every reachable state (`Reachable`):

* a pass fires only exits the mark crosses, live and in the heap (`pass_fires_crossed`);
* a pass fires an exit at most once (`pass_never_twice`);
* a take profit and a stop loss that close the same side of one position are never both
  crossed at one mark (`take_profit_and_stop_never_both_crossed`), so the exits a pass fires
  on one side of one position are all of one kind (`pass_one_kind_per_position`): a set or
  an order's exits are refused unless every take profit of a long sits above every stop
  loss (`sides_hold`), and for a short below;
* an exit that rides an order closes no more than its share of that order's opening fills:
  what it has closed and what it would close now are within its share of the lots its order
  filled (`armed_within_filled`), and it is in the heap only while its fills entitle it to
  more than it has closed (`lots_hold`).

Orders rest in full when placed, so an order's exits start waiting, and only the first exit
of each kind on the seat's list gets a record (`made`): any other would be best effort, which
an exit waiting for fills may not be.

Not modelled: the retry lane and how the lanes take turns, the pass's budgets of chores,
stale pops, promotions and companions, partial fills and refusals of a close, the worst
price and the bands, the minimum size, expiry, the seat's epoch, orders that fill when
placed, the heap and pool running out of room, and more than one market.
-/

namespace NoirWire.ExitFire

inductive Kind where
  | tp
  | sl
  deriving DecidableEq, Repr

/-- One exit record. `share` is zero for an exit set on its own: then `size` zero means the
whole position. `cum` counts the lots its order's fills opened and `filled` the lots of the
fills that counted them. `first` marks the first exit of its kind on the seat's list, which
holds one of the seat's places in the heap for life; the others are best effort. -/
structure Rec where
  tie : Nat
  seat : Nat
  kind : Kind
  below : Bool
  trigger : Nat
  whole : Bool
  size : Nat
  share : Nat
  parent : Nat
  cum : Nat
  filled : Nat
  executed : Nat
  gen : Nat
  inHeap : Bool
  retryAt : Nat
  first : Bool
  deriving DecidableEq, Repr

structure Pos where
  seat : Nat
  base : Int
  gen : Nat
  deriving DecidableEq, Repr

/-- A resting order that carries exits. -/
structure Order where
  seq : Nat
  seat : Nat
  bid : Bool
  price : Nat
  left : Nat
  deriving DecidableEq, Repr

structure St where
  mark : Nat
  now : Nat
  nextTie : Nat
  pos : List Pos
  orders : List Order
  recs : List Rec
  deriving Repr

/-- An exit asked for: `size` zero is the whole position, `share` nonzero an exit an order
carries. -/
structure Spec where
  kind : Kind
  trigger : Nat
  size : Nat
  share : Nat
  deriving DecidableEq, Repr

def BPS : Nat := 10000

/-- `EXIT_LIMIT`. -/
def LIMIT : Nat := 8

/-- `TRIGGER_REACH_BPS`. -/
def REACH_BPS : Nat := 8000

def posOf (s : St) (seat : Nat) : Pos := (s.pos.find? (·.seat == seat)).getD ⟨seat, 0, 0⟩

def setPos (s : St) (p : Pos) : St := { s with pos := p :: s.pos.filter (·.seat != p.seat) }

/-- The side a record closes: a stop loss that fires below, or a take profit that fires
above, closes a long. -/
def closesLong (r : Rec) : Bool := (r.kind == .sl) == r.below

def closesSide (r : Rec) (base : Int) : Bool := base != 0 && (decide (0 < base) == closesLong r)

def parentBound (r : Rec) : Bool := r.share != 0

def entitlement (r : Rec) : Nat := if parentBound r then r.cum * r.share / BPS else r.size

def hasLots (r : Rec) : Bool := !parentBound r || decide (r.executed < entitlement r)

def rests (s : St) (r : Rec) : Bool := s.orders.any (·.seq == r.parent)

def done (s : St) (r : Rec) : Bool := parentBound r && !rests s r

def spent (s : St) (r : Rec) : Bool :=
  !r.whole && decide (entitlement r ≤ r.executed) && (!parentBound r || done s r)

def waiting (s : St) (r : Rec) : Bool := parentBound r && !done s r && !hasLots r

/-- `ExitRecord::armed`: the lots the record closes of a live position of `live` lots. -/
def armed (r : Rec) (live : Nat) : Nat :=
  if r.whole then live else min live (entitlement r - r.executed)

def crossed (mark : Nat) (r : Rec) : Bool :=
  if r.below then decide (mark ≤ r.trigger) else decide (r.trigger ≤ mark)

def depth (mark : Nat) (r : Rec) : Nat := if r.below then r.trigger - mark else mark - r.trigger

inductive Judged where
  | live (base : Int)
  | waiting
  | stale
  deriving DecidableEq, Repr

/-- `judge`, with the order of a record that rides one looked for among the resting ones. -/
def judge (s : St) (r : Rec) : Judged :=
  let p := posOf s r.seat
  if r.gen != p.gen then .stale
  else if p.base == 0 then (if parentBound r && !done s r then .waiting else .stale)
  else if !closesSide r p.base || spent s r then .stale
  else if waiting s r then .waiting
  else .live p.base

def isLive : Judged → Bool
  | .live _ => true
  | _ => false

def clean (s : St) : St := { s with recs := s.recs.filter (fun r => judge s r != .stale) }

/-- A record a step may take: in the heap, not waiting for a retry, crossed and live. -/
def due (s : St) (r : Rec) : Bool :=
  r.inHeap && decide (r.retryAt ≤ s.now) && crossed s.mark r && isLive (judge s r)

/-- Of two records, the one taken first: the deeper crossing, then the older tie. -/
def first (mark : Nat) (a b : Rec) : Rec :=
  if depth mark a < depth mark b || (depth mark b == depth mark a && b.tie < a.tie) then b else a

def pick (mark : Nat) : List Rec → Option Rec
  | [] => none
  | r :: rs => some (rs.foldl (first mark) r)

/-- `executed`: a record that is not whole counts the lots its close filled. -/
def closed (r : Rec) (lots : Nat) : Rec :=
  if r.whole then r else { r with executed := r.executed + lots }

/-- What becomes of a fired record once its close left the position at `base`: released when
the position ended, parked while its order rests and it waits, tried again `delay` seconds
on when it is not spent, else released. -/
def afterFire (s1 : St) (r : Rec) (base : Int) (now delay : Nat) : Option Rec :=
  if base == 0 then none
  else if waiting s1 r then (if rests s1 r then some { r with inHeap := false } else none)
  else if !spent s1 r then some { r with retryAt := now + delay }
  else none

def replaceTie (tie : Nat) (after : Option Rec) (x : Rec) : Option Rec :=
  if x.tie == tie then after else some x

/-- One step: `r`, live on a position of `b` lots, closes `armed r |b|` lots in full. -/
def fireOne (s : St) (r : Rec) (b : Int) (delay : Nat) : St :=
  let lots := armed r b.natAbs
  let p := posOf s r.seat
  let base : Int := if 0 < b then b - lots else b + lots
  let s1 := setPos s ⟨r.seat, base, if base == 0 then p.gen + 1 else p.gen⟩
  clean { s1 with recs := s.recs.filterMap (replaceTie r.tie (afterFire s1 (closed r lots) base s.now delay)) }

/-- A pass of at most `max` steps: the state after it and each record it fired, as it was when
fired, with the lots it closed. -/
def pass (delay : Nat) : Nat → St → St × List (Rec × Nat)
  | 0, s => (s, [])
  | max + 1, s =>
    match pick s.mark (s.recs.filter (due s)) with
    | none => (s, [])
    | some r =>
      match judge s r with
      | .live b =>
        let rest := pass delay max (fireOne s r b delay)
        (rest.1, (r, armed r b.natAbs) :: rest.2)
      | _ => (s, [])

/-! ## Making exits -/

/-- The side an exit of `kind` closing a long (or a short) fires on. -/
def belowFor (long : Bool) (kind : Kind) : Bool := (kind == .sl) == long

/-- `checked_price` on the trigger: not crossed at the mark and within `REACH_BPS` of it. -/
def triggerOk (mark : Nat) (long : Bool) (sp : Spec) : Bool :=
  let fires := if belowFor long sp.kind then decide (mark ≤ sp.trigger) else decide (sp.trigger ≤ mark)
  let dist := if mark ≤ sp.trigger then sp.trigger - mark else mark - sp.trigger
  !fires && decide (dist ≤ mark * REACH_BPS / BPS)

/-- `Standing::refusal` passes: every take profit above every stop loss for a long, below for
a short. -/
def sidesFit (long : Bool) (l : List (Kind × Nat)) : Bool :=
  l.all fun a => l.all fun b =>
    !(a.1 == .tp && b.1 == .sl) || (if long then decide (b.2 < a.2) else decide (a.2 < b.2))

/-- The seat's exits with the new ones: at most `LIMIT`, and on the right sides. -/
def standingFits (s : St) (seat : Nat) (long : Bool) (specs : List Spec) : Bool :=
  let l := (s.recs.filter (·.seat == seat)).map (fun r => (r.kind, r.trigger)) ++
    specs.map (fun sp => (sp.kind, sp.trigger))
  decide (l.length ≤ LIMIT) && sidesFit long l

def mkRec (seat : Nat) (long : Bool) (gen parent tie : Nat) (first : Bool) (sp : Spec) : Rec :=
  { tie, seat, kind := sp.kind, below := belowFor long sp.kind, trigger := sp.trigger,
    whole := sp.share == 0 && sp.size == 0, size := sp.size, share := sp.share, parent,
    cum := 0, filled := 0, executed := 0, gen, inHeap := sp.share == 0, retryAt := 0, first }

def mkRecs (seat : Nat) (long : Bool) (gen parent : Nat) : Nat → List Spec → List Rec
  | _, [] => []
  | tie, sp :: rest =>
    mkRec seat long gen parent tie true sp :: mkRecs seat long gen parent (tie + 1) rest

/-- The kinds of which an exit on the seat's list is the first (`guaranteed_kinds`). -/
def firstKinds (s : St) (seat : Nat) : List Kind :=
  (s.recs.filter (fun r => r.seat == seat && r.first)).map (·.kind)

/-- Each of an order's specs with whether it is the first of its kind on the seat's list
(`rooms`): the first spec of a kind no exit is first of. -/
def firsts (taken : List Kind) : List Spec → List (Spec × Bool)
  | [] => []
  | sp :: rest =>
    if sp.kind ∈ taken then (sp, false) :: firsts taken rest
    else (sp, true) :: firsts (sp.kind :: taken) rest

/-- The specs that get a record on an order that rests having opened nothing: the firsts of
their kind. Any other would be best effort, which an exit waiting for fills may not be
(`HeapBestEffortFull`). -/
def made (taken : List Kind) (specs : List Spec) : List Spec :=
  (firsts taken specs).filterMap fun x => if x.2 then some x.1 else none

/-- `set_exits` with one spec, set on its own on the seat's open position: whole when its
size is zero, else 1 to the position's lots. `none` is a refusal. -/
def setExit (s : St) (seat : Nat) (sp : Spec) : Option St :=
  let p := posOf s seat
  let long := decide (0 < p.base)
  let sp := { sp with share := 0 }
  if p.base == 0 || !triggerOk s.mark long sp || decide (p.base.natAbs < sp.size) ||
      !standingFits s seat long [sp] then none
  else some { s with recs := s.recs ++
                       [mkRec seat long p.gen 0 s.nextTie (decide (sp.kind ∉ firstKinds s seat)) sp],
                     nextTie := s.nextTie + 1 }

/-- `check_attached` then `attach_exits` for an order that rests in full: refused for an order
that closes the seat's position, a crossed or unreachable trigger, or a standing that does
not fit, judged over every spec. Each spec must carry a share. Only the specs that are the
first of their kind get a record (`made`). -/
def attach (s : St) (o : Order) (specs : List Spec) : Option St :=
  let p := posOf s o.seat
  let long := o.bid
  let kept := made (firstKinds s o.seat) specs
  if (p.base != 0 && decide (0 < p.base) != long) || !specs.all (fun sp => triggerOk s.mark long sp && sp.share != 0) ||
      !standingFits s o.seat long specs then none
  else some { s with orders := s.orders ++ [o],
                     recs := s.recs ++ mkRecs o.seat long p.gen o.seq s.nextTie kept,
                     nextTie := s.nextTie + kept.length }

/-! ## Positions and fills -/

/-- A generation rises when a nonzero position ends or flips. -/
def nextGen (before after : Int) (gen : Nat) : Nat :=
  if before != 0 && (after == 0 || decide (0 < before) != decide (0 < after)) then gen + 1 else gen

/-- A trade that moves the seat's position by `delta`, carrying no exits. -/
def trade (s : St) (seat : Nat) (delta : Int) : St :=
  let p := posOf s seat
  clean (setPos s ⟨seat, p.base + delta, nextGen p.base (p.base + delta) p.gen⟩)

def sideLots (bid : Bool) (base : Int) : Int := if bid then base else -base

/-- The lots a fill of `lots` opens on the order's side: those beyond flat. -/
def opened (bid : Bool) (before : Int) (lots : Nat) : Nat :=
  (max (sideLots bid before + lots) 0 - max (sideLots bid before) 0).toNat

/-- `credit_seat`: a record of the filled order, of the position's generation and closing its
side, counts the opened lots, and a parked one entitled to more than it closed is armed. -/
def credit (s : St) (o : Order) (opens lots : Nat) : List Rec :=
  let p := posOf s o.seat
  s.recs.map fun r =>
    if r.seat == o.seat && parentBound r && r.parent == o.seq && r.gen == p.gen &&
        closesSide r p.base && decide (0 < opens) then
      let r1 := { r with cum := r.cum + opens, filled := r.filled + lots }
      if !r1.inHeap && hasLots r1 then { r1 with inHeap := true } else r1
    else r

def better (bid : Bool) (a b : Order) : Order :=
  if (bid && decide (a.price < b.price)) || (!bid && decide (b.price < a.price)) then b else a

/-- The resting order on the bid side (or the ask side) a taker meets first. -/
def best (bid : Bool) (os : List Order) : Option Order :=
  match os.filter (·.bid == bid) with
  | [] => none
  | o :: rest => some (rest.foldl (better bid) o)

/-- A taker fills `lots` of the best resting order on one side, at most what it has left. -/
def fill (s : St) (bid : Bool) (lots : Nat) : St × Option Order :=
  match best bid s.orders with
  | none => (s, none)
  | some o =>
    let k := min lots o.left
    let p := posOf s o.seat
    let base := if o.bid then p.base + k else p.base - k
    let s1 := setPos s ⟨o.seat, base, nextGen p.base base p.gen⟩
    let orders := if k == o.left then s1.orders.filter (·.seq != o.seq)
      else s1.orders.map (fun x => if x.seq == o.seq then { x with left := x.left - k } else x)
    let s2 := { s1 with orders }
    (clean { s2 with recs := credit s2 o (opened o.bid p.base k) k }, some o)

def cancel (s : St) (seq : Nat) : St := clean { s with orders := s.orders.filter (·.seq != seq) }

def setMark (s : St) (mark : Nat) : St := { s with mark }

/-- Every state the operations reach from an empty market. -/
inductive Reachable (delay : Nat) : St → Prop
  | init (mark now : Nat) : Reachable delay ⟨mark, now, 0, [], [], []⟩
  | mark {s} (m : Nat) : Reachable delay s → Reachable delay (setMark s m)
  | trade {s} (seat : Nat) (delta : Int) : Reachable delay s → Reachable delay (trade s seat delta)
  | set {s s'} (seat : Nat) (sp : Spec) : Reachable delay s → setExit s seat sp = some s' →
      Reachable delay s'
  | attach {s s'} (o : Order) (specs : List Spec) : Reachable delay s → attach s o specs = some s' →
      Reachable delay s'
  | fill {s} (bid : Bool) (lots : Nat) : Reachable delay s → Reachable delay (fill s bid lots).1
  | cancel {s} (seq : Nat) : Reachable delay s → Reachable delay (cancel s seq)
  | pass {s} (max : Nat) : Reachable delay s → Reachable delay (pass delay max s).1

/-! ## A pass -/

theorem mem_clean {s : St} {r : Rec} (h : r ∈ (clean s).recs) : r ∈ s.recs :=
  (List.mem_filter.mp h).1

theorem fireOne_mark (s : St) (r : Rec) (b : Int) (d : Nat) : (fireOne s r b d).mark = s.mark := rfl

theorem fireOne_now (s : St) (r : Rec) (b : Int) (d : Nat) : (fireOne s r b d).now = s.now := rfl

theorem mem_replaceTie {l : List Rec} {t : Nat} {a : Option Rec} {x : Rec}
    (h : x ∈ l.filterMap (replaceTie t a)) : (x ∈ l ∧ x.tie ≠ t) ∨ a = some x := by
  obtain ⟨y, hy, hxy⟩ := List.mem_filterMap.mp h
  unfold replaceTie at hxy
  by_cases ht : y.tie = t
  · simp [ht] at hxy
    exact Or.inr hxy
  · simp [ht] at hxy
    subst hxy
    exact Or.inl ⟨hy, ht⟩

/-- Every record after a step is one from before it, not the fired one, or what the fired one
became. -/
theorem mem_fireOne {s : St} {r : Rec} {b : Int} {d : Nat} {x : Rec}
    (h : x ∈ (fireOne s r b d).recs) :
    (x ∈ s.recs ∧ x.tie ≠ r.tie) ∨
      ∃ s1 base, afterFire s1 (closed r (armed r b.natAbs)) base s.now d = some x :=
  match mem_replaceTie (mem_clean h) with
  | Or.inl hx => Or.inl hx
  | Or.inr hx => Or.inr ⟨_, _, hx⟩

theorem afterFire_some {s1 : St} {r x : Rec} {base : Int} {now d : Nat}
    (h : afterFire s1 r base now d = some x) :
    (x = { r with inHeap := false }) ∨
      (x = { r with retryAt := now + d } ∧ waiting s1 r = false ∧ spent s1 r = false) := by
  unfold afterFire at h
  by_cases h0 : base = 0
  · simp [h0] at h
  · simp only [h0, beq_iff_eq, ↓reduceIte] at h
    by_cases hw : waiting s1 r = true
    · simp only [hw, ↓reduceIte] at h
      by_cases hr : rests s1 r = true
      · simp [hr] at h
        exact Or.inl h.symm
      · simp [hr] at h
    · simp only [hw, Bool.false_eq_true, ↓reduceIte] at h
      by_cases hs : spent s1 r = true
      · simp [hs] at h
      · simp [hs] at h
        exact Or.inr ⟨h.symm, by simpa using hw, by simpa using hs⟩

/-- The fields that place a record: which seat, which kind, which side and which trigger. -/
def SameKey (x y : Rec) : Prop :=
  x.tie = y.tie ∧ x.seat = y.seat ∧ x.kind = y.kind ∧ x.below = y.below ∧ x.trigger = y.trigger

theorem sameKey_trans {x y z : Rec} (h1 : SameKey x y) (h2 : SameKey y z) : SameKey x z := by
  obtain ⟨a1, b1, c1, d1, e1⟩ := h1
  obtain ⟨a2, b2, c2, d2, e2⟩ := h2
  exact ⟨a1.trans a2, b1.trans b2, c1.trans c2, d1.trans d2, e1.trans e2⟩

theorem sameKey_refl (x : Rec) : SameKey x x := ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem afterFire_key {s1 : St} {r x : Rec} {base : Int} {now d lots : Nat}
    (h : afterFire s1 (closed r lots) base now d = some x) : SameKey x r := by
  rcases afterFire_some h with hx | ⟨hx, _, _⟩ <;> subst hx <;>
    unfold closed <;> split <;> exact ⟨rfl, rfl, rfl, rfl, rfl⟩

theorem fireOne_keys {s : St} {r : Rec} {b : Int} {d : Nat} {x : Rec} (hr : r ∈ s.recs)
    (h : x ∈ (fireOne s r b d).recs) : ∃ y ∈ s.recs, SameKey x y := by
  rcases mem_fireOne h with ⟨hx, _⟩ | ⟨_, _, hx⟩
  · exact ⟨x, hx, sameKey_refl x⟩
  · exact ⟨r, hr, afterFire_key hx⟩

/-- After a step the fired record is out of the heap or waits for a retry, so no step of the
same pass takes it again. -/
theorem fireOne_fired {s : St} {r : Rec} {b : Int} {d : Nat} {x : Rec} (hd : 0 < d)
    (h : x ∈ (fireOne s r b d).recs) (ht : x.tie = r.tie) :
    ¬(x.inHeap = true ∧ x.retryAt ≤ (fireOne s r b d).now) := by
  rw [fireOne_now]
  rcases mem_fireOne h with ⟨_, hne⟩ | ⟨_, _, hx⟩
  · exact absurd ht hne
  · rcases afterFire_some hx with hx | ⟨hx, _, _⟩ <;> subst hx
    · simp
    · simp
      omega

theorem fireOne_other {s : St} {r : Rec} {b : Int} {d : Nat} {x : Rec}
    (h : x ∈ (fireOne s r b d).recs) (ht : x.tie ≠ r.tie) : x ∈ s.recs := by
  rcases mem_fireOne h with ⟨hx, _⟩ | ⟨_, _, hx⟩
  · exact hx
  · exact absurd (afterFire_key hx).1 ht

theorem first_mem (m : Nat) (a b : Rec) : first m a b = a ∨ first m a b = b := by
  unfold first
  split
  · exact Or.inr rfl
  · exact Or.inl rfl

theorem foldl_first_mem (m : Nat) : ∀ (rs : List Rec) (acc : Rec), rs.foldl (first m) acc ∈ acc :: rs
  | [], acc => by simp
  | x :: xs, acc => by
    have ih := foldl_first_mem m xs (first m acc x)
    simp only [List.foldl_cons]
    rcases first_mem m acc x with h | h <;> rw [h] at ih ⊢ <;>
      rcases List.mem_cons.mp ih with h' | h'
    · exact List.mem_cons.mpr (Or.inl h')
    · exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ h')
    · rw [h']; exact List.mem_cons_of_mem _ (List.mem_cons_self ..)
    · exact List.mem_cons_of_mem _ (List.mem_cons_of_mem _ h')

theorem pick_mem {m : Nat} {l : List Rec} {r : Rec} (h : pick m l = some r) : r ∈ l := by
  cases l with
  | nil => simp [pick] at h
  | cons x xs =>
    simp only [pick, Option.some.injEq] at h
    subst h
    exact foldl_first_mem m xs x

/-- The record a step takes, and the step it takes. -/
theorem pass_succ (d k : Nat) (s : St) :
    (∃ r b, r ∈ s.recs ∧ due s r = true ∧ judge s r = .live b ∧
      pass d (k + 1) s = ((pass d k (fireOne s r b d)).1,
        (r, armed r b.natAbs) :: (pass d k (fireOne s r b d)).2)) ∨
    (pass d (k + 1) s).2 = [] := by
  simp only [pass]
  split
  · exact Or.inr rfl
  · rename_i r hr
    have hm := List.mem_filter.mp (pick_mem hr)
    split
    · rename_i b hb
      exact Or.inl ⟨r, b, hm.1, hm.2, hb, rfl⟩
    · exact Or.inr rfl

/-- A pass fires only records that are in the heap, not waiting for a retry, crossed by the
mark and live, each judged in the state its step starts from. -/
theorem pass_fires_crossed (d : Nat) :
    ∀ (k : Nat) (s : St), ∀ x ∈ (pass d k s).2,
      crossed s.mark x.1 = true ∧ x.1.inHeap = true ∧ x.1.retryAt ≤ s.now
  | 0, s => by simp [pass]
  | k + 1, s => by
    intro x hx
    rcases pass_succ d k s with ⟨r, b, _, hdue, _, he⟩ | he
    · rw [he] at hx
      rcases List.mem_cons.mp hx with hx | hx
      · subst hx
        simp only [due, Bool.and_eq_true, decide_eq_true_eq] at hdue
        exact ⟨hdue.1.2, hdue.1.1.1, hdue.1.1.2⟩
      · have := pass_fires_crossed d k _ x hx
        rwa [fireOne_mark, fireOne_now] at this
    · rw [he] at hx
      simp at hx

/-- The records a pass fires, and those it leaves, are placed as records of the state it
started from. -/
theorem pass_keys (d : Nat) :
    ∀ (k : Nat) (s : St),
      (∀ x ∈ (pass d k s).2, ∃ y ∈ s.recs, SameKey x.1 y) ∧
      (∀ x ∈ (pass d k s).1.recs, ∃ y ∈ s.recs, SameKey x y)
  | 0, s => by simp [pass]; exact fun x hx => ⟨x, hx, sameKey_refl x⟩
  | k + 1, s => by
    simp only [pass]
    split
    · exact ⟨by simp, fun x hx => ⟨x, hx, sameKey_refl x⟩⟩
    · rename_i r hr
      have hrm := (List.mem_filter.mp (pick_mem hr)).1
      split
      · rename_i b _
        have ih := pass_keys d k (fireOne s r b d)
        refine ⟨?_, ?_⟩
        · intro x hx
          rcases List.mem_cons.mp hx with hx | hx
          · subst hx
            exact ⟨r, hrm, sameKey_refl r⟩
          · obtain ⟨y, hy, hxy⟩ := ih.1 x hx
            obtain ⟨z, hz, hyz⟩ := fireOne_keys hrm hy
            exact ⟨z, hz, sameKey_trans hxy hyz⟩
        · intro x hx
          obtain ⟨y, hy, hxy⟩ := ih.2 x hx
          obtain ⟨z, hz, hyz⟩ := fireOne_keys hrm hy
          exact ⟨z, hz, sameKey_trans hxy hyz⟩
      · exact ⟨by simp, fun x hx => ⟨x, hx, sameKey_refl x⟩⟩

theorem pass_avoids (d : Nat) (i : Nat) :
    ∀ (k : Nat) (s : St), (∀ x ∈ s.recs, x.tie = i → ¬(x.inHeap = true ∧ x.retryAt ≤ s.now)) →
      ∀ x ∈ (pass d k s).2, x.1.tie ≠ i
  | 0, s, _ => by simp [pass]
  | k + 1, s, hp => by
    intro x hx
    rcases pass_succ d k s with ⟨r, b, hrm, hdue, _, he⟩ | he
    · rw [he] at hx
      have hri : r.tie ≠ i := by
        intro hri
        simp only [due, Bool.and_eq_true, decide_eq_true_eq] at hdue
        exact hp r hrm hri ⟨hdue.1.1.1, hdue.1.1.2⟩
      rcases List.mem_cons.mp hx with hx | hx
      · subst hx
        exact hri
      · refine pass_avoids d i k _ ?_ x hx
        intro y hy hyi
        rw [fireOne_now]
        exact hp y (fireOne_other hy (by rw [hyi]; exact Ne.symm hri)) hyi
    · rw [he] at hx
      simp at hx

/-- A pass fires a record at most once. -/
theorem pass_never_twice (d : Nat) (hd : 0 < d) :
    ∀ (k : Nat) (s : St), ((pass d k s).2.map (·.1.tie)).Nodup
  | 0, s => by simp [pass]
  | k + 1, s => by
    rcases pass_succ d k s with ⟨r, b, _, _, _, he⟩ | he
    · rw [he]
      simp only [List.map_cons, List.nodup_cons, List.mem_map]
      refine ⟨?_, pass_never_twice d hd k _⟩
      rintro ⟨x, hx, hxt⟩
      exact pass_avoids d r.tie k (fireOne s r b d)
        (fun y hy hyt => fireOne_fired hd hy hyt) x hx hxt
    · rw [he]
      simp

/-! ## A take profit and a stop loss on one side -/

/-- Every take profit and stop loss of one seat that close the same side sit apart: for a
long the take profit above the stop loss, for a short below. -/
def SidesOk (l : List Rec) : Prop :=
  ∀ a ∈ l, ∀ b ∈ l, a.seat = b.seat → a.kind = .tp → b.kind = .sl →
    closesLong a = closesLong b →
      (if closesLong a then b.trigger < a.trigger else a.trigger < b.trigger)

/-- A take profit and a stop loss that close the same side, apart as `SidesOk` says, are
never both crossed at one mark. -/
theorem take_profit_and_stop_never_both_crossed (m : Nat) (a b : Rec) (ha : a.kind = .tp)
    (hb : b.kind = .sl) (hside : closesLong a = closesLong b)
    (hfit : if closesLong a then b.trigger < a.trigger else a.trigger < b.trigger) :
    ¬(crossed m a = true ∧ crossed m b = true) := by
  unfold closesLong at hside hfit
  unfold crossed
  simp only [ha, hb] at hside hfit
  cases hab : a.below <;> cases hbb : b.below <;> simp_all <;> omega

theorem sidesOk_of_keys {l l' : List Rec} (h : SidesOk l)
    (hk : ∀ x ∈ l', ∃ y ∈ l, SameKey x y) : SidesOk l' := by
  intro a ha b hb hs hka hkb hcl
  obtain ⟨a', ha', _, as, ak, ab, at'⟩ := hk a ha
  obtain ⟨b', hb', _, bs, bk, bb, bt⟩ := hk b hb
  have hcl' : closesLong a = closesLong a' := by unfold closesLong; rw [ak, ab]
  have hcl'' : closesLong b = closesLong b' := by unfold closesLong; rw [bk, bb]
  have := h a' ha' b' hb' (as ▸ bs ▸ hs) (ak ▸ hka) (bk ▸ hkb) (hcl' ▸ hcl'' ▸ hcl)
  rw [hcl', at', bt]
  exact this

/-- The records one side of one position fires in a pass are all of one kind. -/
theorem pass_one_kind_of_sides (d k : Nat) (s : St) (hs : SidesOk s.recs) :
    ∀ x ∈ (pass d k s).2, ∀ y ∈ (pass d k s).2, x.1.seat = y.1.seat →
      closesLong x.1 = closesLong y.1 → x.1.kind = y.1.kind := by
  intro x hx y hy hseat hside
  have hfired : SidesOk ((pass d k s).2.map (·.1)) :=
    sidesOk_of_keys hs (fun z hz => by
      obtain ⟨w, hw, rfl⟩ := List.mem_map.mp hz
      exact (pass_keys d k s).1 w hw)
  have cx := (pass_fires_crossed d k s x hx).1
  have cy := (pass_fires_crossed d k s y hy).1
  have mx : x.1 ∈ (pass d k s).2.map (·.1) := List.mem_map.mpr ⟨x, hx, rfl⟩
  have my : y.1 ∈ (pass d k s).2.map (·.1) := List.mem_map.mpr ⟨y, hy, rfl⟩
  cases kx : x.1.kind <;> cases ky : y.1.kind
  · rfl
  · exact absurd ⟨cx, cy⟩
      (take_profit_and_stop_never_both_crossed s.mark x.1 y.1 kx ky hside
        (hfired x.1 mx y.1 my hseat kx ky hside))
  · exact absurd ⟨cy, cx⟩
      (take_profit_and_stop_never_both_crossed s.mark y.1 x.1 ky kx hside.symm
        (hfired y.1 my x.1 mx hseat.symm ky kx hside.symm))
  · rfl

/-! ## Lots an exit closes -/

/-- What every record keeps: one that rides an order is not whole; one that is not whole has
closed no more than its entitlement; one that rides an order is in the heap only while it is
entitled to more than it closed; and it counted no more opening lots than its order's fills
held. -/
def Good (r : Rec) : Prop :=
  (parentBound r = true → r.whole = false) ∧
  (r.whole = false → r.executed ≤ entitlement r) ∧
  (parentBound r = true → r.inHeap = true → r.executed < entitlement r) ∧
  r.cum ≤ r.filled

theorem armed_le (r : Rec) (live : Nat) (hw : r.whole = false) :
    armed r live ≤ entitlement r - r.executed := by
  unfold armed
  simp only [hw, Bool.false_eq_true, ↓reduceIte]
  exact Nat.min_le_right _ _

/-- A record that rides an order, not waiting and not spent, is entitled to more than it closed. -/
theorem lots_left {s1 : St} {c : Rec} (hp : parentBound c = true) (hw : c.whole = false)
    (hwait : waiting s1 c = false) (hs : spent s1 c = false) : c.executed < entitlement c := by
  by_cases hlt : c.executed < entitlement c
  · exact hlt
  · exfalso
    have hge : entitlement c ≤ c.executed := Nat.le_of_not_lt hlt
    have hl : hasLots c = false := by simp [hasLots, hp, hlt]
    cases hd : done s1 c
    · simp [waiting, hp, hd, hl] at hwait
    · simp [spent, hw, hge, hd] at hs

theorem good_after {s1 : St} {r x : Rec} {base : Int} {now d live : Nat} (hg : Good r)
    (h : afterFire s1 (closed r (armed r live)) base now d = some x) : Good x := by
  obtain ⟨g1, g2, _, g4⟩ := hg
  have hex : (closed r (armed r live)).whole = false →
      (closed r (armed r live)).executed ≤ entitlement r := by
    intro hw0
    cases hw : r.whole
    · have h1 := armed_le r live hw
      have h2 := g2 hw
      simp only [closed, hw, Bool.false_eq_true, ↓reduceIte]
      omega
    · simp [closed, hw] at hw0
  have hf : (closed r (armed r live)).whole = r.whole ∧ (closed r (armed r live)).share = r.share ∧
      (closed r (armed r live)).cum = r.cum ∧ (closed r (armed r live)).filled = r.filled ∧
      (closed r (armed r live)).size = r.size := by
    unfold closed; split <;> exact ⟨rfl, rfl, rfl, rfl, rfl⟩
  generalize closed r (armed r live) = c at h hex hf
  obtain ⟨fw, fs, fc, ff, fz⟩ := hf
  have hent : entitlement c = entitlement r := by unfold entitlement parentBound; rw [fs, fc, fz]
  have hpb : parentBound c = parentBound r := by simp only [parentBound, fs]
  have pw : parentBound c = true → c.whole = false := fun hp => fw ▸ g1 (hpb ▸ hp)
  rcases afterFire_some h with hx | ⟨hx, hw, hs⟩ <;> subst hx
  · exact ⟨fun hp => pw hp, fun hw' => hent ▸ hex hw', fun _ hin => by simp at hin,
      show c.cum ≤ c.filled by omega⟩
  · exact ⟨fun hp => pw hp, fun hw' => hent ▸ hex hw',
      fun hp _ => lots_left (s1 := s1) hp (pw hp) hw hs, show c.cum ≤ c.filled by omega⟩

theorem good_credit (r : Rec) (o : Order) (p : Pos) (opens lots : Nat) (hle : opens ≤ lots)
    (hg : Good r) :
    Good (if r.seat == o.seat && parentBound r && r.parent == o.seq && r.gen == p.gen &&
        closesSide r p.base && decide (0 < opens) then
      let r1 := { r with cum := r.cum + opens, filled := r.filled + lots }
      if !r1.inHeap && hasLots r1 then { r1 with inHeap := true } else r1
    else r) := by
  obtain ⟨g1, g2, g3, g4⟩ := hg
  split
  · rename_i hc
    have hp : parentBound r = true := by simp_all
    have hmono : entitlement r ≤ entitlement { r with cum := r.cum + opens, filled := r.filled + lots } := by
      simp only [entitlement, parentBound] at hp ⊢
      simp only [hp, ↓reduceIte]
      exact Nat.div_le_div_right (Nat.mul_le_mul_right _ (Nat.le_add_right _ _))
    dsimp only
    split
    · rename_i ha
      refine ⟨fun _ => g1 hp, fun hw => Nat.le_trans (g2 hw) hmono, ?_, by simp only; omega⟩
      intro _ _
      simp only [hasLots, parentBound, Bool.and_eq_true, Bool.not_eq_true'] at ha hp
      simp only [hp, Bool.not_true, Bool.false_or, decide_eq_true_eq] at ha
      exact ha.2
    · refine ⟨fun _ => g1 hp, fun hw => Nat.le_trans (g2 hw) hmono, ?_, by simp only; omega⟩
      intro _ hin
      exact Nat.lt_of_lt_of_le (g3 hp hin) hmono
  · exact ⟨g1, g2, g3, g4⟩

theorem mem_credit {s : St} {o : Order} {opens lots : Nat} {x : Rec}
    (h : x ∈ credit s o opens lots) :
    ∃ y ∈ s.recs, SameKey x y ∧ (opens ≤ lots → Good y → Good x) := by
  unfold credit at h
  obtain ⟨y, hy, rfl⟩ := List.mem_map.mp h
  refine ⟨y, hy, ?_, fun hle hg => good_credit y o _ opens lots hle hg⟩
  split
  · dsimp only
    split <;> exact ⟨rfl, rfl, rfl, rfl, rfl⟩
  · exact sameKey_refl y

theorem opened_le (bid : Bool) (before : Int) (lots : Nat) : opened bid before lots ≤ lots := by
  unfold opened
  omega

theorem mkRec_good (seat : Nat) (long : Bool) (gen parent tie : Nat) (first : Bool) (sp : Spec) :
    Good (mkRec seat long gen parent tie first sp) := by
  refine ⟨?_, ?_, ?_, ?_⟩ <;> simp [mkRec, parentBound]
  · intro h1 h2; exact absurd h2 h1
  · intro h1 h2; exact absurd h2 h1

theorem mem_mkRecs {seat : Nat} {long : Bool} {gen parent : Nat} :
    ∀ {tie : Nat} {specs : List Spec} {x : Rec}, x ∈ mkRecs seat long gen parent tie specs →
      ∃ t, ∃ sp ∈ specs, x = mkRec seat long gen parent t true sp
  | _, [], _, h => by simp [mkRecs] at h
  | tie, sp :: rest, x, h => by
    simp only [mkRecs, List.mem_cons] at h
    rcases h with h | h
    · exact ⟨tie, sp, List.mem_cons_self .., h⟩
    · obtain ⟨t, sp', hsp, hx⟩ := mem_mkRecs h
      exact ⟨t, sp', List.mem_cons_of_mem _ hsp, hx⟩

theorem mkRecs_pairs (seat : Nat) (long : Bool) (gen parent : Nat) :
    ∀ (tie : Nat) (specs : List Spec),
      (mkRecs seat long gen parent tie specs).map (fun r => (r.kind, r.trigger)) =
        specs.map (fun sp => (sp.kind, sp.trigger))
  | _, [] => rfl
  | tie, sp :: rest => by
    simp only [mkRecs, List.map_cons, mkRec]
    rw [mkRecs_pairs seat long gen parent (tie + 1) rest]

theorem closesLong_mkRec (seat : Nat) (long : Bool) (gen parent tie : Nat) (first : Bool)
    (sp : Spec) : closesLong (mkRec seat long gen parent tie first sp) = long := by
  unfold closesLong mkRec belowFor
  cases sp.kind <;> cases long <;> rfl

theorem mem_firsts : ∀ {taken : List Kind} {specs : List Spec} {x : Spec × Bool},
    x ∈ firsts taken specs → x.1 ∈ specs
  | _, [], _, h => by simp [firsts] at h
  | taken, sp :: rest, x, h => by
    unfold firsts at h
    split at h <;> rcases List.mem_cons.mp h with h | h
    · subst h; exact List.mem_cons_self ..
    · exact List.mem_cons_of_mem _ (mem_firsts h)
    · subst h; exact List.mem_cons_self ..
    · exact List.mem_cons_of_mem _ (mem_firsts h)

theorem mem_made {taken : List Kind} {specs : List Spec} {sp : Spec} (h : sp ∈ made taken specs) :
    sp ∈ specs := by
  obtain ⟨x, hx, hsp⟩ := List.mem_filterMap.mp h
  have := mem_firsts hx
  split at hsp
  · simp only [Option.some.injEq] at hsp; subst hsp; exact this
  · simp at hsp

/-- A list of pairs within one whose take profits and stop losses sit apart sits apart. -/
theorem sidesFit_of_sub {long : Bool} {l l' : List (Kind × Nat)} (h : sidesFit long l = true)
    (hsub : ∀ x ∈ l', x ∈ l) : sidesFit long l' = true := by
  unfold sidesFit at *
  rw [List.all_eq_true] at *
  intro a ha
  rw [List.all_eq_true]
  intro b hb
  exact List.all_eq_true.mp (h a (hsub a ha)) b (hsub b hb)

/-- Records added under a check that fits keep every pair apart. -/
theorem sidesOk_append {l new : List Rec} {seat : Nat} {long : Bool} (hs : SidesOk l)
    (hseat : ∀ n ∈ new, n.seat = seat) (hlong : ∀ n ∈ new, closesLong n = long)
    (hfit : sidesFit long ((l.filter (·.seat == seat)).map (fun r => (r.kind, r.trigger)) ++
      new.map (fun r => (r.kind, r.trigger))) = true) : SidesOk (l ++ new) := by
  unfold sidesFit at hfit
  rw [List.all_eq_true] at hfit
  have pair : ∀ a b : Rec, (a ∈ l ∧ a.seat = seat ∨ a ∈ new) → (b ∈ l ∧ b.seat = seat ∨ b ∈ new) →
      a.kind = .tp → b.kind = .sl →
        (if long then b.trigger < a.trigger else a.trigger < b.trigger) := by
    intro a b ha hb hka hkb
    have mem : ∀ c : Rec, (c ∈ l ∧ c.seat = seat ∨ c ∈ new) →
        (c.kind, c.trigger) ∈ (l.filter (·.seat == seat)).map (fun r => (r.kind, r.trigger)) ++
          new.map (fun r => (r.kind, r.trigger)) := by
      intro c hc
      rcases hc with ⟨hc, hcs⟩ | hc
      · exact List.mem_append_left _ (List.mem_map.mpr ⟨c, List.mem_filter.mpr ⟨hc, by simp [hcs]⟩, rfl⟩)
      · exact List.mem_append_right _ (List.mem_map.mpr ⟨c, hc, rfl⟩)
    have h := List.all_eq_true.mp (hfit _ (mem a ha)) _ (mem b hb)
    simp only [hka, hkb] at h
    cases long <;> simpa using h
  intro a ha b hb hab hka hkb hcl
  rcases List.mem_append.mp ha with ha | ha <;> rcases List.mem_append.mp hb with hb | hb
  · exact hs a ha b hb hab hka hkb hcl
  · have hb' := hlong b hb
    rw [hcl, hb']
    exact pair a b (Or.inl ⟨ha, hab.trans (hseat b hb)⟩) (Or.inr hb) hka hkb
  · have ha' := hlong a ha
    rw [ha']
    exact pair a b (Or.inr ha) (Or.inl ⟨hb, hab.symm.trans (hseat a ha)⟩) hka hkb
  · have ha' := hlong a ha
    rw [ha']
    exact pair a b (Or.inr ha) (Or.inr hb) hka hkb

/-! ## Every reachable state -/

theorem pass_good (d : Nat) :
    ∀ (k : Nat) (s : St), (∀ r ∈ s.recs, Good r) → ∀ r ∈ (pass d k s).1.recs, Good r
  | 0, s, h => by simpa [pass] using h
  | k + 1, s, h => by
    simp only [pass]
    split
    · exact h
    · rename_i r hr
      have hrm := (List.mem_filter.mp (pick_mem hr)).1
      split
      · rename_i b _
        refine pass_good d k _ ?_
        intro x hx
        rcases mem_fireOne hx with ⟨hx, _⟩ | ⟨_, _, hx⟩
        · exact h x hx
        · exact good_after (h r hrm) hx
      · exact h

theorem reachable_inv {d : Nat} {s : St} (hs : Reachable d s) :
    SidesOk s.recs ∧ ∀ r ∈ s.recs, Good r := by
  induction hs with
  | init => exact ⟨by intro a ha; simp at ha, by simp⟩
  | mark _ _ ih => exact ih
  | @trade s seat delta _ ih =>
    have mem : ∀ x ∈ (trade s seat delta).recs, x ∈ s.recs := by
      intro x hx
      unfold trade at hx
      have h := mem_clean hx
      exact h
    exact ⟨sidesOk_of_keys ih.1 (fun x hx => ⟨x, mem x hx, sameKey_refl x⟩),
      fun x hx => ih.2 x (mem x hx)⟩
  | @set s s' seat sp _ hset ih =>
    unfold setExit at hset
    dsimp only at hset
    split at hset
    · simp at hset
    · rename_i hok
      simp only [Option.some.injEq] at hset
      subst hset
      simp only [Bool.or_eq_true, Bool.not_eq_true', not_or, Bool.not_eq_false] at hok
      refine ⟨?_, ?_⟩
      · refine sidesOk_append ih.1 (fun n hn => by simp at hn; subst hn; rfl)
          (fun n hn => by simp at hn; subst hn; exact closesLong_mkRec ..) ?_
        have hf := hok.2
        simp only [standingFits, Bool.and_eq_true] at hf
        simpa [mkRec] using hf.2
      · intro r hr
        rcases List.mem_append.mp hr with hr | hr
        · exact ih.2 r hr
        · simp at hr; subst hr; exact mkRec_good ..
  | @attach s s' o specs _ hat ih =>
    unfold attach at hat
    dsimp only at hat
    split at hat
    · simp at hat
    · rename_i hok
      simp only [Option.some.injEq] at hat
      subst hat
      simp only [Bool.or_eq_true, Bool.not_eq_true', not_or, Bool.not_eq_false] at hok
      refine ⟨?_, ?_⟩
      · refine sidesOk_append (seat := o.seat) (long := o.bid) ih.1 (fun n hn => ?_) (fun n hn => ?_) ?_
        · obtain ⟨_, _, _, hx⟩ := mem_mkRecs hn; subst hx; rfl
        · obtain ⟨_, _, _, hx⟩ := mem_mkRecs hn; subst hx; exact closesLong_mkRec ..
        · have hf := hok.2
          simp only [standingFits, Bool.and_eq_true] at hf
          rw [mkRecs_pairs]
          refine sidesFit_of_sub hf.2 (fun x hx => ?_)
          rcases List.mem_append.mp hx with hx | hx
          · exact List.mem_append_left _ hx
          · obtain ⟨sp, hsp, rfl⟩ := List.mem_map.mp hx
            exact List.mem_append_right _ (List.mem_map.mpr ⟨sp, mem_made hsp, rfl⟩)
      · intro r hr
        rcases List.mem_append.mp hr with hr | hr
        · exact ih.2 r hr
        · obtain ⟨_, _, _, hx⟩ := mem_mkRecs hr; subst hx; exact mkRec_good ..
  | @fill s bid lots _ ih =>
    unfold fill
    split
    · exact ih
    · rename_i o _
      dsimp only
      refine ⟨sidesOk_of_keys ih.1 (fun x hx => ?_), fun x hx => ?_⟩
      · obtain ⟨y, hy, hk, _⟩ := mem_credit (mem_clean hx)
        exact ⟨y, hy, hk⟩
      · obtain ⟨y, hy, _, hg⟩ := mem_credit (mem_clean hx)
        exact hg (opened_le ..) (ih.2 y hy)
  | @cancel s seq _ ih =>
    have mem : ∀ x ∈ (cancel s seq).recs, x ∈ s.recs := by
      intro x hx
      have h := mem_clean hx
      exact h
    exact ⟨sidesOk_of_keys ih.1 (fun x hx => ⟨x, mem x hx, sameKey_refl x⟩),
      fun x hx => ih.2 x (mem x hx)⟩
  | @pass s k _ ih =>
    exact ⟨sidesOk_of_keys ih.1 (pass_keys d k s).2, pass_good d k s ih.2⟩

/-- In every reachable state, every take profit of a long sits above every stop loss of it,
and of a short below. -/
theorem sides_hold {d : Nat} {s : St} (hs : Reachable d s) : SidesOk s.recs :=
  (reachable_inv hs).1

/-- In every reachable state a record that is not whole has closed no more than its
entitlement, and one that rides an order is in the heap only while it is entitled to more. -/
theorem lots_hold {d : Nat} {s : St} (hs : Reachable d s) :
    ∀ r ∈ s.recs, (r.whole = false → r.executed ≤ entitlement r) ∧
      (parentBound r = true → r.inHeap = true → r.executed < entitlement r) := by
  intro r hr
  obtain ⟨_, g2, g3, _⟩ := (reachable_inv hs).2 r hr
  exact ⟨g2, g3⟩

/-- In every reachable state, what a record that rides an order has closed and what it would
close now, on a position of any size, are within its share of the lots its order's fills
opened, which are no more than the lots its order filled. -/
theorem armed_within_filled {d : Nat} {s : St} (hs : Reachable d s) :
    ∀ r ∈ s.recs, parentBound r = true → ∀ live : Nat,
      r.executed + armed r live ≤ r.cum * r.share / BPS ∧ r.cum ≤ r.filled := by
  intro r hr hp live
  obtain ⟨g1, g2, _, g4⟩ := (reachable_inv hs).2 r hr
  have hw := g1 hp
  have h1 := armed_le r live hw
  have h2 := g2 hw
  have h3 : entitlement r = r.cum * r.share / BPS := by
    simp only [entitlement, hp, ↓reduceIte]
  exact ⟨by omega, g4⟩

/-- In every reachable state, the records one pass fires on one side of one position are all
of one kind. -/
theorem pass_one_kind_per_position {d : Nat} {s : St} (hs : Reachable d s) (k : Nat) :
    ∀ x ∈ (pass d k s).2, ∀ y ∈ (pass d k s).2, x.1.seat = y.1.seat →
      closesLong x.1 = closesLong y.1 → x.1.kind = y.1.kind :=
  pass_one_kind_of_sides d k s (sides_hold hs)

end NoirWire.ExitFire
