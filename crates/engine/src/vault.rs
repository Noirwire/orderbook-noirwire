use crate::error::{EngineError, EngineResult};

/// The most holders a vault keeps. Anyone who has made a request, or been allowed, takes
/// one entry for good.
pub const VAULT_HOLDERS: usize = 64;
/// The largest share ceiling, and the default one.
pub const VAULT_SHARE_MAX: u64 = 1 << 62;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultMode {
    Closed,
    Allowlist,
    Open,
}

/// Why an operation was refused; the names are the model's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultRefusal {
    NotBootstrapped,
    AlreadyBootstrapped,
    BadBootstrap,
    Closed,
    NotAllowed,
    BelowMin,
    CapTotal,
    CapHolder,
    NothingPending,
    ZeroAmount,
    InsufficientShares,
    NothingToClaim,
}

/// What one seal did: shares minted and burned, and atoms refunded, priced and paid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaultSeal {
    pub minted: u64,
    pub burned: u64,
    pub refunded: u64,
    pub priced: u64,
    pub paid: u64,
}

/// The model's outcome of an operation. A refused operation changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultOutcome {
    Done,
    Claimed(u64),
    Sealed(VaultSeal),
    Refused(VaultRefusal),
}

/// One depositor: free shares, cash requested this epoch, shares escrowed for withdrawal
/// this epoch, and cash owed and not yet collected.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VaultHolder {
    pub id: u64,
    pub shares: u64,
    pub pdep: u64,
    pub pwd: u64,
    pub claim: u64,
    pub allowed: bool,
}

/// The share accounting of a pooled vault, in the model's own terms.
///
/// Every amount and share count is a `u64` and every product is a `u128`. The result is
/// exactly the model's, which uses unbounded naturals, whenever the share ceiling is at
/// most `2^62` (checked by `new`; `boot` refuses a locked minimum above it, and the seal's
/// deposit gate keeps the supply within it), and every amount is below `2^64`. Under those
/// bounds the supply and every holder's shares are at most `2^62`, so the largest product,
/// `(shares + pwd + mint) * equity`, stays below `2^126`. A counter or claim that would
/// pass `u64` is refused with `MathOverflow` where the model would carry on. The holder
/// table has no counterpart in the model: a request or allow from a 65th distinct id is
/// refused with `VaultTableFull`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vault {
    pub mode: VaultMode,
    pub total: u64,
    pub locked: u64,
    pub equity: u64,
    pub pend_dep: u64,
    pub cap_total: u64,
    pub cap_holder: u64,
    pub min_dep: u64,
    pub floor: u64,
    pub share_max: u64,
    pub epoch: u64,
    pub dep_in: u64,
    pub cancelled: u64,
    pub refunded: u64,
    pub priced: u64,
    pub paid_out: u64,
    pub collected: u64,
    holders: [VaultHolder; VAULT_HOLDERS],
    holder_count: usize,
}

struct Pricing {
    total: u128,
    equity: u128,
    gate: bool,
    wgate: bool,
    cap_holder: u128,
}

struct Settled {
    holder: VaultHolder,
    minted: u64,
    burned: u64,
    refund: u64,
    priced: u64,
    pay: u64,
}

fn narrow(value: u128) -> EngineResult<u64> {
    u64::try_from(value).map_err(|_| EngineError::MathOverflow)
}

fn add(a: u64, b: u64) -> EngineResult<u64> {
    a.checked_add(b).ok_or(EngineError::MathOverflow)
}

fn mul(a: u128, b: u128) -> EngineResult<u128> {
    a.checked_mul(b).ok_or(EngineError::MathOverflow)
}

fn refused(why: VaultRefusal) -> EngineResult<VaultOutcome> {
    Ok(VaultOutcome::Refused(why))
}

impl Vault {
    /// A fresh vault, closed and not bootstrapped. `OutOfBounds` when the share ceiling is
    /// above `2^62`.
    pub fn new(
        cap_total: u64,
        cap_holder: u64,
        min_dep: u64,
        floor: u64,
        share_max: u64,
    ) -> EngineResult<Vault> {
        if share_max > VAULT_SHARE_MAX {
            return Err(EngineError::VaultOutOfBounds);
        }
        Ok(Vault {
            mode: VaultMode::Closed,
            total: 0,
            locked: 0,
            equity: 0,
            pend_dep: 0,
            cap_total,
            cap_holder,
            min_dep,
            floor,
            share_max,
            epoch: 0,
            dep_in: 0,
            cancelled: 0,
            refunded: 0,
            priced: 0,
            paid_out: 0,
            collected: 0,
            holders: [VaultHolder::default(); VAULT_HOLDERS],
            holder_count: 0,
        })
    }

