/-!
# The deposit vault: share accounting

Depositors put USDC atoms into a pooled vault and hold shares of its equity. Everything
happens in epochs. During an epoch holders only make requests: deposit cash, cancel a
pending deposit, escrow shares for withdrawal. Nothing is priced while the epoch is open.
At the epoch boundary the venue reports the vault's trusted equity `e` (it may have gone
up or down, and may be zero) and `seal` prices the whole epoch once: shares per atom is
`total / e` for every deposit and atoms per share is `e / total` for every withdrawal, the
cash requested in the same epoch is not part of `e`. Deposits mint rounding down,
withdrawals pay rounding down, so every rounding remainder stays in the vault. A deposit
that would mint no shares is refunded in full; a withdrawal that would pay no cash gets its
shares back. When the equity is zero or below the impairment floor, or the epoch's
deposits would push equity past the cap, or would push the share supply past `shareMax`,
no deposit is priced (all are refunded).

The seal is also given the cash the venue can release, `cash`. When the withdrawals of the
epoch, priced at the sealed price, would together pay more than that cash, every
withdrawal of the epoch is returned unpaid (all or nothing, shares back to their holders)
while deposits are still priced. Otherwise withdrawals are paid as above.

`limits` changes the caps, the minimum deposit and the floor between epochs. It touches no
holder record and neither the supply nor the equity.

Integers only: assets are atoms, shares are naturals. An operation that is refused returns
the vault unchanged. `Valid` (in `VaultProofs.lean`) is the invariant of every reachable
vault. The model is the specification of the draft vault records; it is not the Rust
program.
-/

namespace NoirWire.Vault

inductive Mode where
  | closed
  | allowlist
  | open
  deriving DecidableEq, Repr

/-- One depositor. `shares` are free shares, `pwd` the shares escrowed for withdrawal this
epoch, `pdep` the cash requested this epoch and not yet priced, `claim` the cash owed to the
holder and not yet collected (refunds, cancelled deposits and withdrawal payouts). -/
structure Holder where
  shares : Nat
  pdep : Nat
  pwd : Nat
  claim : Nat
  deriving DecidableEq, Repr

def Holder.zero : Holder := ⟨0, 0, 0, 0⟩

def sumOver (l : List Nat) (f : Nat → Nat) : Nat := (l.map f).sum

/-- `total` is the share supply including the `locked` minimum (held by a dead holder that
is not in `ids`, never redeemable); `total = 0` means not bootstrapped. `equity` is the last
sealed equity. `ids` lists every holder that has ever made a request; `hold` is zero off
that list. The six counters are the cash ledger, in atoms. -/
structure Vault where
  mode : Mode
  total : Nat
  locked : Nat
  equity : Nat
  pendDep : Nat
  ids : List Nat
  hold : Nat → Holder
  allow : List Nat
  capTotal : Nat
  capHolder : Nat
  minDep : Nat
  floor : Nat
  shareMax : Nat
  epoch : Nat
  depIn : Nat
  cancelled : Nat
  refunded : Nat
  priced : Nat
  paidOut : Nat
  collected : Nat

/-- A fresh vault. `shareMax` is the ceiling on the share supply (default `2^62`, so that
every share product fits in 128 bits and every share count in 64). -/
def Vault.empty (capTotal capHolder minDep floor : Nat) (shareMax : Nat := 2 ^ 62) : Vault :=
  { mode := .closed, total := 0, locked := 0, equity := 0, pendDep := 0, ids := [],
    hold := fun _ => Holder.zero, allow := [], capTotal, capHolder, minDep, floor, shareMax,
    epoch := 0, depIn := 0, cancelled := 0, refunded := 0, priced := 0, paidOut := 0,
    collected := 0 }

def Vault.sumBy (v : Vault) (g : Holder → Nat) : Nat := sumOver v.ids (fun i => g (v.hold i))

def setH (f : Nat → Holder) (i : Nat) (x : Holder) : Nat → Holder :=
  fun j => if j = i then x else f j

