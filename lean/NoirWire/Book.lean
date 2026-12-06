/-!
# The matching core of the order book

A pure model of limit-order matching: price-time priority, fills at the maker's
resting price, self-trade cancellation of the resting order, and the cash and base
movements each fill causes. Fees, bands, expiry, margin, book capacity and access
lists are not modelled.
-/

namespace NoirWire

inductive Side where
  | bid
  | ask
  deriving DecidableEq, Repr

def Side.opp : Side → Side
  | .bid => .ask
  | .ask => .bid

/-- Good till cancelled rests its remainder; immediate or cancel drops it. -/
inductive Tif where
  | gtc
  | ioc
  deriving DecidableEq, Repr

/-- A resting order: price in ticks, remaining size in lots, sequence number, seat. -/
structure Order where
  price : Nat
  size : Nat
  seq : Nat
  seat : Nat
  deriving DecidableEq, Repr

structure Fill where
  price : Nat
  size : Nat
  makerSeat : Nat
  makerSeq : Nat
  deriving DecidableEq, Repr

/-- Quote cash and base position of one seat. -/
structure Account where
  cash : Int
  base : Int
  deriving DecidableEq, Repr

abbrev Ledger := List (Nat × Account)

/-- Add to a seat's account, opening it if the ledger has none. -/
def credit (k : Nat) (dc db : Int) : Ledger → Ledger
  | [] => [(k, ⟨dc, db⟩)]
  | (j, a) :: rest =>
    if j = k then (j, ⟨a.cash + dc, a.base + db⟩) :: rest
    else (j, a) :: credit k dc db rest

def totalCash : Ledger → Int
  | [] => 0
  | (_, a) :: rest => a.cash + totalCash rest

def totalBase : Ledger → Int
  | [] => 0
  | (_, a) :: rest => a.base + totalBase rest

structure Book where
  bids : List Order
  asks : List Order
  deriving DecidableEq, Repr

def Book.own (b : Book) : Side → List Order
  | .bid => b.bids
  | .ask => b.asks

def Book.opp (b : Book) (s : Side) : List Order := b.own s.opp

def Book.assemble : Side → List Order → List Order → Book
  | .bid, own, opp => ⟨own, opp⟩
  | .ask, own, opp => ⟨opp, own⟩

/-- The book, the accounts and the sequence number the next placed order will take. -/
structure State where
  book : Book
  ledger : Ledger
  next : Nat
  deriving DecidableEq, Repr

/-- Nothing resting, no accounts, the first order will take sequence number 0. -/
def State.empty : State := ⟨⟨[], []⟩, [], 0⟩

/-- `prio s a b`: `a` is served no later than `b` on side `s`. Bids: highest price
first; asks: lowest price first; ties by lowest sequence number. -/
def prio : Side → Order → Order → Bool
  | .bid, a, b => decide (b.price < a.price ∨ (a.price = b.price ∧ a.seq ≤ b.seq))
  | .ask, a, b => decide (a.price < b.price ∨ (a.price = b.price ∧ a.seq ≤ b.seq))

/-- The ordering invariant of one side of the book. -/
def Sorted (s : Side) (l : List Order) : Prop :=
  List.Pairwise (fun a b => prio s a b = true) l

def Book.Ordered (b : Book) : Prop := Sorted .bid b.bids ∧ Sorted .ask b.asks

def insertOrder (s : Side) (o : Order) : List Order → List Order
  | [] => [o]
  | x :: xs => if prio s o x then o :: x :: xs else x :: insertOrder s o xs

/-- Is `price` at or better than the taker's limit? -/
def atLimit : Side → Nat → Nat → Bool
  | .bid, limit, price => decide (price ≤ limit)
  | .ask, limit, price => decide (limit ≤ price)

/-- Move cash and base for a fill of `size` lots against maker `m` at its price. -/
def settle (s : Side) (taker : Nat) (m : Order) (size : Nat) (led : Ledger) : Ledger :=
  let paid : Int := (m.price : Int) * (size : Int)
  match s with
  | .bid => credit m.seat paid (-(size : Int)) (credit taker (-paid) (size : Int) led)
  | .ask => credit m.seat (-paid) (size : Int) (credit taker paid (-(size : Int)) led)