    /// Empties the table, so the vault account can hand its entries to the model one at a
    /// time with `push_holder`, in place, for one operation.
    pub(crate) fn clear_holders(&mut self) {
        for entry in self.holders.iter_mut() {
            *entry = VaultHolder::default();
        }
        self.holder_count = 0;
    }

    /// Adds `holder` after the entries the table holds. `VaultTableFull` past
    /// `VAULT_HOLDERS` entries.
    pub(crate) fn push_holder(&mut self, holder: VaultHolder) -> EngineResult<()> {
        let entry = self
            .holders
            .get_mut(self.holder_count)
            .ok_or(EngineError::VaultTableFull)?;
        *entry = holder;
        self.holder_count = self
            .holder_count
            .checked_add(1)
            .ok_or(EngineError::MathOverflow)?;
        Ok(())
    }

    /// The holders that have an entry, in the order they first appeared.
    pub fn holders(&self) -> &[VaultHolder] {
        self.holders.get(..self.holder_count).unwrap_or(&[])
    }

    /// The holder's record; all zero for an id that never appeared.
    pub fn holder(&self, id: u64) -> VaultHolder {
        self.holders()
            .iter()
            .find(|holder| holder.id == id)
            .copied()
            .unwrap_or(VaultHolder {
                id,
                ..VaultHolder::default()
            })
    }

    fn slot(&mut self, id: u64) -> EngineResult<&mut VaultHolder> {
        let found = self.holders().iter().position(|holder| holder.id == id);
        let index = match found {
            Some(index) => index,
            None => {
                let index = self.holder_count;
                if index >= VAULT_HOLDERS {
                    return Err(EngineError::VaultTableFull);
                }
                self.holder_count = index.checked_add(1).ok_or(EngineError::MathOverflow)?;
                index
            }
        };
        let entry = self
            .holders
            .get_mut(index)
            .ok_or(EngineError::InvariantBroken)?;
        entry.id = id;
        Ok(entry)
    }

    fn has_room_for(&self, id: u64) -> bool {
        self.holder_count < VAULT_HOLDERS || self.holders().iter().any(|holder| holder.id == id)
    }

    fn holder_value(&self, holder: &VaultHolder) -> EngineResult<u128> {
        let shares = u128::from(holder.shares)
            .checked_add(u128::from(holder.pwd))
            .ok_or(EngineError::MathOverflow)?;
        Ok(mul(shares, u128::from(self.equity))?
            .checked_div(u128::from(self.total))
            .unwrap_or(0))
    }

    /// Sets the supply and the locked minimum to `locked` shares and the equity to
    /// `equity` atoms, once. `BadBootstrap` when either is zero, the equity is below the
    /// floor, or `locked` is above the share ceiling.
    pub fn bootstrap(&mut self, equity: u64, locked: u64) -> VaultOutcome {
        if self.total != 0 {
            return VaultOutcome::Refused(VaultRefusal::AlreadyBootstrapped);
        }
        if locked == 0 || equity == 0 || equity < self.floor || self.share_max < locked {
            return VaultOutcome::Refused(VaultRefusal::BadBootstrap);
        }
        self.total = locked;
        self.locked = locked;
        self.equity = equity;
        VaultOutcome::Done
    }

    pub fn set_mode(&mut self, mode: VaultMode) -> VaultOutcome {
        self.mode = mode;
        VaultOutcome::Done
    }

    /// Lets the id deposit in allowlist mode. Refused with `VaultTableFull` when the id
    /// has no entry and the table is full.
    pub fn allow(&mut self, id: u64) -> EngineResult<VaultOutcome> {
        self.slot(id)?.allowed = true;
        Ok(VaultOutcome::Done)
    }