def touch (l : List Nat) (i : Nat) : List Nat := if i ∈ l then l else i :: l

/-- Change one holder's record, adding the holder to `ids` if it is new. -/
def Vault.update (v : Vault) (i : Nat) (f : Holder → Holder) : Vault :=
  { v with ids := touch v.ids i, hold := setH v.hold i (f (v.hold i)) }

/-- What a holder's shares were worth at the last sealed price, for the holder cap. -/
def Vault.holderValue (v : Vault) (h : Holder) : Nat := (h.shares + h.pwd) * v.equity / v.total

/-! ## Pricing one epoch -/

/-- The price of an epoch: share supply `T` and trusted equity `e` before any flow, whether
deposits may be priced at all (`gate`) and whether withdrawals may be paid (`wgate`). -/
structure Pricing where
  T : Nat
  e : Nat
  gate : Bool
  wgate : Bool
  capH : Nat

/-- The deposit gate holds the supply within `shareMax`: the shares an epoch can mint are at
most `pendDep * T / e`, which the last conjunct keeps within the room left. The withdrawal
gate is open when every withdrawal of the epoch, priced together, fits in `cash`. -/
def Vault.pricing (v : Vault) (e cash : Nat) : Pricing :=
  { T := v.total, e := e
    gate := decide (1 ≤ e ∧ v.floor ≤ e ∧ e + v.pendDep ≤ v.capTotal ∧ v.total ≤ v.shareMax ∧
      v.pendDep * v.total ≤ (v.shareMax - v.total) * e)
    wgate := decide (v.sumBy Holder.pwd * e / v.total ≤ cash)
    capH := v.capHolder }

/-- What the seal does to one holder. It reads the price and that holder's record only. -/
structure Settled where
  holder : Holder
  minted : Nat
  burned : Nat
  refund : Nat
  priced : Nat
  pay : Nat

/-- Shares a deposit would mint at the price, rounding down; none when the gate is shut. -/
def mintRaw (π : Pricing) (h : Holder) : Nat := if π.gate then h.pdep * π.T / π.e else 0

/-- Shares minted: zero when that would be zero, or when the holder would end past the cap
(the whole deposit is then refunded). -/
def mintOf (π : Pricing) (h : Holder) : Nat :=
  if 1 ≤ mintRaw π h ∧ (h.shares + h.pwd + mintRaw π h) * π.e ≤ π.capH * π.T
  then mintRaw π h else 0

/-- Cash a withdrawal would pay at the price, rounding down; none when the withdrawal gate
is shut. -/
def payRaw (π : Pricing) (h : Holder) : Nat := if π.wgate then h.pwd * π.e / π.T else 0

def settle (π : Pricing) (h : Holder) : Settled :=
  let refund := if mintOf π h = 0 then h.pdep else 0
  let burn := if 1 ≤ payRaw π h then h.pwd else 0
  let pay := if 1 ≤ payRaw π h then payRaw π h else 0
  { holder := ⟨h.shares + mintOf π h + (h.pwd - burn), 0, 0, h.claim + refund + pay⟩
    minted := mintOf π h, burned := burn, refund := refund, priced := h.pdep - refund,
    pay := pay }

def Vault.flow (v : Vault) (e c : Nat) (g : Settled → Nat) : Nat :=
  sumOver v.ids (fun i => g (settle (v.pricing e c) (v.hold i)))

def Vault.sealed (v : Vault) (e c : Nat) : Vault :=
  { v with
    hold := fun i => (settle (v.pricing e c) (v.hold i)).holder
    equity := e + v.flow e c Settled.priced - v.flow e c Settled.pay
    total := v.total + v.flow e c Settled.minted - v.flow e c Settled.burned
    pendDep := 0
    epoch := v.epoch + 1
    refunded := v.refunded + v.flow e c Settled.refund
    priced := v.priced + v.flow e c Settled.priced
    paidOut := v.paidOut + v.flow e c Settled.pay }

