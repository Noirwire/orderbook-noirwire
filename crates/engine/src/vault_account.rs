//! The vault as the program keeps it (`docs/next-layout/04-vault.md`): the account's bytes,
//! the rules the program adds around the model of `vault.rs`, and the cash each operation
//! moves between ledger seats. Every operation fills a scratch `Vault` from the account,
//! runs the model there, checks and moves cash, and writes the account only once all of it
//! passed, so a refusal leaves the account and the ledger as they were.

use bytemuck::{Pod, Zeroable};
use core::mem::{offset_of, size_of};

use crate::error::{EngineError, EngineResult};
use crate::journal::commit_seat;
use crate::margin::{equity_of, margin_times_bps, settle_positions, MarginKind, MarketRisk, Risk};
use crate::math::{index, BPS_DENOMINATOR_SIGNED};
use crate::overflow::{wide_of, OverflowStore, Wide};
use crate::seats::{deposit, owned_seat, seat_if_open, seat_if_open_mut, take_seat, withdraw};
use crate::seats::{Asset, Env};
use crate::state::{LedgerMut, Seat, Trader, BALANCE_CAP};
use crate::vault::{
    Vault, VaultHolder, VaultMode, VaultOutcome, VaultRefusal, VaultSeal, VAULT_HOLDERS,
    VAULT_SHARE_MAX,
};

/// The length of one holder entry.
pub const VAULT_ENTRY_LEN: usize = 80;
/// The vault account's body, after the 16-byte account header.
pub const VAULT_STATE_LEN: usize = 240 + VAULT_HOLDERS * VAULT_ENTRY_LEN;
/// `VaultEntry.flags` bit 0: the owner may request deposits in allowlist mode.
pub const VAULT_ALLOWED: u32 = 1;
/// The largest `cap_total` and `cap_holder`.
pub const VAULT_CAP_MAX: u64 = 1 << 40;
/// The shortest epoch.
pub const VAULT_EPOCH_MIN: i64 = 3_600;
/// The longest epoch, and the longest impairment grace.
pub const VAULT_WINDOW_MAX: i64 = 604_800;
/// The oldest a held market's mark may be at a close, at most.
pub const VAULT_MARK_AGE_MAX: i64 = 120;
/// The most a bootstrap moves into the vault seat: ten units of a six-decimal collateral.
/// Its shares are locked for ever and no holder owns them, so it is a token amount, never
/// working capital (docs/next-layout/04-vault.md, R5).
pub const VAULT_BOOT_EQUITY_MAX: u64 = 10_000_000;
const _: () = assert!(VAULT_BOOT_EQUITY_MAX <= BALANCE_CAP);

/// `VaultState.mode`: deposit requests are refused.
pub const VAULT_MODE_CLOSED: u8 = 0;
/// `VaultState.mode`: deposit requests only from allowed owners.
pub const VAULT_MODE_ALLOWLIST: u8 = 1;
/// `VaultState.mode`: deposit requests from anyone.
pub const VAULT_MODE_OPEN: u8 = 2;

const NO_OWNER: [u8; 32] = [0; 32];
/// The model id of an owner with no entry when the table has no free one: the model
/// refuses it with `VaultTableFull` once its own checks pass.
const NO_ENTRY: u64 = u64::MAX;

/// One holder of the table, section 2.2. An entry is in use when `owner` is not zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Pod, Zeroable)]
pub struct VaultEntry {
    pub owner: [u8; 32],
    /// Free shares.
    pub shares: u64,
    /// Deposit atoms requested this epoch, held by the escrow seat.
    pub pdep: u64,
    /// Shares escrowed for withdrawal this epoch.
    pub pwd: u64,
    /// Atoms owed and not yet claimed, held by the escrow seat.
    pub claim: u64,
    /// Bit 0: allowed.
    pub flags: u32,
    pub unlock_epoch: u32,
    pub cap_override: u64,
}

impl VaultEntry {
    pub fn is_free(&self) -> bool {
        self.owner == NO_OWNER
    }

    pub fn is_allowed(&self) -> bool {
        self.flags & VAULT_ALLOWED != 0
    }

    fn holds_nothing(&self) -> bool {
        self.shares == 0 && self.pdep == 0 && self.pwd == 0 && self.claim == 0 && !self.is_allowed()
    }
}