    pub fn request_deposit(&mut self, id: u64, amount: u64) -> EngineResult<VaultOutcome> {
        if self.total == 0 {
            return refused(VaultRefusal::NotBootstrapped);
        }
        if self.mode == VaultMode::Closed {
            return refused(VaultRefusal::Closed);
        }
        let holder = self.holder(id);
        if self.mode == VaultMode::Allowlist && !holder.allowed {
            return refused(VaultRefusal::NotAllowed);
        }
        if amount == 0 || amount < self.min_dep {
            return refused(VaultRefusal::BelowMin);
        }
        let wanted = u128::from(self.equity)
            .checked_add(u128::from(self.pend_dep))
            .and_then(|sum| sum.checked_add(u128::from(amount)))
            .ok_or(EngineError::MathOverflow)?;
        if u128::from(self.cap_total) < wanted {
            return refused(VaultRefusal::CapTotal);
        }
        let held = self
            .holder_value(&holder)?
            .checked_add(u128::from(holder.pdep))
            .and_then(|sum| sum.checked_add(u128::from(amount)))
            .ok_or(EngineError::MathOverflow)?;
        if u128::from(self.cap_holder) < held {
            return refused(VaultRefusal::CapHolder);
        }
        let pend_dep = add(self.pend_dep, amount)?;
        let dep_in = add(self.dep_in, amount)?;
        let pdep = add(holder.pdep, amount)?;
        if !self.has_room_for(id) {
            return Err(EngineError::VaultTableFull);
        }
        self.slot(id)?.pdep = pdep;
        self.pend_dep = pend_dep;
        self.dep_in = dep_in;
        Ok(VaultOutcome::Done)
    }

    pub fn cancel_deposit(&mut self, id: u64) -> EngineResult<VaultOutcome> {
        let holder = self.holder(id);
        if holder.pdep == 0 {
            return refused(VaultRefusal::NothingPending);
        }
        let claim = add(holder.claim, holder.pdep)?;
        let cancelled = add(self.cancelled, holder.pdep)?;
        let pend_dep = self
            .pend_dep
            .checked_sub(holder.pdep)
            .ok_or(EngineError::InvariantBroken)?;
        let entry = self.slot(id)?;
        entry.pdep = 0;
        entry.claim = claim;
        self.pend_dep = pend_dep;
        self.cancelled = cancelled;
        Ok(VaultOutcome::Done)
    }

    pub fn request_withdraw(&mut self, id: u64, shares: u64) -> EngineResult<VaultOutcome> {
        if shares == 0 {
            return refused(VaultRefusal::ZeroAmount);
        }
        let holder = self.holder(id);
        if holder.shares < shares {
            return refused(VaultRefusal::InsufficientShares);
        }
        let pwd = add(holder.pwd, shares)?;
        let entry = self.slot(id)?;
        entry.shares = holder.shares.saturating_sub(shares);
        entry.pwd = pwd;
        Ok(VaultOutcome::Done)
    }

    pub fn claim(&mut self, id: u64) -> EngineResult<VaultOutcome> {
        let holder = self.holder(id);
        if holder.claim == 0 {
            return refused(VaultRefusal::NothingToClaim);
        }
        let collected = add(self.collected, holder.claim)?;
        self.slot(id)?.claim = 0;
        self.collected = collected;
        Ok(VaultOutcome::Claimed(holder.claim))
    }

    /// Changes the caps, the minimum deposit and the floor for later requests and seals.
    /// It touches no holder and neither the supply, the equity nor the ceiling.
    pub fn set_limits(
        &mut self,
        cap_total: u64,
        cap_holder: u64,
        min_dep: u64,
        floor: u64,
    ) -> VaultOutcome {
        self.cap_total = cap_total;
        self.cap_holder = cap_holder;
        self.min_dep = min_dep;
        self.floor = floor;
        VaultOutcome::Done
    }

