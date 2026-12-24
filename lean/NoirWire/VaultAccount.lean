import NoirWire.VaultPromises

/-!
# The vault account

Model of `crates/engine/src/vault_account.rs`: the vault as the program keeps it, around the
share accounting of `Vault.lean`. The account holds a table of `cap` entries (an entry is in
use when its owner key is not 0), the trading seat's collateral (`seat`), the escrow seat's
collateral (`escrow`) and every other seat of the ledger together (`world`), the request
window's cutoff and the admin's limits. Every operation runs the share model on the table, as
`fill_model` and `keep_model` do (the entry at index `i` is holder `i`, the allow flags are
handed to the model as its allow list), moves the cash the operation moves, and frees every
entry left with nothing and no allow flag. A refused operation changes nothing.

The close strikes the vault seat's equity once: an empty close (nothing pending) strikes the
stored equity and reads no mark; otherwise the caller gives the seat's equity at its marks and
the room above its initial margin (zero when a block applies), or nothing when a mark cannot be
used, and then the close waits for the grace and strikes zero. The cash the close may pay is
the room, at most the seat's collateral and never below zero, as `distributable` computes it.
The net of the priced deposits and the payouts moves once between the escrow seat and the
vault seat. `trade` is everything else that moves the vault seat's cash: its fills, fees,
funding and liquidations, against the other seats.

The promises, for every reachable account (`Inv`, kept by every operation): the escrow seat
holds exactly the pending deposits and the unclaimed claims, the two seats together hold
exactly what came in less what holders collected plus the trading result, and no operation
creates or destroys money across the ledger; the door never opens to everyone; free entries
hold nothing and owners are distinct, so a new owner never inherits a record. See the README
for the rest.
-/

namespace NoirWire.VaultAccount

open NoirWire.Vault

/-- `BALANCE_CAP`: no seat balance and no struck equity is above it. -/
def balanceCap : Nat := 2 ^ 62

def capMax : Nat := 2 ^ 40
def epochMin : Nat := 3600
def windowMax : Nat := 604800
def markAgeMax : Nat := 120

/-- The admin's settings, rule R18. -/
structure Limits where
  capTotal : Nat
  capHolder : Nat
  minDep : Nat
  floor : Nat
  epochLen : Nat
  grace : Nat
  markAge : Nat
  deriving DecidableEq, Repr

def Limits.ok (l : Limits) : Prop :=
  1 ≤ l.minDep ∧ 1 ≤ l.floor ∧ l.capTotal ≤ capMax ∧ l.capHolder ≤ capMax ∧
    epochMin ≤ l.epochLen ∧ l.epochLen ≤ windowMax ∧ 1 ≤ l.markAge ∧ l.markAge ≤ markAgeMax ∧
    2 * l.markAge ≤ l.grace ∧ l.grace ≤ windowMax

instance (l : Limits) : Decidable l.ok := by unfold Limits.ok; exact inferInstance