/// The vault account's body, section 2.1, from account offset 16.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct VaultState {
    /// The seat the vault trades from, owned by the vault's address.
    pub seat: u32,
    /// The seat that holds pending deposits and unclaimed cash, owned by the vault's
    /// address. It never trades.
    pub escrow_seat: u32,
    pub mode: u8,
    pub _reserved_mode: u8,
    pub holder_count: u16,
    /// Closes so far.
    pub epoch: u32,
    /// The one key that may trade `seat`; zero means none.
    pub bot_key: [u8; 32],
    pub _reserved: [u8; 32],
    /// Share supply, `locked` included; zero until the bootstrap.
    pub total: u64,
    pub locked: u64,
    /// Equity after the last close.
    pub equity: u64,
    pub pend_dep: u64,
    pub dep_in: u64,
    pub cancelled: u64,
    pub refunded: u64,
    pub priced: u64,
    pub paid_out: u64,
    pub collected: u64,
    pub cap_total: u64,
    pub cap_holder: u64,
    pub min_dep: u64,
    pub floor: u64,
    pub share_max: u64,
    pub epoch_seconds: i64,
    /// Requests are taken before it, and the close runs at or after it.
    pub next_cutoff: i64,
    pub impair_grace: i64,
    pub mark_age: i64,
    pub capacity: u16,
    pub _reserved_tail: [u8; 6],
    pub holders: [VaultEntry; VAULT_HOLDERS],
}

const _: () = assert!(size_of::<VaultEntry>() == VAULT_ENTRY_LEN);
const _: () = assert!(size_of::<VaultState>() == VAULT_STATE_LEN);
const _: () = assert!(offset_of!(VaultState, mode) == 24 - 16);
const _: () = assert!(offset_of!(VaultState, bot_key) == 32 - 16);
const _: () = assert!(offset_of!(VaultState, total) == 96 - 16);
const _: () = assert!(offset_of!(VaultState, collected) == 168 - 16);
const _: () = assert!(offset_of!(VaultState, share_max) == 208 - 16);
const _: () = assert!(offset_of!(VaultState, epoch_seconds) == 216 - 16);
const _: () = assert!(offset_of!(VaultState, mark_age) == 240 - 16);
const _: () = assert!(offset_of!(VaultState, capacity) == 248 - 16);
const _: () = assert!(offset_of!(VaultState, holders) == 256 - 16);
const _: () = assert!(offset_of!(VaultEntry, flags) == 64);

/// The admin's settings, rule R18.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultLimits {
    pub cap_total: u64,
    pub cap_holder: u64,
    pub min_dep: u64,
    pub floor: u64,
    pub epoch_seconds: i64,
    pub impair_grace: i64,
    pub mark_age: i64,
}

impl VaultLimits {
    /// R18: `VaultOutOfBounds` unless `min_dep` and `floor` are at least 1, both caps at
    /// most `2^40`, an epoch of an hour to a week, a mark age of 1 to 120 seconds and a grace
    /// of twice the mark age to a week. A close may strike until twice the mark age after
    /// the cutoff, so a shorter grace would let any closer strike zero before a mark could
    /// be published.
    pub fn check(&self) -> EngineResult<()> {
        let ok = self.min_dep >= 1
            && self.floor >= 1
            && self.cap_total <= VAULT_CAP_MAX
            && self.cap_holder <= VAULT_CAP_MAX
            && (VAULT_EPOCH_MIN..=VAULT_WINDOW_MAX).contains(&self.epoch_seconds)
            && (1..=VAULT_MARK_AGE_MAX).contains(&self.mark_age)
            && (self.mark_age.saturating_mul(2)..=VAULT_WINDOW_MAX).contains(&self.impair_grace);
        if ok {
            Ok(())
        } else {
            Err(EngineError::VaultOutOfBounds)
        }
    }
}

/// What a close did: the model's flows and the equity it struck, before them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VaultClose {
    pub seal: VaultSeal,
    pub struck: u64,
}

/// The program error of each model refusal. A claim with nothing owed and a cancel with
/// nothing pending share one.
pub fn vault_error(why: VaultRefusal) -> EngineError {
    match why {
        VaultRefusal::NotBootstrapped => EngineError::VaultNotBootstrapped,
        VaultRefusal::AlreadyBootstrapped => EngineError::VaultAlreadyBootstrapped,
        VaultRefusal::BadBootstrap => EngineError::VaultBadBootstrap,
        VaultRefusal::Closed => EngineError::VaultClosed,
        VaultRefusal::NotAllowed => EngineError::VaultNotAllowed,
        VaultRefusal::BelowMin => EngineError::VaultBelowMin,
        VaultRefusal::CapTotal => EngineError::VaultCapTotal,
        VaultRefusal::CapHolder => EngineError::VaultCapHolder,
        VaultRefusal::NothingPending | VaultRefusal::NothingToClaim => {
            EngineError::VaultNothingPending
        }
        VaultRefusal::ZeroAmount => EngineError::ZeroAmount,
        VaultRefusal::InsufficientShares => EngineError::VaultInsufficientShares,
    }
}