structure Walk where
  left : Nat
  fills : List Fill
  selfCancelled : List Order
  book : List Order
  ledger : Ledger
  deriving DecidableEq, Repr

/-- Walk the maker side best first. Stops when nothing is left or the best maker no
longer crosses. A maker of the taker's own seat is cancelled and skipped. A maker
that is larger than what is left is filled partially and stays at the front. -/
def walk (s : Side) (limit taker : Nat) : List Order → Nat → Ledger → Walk
  | [], left, led => ⟨left, [], [], [], led⟩
  | m :: ms, left, led =>
    if left = 0 ∨ atLimit s limit m.price = false then ⟨left, [], [], m :: ms, led⟩
    else if m.seat = taker then
      let r := walk s limit taker ms left led
      { r with selfCancelled := m :: r.selfCancelled }
    else if m.size ≤ left then
      let r := walk s limit taker ms (left - m.size) (settle s taker m m.size led)
      { r with fills := ⟨m.price, m.size, m.seat, m.seq⟩ :: r.fills }
    else
      ⟨0, [⟨m.price, left, m.seat, m.seq⟩], [],
        { m with size := m.size - left } :: ms, settle s taker m left led⟩

structure PlaceResult where
  fills : List Fill
  selfCancelled : List Order
  rested : Nat
  cancelled : Nat
  deriving DecidableEq, Repr

def totalSize : List Fill → Nat
  | [] => 0
  | f :: fs => f.size + totalSize fs

/-- Place a limit order. Every placed order takes the next sequence number, whether it
rests, fills or is dropped. -/
def place (st : State) (s : Side) (limit size seat : Nat) (tif : Tif) :
    State × PlaceResult :=
  let w := walk s limit seat (st.book.opp s) size st.ledger
  if tif = Tif.gtc ∧ 0 < w.left then
    ({ book := Book.assemble s (insertOrder s ⟨limit, w.left, st.next, seat⟩ (st.book.own s)) w.book
       ledger := w.ledger
       next := st.next + 1 },
     ⟨w.fills, w.selfCancelled, w.left, 0⟩)
  else
    ({ book := Book.assemble s (st.book.own s) w.book, ledger := w.ledger,
       next := st.next + 1 },
     ⟨w.fills, w.selfCancelled, 0, w.left⟩)

/-- Is this the resting order with sequence number `n` that `seat` owns? -/
def owns (seat n : Nat) (o : Order) : Bool := o.seq == n && o.seat == seat

/-- Cancel the resting order with this sequence number. Only its owner can: any other
seat, or an unknown sequence number, gets `none`. -/
def cancel (st : State) (seat n : Nat) : Option State :=
  if st.book.bids.any (owns seat n) || st.book.asks.any (owns seat n) then
    some { st with
      book := ⟨st.book.bids.filter (fun o => !owns seat n o),
        st.book.asks.filter (fun o => !owns seat n o)⟩ }
  else none

/-- A buy of 4 lots at 11 sweeps 3 lots at 10, takes 1 lot at 11 and leaves 1 lot
of that ask on the book; the buyer pays 41 and the sellers receive 30 and 11. -/
example :
    place ⟨⟨[], [⟨10, 3, 0, 1⟩, ⟨11, 2, 1, 2⟩]⟩, [], 2⟩ .bid 11 4 3 .gtc =
      (⟨⟨[], [⟨11, 1, 1, 2⟩]⟩, [(3, ⟨-41, 4⟩), (1, ⟨30, -3⟩), (2, ⟨11, -1⟩)], 3⟩,
       ⟨[⟨10, 3, 1, 0⟩, ⟨11, 1, 2, 1⟩], [], 0, 0⟩) := by decide

/-- Seat 1 owns the bid with sequence number 0: seat 2 cannot cancel it, seat 1 can. -/
example :
    cancel ⟨⟨[⟨10, 3, 0, 1⟩], []⟩, [], 1⟩ 2 0 = none ∧
      cancel ⟨⟨[⟨10, 3, 0, 1⟩], []⟩, [], 1⟩ 1 0 = some ⟨⟨[], []⟩, [], 1⟩ := by decide

end NoirWire