/-! ## Operations -/

inductive Op where
  | bootstrap (equity locked : Nat)
  | setMode (m : Mode)
  | allow (id : Nat)
  | requestDeposit (id amount : Nat)
  | cancelDeposit (id : Nat)
  | requestWithdraw (id shares : Nat)
  | sealEpoch (equity cash : Nat)
  | claim (id : Nat)
  | limits (capTotal capHolder minDep floor : Nat)

inductive Err where
  | notBootstrapped
  | alreadyBootstrapped
  | badBootstrap
  | closed
  | notAllowed
  | belowMin
  | capTotal
  | capHolder
  | nothingPending
  | zeroAmount
  | insufficientShares
  | nothingToClaim
  deriving DecidableEq, Repr

inductive Outcome where
  | done
  | claimed (atoms : Nat)
  | sealed (minted burned refunded priced paid : Nat)
  | refused (e : Err)
  deriving DecidableEq, Repr

def Vault.apply (v : Vault) : Op → Vault × Outcome
  | .bootstrap e l =>
    if v.total ≠ 0 then (v, .refused .alreadyBootstrapped)
    else if l = 0 ∨ e = 0 ∨ e < v.floor ∨ v.shareMax < l then (v, .refused .badBootstrap)
    else ({ v with total := l, locked := l, equity := e }, .done)
  | .setMode m => ({ v with mode := m }, .done)
  | .allow i => ({ v with allow := i :: v.allow }, .done)
  | .requestDeposit i a =>
    if v.total = 0 then (v, .refused .notBootstrapped)
    else if v.mode = .closed then (v, .refused .closed)
    else if v.mode = .allowlist ∧ i ∉ v.allow then (v, .refused .notAllowed)
    else if a = 0 ∨ a < v.minDep then (v, .refused .belowMin)
    else if v.capTotal < v.equity + v.pendDep + a then (v, .refused .capTotal)
    else if v.capHolder < v.holderValue (v.hold i) + (v.hold i).pdep + a then
      (v, .refused .capHolder)
    else
      ({ v.update i (fun h => { h with pdep := h.pdep + a }) with
          pendDep := v.pendDep + a, depIn := v.depIn + a }, .done)
  | .cancelDeposit i =>
    if (v.hold i).pdep = 0 then (v, .refused .nothingPending)
    else
      ({ v.update i (fun h => { h with pdep := 0, claim := h.claim + h.pdep }) with
          pendDep := v.pendDep - (v.hold i).pdep,
          cancelled := v.cancelled + (v.hold i).pdep }, .done)
  | .requestWithdraw i a =>
    if a = 0 then (v, .refused .zeroAmount)
    else if (v.hold i).shares < a then (v, .refused .insufficientShares)
    else (v.update i (fun h => { h with shares := h.shares - a, pwd := h.pwd + a }), .done)
  | .sealEpoch e c =>
    if v.total = 0 then (v, .refused .notBootstrapped)
    else
      (v.sealed e c, .sealed (v.flow e c Settled.minted) (v.flow e c Settled.burned)
        (v.flow e c Settled.refund) (v.flow e c Settled.priced) (v.flow e c Settled.pay))
  | .claim i =>
    if (v.hold i).claim = 0 then (v, .refused .nothingToClaim)
    else
      ({ v.update i (fun h => { h with claim := 0 }) with
          collected := v.collected + (v.hold i).claim }, .claimed (v.hold i).claim)
  | .limits a b m f =>
    ({ v with capTotal := a, capHolder := b, minDep := m, floor := f }, .done)

/-- A vault is reachable if it is a fresh vault with any configuration, or the result of
any operation (accepted or refused) on a reachable vault. -/
inductive Reachable : Vault → Prop where
  | empty (capTotal capHolder minDep floor shareMax : Nat) :
      Reachable (Vault.empty capTotal capHolder minDep floor shareMax)
  | step {v : Vault} (op : Op) : Reachable v → Reachable (v.apply op).1

end NoirWire.Vault