fn accepted(outcome: VaultOutcome) -> EngineResult<VaultOutcome> {
    match outcome {
        VaultOutcome::Refused(why) => Err(vault_error(why)),
        other => Ok(other),
    }
}

fn mode_of(byte: u8) -> EngineResult<VaultMode> {
    match byte {
        VAULT_MODE_CLOSED => Ok(VaultMode::Closed),
        VAULT_MODE_ALLOWLIST => Ok(VaultMode::Allowlist),
        VAULT_MODE_OPEN => Ok(VaultMode::Open),
        _ => Err(EngineError::InvariantBroken),
    }
}

/// The byte `VaultState.mode` stores for `mode`.
pub fn mode_byte(mode: VaultMode) -> u8 {
    match mode {
        VaultMode::Closed => VAULT_MODE_CLOSED,
        VaultMode::Allowlist => VAULT_MODE_ALLOWLIST,
        VaultMode::Open => VAULT_MODE_OPEN,
    }
}

/// Refuses a free list that ends at its head, before the head is taken. An empty list and
/// a head that is not free are left for `take_seat` to refuse.
fn require_second_free_seat(ledger: &LedgerMut<'_>) -> EngineResult<()> {
    let Some(popped) = ledger.header.free_head.checked_sub(1) else {
        return Ok(());
    };
    let head = ledger.seats.get(index(popped)?);
    if head.is_some_and(|seat| !seat.is_open() && seat.next_free == 0) {
        return Err(EngineError::SeatTableFull);
    }
    Ok(())
}

/// The two seats of a new vault, both owned by `vault_owner`, the vault's address: the
/// trading seat first, then the escrow seat.
pub fn open_vault_seats(
    ledger: &mut LedgerMut<'_>,
    vault_owner: &[u8; 32],
) -> EngineResult<(u32, u32)> {
    if *vault_owner == NO_OWNER {
        return Err(EngineError::VaultOwnerInvalid);
    }
    require_second_free_seat(ledger)?;
    let seat = take_seat(ledger, vault_owner)?;
    let escrow = take_seat(ledger, vault_owner)?;
    Ok((seat, escrow))
}

/// R14: the first boundary strictly after `now` on the cadence of `cutoff`, with no
/// catch-up, computed in `i128`.
pub fn next_cutoff(cutoff: i64, epoch_seconds: i64, now: i64) -> EngineResult<i64> {
    let length = i128::from(epoch_seconds);
    if length <= 0 {
        return Err(EngineError::VaultOutOfBounds);
    }
    let elapsed = i128::from(now)
        .checked_sub(i128::from(cutoff))
        .ok_or(EngineError::MathOverflow)?;
    let periods = elapsed
        .checked_div_euclid(length)
        .and_then(|whole| whole.checked_add(1))
        .ok_or(EngineError::MathOverflow)?;
    let next = periods
        .checked_mul(length)
        .and_then(|span| span.checked_add(i128::from(cutoff)))
        .ok_or(EngineError::MathOverflow)?;
    i64::try_from(next).map_err(|_| EngineError::MathOverflow)
}

/// Money comes into the vault only while the exchange runs; every way out stays open.
fn require_unpaused(env: &Env<'_>) -> EngineResult<()> {
    if env.exchange_paused {
        return Err(EngineError::ExchangePaused);
    }
    Ok(())
}

/// Whether the credit of `amount` to the open seat `seat` keeps it within the balance cap,
/// checked before a debit so a cash move never fails half way.
fn require_credit_fits(seats: &[Seat], seat: u32, amount: u64) -> EngineResult<()> {
    let after = i128::from(seat_if_open(seats, seat)?.collateral)
        .checked_add(i128::from(amount))
        .ok_or(EngineError::MathOverflow)?;
    if after > i128::from(BALANCE_CAP) {
        return Err(EngineError::BalanceCapExceeded);
    }
    Ok(())
}

