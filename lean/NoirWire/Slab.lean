/-!
# The slot pool

A fixed-size table of slots handed out one at a time. A slot is free, live for a kind, or
retired; freed slots are chained on a free list, and a slot never handed out is taken by
bumping a counter. Every release raises the slot's generation, so a handle to a slot that
was released and handed out again no longer resolves. A generation cannot rise past
`maxGen`: releasing a slot already at `maxGen` retires it, and a retired slot is off the
free list for good.

An operation that is refused returns the pool unchanged. `Valid` is the invariant every
reachable pool satisfies; the promises are in `SlabProofs.lean`.
-/

namespace NoirWire.Slab

inductive Kind where
  | position
  | exit
  deriving DecidableEq, Repr

inductive Tag where
  | free
  | live (kind : Kind)
  | retired
  deriving DecidableEq, Repr

structure Slot where
  tag : Tag
  gen : Nat
  next : Option Nat
  deriving DecidableEq, Repr

structure Handle where
  index : Nat
  gen : Nat
  kind : Kind
  deriving DecidableEq, Repr

structure Pool where
  capacity : Nat
  bump : Nat
  slots : List Slot
  freeHead : Option Nat
  live : Kind → Nat
  limit : Kind → Nat
  reserve : Nat
  /-- The highest generation a slot can reach; fixed when the pool is created. -/
  maxGen : Nat

/-- The refusals, named as the Rust pool's errors without their `Pool` prefix:
`kindLimit` is `PoolKindLimit`, `full` is `PoolFull`, `reserveOnly` is `PoolReserveOnly`,
`staleHandle` is `PoolStaleHandle`, `capacity` is `PoolCapacity` (here only a grow below the
current capacity; the Rust pool also refuses one beyond its storage, which has no model). -/
inductive Err where
  | kindLimit
  | full
  | reserveOnly
  | staleHandle
  | capacity
  deriving DecidableEq, Repr

def Pool.empty (capacity maxGen : Nat) (limit : Kind → Nat) (reserve : Nat) : Pool :=
  ⟨capacity, 0, [], none, fun _ => 0, limit, reserve, maxGen⟩

/-- The indices on the free list, in order, following at most `n` links. -/
def freeWalk (slots : List Slot) : Nat → Option Nat → List Nat
  | 0, _ => []
  | _ + 1, none => []
  | n + 1, some i =>
    match slots[i]? with
    | some s => i :: freeWalk slots n s.next
    | none => []

def Pool.freeList (p : Pool) : List Nat := freeWalk p.slots p.bump p.freeHead

def Pool.freeLen (p : Pool) : Nat := p.freeList.length

/-- Slots that can still be claimed: the free list plus the slots never handed out. -/
def Pool.available (p : Pool) : Nat := p.freeLen + p.capacity - p.bump

def upd (f : Kind → Nat) (k : Kind) (v : Nat) : Kind → Nat :=
  fun j => if j = k then v else f j

def claim (p : Pool) (k : Kind) (privileged : Bool) : Except Err (Pool × Handle) :=
  if p.limit k ≤ p.live k then .error .kindLimit
  else if p.available = 0 then .error .full
  else if !privileged && p.available ≤ p.reserve then .error .reserveOnly
  else
    match p.freeHead with
    | some i =>
      match p.slots[i]? with
      | some s =>
        .ok ({ p with
                slots := p.slots.set i ⟨.live k, s.gen, none⟩
                freeHead := s.next
                live := upd p.live k (p.live k + 1) }, ⟨i, s.gen, k⟩)
      | none => .error .full
    | none =>
      if p.bump < p.capacity then
        .ok ({ p with
                bump := p.bump + 1
                slots := p.slots ++ [⟨.live k, 0, none⟩]
                live := upd p.live k (p.live k + 1) }, ⟨p.bump, 0, k⟩)
      else .error .full

def resolve (p : Pool) (h : Handle) : Bool :=
  match p.slots[h.index]? with
  | some s => decide (s.tag = .live h.kind) && decide (s.gen = h.gen)
  | none => false