    fn pricing(&self, equity: u64, cash: u64) -> EngineResult<Pricing> {
        let e = u128::from(equity);
        let total = u128::from(self.total);
        let pend = u128::from(self.pend_dep);
        let room = u128::from(self.share_max.saturating_sub(self.total));
        let gate = equity >= 1
            && self.floor <= equity
            && e.checked_add(pend).ok_or(EngineError::MathOverflow)? <= u128::from(self.cap_total)
            && self.total <= self.share_max
            && mul(pend, total)? <= mul(room, e)?;
        let mut sum_pwd: u128 = 0;
        for holder in self.holders() {
            sum_pwd = sum_pwd
                .checked_add(u128::from(holder.pwd))
                .ok_or(EngineError::MathOverflow)?;
        }
        let wgate = mul(sum_pwd, e)?
            .checked_div(total)
            .is_some_and(|owed| owed <= u128::from(cash));
        Ok(Pricing {
            total,
            equity: e,
            gate,
            wgate,
            cap_holder: u128::from(self.cap_holder),
        })
    }

    fn settle(price: &Pricing, holder: &VaultHolder) -> EngineResult<Settled> {
        let mint_raw = if price.gate {
            narrow(
                mul(u128::from(holder.pdep), price.total)?
                    .checked_div(price.equity)
                    .unwrap_or(0),
            )?
        } else {
            0
        };
        let after = u128::from(holder.shares)
            .checked_add(u128::from(holder.pwd))
            .and_then(|sum| sum.checked_add(u128::from(mint_raw)))
            .ok_or(EngineError::MathOverflow)?;
        let minted =
            if mint_raw >= 1 && mul(after, price.equity)? <= mul(price.cap_holder, price.total)? {
                mint_raw
            } else {
                0
            };
        let pay_raw = if price.wgate {
            narrow(
                mul(u128::from(holder.pwd), price.equity)?
                    .checked_div(price.total)
                    .unwrap_or(0),
            )?
        } else {
            0
        };
        let refund = if minted == 0 { holder.pdep } else { 0 };
        let (burned, pay) = if pay_raw >= 1 {
            (holder.pwd, pay_raw)
        } else {
            (0, 0)
        };
        let returned = holder.pwd.saturating_sub(burned);
        Ok(Settled {
            holder: VaultHolder {
                id: holder.id,
                shares: add(add(holder.shares, minted)?, returned)?,
                pdep: 0,
                pwd: 0,
                claim: add(add(holder.claim, refund)?, pay)?,
                allowed: holder.allowed,
            },
            minted,
            burned,
            refund,
            priced: holder.pdep.saturating_sub(refund),
            pay,
        })
    }

    /// Ends the epoch at the trusted `equity`, pricing every deposit and withdrawal of it
    /// once. `cash` is what the vault can release: when the epoch's withdrawals, priced
    /// together, would pay more, every withdrawal is returned unpaid. All or nothing: a
    /// `MathOverflow` leaves the vault as it was.
    pub fn seal(&mut self, equity: u64, cash: u64) -> EngineResult<VaultOutcome> {
        if self.total == 0 {
            return refused(VaultRefusal::NotBootstrapped);
        }
        let price = self.pricing(equity, cash)?;
        let mut flow = VaultSeal::default();
        for holder in self.holders() {
            let settled = Self::settle(&price, holder)?;
            flow.minted = add(flow.minted, settled.minted)?;
            flow.burned = add(flow.burned, settled.burned)?;
            flow.refunded = add(flow.refunded, settled.refund)?;
            flow.priced = add(flow.priced, settled.priced)?;
            flow.paid = add(flow.paid, settled.pay)?;
        }
        let new_equity = narrow(
            u128::from(equity)
                .checked_add(u128::from(flow.priced))
                .ok_or(EngineError::MathOverflow)?
                .saturating_sub(u128::from(flow.paid)),
        )?;
        let new_total = narrow(
            u128::from(self.total)
                .checked_add(u128::from(flow.minted))
                .ok_or(EngineError::MathOverflow)?
                .saturating_sub(u128::from(flow.burned)),
        )?;
        let epoch = add(self.epoch, 1)?;
        let refunded = add(self.refunded, flow.refunded)?;
        let priced = add(self.priced, flow.priced)?;
        let paid_out = add(self.paid_out, flow.paid)?;
        for entry in self.holders.iter_mut().take(self.holder_count) {
            let settled = Self::settle(&price, entry)?;
            *entry = settled.holder;
        }
        self.equity = new_equity;
        self.total = new_total;
        self.pend_dep = 0;
        self.epoch = epoch;
        self.refunded = refunded;
        self.priced = priced;
        self.paid_out = paid_out;
        Ok(VaultOutcome::Sealed(flow))
    }
}