/// Takes `amount` from the escrow seat, which holds no position and no order, so nothing
/// but its collateral needs checking.
fn debit_escrow(seats: &mut [Seat], seat: u32, amount: u64) -> EngineResult<()> {
    let stored = seat_if_open_mut(seats, seat)?;
    let mut working = *stored;
    working.collateral = i128::from(working.collateral)
        .checked_sub(i128::from(amount))
        .filter(|left| *left >= 0)
        .and_then(|left| i64::try_from(left).ok())
        .ok_or(EngineError::InvariantBroken)?;
    commit_seat(stored, working)
}

/// The cash a seat could give up now: the amount `withdraw` would pass for it. Zero while
/// any market records a shortfall or any perp has an incident, which refuse every
/// withdrawal; otherwise its collateral, at most what its equity holds above its
/// initial margin rounded up, and never less than zero.
fn distributable(seat: &Wide, risk: &Risk<'_>, markets: &[MarketRisk]) -> EngineResult<u64> {
    let blocked = markets
        .iter()
        .any(|market| market.uncovered_shortfall > 0 || market.has_incident());
    if blocked {
        return Ok(0);
    }
    let mut working = *seat;
    settle_positions(&mut working, risk)?;
    let equity = equity_of(&working, risk)?;
    let required = margin_times_bps(&working, risk, MarginKind::Initial, None)?;
    let whole = required
        .checked_add(BPS_DENOMINATOR_SIGNED)
        .and_then(|sum| sum.checked_sub(1))
        .and_then(|sum| sum.checked_div(BPS_DENOMINATOR_SIGNED))
        .ok_or(EngineError::MathOverflow)?;
    let free = equity
        .checked_sub(whole)
        .ok_or(EngineError::MathOverflow)?
        .min(i128::from(working.seat.collateral))
        .max(0);
    u64::try_from(free).map_err(|_| EngineError::MathOverflow)
}

impl VaultState {
    /// `vault_init_v4`: the zeroed body of a new account set up with the two seats, the
    /// admin's limits (`VaultOutOfBounds`, R18), closed, and its first cutoff one epoch
    /// after `now`.
    pub fn init(&mut self, seats: (u32, u32), limits: &VaultLimits, now: i64) -> EngineResult<()> {
        limits.check()?;
        let first_cutoff = now
            .checked_add(limits.epoch_seconds)
            .ok_or(EngineError::MathOverflow)?;
        bytemuck::bytes_of_mut(self).fill(0);
        self.seat = seats.0;
        self.escrow_seat = seats.1;
        self.share_max = VAULT_SHARE_MAX;
        self.capacity = u16::try_from(VAULT_HOLDERS).map_err(|_| EngineError::MathOverflow)?;
        self.set_limits(limits)?;
        self.next_cutoff = first_cutoff;
        Ok(())
    }

    pub fn mode(&self) -> EngineResult<VaultMode> {
        mode_of(self.mode)
    }

    /// R6: closed or an allowlist, touching no holder and no cash. The open door is
    /// `VaultModeRefused`, as is any other byte: open, 64 owners could take every entry.
    pub fn set_door(&mut self, byte: u8) -> EngineResult<()> {
        match byte {
            VAULT_MODE_CLOSED | VAULT_MODE_ALLOWLIST => {
                self.mode = byte;
                Ok(())
            }
            _ => Err(EngineError::VaultModeRefused),
        }
    }

    /// The key that may trade the vault seat; zero revokes it.
    pub fn set_bot(&mut self, key: &[u8; 32]) {
        self.bot_key = *key;
    }

    /// Section 7.2: the vault seat, for a `signer` that is the bot key, which must not be
    /// zero (`VaultBotKey`). The seat is the vault's own, never one the signer names.
    pub fn trading_seat(&self, signer: &[u8; 32]) -> EngineResult<u32> {
        if self.bot_key == NO_OWNER || *signer != self.bot_key {
            return Err(EngineError::VaultBotKey);
        }
        Ok(self.seat)
    }

    /// Section 7.2: the vault seat, for a cancel signed by the bot key or by `admin`, so the
    /// admin can always pull the vault's orders (`VaultBotKey` for any other signer).
    pub fn cancelling_seat(&self, signer: &[u8; 32], admin: &[u8; 32]) -> EngineResult<u32> {
        if signer == admin {
            return Ok(self.seat);
        }
        self.trading_seat(signer)
    }