def release (p : Pool) (h : Handle) : Except Err Pool :=
  match p.slots[h.index]? with
  | some s =>
    if s.tag = .live h.kind ∧ s.gen = h.gen then
      if s.gen = p.maxGen then
        .ok { p with
              slots := p.slots.set h.index ⟨.retired, s.gen, none⟩
              live := upd p.live h.kind (p.live h.kind - 1) }
      else
        .ok { p with
              slots := p.slots.set h.index ⟨.free, s.gen + 1, p.freeHead⟩
              freeHead := some h.index
              live := upd p.live h.kind (p.live h.kind - 1) }
    else .error .staleHandle
  | none => .error .staleHandle

def grow (p : Pool) (n : Nat) : Except Err Pool :=
  if p.capacity ≤ n then .ok { p with capacity := n } else .error .capacity

def setLimit (p : Pool) (k : Kind) (n : Nat) : Pool := { p with limit := upd p.limit k n }

def setReserve (p : Pool) (n : Nat) : Pool := { p with reserve := n }

inductive Op where
  | claim (kind : Kind) (privileged : Bool)
  | release (h : Handle)
  | resolve (h : Handle)
  | grow (n : Nat)
  | setLimit (kind : Kind) (n : Nat)
  | setReserve (n : Nat)

inductive Outcome where
  | claimed (h : Handle)
  | done
  | resolved (b : Bool)
  | refused (e : Err)

/-- One operation: its outcome and the pool after it. A refused operation keeps the pool. -/
def apply (p : Pool) : Op → Pool × Outcome
  | .claim k pr =>
    match claim p k pr with
    | .ok (p', h) => (p', .claimed h)
    | .error e => (p, .refused e)
  | .release h =>
    match release p h with
    | .ok p' => (p', .done)
    | .error e => (p, .refused e)
  | .resolve h => (p, .resolved (resolve p h))
  | .grow n =>
    match grow p n with
    | .ok p' => (p', .done)
    | .error e => (p, .refused e)
  | .setLimit k n => (setLimit p k n, .done)
  | .setReserve n => (setReserve p n, .done)

/-- The pool after a whole sequence of operations. -/
def run (p : Pool) (ops : List Op) : Pool := ops.foldl (fun q o => (apply q o).1) p

/-- The slot at `i` exists and is free. -/
def FreeAt (slots : List Slot) (i : Nat) : Prop :=
  ∃ s, slots[i]? = some s ∧ s.tag = .free

/-- The slot at `i` exists and is live for some kind. -/
def LiveAt (slots : List Slot) (i : Nat) : Prop :=
  ∃ s k, slots[i]? = some s ∧ s.tag = .live k

/-- `l` is the list of indices found by following the free list from `head`. -/
inductive Chain (slots : List Slot) : Option Nat → List Nat → Prop
  | nil : Chain slots none []
  | cons {i : Nat} {s : Slot} {l : List Nat} :
      slots[i]? = some s → s.tag = .free → Chain slots s.next l →
      Chain slots (some i) (i :: l)

def countKind (slots : List Slot) (k : Kind) : Nat :=
  slots.countP fun s => decide (s.tag = .live k)

/-- The slot at `i` exists and is retired. -/
def RetiredAt (slots : List Slot) (i : Nat) : Prop :=
  ∃ s, slots[i]? = some s ∧ s.tag = .retired

def countRetired (slots : List Slot) : Nat :=
  slots.countP fun s => decide (s.tag = .retired)

/-- Slots retired so far. -/
def Pool.retired (p : Pool) : Nat := countRetired p.slots

structure Valid (p : Pool) : Prop where
  bound : p.bump ≤ p.capacity
  size : p.slots.length = p.bump
  chain : ∃ l, Chain p.slots p.freeHead l ∧ l.Nodup ∧ ∀ i, i ∈ l ↔ FreeAt p.slots i
  counts : ∀ k, p.live k = countKind p.slots k
  gens : ∀ (i : Nat) (s : Slot), p.slots[i]? = some s → s.gen ≤ p.maxGen

/-- The empty pool, and whatever any operation leads to from a reachable pool. -/
inductive Reachable : Pool → Prop
  | empty (capacity maxGen : Nat) (limit : Kind → Nat) (reserve : Nat) :
      Reachable (Pool.empty capacity maxGen limit reserve)
  | step {p : Pool} (o : Op) : Reachable p → Reachable (apply p o).1

end NoirWire.Slab