/-- `core` is the share accounting with holder `i` the table entry `i`; its own allow list is
not read (the table's flags are handed to it at each operation). `owner i = 0` means entry `i`
is free. `boot` is what bootstraps moved in, `pnl` the vault seat's trading result so far. -/
structure Acct where
  core : Vault
  owner : Nat → Nat
  allowed : Nat → Bool
  cap : Nat
  seat : Int
  escrow : Int
  world : Int
  boot : Nat
  pnl : Int
  cutoff : Nat
  epochLen : Nat
  grace : Nat
  markAge : Nat

def upd {α : Type} (f : Nat → α) (i : Nat) (x : α) : Nat → α := fun j => if j = i then x else f j

/-- The entry of owner `o`, if it has one. Owner 0 is the free-entry mark and never has one. -/
def Acct.find (a : Acct) (o : Nat) : Option Nat :=
  if o = 0 then none else (List.range a.cap).find? (fun i => a.owner i == o)

def Acct.firstFree (a : Acct) : Option Nat := (List.range a.cap).find? (fun i => a.owner i == 0)

/-- `id_of`: the owner's entry, else the first free one, else `cap`, which no entry has
(`NO_ENTRY`). -/
def Acct.idOf (a : Acct) (o : Nat) : Nat :=
  match a.find o with
  | some i => i
  | none => a.firstFree.getD a.cap

/-- `existing_id`: the owner's entry, else `cap`. -/
def Acct.existingId (a : Acct) (o : Nat) : Nat := (a.find o).getD a.cap

def Acct.allowList (a : Acct) : List Nat := (List.range a.cap).filter (fun i => a.allowed i)

/-- The share model as `fill_model` fills it: the table's allow flags as its allow list. -/
def Acct.view (a : Acct) : Vault := { a.core with allow := a.allowList }

/-- `free_empty`: every entry left with nothing and no allow flag is freed. -/
def Acct.tidy (a : Acct) : Acct :=
  { a with owner := fun i => if a.core.hold i = Holder.zero ∧ a.allowed i = false then 0
                             else a.owner i }

/-- R14: the first boundary strictly after `now` on the cadence of `cutoff`. -/
def nextCutoff (cutoff len now : Nat) : Nat := cutoff + len * ((now - cutoff) / len + 1)

/-- The cash a close may pay: the room above initial margin, at most the collateral, and never
below zero. -/
def cashOf (room seat : Int) : Nat := (max 0 (min room seat)).toNat

inductive Op where
  | bootstrap (equity locked : Nat)
  | door (m : Mode)
  | allow (o : Nat) (on : Bool)
  | limits (l : Limits)
  | deposit (now o amount : Nat)
  | cancel (now o : Nat)
  | withdraw (now o shares : Nat)
  | claim (o : Nat)
  /-- `strike` is the vault seat's equity and its room above initial margin at usable marks,
  or `none` when a held market has no usable mark. -/
  | close (now : Nat) (strike : Option (Int × Int))
  | trade (d : Int)

inductive Err where
  | core (e : Vault.Err)
  | outOfBounds
  | modeRefused
  | ownerInvalid
  | tableFull
  | cutoff
  | stalePrice
  deriving DecidableEq, Repr

inductive Outcome where
  | done
  | claimed (atoms : Nat)
  | closed (minted burned refunded priced paid struck : Nat)
  | refused (e : Err)
  deriving DecidableEq, Repr

/-- The equity and cash a close strikes: the stored equity and no cash when nothing is
pending; the given strike otherwise; zero once the grace is over when no mark is usable. -/
def Acct.strikeOf (a : Acct) (now : Nat) (s : Option (Int × Int)) : Except Err (Nat × Nat) :=
  if a.core.pendDep = 0 ∧ a.core.sumBy Holder.pwd = 0 then .ok (a.core.equity, 0)
  else match s with
    | some (eq, room) =>
      if balanceCap < eq.toNat then .error .outOfBounds else .ok (eq.toNat, cashOf room a.seat)
    | none => if now < a.cutoff + a.grace then .error .stalePrice else .ok (0, 0)

def Acct.apply (a : Acct) : Op → Acct × Outcome
  | .bootstrap e l =>
    match a.core.apply (.bootstrap e l) with
    | (_, .refused r) => (a, .refused (.core r))
    | (c, _) =>
      if balanceCap < e then (a, .refused .outOfBounds)
      else ({ a with core := c, seat := a.seat + e, world := a.world - e,
                     boot := a.boot + e }.tidy, .done)
  | .door m =>
    if m = .open then (a, .refused .modeRefused)
    else ({ a with core := { a.core with mode := m } }, .done)
  | .allow o on =>
    if o = 0 then (a, .refused .ownerInvalid)
    else match a.find o with
      | some i => ({ a with allowed := upd a.allowed i on }.tidy, .done)
      | none =>
        if on then
          match a.firstFree with
          | some i => ({ a with owner := upd a.owner i o, allowed := upd a.allowed i true }.tidy,
                       .done)
          | none => (a, .refused .tableFull)
        else (a, .done)
  | .limits l =>
    if l.ok then
      ({ a with core := (a.core.apply (.limits l.capTotal l.capHolder l.minDep l.floor)).1,
                epochLen := l.epochLen, grace := l.grace, markAge := l.markAge }, .done)
    else (a, .refused .outOfBounds)
  | .deposit now o x =>
    if o = 0 then (a, .refused .ownerInvalid)
    else if a.cutoff ≤ now then (a, .refused .cutoff)
    else match a.view.apply (.requestDeposit (a.idOf o) x) with
      | (_, .refused r) => (a, .refused (.core r))
      | (c, _) =>
        if a.idOf o = a.cap then (a, .refused .tableFull)
        else ({ a with core := c, owner := upd a.owner (a.idOf o) o, escrow := a.escrow + x,
                       world := a.world - x }.tidy, .done)
  | .cancel now o =>
    if a.cutoff ≤ now then (a, .refused .cutoff)
    else match a.view.apply (.cancelDeposit (a.existingId o)) with
      | (_, .refused r) => (a, .refused (.core r))
      | (c, _) => ({ a with core := c }.tidy, .done)
  | .withdraw now o s =>
    if a.cutoff ≤ now then (a, .refused .cutoff)
    else match a.view.apply (.requestWithdraw (a.existingId o) s) with
      | (_, .refused r) => (a, .refused (.core r))
      | (c, _) => ({ a with core := c }.tidy, .done)
  | .claim o =>
    match a.view.apply (.claim (a.existingId o)) with
    | (c, .claimed n) =>
      ({ a with core := c, escrow := a.escrow - n, world := a.world + n }.tidy, .claimed n)
    | (_, .refused r) => (a, .refused (.core r))
    | (_, _) => (a, .done)
  | .close now s =>
    if a.core.total = 0 then (a, .refused (.core .notBootstrapped))
    else if now < a.cutoff then (a, .refused .cutoff)
    else match a.strikeOf now s with
      | .error r => (a, .refused r)
      | .ok (e, cash) =>
        match a.view.apply (.sealEpoch e cash) with
        | (c, .sealed mi bu re pr pa) =>
          ({ a with core := c, seat := a.seat + pr - pa, escrow := a.escrow - pr + pa,
                    cutoff := nextCutoff a.cutoff a.epochLen now }.tidy,
            .closed mi bu re pr pa e)
        | (_, .refused r) => (a, .refused (.core r))
        | (_, _) => (a, .done)
  | .trade d => ({ a with seat := a.seat + d, world := a.world - d, pnl := a.pnl + d }, .done)

/-- `vault_init_v4`: the account of a table of `cap` entries, closed and not bootstrapped,
both seats empty, the first cutoff one epoch after `now`. -/
def Acct.init (cap : Nat) (l : Limits) (now : Nat) (world : Int) : Acct :=
  { core := Vault.empty l.capTotal l.capHolder l.minDep l.floor, owner := fun _ => 0,
    allowed := fun _ => false, cap, seat := 0, escrow := 0, world, boot := 0, pnl := 0,
    cutoff := now + l.epochLen, epochLen := l.epochLen, grace := l.grace, markAge := l.markAge }

/-- An account is reachable if it is a fresh account with limits that pass R18, or the
result of any operation, accepted or refused, on a reachable account. -/
inductive Reachable : Acct → Prop where
  | init (cap : Nat) (l : Limits) (now : Nat) (world : Int) (h : l.ok) :
      Reachable (Acct.init cap l now world)
  | step {a : Acct} (op : Op) : Reachable a → Reachable (a.apply op).1

def Acct.run (a : Acct) : List Op → Acct
  | [] => a
  | op :: ops => (a.apply op).1.run ops

end NoirWire.VaultAccount