    /// R18: sets every limit, and moves no cutoff.
    pub fn set_limits(&mut self, limits: &VaultLimits) -> EngineResult<()> {
        limits.check()?;
        self.cap_total = limits.cap_total;
        self.cap_holder = limits.cap_holder;
        self.min_dep = limits.min_dep;
        self.floor = limits.floor;
        self.epoch_seconds = limits.epoch_seconds;
        self.impair_grace = limits.impair_grace;
        self.mark_age = limits.mark_age;
        Ok(())
    }

    /// R6 and R19: gives `owner` the allow bit, taking the first free entry when it has
    /// none (`VaultTableFull` when there is none), or takes the bit away, freeing an entry
    /// left with nothing. An all-zero owner is `VaultOwnerInvalid`.
    pub fn allow(&mut self, owner: &[u8; 32], allowed: bool) -> EngineResult<()> {
        if *owner == NO_OWNER {
            return Err(EngineError::VaultOwnerInvalid);
        }
        let found = match (self.find(owner), allowed) {
            (Some(at), _) => Some(at),
            (None, true) => Some(self.first_free().ok_or(EngineError::VaultTableFull)?),
            (None, false) => None,
        };
        if let Some(at) = found {
            let entry = self
                .holders
                .get_mut(at)
                .ok_or(EngineError::InvariantBroken)?;
            entry.owner = *owner;
            entry.flags = if allowed {
                entry.flags | VAULT_ALLOWED
            } else {
                entry.flags & !VAULT_ALLOWED
            };
        }
        self.free_empty();
        self.recount()
    }

    /// The entry of `owner`, if it has one.
    pub fn find(&self, owner: &[u8; 32]) -> Option<usize> {
        if *owner == NO_OWNER {
            return None;
        }
        self.holders.iter().position(|entry| entry.owner == *owner)
    }

    /// The entry of `owner`, or an empty one.
    pub fn entry(&self, owner: &[u8; 32]) -> VaultEntry {
        self.find(owner)
            .and_then(|at| self.holders.get(at))
            .copied()
            .unwrap_or_else(VaultEntry::zeroed)
    }

    fn first_free(&self) -> Option<usize> {
        self.holders.iter().position(VaultEntry::is_free)
    }

    fn id_of(&self, owner: &[u8; 32]) -> EngineResult<u64> {
        match self.find(owner).or_else(|| self.first_free()) {
            Some(at) => u64::try_from(at).map_err(|_| EngineError::MathOverflow),
            None => Ok(NO_ENTRY),
        }
    }

    fn existing_id(&self, owner: &[u8; 32]) -> EngineResult<u64> {
        match self.find(owner) {
            Some(at) => u64::try_from(at).map_err(|_| EngineError::MathOverflow),
            None => Ok(NO_ENTRY),
        }
    }

    fn free_empty(&mut self) {
        for entry in self.holders.iter_mut() {
            if !entry.is_free() && entry.holds_nothing() {
                *entry = VaultEntry::zeroed();
            }
        }
    }

    fn recount(&mut self) -> EngineResult<()> {
        let used = self.holders.iter().filter(|entry| !entry.is_free()).count();
        self.holder_count = u16::try_from(used).map_err(|_| EngineError::MathOverflow)?;
        Ok(())
    }

    /// The sum of every entry's `pwd`.
    pub fn sum_pwd(&self) -> u128 {
        self.holders.iter().fold(0u128, |sum, entry| {
            sum.saturating_add(u128::from(entry.pwd))
        })
    }

    /// The sum of every entry's `claim`.
    pub fn sum_claim(&self) -> u128 {
        self.holders.iter().fold(0u128, |sum, entry| {
            sum.saturating_add(u128::from(entry.claim))
        })
    }

    /// Fills the model with this account: the entry at index `i` is the model's holder `i`.
    fn fill_model(&self, core: &mut Vault) -> EngineResult<()> {
        if self.share_max > VAULT_SHARE_MAX {
            return Err(EngineError::VaultOutOfBounds);
        }
        core.mode = self.mode()?;
        core.total = self.total;
        core.locked = self.locked;
        core.equity = self.equity;
        core.pend_dep = self.pend_dep;
        core.cap_total = self.cap_total;
        core.cap_holder = self.cap_holder;
        core.min_dep = self.min_dep;
        core.floor = self.floor;
        core.share_max = self.share_max;
        core.epoch = u64::from(self.epoch);
        core.dep_in = self.dep_in;
        core.cancelled = self.cancelled;
        core.refunded = self.refunded;
        core.priced = self.priced;
        core.paid_out = self.paid_out;
        core.collected = self.collected;
        core.clear_holders();
        for (at, entry) in self.holders.iter().enumerate() {
            if entry.is_free() {
                continue;
            }
            core.push_holder(VaultHolder {
                id: u64::try_from(at).map_err(|_| EngineError::MathOverflow)?,
                shares: entry.shares,
                pdep: entry.pdep,
                pwd: entry.pwd,
                claim: entry.claim,
                allowed: entry.is_allowed(),
            })?;
        }
        Ok(())
    }

    /// Writes the model back. A holder the model added takes its free entry for `owner`,
    /// the one key the operation acted for.
    fn keep_model(&mut self, core: &Vault, owner: &[u8; 32]) -> EngineResult<()> {
        let epoch = u32::try_from(core.epoch).map_err(|_| EngineError::MathOverflow)?;
        for holder in core.holders() {
            let at = usize::try_from(holder.id).map_err(|_| EngineError::VaultTableFull)?;
            let entry = self
                .holders
                .get_mut(at)
                .ok_or(EngineError::VaultTableFull)?;
            if entry.is_free() {
                if *owner == NO_OWNER {
                    return Err(EngineError::InvariantBroken);
                }
                entry.owner = *owner;
            }
            entry.shares = holder.shares;
            entry.pdep = holder.pdep;
            entry.pwd = holder.pwd;
            entry.claim = holder.claim;
            entry.flags = if holder.allowed {
                entry.flags | VAULT_ALLOWED
            } else {
                entry.flags & !VAULT_ALLOWED
            };
        }
        self.mode = mode_byte(core.mode);
        self.total = core.total;
        self.locked = core.locked;
        self.equity = core.equity;
        self.pend_dep = core.pend_dep;
        self.epoch = epoch;
        self.dep_in = core.dep_in;
        self.cancelled = core.cancelled;
        self.refunded = core.refunded;
        self.priced = core.priced;
        self.paid_out = core.paid_out;
        self.collected = core.collected;
        self.free_empty();
        self.recount()
    }

    /// Refuses either of the vault's seats where a trader's seat is named.
    pub fn refuse_vault_seat(&self, seat: u32) -> EngineResult<()> {
        if seat == self.seat || seat == self.escrow_seat {
            return Err(EngineError::VaultSeat);
        }
        Ok(())
    }

    /// Both seats of the vault are open and owned by the vault's address, so no cash ever
    /// moves to a seat index another owner has since taken (`VaultSeat`).
    fn require_own_seats(&self, seats: &[Seat], vault_owner: &[u8; 32]) -> EngineResult<()> {
        for seat in [self.seat, self.escrow_seat] {
            let owned = seat_if_open(seats, seat).is_ok_and(|stored| stored.owner == *vault_owner);
            if !owned {
                return Err(EngineError::VaultSeat);
            }
        }
        Ok(())
    }

    /// R13: a request, a cancel and a withdrawal request are taken only before the cutoff.
    fn require_window(&self, now: i64) -> EngineResult<()> {
        if now >= self.next_cutoff {
            return Err(EngineError::VaultCutoff);
        }
        Ok(())
    }

    /// Moves `amount` of collateral out of `from`, through every check of a withdrawal
    /// (the debit check of `docs/next-layout/04-vault.md`, section 0), into the open seat
    /// `to`. The credit is checked first, so the move is whole or nothing.
    fn move_cash(
        ledger: &mut LedgerMut<'_>,
        overflow: Option<&mut OverflowStore<'_>>,
        env: &Env<'_>,
        from: Trader<'_>,
        to: u32,
        amount: u64,
    ) -> EngineResult<()> {
        require_credit_fits(ledger.seats, to, amount)?;
        withdraw(ledger, overflow, env, from, Asset::Collateral, amount)?;
        deposit(ledger, to, Asset::Collateral, amount)
    }

    /// R5 and R12: the once-only bootstrap, refused while the exchange is paused. `boot_equity`
    /// atoms move from the funder's seat, through the debit check, to the vault seat; the
    /// vault's supply and its locked minimum become `boot_locked` shares that no holder owns,
    /// for ever. `VaultOutOfBounds` when the equity is above `VAULT_BOOT_EQUITY_MAX` or a
    /// share would be priced above an atom (`boot_locked` below `boot_equity`), so a later
    /// deposit never loses most of a share to rounding.
    #[allow(clippy::too_many_arguments)]
    pub fn bootstrap(
        &mut self,
        core: &mut Vault,
        ledger: &mut LedgerMut<'_>,
        overflow: Option<&mut OverflowStore<'_>>,
        env: &Env<'_>,
        vault_owner: &[u8; 32],
        funder: Trader<'_>,
        boot_equity: u64,
        boot_locked: u64,
    ) -> EngineResult<()> {
        require_unpaused(env)?;
        self.require_own_seats(ledger.seats, vault_owner)?;
        self.refuse_vault_seat(funder.seat)?;
        owned_seat(ledger.seats, funder)?;
        self.fill_model(core)?;
        accepted(core.bootstrap(boot_equity, boot_locked))?;
        if boot_equity > VAULT_BOOT_EQUITY_MAX || boot_locked < boot_equity {
            return Err(EngineError::VaultOutOfBounds);
        }
        Self::move_cash(ledger, overflow, env, funder, self.seat, boot_equity)?;
        self.keep_model(core, &NO_OWNER)
    }

    /// Section 5.1: a deposit request by the owner of `requester`. In order: the exchange not
    /// paused, the request window (`VaultCutoff`), the vault's own seats, the requester's
    /// seat (open, its own,
    /// neither vault seat), the model's checks of R1, a table entry (`VaultTableFull`), at
    /// least one atom left on the seat (`VaultSeatWouldEmpty`, R20), then the debit check
    /// and the move of `amount` to the escrow seat.
    #[allow(clippy::too_many_arguments)]
    pub fn request_deposit(
        &mut self,
        core: &mut Vault,
        ledger: &mut LedgerMut<'_>,
        overflow: Option<&mut OverflowStore<'_>>,
        env: &Env<'_>,
        vault_owner: &[u8; 32],
        requester: Trader<'_>,
        amount: u64,
    ) -> EngineResult<()> {
        require_unpaused(env)?;
        self.require_window(env.now)?;
        self.require_own_seats(ledger.seats, vault_owner)?;
        self.refuse_vault_seat(requester.seat)?;
        let collateral = owned_seat(ledger.seats, requester)?.collateral;
        self.fill_model(core)?;
        accepted(core.request_deposit(self.id_of(requester.owner)?, amount)?)?;
        if i128::from(collateral) <= i128::from(amount) {
            return Err(EngineError::VaultSeatWouldEmpty);
        }
        Self::move_cash(ledger, overflow, env, requester, self.escrow_seat, amount)?;
        self.keep_model(core, requester.owner)
    }

    /// R2: the owner's pending deposit becomes its claim; no cash moves.
    pub fn cancel_deposit(
        &mut self,
        core: &mut Vault,
        owner: &[u8; 32],
        now: i64,
    ) -> EngineResult<()> {
        self.require_window(now)?;
        self.fill_model(core)?;
        accepted(core.cancel_deposit(self.existing_id(owner)?)?)?;
        self.keep_model(core, owner)
    }

    /// R3: `shares` of the owner's free shares wait for the close; no cash moves.
    pub fn request_withdraw(
        &mut self,
        core: &mut Vault,
        owner: &[u8; 32],
        shares: u64,
        now: i64,
    ) -> EngineResult<()> {
        self.require_window(now)?;
        self.fill_model(core)?;
        accepted(core.request_withdraw(self.existing_id(owner)?, shares)?)?;
        self.keep_model(core, owner)
    }

    /// R4 and section 5.2: everything owed to the owner of `claimant` moves from the escrow
    /// seat to `claimant`, which must be open, its own and neither vault seat. Never
    /// refused by the window, the mode or a gate. Returns the amount.
    pub fn claim(
        &mut self,
        core: &mut Vault,
        ledger: &mut LedgerMut<'_>,
        vault_owner: &[u8; 32],
        claimant: Trader<'_>,
    ) -> EngineResult<u64> {
        self.require_own_seats(ledger.seats, vault_owner)?;
        self.refuse_vault_seat(claimant.seat)?;
        owned_seat(ledger.seats, claimant)?;
        self.fill_model(core)?;
        let VaultOutcome::Claimed(amount) =
            accepted(core.claim(self.existing_id(claimant.owner)?)?)?
        else {
            return Err(EngineError::InvariantBroken);
        };
        require_credit_fits(ledger.seats, claimant.seat, amount)?;
        debit_escrow(ledger.seats, self.escrow_seat, amount)?;
        deposit(ledger, claimant.seat, Asset::Collateral, amount)?;
        self.keep_model(core, claimant.owner)?;
        Ok(amount)
    }

    /// Section 6.1, steps 2 and 3: the vault seat's equity and the cash it could give up,
    /// or `None` when a market the seat holds anything on has no mark the close may use:
    /// usable, no older than `mark_age`, published at or after the cutoff and no later than
    /// `mark_age` after it, so a late closer cannot pick a mark from long after the cutoff.
    fn strike(
        &self,
        seats: &[Seat],
        overflow: Option<&OverflowStore<'_>>,
        env: &Env<'_>,
    ) -> EngineResult<Option<(u64, u64)>> {
        let stored = seats
            .get(index(self.seat)?)
            .ok_or(EngineError::SeatOutOfRange)?;
        let wide = wide_of(self.seat, stored, overflow)?;
        let risk = Risk::new(env.markets);
        let oldest = env
            .now
            .checked_sub(self.mark_age)
            .ok_or(EngineError::MathOverflow)?
            .max(self.next_cutoff);
        let latest = self
            .next_cutoff
            .checked_add(self.mark_age)
            .ok_or(EngineError::MathOverflow)?;
        for (market, slot) in wide.positions() {
            let holds = slot.base != 0 || slot.open_bid_lots != 0 || slot.open_ask_lots != 0;
            if !holds {
                continue;
            }
            let usable = risk.priced(market).is_ok_and(|priced| {
                priced.usable_mark(env.now).is_some()
                    && (oldest..=latest).contains(&priced.publish_time)
            });
            if !usable {
                return Ok(None);
            }
        }
        let equity = equity_of(&wide, &risk)?.max(0);
        let struck = u64::try_from(equity)
            .ok()
            .filter(|struck| *struck <= BALANCE_CAP)
            .ok_or(EngineError::VaultOutOfBounds)?;
        Ok(Some((struck, distributable(&wide, &risk, env.markets)?)))
    }

    /// Section 6: the close, by anyone at or after the cutoff (`VaultCutoff` before). An
    /// empty close strikes the stored equity and reads no mark (R15). Otherwise the vault
    /// seat is struck; when it cannot be, the close waits for `impair_grace` after the
    /// cutoff (`StalePrice`) and then strikes zero (R16). Every entry is settled at the one
    /// price, the net of the deposits priced and the withdrawals paid moves once between
    /// the escrow seat and the vault seat, and the next cutoff follows R14.
    pub fn close_epoch(
        &mut self,
        core: &mut Vault,
        ledger: &mut LedgerMut<'_>,
        overflow: Option<&mut OverflowStore<'_>>,
        env: &Env<'_>,
        vault_owner: &[u8; 32],
    ) -> EngineResult<VaultClose> {
        if self.total == 0 {
            return Err(EngineError::VaultNotBootstrapped);
        }
        if env.now < self.next_cutoff {
            return Err(EngineError::VaultCutoff);
        }
        self.require_own_seats(ledger.seats, vault_owner)?;
        let empty = self.pend_dep == 0 && self.sum_pwd() == 0;
        let (struck, cash) = if empty {
            (self.equity, 0)
        } else {
            match self.strike(ledger.seats, overflow.as_deref(), env)? {
                Some(struck) => struck,
                None => {
                    let grace_ends = self
                        .next_cutoff
                        .checked_add(self.impair_grace)
                        .ok_or(EngineError::MathOverflow)?;
                    if env.now < grace_ends {
                        return Err(EngineError::StalePrice);
                    }
                    (0, 0)
                }
            }
        };
        self.fill_model(core)?;
        let VaultOutcome::Sealed(seal) = accepted(core.seal(struck, cash)?)? else {
            return Err(EngineError::InvariantBroken);
        };
        let cutoff = next_cutoff(self.next_cutoff, self.epoch_seconds, env.now)?;
        if seal.priced > seal.paid {
            let net = seal
                .priced
                .checked_sub(seal.paid)
                .ok_or(EngineError::MathOverflow)?;
            require_credit_fits(ledger.seats, self.seat, net)?;
            debit_escrow(ledger.seats, self.escrow_seat, net)?;
            deposit(ledger, self.seat, Asset::Collateral, net)?;
        } else if seal.paid > seal.priced {
            let net = seal
                .paid
                .checked_sub(seal.priced)
                .ok_or(EngineError::MathOverflow)?;
            let vault = Trader {
                seat: self.seat,
                owner: vault_owner,
            };
            Self::move_cash(ledger, overflow, env, vault, self.escrow_seat, net)?;
        }
        self.keep_model(core, &NO_OWNER)?;
        self.next_cutoff = cutoff;
        Ok(VaultClose { seal, struck })
    }
}
