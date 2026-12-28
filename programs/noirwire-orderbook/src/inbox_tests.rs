//! The deposit inbox on Solana, the rollup cursor that credits it, the custody meter's
//! sweep and the order gate on slot claims, as the program runs them: who may call each
//! instruction, every account it checks, and that a refused call leaves every account as
//! it was. The in-process runtime holds no clock, so a call that reads one is driven
//! through the function its handler hands the time to.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use noirwire_orderbook_engine::{
    principal_of, take_seat, Cursor, Inbox, InboxView, Meter, INBOX_CAPACITY, INBOX_LEN,
    MAX_CUSTODY_CAP,
};

use crate::custody::{associated_token_address, TOKEN_PROGRAM_ID};
use crate::errors::OrderbookError;
use crate::growth_tests::{
    account, at, bytes_of, exchange_account, ledger_of, live_exchange, refused_with, run, signer,
    write,
};
use crate::instructions::v4_inbox::{
    credit_records, deposit_authority, inbox_code, record_deposit, skip_record, BaseDeposit,
    CursorData, InboxCreditV4, InboxSkipV4, INBOX_SEED, INBOX_TAG,
};
use crate::instructions::v4_reconcile::{book_outflow, coverage};
use crate::loader::active::{load_ledger, load_ledger_mut};
use crate::loader::{load, load_mut, Scope};
use crate::pool::{sidecar_len, SidecarData, SIDECAR_SEED};
use crate::state::{
    Exchange, RollupAccount, TokenInfo, ViewData, CUSTODY_SEED, LAYOUT_V4, MIN_SEATS, NO_SEAT,
    TOKENS, VIEW_SEED,
};
use crate::trigger_tests::{global, stamped};
use crate::v4::{
    with_prerequisites, Root4Data, CORE4, INBOX_CREDIT, NEW_CLAIMS, PROFIT_WAIT, RISK_SEED,
};

type Outcome = core::result::Result<(), ProgramError>;

const MIN_DEPOSIT: u64 = 10;
const SEAT_MINIMUM: u64 = 100;

fn leak(info: AccountInfo<'static>) -> &'static AccountInfo<'static> {
    Box::leak(Box::new(info))
}

/// An initialized SPL token account at `key` of `mint`, owned by `owner`, holding `amount`.
fn token(key: Pubkey, mint: &Pubkey, owner: &Pubkey, amount: u64) -> AccountInfo<'static> {
    let info = account(key, TOKEN_PROGRAM_ID, 165, false, true);
    write(&info, 0, mint.as_ref());
    write(&info, 32, owner.as_ref());
    write(&info, 64, &amount.to_le_bytes());
    write(&info, 108, &[1]);
    info
}

/// `owner`'s associated token account of `mint`.
fn holding(owner: &Pubkey, mint: &Pubkey, amount: u64) -> AccountInfo<'static> {
    token(associated_token_address(owner, mint), mint, owner, amount)
}

fn vault(mint: &Pubkey) -> AccountInfo<'static> {
    holding(&deposit_authority().0, mint, 1_000_000)
}

fn token_program() -> AccountInfo<'static> {
    account(TOKEN_PROGRAM_ID, Pubkey::default(), 0, false, false)
}

/// `info` with a delegate set, who could move what it holds.
fn delegated(info: AccountInfo<'static>) -> AccountInfo<'static> {
    write(&info, 72, &1u32.to_le_bytes());
    write(&info, 76, Pubkey::new_unique().as_ref());
    info
}

/// `info` with a close authority set, who may only close it once it is empty.
fn closable_by_another(info: AccountInfo<'static>) -> AccountInfo<'static> {
    write(&info, 129, &1u32.to_le_bytes());
    write(&info, 133, Pubkey::new_unique().as_ref());
    info
}

fn frozen(info: AccountInfo<'static>) -> AccountInfo<'static> {
    write(&info, 108, &[2]);
    info
}

/// The inbox at its seed's address as `init_inbox` leaves it, opened when `open`.
fn inbox_of(
    admin: &Pubkey,
    sweep_owner: &Pubkey,
    mint: &Pubkey,
    open: bool,
) -> AccountInfo<'static> {
    let info = stamped(INBOX_TAG, INBOX_SEED, &[], 0, INBOX_LEN);
    {
        let mut data = info.try_borrow_mut_data().unwrap();
        data[11] = 1;
        data[96..128].copy_from_slice(admin.as_ref());
        data[128..160].copy_from_slice(sweep_owner.as_ref());
        data[160..192].copy_from_slice(mint.as_ref());
        let mut inbox = Inbox::init(&mut data, MIN_DEPOSIT).unwrap();
        inbox.configure(open, MIN_DEPOSIT).unwrap();
    }
    info
}

fn inbox_state(info: &AccountInfo) -> (u64, u64, u64, u64, u64, u64) {
    let bytes = bytes_of(info);
    let view = InboxView::new(&bytes).unwrap();
    (
        view.next_seq(),
        view.credit_ack(),
        view.deposited_total(),
        view.credited_total(),
        view.swept_total(),
        view.refunded_total(),
    )
}

/// The base chain's side: an inbox, its admin, its mint and its fixed sweep owner.
struct Base {
    admin: Pubkey,
    mint: Pubkey,
    sweep_owner: Pubkey,
    inbox: AccountInfo<'static>,
}

impl Base {
    fn new(open: bool) -> Base {
        let admin = Pubkey::new_unique();
        let mint = Pubkey::new_unique();
        let sweep_owner = Pubkey::new_unique();
        let inbox = inbox_of(&admin, &sweep_owner, &mint, open);
        Base {
            admin,
            mint,
            sweep_owner,
            inbox,
        }
    }

    /// The admin marks the records after the last acknowledgment with `marks`, in order:
    /// 1 bound for credit, 2 refundable.
    fn mark(&self, marks: &[u8]) -> Outcome {
        let from = inbox_state(&self.inbox).1;
        let mut packed = vec![0u8; marks.len().div_ceil(4)];
        for (at, mark) in marks.iter().enumerate() {
            packed[at / 4] |= mark << ((at % 4) * 2);
        }
        self.admin_call(self.admin, ack(from + marks.len() as u64, packed))
    }

    fn deposit_with(
        &self,
        depositor: Pubkey,
        vault: AccountInfo<'static>,
        from: AccountInfo<'static>,
        program: AccountInfo<'static>,
        amount: u64,
    ) -> Outcome {
        let accounts = BaseDeposit {
            depositor: Signer::try_from(leak(signer(depositor))).unwrap(),
            inbox: UncheckedAccount::try_from(leak(self.inbox.clone())),
            vault: UncheckedAccount::try_from(leak(vault)),
            from: UncheckedAccount::try_from(leak(from)),
            token_program: UncheckedAccount::try_from(leak(program)),
        };
        record_deposit(&accounts, amount, 1_000).map_err(ProgramError::from)
    }

    /// A deposit from `depositor`'s own associated token account into the vault.
    fn deposit(&self, depositor: Pubkey, amount: u64) -> Outcome {
        self.deposit_with(
            depositor,
            vault(&self.mint),
            holding(&depositor, &self.mint, amount),
            token_program(),
            amount,
        )
    }

    fn admin_call(&self, signer_key: Pubkey, data: Vec<u8>) -> Outcome {
        run(vec![signer(signer_key), self.inbox.clone()], data)
    }

    fn pay_accounts(&self, destination: AccountInfo<'static>) -> Vec<AccountInfo<'static>> {
        vec![
            self.inbox.clone(),
            vault(&self.mint),
            at(deposit_authority().0),
            destination,
            token_program(),
        ]
    }

    fn sweep(&self, admin: Pubkey, destination: AccountInfo<'static>, upto_seq: u64) -> Outcome {
        let mut accounts = vec![signer(admin)];
        accounts.extend(self.pay_accounts(destination));
        run(accounts, crate::instruction::SweepInbox { upto_seq }.data())
    }

    fn refund(&self, destination: AccountInfo<'static>, seq: u64) -> Outcome {
        run(
            self.pay_accounts(destination),
            crate::instruction::RefundDeposit { seq }.data(),
        )
    }

    /// A token account of the mint that the sweep owner holds, not its associated one.
    fn sweep_account(&self) -> AccountInfo<'static> {
        token(Pubkey::new_unique(), &self.mint, &self.sweep_owner, 0)
    }
}

fn configure(open: bool, min_deposit: u64) -> Vec<u8> {
    crate::instruction::ConfigureInbox { open, min_deposit }.data()
}

fn ack(to_seq: u64, dispositions: Vec<u8>) -> Vec<u8> {
    crate::instruction::AckInbox {
        to_seq,
        dispositions,
    }
    .data()
}

#[test]
fn the_inbox_refusals_keep_their_numbers() {
    let numbered = [
        (OrderbookError::ScanRange, 6_265),
        (OrderbookError::SweepPending, 6_266),
        (OrderbookError::ApplyOutOfOrder, 6_267),
        (OrderbookError::InboxClosed, 6_268),
        (OrderbookError::DepositTooSmall, 6_269),
        (OrderbookError::InboxFull, 6_270),
        (OrderbookError::InboxWrongAccount, 6_271),
        (OrderbookError::AckRange, 6_272),
        (OrderbookError::DispositionInvalid, 6_273),
        (OrderbookError::SweepRange, 6_274),
        (OrderbookError::RefundNotDue, 6_275),
        (OrderbookError::InboxGap, 6_276),
        (OrderbookError::InboxViewMismatch, 6_277),
        (OrderbookError::SweepMismatch, 6_278),
        (OrderbookError::InboxModeInvalid, 6_279),
        (OrderbookError::InboxNotStuck, 6_303),
    ];
    for (error, number) in numbered {
        assert_eq!(u32::from(error), number, "{number}");
    }
    use noirwire_orderbook_engine::InboxRefusal;
    assert_eq!(
        u32::from(inbox_code(InboxRefusal::NotStuck)),
        u32::from(OrderbookError::InboxNotStuck)
    );
    assert_eq!(
        u32::from(inbox_code(InboxRefusal::Corrupt)),
        u32::from(OrderbookError::InboxWrongAccount)
    );
    assert_eq!(
        u32::from(inbox_code(InboxRefusal::CallSize)),
        u32::from(OrderbookError::MalformedRemainingAccounts)
    );
}

#[test]
fn only_the_inbox_admin_configures_it_and_a_refused_change_writes_nothing() {
    let base = Base::new(false);
    let before = bytes_of(&base.inbox);
    assert_eq!(
        base.admin_call(Pubkey::new_unique(), configure(true, 25)),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        base.admin_call(base.admin, configure(true, 0)),
        refused_with(OrderbookError::DepositTooSmall)
    );
    assert_eq!(bytes_of(&base.inbox), before);
    base.admin_call(base.admin, configure(true, 25)).unwrap();
    let bytes = bytes_of(&base.inbox);
    let view = InboxView::new(&bytes).unwrap();
    assert!(view.is_open());
    assert_eq!(view.min_deposit(), 25);
    assert_eq!(inbox_state(&base.inbox), (1, 0, 0, 0, 0, 0));
}

#[test]
fn an_account_that_is_not_the_inbox_is_the_wrong_account() {
    let base = Base::new(false);
    let bytes = bytes_of(&base.inbox);
    let copy = |key: Pubkey, owner: Pubkey, len: usize, edit: &dyn Fn(&mut Vec<u8>)| {
        let mut data = bytes.clone();
        data.resize(len, 0);
        edit(&mut data);
        let info = account(key, owner, len, false, true);
        write(&info, 0, &data);
        info
    };
    let key = *base.inbox.key;
    let same = |_: &mut Vec<u8>| {};
    let fakes = [
        (
            "owned by another program",
            copy(key, Pubkey::new_unique(), INBOX_LEN, &same),
        ),
        (
            "at another address",
            copy(Pubkey::new_unique(), crate::ID, INBOX_LEN, &same),
        ),
        (
            "of another kind",
            copy(key, crate::ID, INBOX_LEN, &|d: &mut Vec<u8>| {
                d[..8].copy_from_slice(b"nwother_")
            }),
        ),
        (
            "not ready",
            copy(key, crate::ID, INBOX_LEN, &|d: &mut Vec<u8>| d[8] = 0),
        ),
        (
            "of schema 0",
            copy(key, crate::ID, INBOX_LEN, &|d: &mut Vec<u8>| d[11] = 0),
        ),
        (
            "of another length",
            copy(key, crate::ID, INBOX_LEN + 8, &same),
        ),
    ];
    for (what, fake) in fakes {
        assert_eq!(
            run(vec![signer(base.admin), fake], configure(true, 25)),
            refused_with(OrderbookError::InboxWrongAccount),
            "{what}"
        );
    }
}

#[test]
fn a_deposit_is_recorded_for_its_signer_and_counted_once() {
    let base = Base::new(true);
    let depositor = Pubkey::new_unique();
    base.deposit(depositor, 500).unwrap();
    let bytes = bytes_of(&base.inbox);
    let view = InboxView::new(&bytes).unwrap();
    let record = view.record(1).unwrap();
    assert_eq!(record.depositor, depositor.to_bytes());
    assert_eq!(record.amount, 500);
    assert_eq!(record.time, 1_000);
    assert_eq!(inbox_state(&base.inbox), (2, 0, 500, 0, 0, 0));
}

#[test]
fn a_closed_inbox_a_small_amount_and_a_full_ring_are_refused_in_that_order_and_write_nothing() {
    let closed = Base::new(false);
    let before = bytes_of(&closed.inbox);
    assert_eq!(
        closed.deposit(Pubkey::new_unique(), 1),
        refused_with(OrderbookError::InboxClosed)
    );
    assert_eq!(bytes_of(&closed.inbox), before);

    let base = Base::new(true);
    let before = bytes_of(&base.inbox);
    assert_eq!(
        base.deposit(Pubkey::new_unique(), MIN_DEPOSIT - 1),
        refused_with(OrderbookError::DepositTooSmall)
    );
    assert_eq!(bytes_of(&base.inbox), before);
    for _ in 0..INBOX_CAPACITY {
        base.deposit(Pubkey::new_unique(), MIN_DEPOSIT).unwrap();
    }
    let full = bytes_of(&base.inbox);
    assert_eq!(
        base.deposit(Pubkey::new_unique(), MIN_DEPOSIT - 1),
        refused_with(OrderbookError::DepositTooSmall)
    );
    assert_eq!(
        base.deposit(Pubkey::new_unique(), MIN_DEPOSIT),
        refused_with(OrderbookError::InboxFull)
    );
    assert_eq!(bytes_of(&base.inbox), full);
}

#[test]
fn a_deposit_from_another_owners_account_or_into_another_vault_is_the_wrong_account() {
    let base = Base::new(true);
    let depositor = Pubkey::new_unique();
    let other = Pubkey::new_unique();
    let other_mint = Pubkey::new_unique();
    let before = bytes_of(&base.inbox);
    let attempts = [
        (
            "from another owner's account",
            vault(&base.mint),
            holding(&other, &base.mint, 500),
            token_program(),
        ),
        (
            "from the depositor's account that is not its associated one",
            vault(&base.mint),
            token(Pubkey::new_unique(), &base.mint, &depositor, 500),
            token_program(),
        ),
        (
            "from an account of another mint",
            vault(&base.mint),
            holding(&depositor, &other_mint, 500),
            token_program(),
        ),
        (
            "from an account holding less",
            vault(&base.mint),
            holding(&depositor, &base.mint, 499),
            token_program(),
        ),
        (
            "into the depositor's own account",
            holding(&depositor, &base.mint, 0),
            holding(&depositor, &base.mint, 500),
            token_program(),
        ),
        (
            "into the vault of another mint",
            vault(&other_mint),
            holding(&depositor, &base.mint, 500),
            token_program(),
        ),
        (
            "through another token program",
            vault(&base.mint),
            holding(&depositor, &base.mint, 500),
            account(Pubkey::new_unique(), Pubkey::default(), 0, false, false),
        ),
    ];
    for (what, vault, from, program) in attempts {
        assert_eq!(
            base.deposit_with(depositor, vault, from, program, 500),
            refused_with(OrderbookError::InboxWrongAccount),
            "{what}"
        );
        assert_eq!(bytes_of(&base.inbox), before, "{what}");
    }
}

/// An inbox with two deposits of 300 and 200, the first acknowledged as credited and
/// the second as parked.
fn acknowledged() -> (Base, Pubkey, Pubkey) {
    let base = Base::new(true);
    let (credited, parked) = (Pubkey::new_unique(), Pubkey::new_unique());
    base.deposit(credited, 300).unwrap();
    base.deposit(parked, 200).unwrap();
    base.admin_call(base.admin, ack(2, vec![0b1001])).unwrap();
    (base, credited, parked)
}

#[test]
fn an_acknowledgment_is_the_admins_alone_and_a_repeat_changes_nothing() {
    let base = Base::new(true);
    base.deposit(Pubkey::new_unique(), 300).unwrap();
    base.deposit(Pubkey::new_unique(), 200).unwrap();
    assert_eq!(
        base.admin_call(Pubkey::new_unique(), ack(2, vec![0b1001])),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        base.admin_call(base.admin, ack(3, vec![0b1001])),
        refused_with(OrderbookError::AckRange)
    );
    assert_eq!(
        base.admin_call(base.admin, ack(2, vec![0b1101])),
        refused_with(OrderbookError::DispositionInvalid)
    );
    base.admin_call(base.admin, ack(2, vec![0b1001])).unwrap();
    let after = bytes_of(&base.inbox);
    assert_eq!(inbox_state(&base.inbox), (3, 2, 500, 300, 0, 0));
    assert_eq!(
        base.admin_call(base.admin, ack(2, vec![0b1001])),
        refused_with(OrderbookError::AckRange)
    );
    assert_eq!(bytes_of(&base.inbox), after);
}

#[test]
fn a_sweep_pays_only_records_bound_for_credit_to_an_account_of_the_sweep_owner_once() {
    let (base, credited, _) = acknowledged();
    let before = bytes_of(&base.inbox);
    assert_eq!(
        base.sweep(Pubkey::new_unique(), base.sweep_account(), 2),
        refused_with(OrderbookError::NotAdmin)
    );
    let elsewhere = [
        ("another owner's account", holding(&credited, &base.mint, 0)),
        (
            "the sweep owner's account with a delegate",
            delegated(base.sweep_account()),
        ),
        (
            "the sweep owner's account of another mint",
            holding(&base.sweep_owner, &Pubkey::new_unique(), 0),
        ),
        (
            "the sweep owner's frozen account",
            frozen(base.sweep_account()),
        ),
    ];
    for (what, destination) in elsewhere {
        assert_eq!(
            base.sweep(base.admin, destination, 2),
            refused_with(OrderbookError::InboxWrongAccount),
            "{what}"
        );
    }
    assert_eq!(
        base.sweep(base.admin, base.sweep_account(), 3),
        refused_with(OrderbookError::SweepRange)
    );
    let mut wrong_vault = vec![signer(base.admin)];
    wrong_vault.extend(base.pay_accounts(base.sweep_account()));
    wrong_vault[2] = holding(&Pubkey::new_unique(), &base.mint, 1_000);
    assert_eq!(
        run(
            wrong_vault,
            crate::instruction::SweepInbox { upto_seq: 2 }.data()
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    assert_eq!(bytes_of(&base.inbox), before);
    base.sweep(base.admin, base.sweep_account(), 2).unwrap();
    assert_eq!(inbox_state(&base.inbox).4, 300);
    let swept = bytes_of(&base.inbox);
    assert_eq!(
        base.sweep(base.admin, base.sweep_account(), 2),
        refused_with(OrderbookError::SweepRange)
    );
    assert_eq!(bytes_of(&base.inbox), swept);

    base.deposit(Pubkey::new_unique(), 50).unwrap();
    base.mark(&[1]).unwrap();
    base.sweep(
        base.admin,
        closable_by_another(holding(&base.sweep_owner, &base.mint, 0)),
        3,
    )
    .unwrap();
    assert_eq!(inbox_state(&base.inbox).4, 350);
}

#[test]
fn a_refundable_record_is_refunded_once_to_any_account_its_depositor_holds_with_no_delegate() {
    let (base, credited, parked) = acknowledged();
    let before = bytes_of(&base.inbox);
    assert_eq!(
        base.refund(holding(&credited, &base.mint, 0), 1),
        refused_with(OrderbookError::RefundNotDue)
    );
    let elsewhere = [
        (
            "another owner's account",
            holding(&Pubkey::new_unique(), &base.mint, 0),
        ),
        (
            "the depositor's account with a delegate",
            delegated(token(Pubkey::new_unique(), &base.mint, &parked, 0)),
        ),
        (
            "the depositor's account of another mint",
            holding(&parked, &Pubkey::new_unique(), 0),
        ),
        (
            "the depositor's frozen account",
            frozen(holding(&parked, &base.mint, 0)),
        ),
        (
            "an account the token program does not own",
            account(Pubkey::new_unique(), Pubkey::new_unique(), 165, false, true),
        ),
    ];
    for (what, destination) in elsewhere {
        assert_eq!(
            base.refund(destination, 2),
            refused_with(OrderbookError::InboxWrongAccount),
            "{what}"
        );
    }
    assert_eq!(bytes_of(&base.inbox), before);
    let own = closable_by_another(token(Pubkey::new_unique(), &base.mint, &parked, 0));
    base.refund(own, 2).unwrap();
    assert_eq!(inbox_state(&base.inbox).5, 200);
    let refunded = bytes_of(&base.inbox);
    assert_eq!(
        base.refund(holding(&parked, &base.mint, 0), 2),
        refused_with(OrderbookError::RefundNotDue)
    );
    assert_eq!(bytes_of(&base.inbox), refunded);
}

/// The upgradeable loader's program account for this program and its program data,
/// whose upgrade authority is `authority`.
fn deployed_by(authority: &Pubkey) -> (AccountInfo<'static>, AccountInfo<'static>) {
    use anchor_lang::solana_program::bpf_loader_upgradeable;
    let data_key = Pubkey::new_unique();
    let mut program_bytes = 2u32.to_le_bytes().to_vec();
    program_bytes.extend_from_slice(data_key.as_ref());
    let program = AccountInfo::new(
        leak_key(crate::ID),
        false,
        false,
        Box::leak(Box::new(1u64)),
        Box::leak(program_bytes.into_boxed_slice()),
        leak_key(bpf_loader_upgradeable::ID),
        true,
    );
    let mut data_bytes = 3u32.to_le_bytes().to_vec();
    data_bytes.extend_from_slice(&0u64.to_le_bytes());
    data_bytes.push(1);
    data_bytes.extend_from_slice(authority.as_ref());
    let program_data = account(
        data_key,
        bpf_loader_upgradeable::ID,
        data_bytes.len(),
        false,
        false,
    );
    write(&program_data, 0, &data_bytes);
    (program, program_data)
}

fn leak_key(key: Pubkey) -> &'static Pubkey {
    Box::leak(Box::new(key))
}

fn system_program() -> AccountInfo<'static> {
    AccountInfo::new(
        leak_key(anchor_lang::system_program::ID),
        false,
        false,
        Box::leak(Box::new(1u64)),
        Box::leak(Vec::new().into_boxed_slice()),
        leak_key(Pubkey::default()),
        true,
    )
}

#[test]
fn only_the_upgrade_authority_creates_the_inbox_and_its_accounts_are_checked_first() {
    let authority = Pubkey::new_unique();
    let sweep_to = Pubkey::new_unique();
    let mint_account = account(Pubkey::new_unique(), TOKEN_PROGRAM_ID, 82, false, false);
    write(&mint_account, 45, &[1]);
    let mint = *mint_account.key;
    let inbox_key = Pubkey::find_program_address(&[INBOX_SEED], &crate::ID).0;
    let init = |signer_key: Pubkey,
                inbox: AccountInfo<'static>,
                vault: AccountInfo<'static>,
                destination: AccountInfo<'static>,
                argument: Pubkey,
                min_deposit: u64| {
        let (program, program_data) = deployed_by(&authority);
        let mut payer = signer(signer_key);
        payer.is_writable = true;
        run(
            vec![
                payer,
                program,
                program_data,
                inbox,
                mint_account.clone(),
                at(deposit_authority().0),
                vault,
                destination,
                system_program(),
            ],
            crate::instruction::InitInbox {
                sweep_to: argument,
                min_deposit,
            }
            .data(),
        )
    };
    let good_vault = || holding(&deposit_authority().0, &mint, 0);
    let destination = || token(sweep_to, &mint, &Pubkey::new_unique(), 0);
    assert_eq!(
        init(
            Pubkey::new_unique(),
            at(inbox_key),
            good_vault(),
            destination(),
            sweep_to,
            1
        ),
        refused_with(OrderbookError::NotUpgradeAuthority)
    );
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            good_vault(),
            destination(),
            Pubkey::new_unique(),
            1
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            good_vault(),
            destination(),
            sweep_to,
            0
        ),
        refused_with(OrderbookError::DepositTooSmall)
    );
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            holding(&Pubkey::new_unique(), mint_account.key, 0),
            destination(),
            sweep_to,
            1
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    let vault_key = associated_token_address(&deposit_authority().0, mint_account.key);
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            good_vault(),
            token(vault_key, mint_account.key, &deposit_authority().0, 0),
            vault_key,
            1
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    let held_by_deposit_authority = Pubkey::new_unique();
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            good_vault(),
            token(
                held_by_deposit_authority,
                mint_account.key,
                &deposit_authority().0,
                0
            ),
            held_by_deposit_authority,
            1
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    assert_eq!(
        init(
            authority,
            at(inbox_key),
            good_vault(),
            token(sweep_to, &Pubkey::new_unique(), &Pubkey::new_unique(), 0),
            sweep_to,
            1
        ),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    let existing = Base::new(false);
    assert_eq!(
        init(
            authority,
            existing.inbox.clone(),
            good_vault(),
            destination(),
            sweep_to,
            1
        ),
        refused_with(OrderbookError::AccountExists)
    );
}

/// The rollup's side: the exchange with a collateral mint, the root record with `gates`,
/// a meter of cap `cap`, a cursor reading the inbox, the inbox itself and the ledger.
struct Rollup {
    admin: Pubkey,
    base: Base,
    exchange: AccountInfo<'static>,
    root4: AccountInfo<'static>,
    meter: AccountInfo<'static>,
    cursor: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    custody: Pubkey,
}

fn collateral(mint: Pubkey, custody: Pubkey) -> [TokenInfo; TOKENS] {
    let nonce = 0u64;
    let (_, bump) = Pubkey::find_program_address(&[CUSTODY_SEED, &nonce.to_le_bytes()], &crate::ID);
    let mut tokens = [TokenInfo::default(); TOKENS];
    tokens[0] = TokenInfo {
        mint,
        custody,
        custody_nonce: nonce,
        custody_bump: bump,
    };
    tokens
}

impl Rollup {
    fn new(gates: u32, cap: u64, paused: bool) -> Rollup {
        let base = Base::new(true);
        let admin = Pubkey::new_unique();
        let custody = Pubkey::new_unique();
        let exchange = Exchange {
            layout: LAYOUT_V4,
            paused,
            min_seat_deposit: SEAT_MINIMUM,
            tokens: collateral(base.mint, custody),
            ..live_exchange(admin)
        };
        let root4 = global::<Root4Data>();
        load_mut::<Root4Data>(&root4, Scope::Global).unwrap().gates = gates;
        let meter = global::<Meter>();
        load_mut::<Meter>(&meter, Scope::Global).unwrap().cap = cap;
        let cursor = global::<CursorData>();
        let mut reading = Cursor::new();
        reading.set_mode(1).unwrap();
        reading
            .write(&mut cursor.try_borrow_mut_data().unwrap())
            .unwrap();
        Rollup {
            admin,
            base,
            exchange: exchange_account(exchange),
            root4,
            meter,
            cursor,
            ledger: ledger_of(MIN_SEATS),
            custody,
        }
    }

    fn open() -> Rollup {
        Rollup::new(CORE4 | INBOX_CREDIT, u64::MAX >> 2, false)
    }

    /// A deposit on the inbox at base time 1,000, recorded as `base_deposit` records it,
    /// and marked bound for credit.
    fn deposit(&self, depositor: Pubkey, amount: u64) {
        self.deposit_marked(depositor, amount, 1);
    }

    fn deposit_marked(&self, depositor: Pubkey, amount: u64, mark: u8) {
        self.base.deposit(depositor, amount).unwrap();
        self.base.mark(&[mark]).unwrap();
    }

    fn set_mode(&self, mode: u8) {
        let mut cursor = self.cursor();
        cursor.set_mode(mode).unwrap();
        cursor
            .write(&mut self.cursor.try_borrow_mut_data().unwrap())
            .unwrap();
    }

    fn skip(
        &self,
        admin: Pubkey,
        view: AccountInfo<'static>,
        claim: AccountInfo<'static>,
        now: i64,
    ) -> Outcome {
        let accounts = InboxSkipV4 {
            admin: Signer::try_from(leak(signer(admin))).unwrap(),
            exchange: Account::try_from(leak(self.exchange.clone())).unwrap(),
            root4: UncheckedAccount::try_from(leak(self.root4.clone())),
            meter: UncheckedAccount::try_from(leak(self.meter.clone())),
            cursor: UncheckedAccount::try_from(leak(self.cursor.clone())),
            inbox: UncheckedAccount::try_from(leak(self.base.inbox.clone())),
            ledger: UncheckedAccount::try_from(leak(self.ledger.clone())),
            view: UncheckedAccount::try_from(leak(view)),
            claim: UncheckedAccount::try_from(leak(claim)),
            rent_vault: UncheckedAccount::try_from(leak(at(EPHEMERAL_VAULT_ID))),
            magic_program: UncheckedAccount::try_from(leak(at(MAGIC_PROGRAM_ID))),
        };
        skip_record(&accounts, now).map_err(ProgramError::from)
    }

    fn credit(&self, views: Vec<AccountInfo<'static>>, now: i64) -> Outcome {
        self.credit_from(&self.base.inbox, views, now)
    }

    fn credit_from(
        &self,
        inbox: &AccountInfo<'static>,
        views: Vec<AccountInfo<'static>>,
        now: i64,
    ) -> Outcome {
        self.credit_naming(inbox, None, views, now)
    }

    fn credit_naming(
        &self,
        inbox: &AccountInfo<'static>,
        sidecar: Option<&'static AccountInfo<'static>>,
        views: Vec<AccountInfo<'static>>,
        now: i64,
    ) -> Outcome {
        let accounts = InboxCreditV4 {
            exchange: Account::try_from(leak(self.exchange.clone())).unwrap(),
            root4: UncheckedAccount::try_from(leak(self.root4.clone())),
            meter: UncheckedAccount::try_from(leak(self.meter.clone())),
            cursor: UncheckedAccount::try_from(leak(self.cursor.clone())),
            inbox: UncheckedAccount::try_from(leak(inbox.clone())),
            ledger: UncheckedAccount::try_from(leak(self.ledger.clone())),
        };
        let views: &'static [AccountInfo<'static>] = Box::leak(views.into_boxed_slice());
        credit_records(&accounts, sidecar, views, now).map_err(ProgramError::from)
    }

    fn cursor(&self) -> Cursor {
        Cursor::read(&bytes_of(&self.cursor)).unwrap()
    }

    fn booked(&self) -> u64 {
        load::<Meter>(&self.meter, Scope::Global).unwrap().booked
    }

    fn collateral_of(&self, seat: u32) -> i64 {
        load_ledger(&self.ledger).unwrap().seats[seat as usize].collateral
    }

    fn free_head(&self) -> u32 {
        load_ledger(&self.ledger).unwrap().header.free_head
    }

    /// Everything a credit may write.
    fn state(&self) -> Vec<u8> {
        [
            bytes_of(&self.ledger),
            bytes_of(&self.meter),
            bytes_of(&self.cursor),
        ]
        .concat()
    }

    /// A view of `owner` holding seat `seat` of the ledger, taken now.
    fn seated(&self, owner: &Pubkey) -> (AccountInfo<'static>, u32) {
        let seat = {
            let mut ledger = load_ledger_mut(&self.ledger).unwrap();
            take_seat(&mut ledger.engine(), &owner.to_bytes()).unwrap()
        };
        (view_of(owner, owner, seat), seat)
    }
}

fn view_address(owner: &Pubkey) -> Pubkey {
    Pubkey::find_program_address(&[VIEW_SEED, owner.as_ref()], &crate::ID).0
}

/// A ready view at `at_owner`'s address that names `owner` and seat `seat`.
fn view_of(at_owner: &Pubkey, owner: &Pubkey, seat: u32) -> AccountInfo<'static> {
    let info = stamped(
        ViewData::TAG,
        VIEW_SEED,
        at_owner.as_ref(),
        0,
        ViewData::LEN,
    );
    {
        let mut view = load_mut::<ViewData>(&info, Scope::Owner(at_owner)).unwrap();
        view.owner = owner.to_bytes();
        view.seat = seat;
    }
    info
}

const FINAL: i64 = 1_000 + 60;

#[test]
fn a_seated_depositor_is_credited_once_and_a_second_call_credits_nothing() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (view, seat) = rollup.seated(&owner);
    rollup.deposit(owner, 500);
    rollup.credit(vec![view.clone()], FINAL).unwrap();
    assert_eq!(rollup.collateral_of(seat), 500);
    assert_eq!(rollup.booked(), 500);
    assert_eq!(
        load::<Meter>(&rollup.meter, Scope::Global)
            .unwrap()
            .inflow_total,
        500
    );
    assert_eq!(rollup.cursor().next_seq(), 2);
    assert_eq!(rollup.cursor().credited_total(), 500);
    assert_eq!(rollup.cursor().disposition(1), 1);
    let after = rollup.state();
    rollup.credit(vec![view], FINAL + 600).unwrap();
    assert_eq!(rollup.state(), after);
}

#[test]
fn a_record_younger_than_sixty_seconds_waits() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (view, seat) = rollup.seated(&owner);
    rollup.deposit(owner, 500);
    let (ledger, meter, cursor) = (
        bytes_of(&rollup.ledger),
        bytes_of(&rollup.meter),
        rollup.cursor(),
    );
    rollup.credit(vec![view.clone()], FINAL - 1).unwrap();
    assert_eq!(bytes_of(&rollup.ledger), ledger);
    assert_eq!(bytes_of(&rollup.meter), meter);
    let waiting = rollup.cursor();
    assert_eq!(
        (
            waiting.next_seq(),
            waiting.credited_total(),
            waiting.disposition(1)
        ),
        (
            cursor.next_seq(),
            cursor.credited_total(),
            cursor.disposition(1)
        ),
        "nothing is decided"
    );
    assert_eq!(
        (cursor.ack_seen(), waiting.ack_seen()),
        (0, 1),
        "the read records only the acknowledgment it saw"
    );
    rollup.credit(vec![view], FINAL).unwrap();
    assert_eq!(rollup.collateral_of(seat), 500);
}

#[test]
fn another_owners_view_fails_the_call_and_the_retry_credits_the_depositor_once() {
    let rollup = Rollup::open();
    let (depositor, thief) = (Pubkey::new_unique(), Pubkey::new_unique());
    let (own_view, own_seat) = rollup.seated(&depositor);
    let (thief_view, thief_seat) = rollup.seated(&thief);
    rollup.deposit(depositor, 500);
    let before = rollup.state();
    assert_eq!(
        rollup.credit(vec![thief_view.clone()], FINAL),
        refused_with(OrderbookError::InboxViewMismatch)
    );
    let posing = view_of(&thief, &depositor, own_seat);
    assert_eq!(
        rollup.credit(vec![posing], FINAL),
        refused_with(OrderbookError::InboxViewMismatch)
    );
    assert_eq!(rollup.state(), before);
    rollup.credit(vec![own_view.clone()], FINAL).unwrap();
    rollup.credit(vec![own_view], FINAL).unwrap();
    assert_eq!(rollup.collateral_of(own_seat), 500);
    assert_eq!(rollup.collateral_of(thief_seat), 0);
    assert_eq!(rollup.booked(), 500);
}

#[test]
fn a_record_not_yet_marked_is_never_credited() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (view, _) = rollup.seated(&owner);
    rollup.base.deposit(owner, 500).unwrap();
    let before = rollup.state();
    rollup.credit(vec![view.clone()], FINAL + 600).unwrap();
    assert_eq!(rollup.state(), before);
    rollup.base.mark(&[1]).unwrap();
    rollup.credit(vec![view], FINAL + 600).unwrap();
    assert_eq!(rollup.booked(), 500);
}

#[test]
fn a_refundable_record_is_passed_unread_and_one_bound_for_credit_with_no_usable_view_waits() {
    let rollup = Rollup::open();
    let (refundable, misnamed) = (Pubkey::new_unique(), Pubkey::new_unique());
    rollup.deposit_marked(refundable, 500, 2);
    rollup.deposit(misnamed, 500);
    let ledger = bytes_of(&rollup.ledger);
    let wrong_owner = view_of(&misnamed, &Pubkey::new_unique(), NO_SEAT);
    rollup
        .credit(vec![at(Pubkey::new_unique()), wrong_owner], FINAL)
        .unwrap();
    assert_eq!(bytes_of(&rollup.ledger), ledger);
    assert_eq!(rollup.booked(), 0);
    let cursor = rollup.cursor();
    assert_eq!(cursor.next_seq(), 2);
    assert_eq!((cursor.disposition(1), cursor.disposition(2)), (2, 0));
    assert_eq!(cursor.credited_total(), 0);
    let waiting = rollup.state();
    rollup
        .credit(vec![at(view_address(&misnamed))], FINAL)
        .unwrap();
    assert_eq!(rollup.state(), waiting);

    let view = view_of(&misnamed, &misnamed, NO_SEAT);
    rollup.credit(vec![view], FINAL).unwrap();
    let cursor = rollup.cursor();
    assert_eq!((cursor.next_seq(), cursor.disposition(2)), (3, 1));
    assert_eq!((cursor.credited_total(), rollup.booked()), (500, 500));
}

#[test]
fn a_view_with_no_seat_takes_one_for_the_seat_minimum_while_one_is_free() {
    let rollup = Rollup::open();
    let (small, enough) = (Pubkey::new_unique(), Pubkey::new_unique());
    rollup.deposit_marked(small, SEAT_MINIMUM - 1, 2);
    rollup.deposit(enough, SEAT_MINIMUM);
    let head = rollup.free_head();
    let enough_view = view_of(&enough, &enough, NO_SEAT);
    rollup
        .credit(
            vec![view_of(&small, &small, NO_SEAT), enough_view.clone()],
            FINAL,
        )
        .unwrap();
    let cursor = rollup.cursor();
    assert_eq!((cursor.disposition(1), cursor.disposition(2)), (2, 1));
    let taken = load::<ViewData>(&enough_view, Scope::Owner(&enough))
        .unwrap()
        .seat;
    assert_eq!(taken + 1, head);
    assert_eq!(
        rollup.collateral_of(taken),
        i64::try_from(SEAT_MINIMUM).unwrap()
    );
    assert_eq!(rollup.booked(), SEAT_MINIMUM);

    while rollup.free_head() != 0 {
        rollup.seated(&Pubkey::new_unique());
    }
    let late = Pubkey::new_unique();
    rollup.deposit(late, SEAT_MINIMUM);
    let (ledger, meter) = (bytes_of(&rollup.ledger), bytes_of(&rollup.meter));
    rollup
        .credit(vec![view_of(&late, &late, NO_SEAT)], FINAL)
        .unwrap();
    assert_eq!(
        (bytes_of(&rollup.ledger), bytes_of(&rollup.meter)),
        (ledger, meter),
        "the record waits for a free seat and credits nothing"
    );
    assert_eq!(rollup.cursor().next_seq(), 3);
}

#[test]
fn a_credit_that_would_pass_the_custody_cap_waits_until_the_cap_rises() {
    let rollup = Rollup::new(CORE4 | INBOX_CREDIT, 1_000, false);
    let owner = Pubkey::new_unique();
    let (view, seat) = rollup.seated(&owner);
    rollup.deposit(owner, 600);
    rollup.deposit(owner, 600);
    rollup
        .credit(vec![view.clone(), view.clone()], FINAL)
        .unwrap();
    let cursor = rollup.cursor();
    assert_eq!((cursor.next_seq(), cursor.disposition(1)), (2, 1));
    assert_eq!(rollup.collateral_of(seat), 600);
    assert_eq!(rollup.booked(), 600);
    load_mut::<Meter>(&rollup.meter, Scope::Global).unwrap().cap = 1_200;
    rollup.credit(vec![view], FINAL).unwrap();
    assert_eq!(rollup.cursor().disposition(2), 1);
    assert_eq!(rollup.collateral_of(seat), 1_200);
    assert_eq!(rollup.booked(), 1_200);
}

#[test]
fn a_view_naming_a_seat_it_does_not_hold_is_credited_to_a_seat_of_its_own() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (fee_seat, insurance_seat) = (rollup.collateral_of(0), rollup.collateral_of(1));
    for (count, named) in [0u32, 1, 5_000_000].into_iter().enumerate() {
        rollup.deposit(owner, SEAT_MINIMUM);
        let view = view_of(&owner, &owner, named);
        rollup.credit(vec![view.clone()], FINAL).unwrap();
        let seat = load::<ViewData>(&view, Scope::Owner(&owner)).unwrap().seat;
        assert!(seat >= 2 && seat != named, "{named}");
        assert_eq!(rollup.cursor().disposition(count as u64 + 1), 1);
    }
    assert_eq!(
        (rollup.collateral_of(0), rollup.collateral_of(1)),
        (fee_seat, insurance_seat)
    );
}

#[test]
fn one_depositor_twice_in_a_call_takes_one_seat_and_a_dust_credit_is_exact() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    rollup.deposit(owner, SEAT_MINIMUM);
    rollup.deposit(owner, MIN_DEPOSIT);
    let head = rollup.free_head();
    let view = view_of(&owner, &owner, NO_SEAT);
    rollup
        .credit(vec![view.clone(), view.clone()], FINAL)
        .unwrap();
    let seat = load::<ViewData>(&view, Scope::Owner(&owner)).unwrap().seat;
    assert_eq!(seat + 1, head);
    assert_ne!(rollup.free_head(), head);
    let next = rollup.free_head();
    assert_eq!(
        rollup.collateral_of(seat),
        i64::try_from(SEAT_MINIMUM + MIN_DEPOSIT).unwrap()
    );
    let reseated = load::<ViewData>(&view, Scope::Owner(&owner)).unwrap().seat;
    assert_eq!(reseated, seat);
    let (_, other) = rollup.seated(&Pubkey::new_unique());
    assert_eq!(other + 1, next);
}

#[test]
fn a_closed_cursor_another_mint_and_a_bad_view_count_fail_the_call_and_write_nothing() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (view, _) = rollup.seated(&owner);
    rollup.deposit(owner, 500);
    let before = rollup.state();

    let other_mint = inbox_of(
        &rollup.base.admin,
        &rollup.base.sweep_owner,
        &Pubkey::new_unique(),
        true,
    );
    assert_eq!(
        rollup.credit_from(&other_mint, vec![view.clone()], FINAL),
        refused_with(OrderbookError::InboxWrongAccount)
    );
    assert_eq!(
        rollup.credit(vec![], FINAL),
        refused_with(OrderbookError::MalformedRemainingAccounts)
    );
    assert_eq!(
        rollup.credit(vec![view.clone(); 9], FINAL),
        refused_with(OrderbookError::MalformedRemainingAccounts)
    );
    assert_eq!(rollup.state(), before);

    let mut closed = rollup.cursor();
    closed.set_mode(0).unwrap();
    closed
        .write(&mut rollup.cursor.try_borrow_mut_data().unwrap())
        .unwrap();
    let before = rollup.state();
    assert_eq!(
        rollup.credit(vec![view], FINAL),
        refused_with(OrderbookError::InboxModeInvalid)
    );
    assert_eq!(rollup.state(), before);
}

fn credit_accounts(rollup: &Rollup, views: Vec<AccountInfo<'static>>) -> Vec<AccountInfo<'static>> {
    let mut accounts = vec![
        rollup.exchange.clone(),
        rollup.root4.clone(),
        rollup.meter.clone(),
        rollup.cursor.clone(),
        rollup.base.inbox.clone(),
        rollup.ledger.clone(),
    ];
    accounts.extend(views);
    accounts
}

#[test]
fn inbox_credit_reads_gate_bit_8_and_the_pause_flag_and_winding_down_reads_neither() {
    let data = || crate::instruction::InboxCreditV4 {}.data();
    for gates in [0, CORE4, INBOX_CREDIT, CORE4 | NEW_CLAIMS] {
        let rollup = Rollup::new(gates, u64::MAX >> 2, false);
        let before = rollup.state();
        let owner = Pubkey::new_unique();
        let view = view_of(&owner, &owner, NO_SEAT);
        assert_eq!(
            run(credit_accounts(&rollup, vec![view]), data()),
            refused_with(OrderbookError::FeatureGateClosed),
            "{gates:#b}"
        );
        assert_eq!(rollup.state(), before);
    }
    let paused = Rollup::new(CORE4 | INBOX_CREDIT, u64::MAX >> 2, true);
    let owner = Pubkey::new_unique();
    assert_eq!(
        run(
            credit_accounts(&paused, vec![view_of(&owner, &owner, NO_SEAT)]),
            data()
        ),
        refused_with(OrderbookError::ExchangePaused)
    );
    let source = include_str!("instructions/v4_inbox.rs");
    let body = |name: &str| {
        let start = source.find(name).unwrap();
        let rest = &source[start..];
        rest[..rest.find("\n}\n").unwrap()].to_owned()
    };
    assert!(body("pub fn inbox_credit_v4(").contains("require_open(INBOX_CREDIT)?;"));
    for winding_down in [
        "pub fn acknowledge_sweep_v4(",
        "pub fn set_inbox_mode_v4(",
        "pub fn inbox_skip_v4(",
        "pub(crate) fn skip_record(",
    ] {
        let text = body(winding_down);
        assert!(
            !text.contains("require_open")
                && !text.contains("require_core")
                && !text.contains(".paused"),
            "{winding_down}"
        );
    }
}

/// A complete sidecar of `MIN_SEATS` rows, every principal zero.
fn ready_sidecar() -> &'static AccountInfo<'static> {
    let info = stamped(
        SidecarData::TAG,
        SIDECAR_SEED,
        &[],
        0,
        sidecar_len(MIN_SEATS).unwrap(),
    );
    let seats = u32::try_from(MIN_SEATS).unwrap();
    write(&info, 16, &seats.to_le_bytes());
    write(&info, 20, &seats.to_le_bytes());
    leak(info)
}

fn principal_in(sidecar: &AccountInfo, seat: u32) -> u64 {
    principal_of(&bytes_of(sidecar)[SidecarData::LEN..], seat).unwrap()
}

#[test]
fn once_the_pool_is_on_a_credit_names_the_sidecar_writable_before_its_views_or_is_refused() {
    let rollup = Rollup::new(CORE4 | INBOX_CREDIT, u64::MAX >> 2, false);
    load_mut::<Root4Data>(&rollup.root4, Scope::Global)
        .unwrap()
        .home_pages = crate::pool::HOME_PAGES_ON;
    let data = || crate::instruction::InboxCreditV4 {}.data();
    let owner = Pubkey::new_unique();
    let view = view_of(&owner, &owner, NO_SEAT);
    let before = rollup.state();
    assert_eq!(
        run(credit_accounts(&rollup, vec![]), data()),
        refused_with(OrderbookError::PrincipalUnnamed),
        "no account after the ledger"
    );
    let mut read_only = ready_sidecar().clone();
    read_only.is_writable = false;
    assert_eq!(
        run(credit_accounts(&rollup, vec![read_only, view]), data()),
        refused_with(OrderbookError::PrincipalUnnamed)
    );
    assert_eq!(rollup.state(), before);
}

#[test]
fn a_credit_raises_each_credited_seats_principal_by_what_it_paid_in_once_a_seat() {
    let rollup = Rollup::open();
    let sidecar = ready_sidecar();
    let owner = Pubkey::new_unique();
    let seated_owner = Pubkey::new_unique();
    let (seated_view, seat) = rollup.seated(&seated_owner);
    rollup.deposit(owner, SEAT_MINIMUM);
    rollup.deposit(owner, MIN_DEPOSIT);
    rollup.deposit(seated_owner, 3 * MIN_DEPOSIT);
    let view = view_of(&owner, &owner, NO_SEAT);
    rollup
        .credit_naming(
            &rollup.base.inbox,
            Some(sidecar),
            vec![view.clone(), view.clone(), seated_view],
            FINAL,
        )
        .unwrap();
    let taken = load::<ViewData>(&view, Scope::Owner(&owner)).unwrap().seat;
    assert_eq!(principal_in(sidecar, taken), SEAT_MINIMUM + MIN_DEPOSIT);
    assert_eq!(principal_in(sidecar, seat), 3 * MIN_DEPOSIT);
    assert_eq!(
        rollup.collateral_of(taken),
        i64::try_from(SEAT_MINIMUM + MIN_DEPOSIT).unwrap()
    );
}

/// One seat of a ledger whose pool is on, paid into and out of through the loss rules'
/// helpers as a deposit and a withdrawal call them: a deposit credits the collateral and
/// then raises the principal, a withdrawal reads its hold, debits the collateral and then
/// lowers the principal.
struct Paying {
    rollup: Rollup,
    owner: Pubkey,
    view: AccountInfo<'static>,
    seat: u32,
    sidecar: &'static AccountInfo<'static>,
}

impl Paying {
    fn new(gates: u32) -> Paying {
        let rollup = Rollup::new(gates, u64::MAX >> 2, false);
        load_mut::<Root4Data>(&rollup.root4, Scope::Global)
            .unwrap()
            .home_pages = crate::pool::HOME_PAGES_ON;
        let owner = Pubkey::new_unique();
        let (view, seat) = rollup.seated(&owner);
        Paying {
            rollup,
            owner,
            view,
            seat,
            sidecar: ready_sidecar(),
        }
    }

    fn exchange(&self) -> Account<'static, Exchange> {
        Account::try_from(leak(self.rollup.exchange.clone())).unwrap()
    }

    fn set_gates(&self, gates: u32) {
        load_mut::<Root4Data>(&self.rollup.root4, Scope::Global)
            .unwrap()
            .gates = gates;
    }

    /// A trade's realized result or funding: collateral moves, nothing is paid in or out.
    fn settle(&self, change: i64) {
        load_ledger_mut(&self.rollup.ledger).unwrap().seats[self.seat as usize].collateral +=
            change;
    }

    fn deposit(&self, amount: u64, remaining: &[AccountInfo<'static>]) -> Result<()> {
        self.settle(i64::try_from(amount).unwrap());
        crate::instructions::v4_loss::after_deposit(
            &self.rollup.root4,
            &self.exchange(),
            &self.rollup.ledger,
            &self.view,
            remaining,
            amount,
        )
    }

    /// Withdraws `amount` naming `sidecar`, and returns the profit wait its hold applied.
    fn withdraw(
        &self,
        amount: u64,
        sidecar: &AccountInfo<'static>,
    ) -> Result<Option<noirwire_orderbook_engine::ProfitWait>> {
        let root = *load::<Root4Data>(&self.rollup.root4, Scope::Global).unwrap();
        let exchange = self.exchange();
        let loss = crate::instructions::v4_loss::withdraw_loss(
            &root,
            &[],
            sidecar,
            &exchange,
            &self.rollup.ledger,
            &self.view,
            &self.owner,
        )?;
        let wait = loss.hold().profit_wait;
        self.settle(-i64::try_from(amount).unwrap());
        loss.after_withdrawal(sidecar, &self.rollup.ledger, &exchange, amount)?;
        Ok(wait)
    }

    fn principal(&self) -> u64 {
        principal_in(self.sidecar, self.seat)
    }

    /// The sidecar as a payment's remaining accounts name it.
    fn named(&self) -> &'static [AccountInfo<'static>] {
        core::slice::from_ref(self.sidecar)
    }

    fn seed_principal(&self, principal: u64) {
        let mut data = self.sidecar.try_borrow_mut_data().unwrap();
        noirwire_orderbook_engine::set_principal(
            &mut data[SidecarData::LEN..],
            self.seat,
            principal,
        )
        .unwrap();
    }
}

const CAPS: u32 = CORE4 | with_prerequisites(crate::v4::GROUP_CAPS);
const WAITING: u32 = CORE4 | with_prerequisites(PROFIT_WAIT);

fn read_only(sidecar: &AccountInfo<'static>) -> AccountInfo<'static> {
    let mut named = sidecar.clone();
    named.is_writable = false;
    named
}

/// A seat seeded at the census with 1,000,000 takes 999,900 out while the profit wait is
/// off, then gains 199,900 after the wait opens: only the 100 it still has paid in may
/// leave before the wait ends, never the profit.
#[test]
fn a_withdrawal_while_the_profit_wait_is_off_still_lowers_the_principal_it_later_holds_to() {
    let paying = Paying::new(CAPS);
    paying.settle(1_000_000);
    paying.seed_principal(1_000_000);
    let off = paying.withdraw(999_900, paying.sidecar).unwrap();
    assert_eq!(off, None, "no wait while the bit is off");
    assert_eq!(paying.principal(), 100);
    paying.set_gates(WAITING);
    paying.settle(199_900);
    let wait = paying.withdraw(0, paying.sidecar).unwrap().unwrap();
    assert_eq!(wait.principal, 100);
}

/// A deposit made while the wait is off counts as paid in once the wait opens, whoever
/// paid it: the principal's rule never reads the depositor.
#[test]
fn a_deposit_by_anyone_while_the_profit_wait_is_off_raises_the_principal() {
    let paying = Paying::new(CAPS);
    paying.deposit(50_000, paying.named()).unwrap();
    assert_eq!(paying.principal(), 50_000);
    paying.set_gates(WAITING);
    let wait = paying.withdraw(50_000, paying.sidecar).unwrap().unwrap();
    assert_eq!(wait.principal, 50_000);
    assert_eq!(paying.principal(), 0);
}

#[test]
fn once_the_pool_is_on_every_collateral_payment_names_the_sidecar_writable_whatever_the_bits() {
    for gates in [CORE4, CAPS, WAITING] {
        let paying = Paying::new(gates);
        let unnamed = refused_with(OrderbookError::PrincipalUnnamed);
        assert_eq!(
            paying.deposit(500, &[]).map_err(ProgramError::from),
            unnamed
        );
        assert_eq!(
            paying
                .deposit(500, &[read_only(paying.sidecar)])
                .map_err(ProgramError::from),
            unnamed
        );
        assert_eq!(
            paying
                .withdraw(100, &read_only(paying.sidecar))
                .map(|_| ())
                .map_err(ProgramError::from),
            unnamed
        );
    }
    let before_the_pool = Rollup::new(CAPS, u64::MAX >> 2, false);
    let owner = Pubkey::new_unique();
    let (view, _) = before_the_pool.seated(&owner);
    crate::instructions::v4_loss::after_deposit(
        &before_the_pool.root4,
        &Account::try_from(leak(before_the_pool.exchange.clone())).unwrap(),
        &before_the_pool.ledger,
        &view,
        &[],
        500,
    )
    .unwrap();
}

/// Clearing `GROUP_CAPS` under a set profit wait suspends the wait with it, the bits
/// needing it; setting it again resumes the wait from the principal every payment kept.
#[test]
fn clearing_a_bit_the_wait_needs_suspends_it_and_setting_it_again_resumes_from_true_figures() {
    let paying = Paying::new(WAITING);
    paying.deposit(10_000, paying.named()).unwrap();
    paying.set_gates(WAITING & !crate::v4::GROUP_CAPS);
    assert_eq!(paying.withdraw(4_000, paying.sidecar).unwrap(), None);
    paying.deposit(1_000, paying.named()).unwrap();
    paying.set_gates(WAITING);
    let wait = paying.withdraw(0, paying.sidecar).unwrap().unwrap();
    assert_eq!(wait.principal, 7_000);
    assert_eq!(wait.wait, crate::instructions::v4_loss::MIN_PROFIT_WAIT);
}

/// For any run of deposits, withdrawals, trade results and funding, and the profit wait
/// and the bit under it set and cleared between them, the principal the wait reads is
/// what was paid in net of what was paid out, as the principal's rule counts every
/// payment since the pool came on.
#[test]
fn the_principal_the_wait_reads_is_always_the_true_one_whatever_the_bits_did() {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = |bound: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % bound
    };
    for _run in 0..16 {
        let paying = Paying::new(CAPS);
        let mut expected = 0u64;
        for _step in 0..200 {
            let collateral =
                load_ledger(&paying.rollup.ledger).unwrap().seats[paying.seat as usize].collateral;
            match next(6) {
                0 | 1 => {
                    let amount = next(100_000);
                    paying.deposit(amount, paying.named()).unwrap();
                    expected = noirwire_orderbook_engine::principal_after_deposit(
                        expected, collateral, amount,
                    );
                }
                2 => {
                    let amount = next(100_000).min(u64::try_from(collateral).unwrap_or(0));
                    let wait = paying.withdraw(amount, paying.sidecar).unwrap();
                    if let Some(wait) = wait {
                        assert_eq!(wait.principal, expected);
                    }
                    expected = noirwire_orderbook_engine::principal_after_withdrawal(
                        expected, collateral, amount,
                    );
                }
                3 => paying.settle(i64::try_from(next(60_000)).unwrap() - 30_000),
                4 => paying.set_gates(if next(2) == 0 { CAPS } else { WAITING }),
                _ => paying.set_gates(WAITING & !crate::v4::GROUP_CAPS),
            }
            assert_eq!(paying.principal(), expected);
        }
    }
}

/// The text of the item `name` opens in `source`, up to its closing line.
fn item<'a>(source: &'a str, name: &str) -> &'a str {
    let start = source
        .find(name)
        .unwrap_or_else(|| panic!("{name} is missing"));
    let rest = &source[start..];
    &rest[..rest.find("\n}\n").unwrap()]
}

#[test]
fn every_flow_into_or_out_of_custody_on_the_next_layout_books_the_meter() {
    let seats = include_str!("instructions/v4_seats.rs");
    let exits = include_str!("instructions/v4_exits.rs");
    let treasury = include_str!("instructions/v4_treasury.rs");
    for (source, name, moves, books) in [
        (seats, "pub fn deposit_v4(", "deposit_core(", "book_inflow("),
        (
            exits,
            "pub fn withdraw_v4<",
            "withdraw_next(",
            "book_outflow(",
        ),
        (
            exits,
            "pub fn withdraw_by_key_v4<",
            "withdraw_next(",
            "book_outflow(",
        ),
        (
            treasury,
            "pub fn collect_fees_v4(",
            "collect(",
            "book_outflow(",
        ),
        (
            treasury,
            "pub fn fund_insurance_v4(",
            "transfer_in(",
            "book_insurance(",
        ),
    ] {
        let body = item(source, name);
        assert!(body.contains(moves), "{name} moves no tokens");
        assert!(body.contains(books), "{name} never books the meter");
    }
    let unmetered = [
        include_str!("instructions/v4_attached_exits.rs"),
        include_str!("instructions/v4_features.rs"),
        include_str!("instructions/v4_funding.rs"),
        include_str!("instructions/v4_liquidation.rs"),
        include_str!("instructions/v4_margin.rs"),
        include_str!("instructions/v4_markets.rs"),
        include_str!("instructions/v4_migration.rs"),
        include_str!("instructions/v4_pool.rs"),
        include_str!("instructions/v4_prices.rs"),
        include_str!("instructions/v4_reconcile.rs"),
        include_str!("instructions/v4_sessions.rs"),
        include_str!("instructions/v4_settings.rs"),
        include_str!("instructions/v4_shared.rs"),
        include_str!("instructions/v4_trading.rs"),
        include_str!("instructions/v4_triggers.rs"),
        include_str!("instructions/v4_vault.rs"),
    ];
    for source in unmetered {
        for mover in [
            "deposit_core",
            "withdraw_core",
            "insure(",
            "transfer_in",
            "transfer_out",
            "transfer_signed",
            "FeeAccounts",
        ] {
            assert!(!source.contains(mover), "{mover}");
        }
    }
}

#[test]
fn every_outflow_reads_what_covers_the_meter_before_it_pays_and_books_against_it() {
    let exits = include_str!("instructions/v4_exits.rs");
    let treasury = include_str!("instructions/v4_treasury.rs");
    for (source, name, moves) in [
        (exits, "pub fn withdraw_v4<", "withdraw_next("),
        (exits, "pub fn withdraw_by_key_v4<", "withdraw_next("),
        (treasury, "pub fn collect_fees_v4(", "collect("),
    ] {
        let body = item(source, name);
        let at = |call: &str| {
            body.find(call)
                .unwrap_or_else(|| panic!("{name} has no {call}"))
        };
        assert!(
            at("let covered = coverage(") < at(moves),
            "{name} reads custody after it pays"
        );
        assert!(
            at(moves) < at("book_outflow(&accounts.meter, amount, covered)"),
            "{name} books before it pays"
        );
    }
}

#[test]
fn an_outflow_of_collateral_is_refused_while_custody_and_the_unswept_credit_cover_less_than_is_booked(
) {
    let rollup = Rollup::open();
    let authority =
        Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID).0;
    let exchange = Account::<Exchange>::try_from(leak(rollup.exchange.clone())).unwrap();
    load_mut::<Meter>(&rollup.meter, Scope::Global)
        .unwrap()
        .booked = 1_000;
    let pay = |custody: Pubkey, held: u64, token_index: u8| -> Outcome {
        let custody = leak(token(custody, &rollup.base.mint, &authority, held));
        let covered = coverage(&exchange, custody, &rollup.cursor, token_index)?;
        book_outflow(&rollup.meter, 10, covered).map_err(ProgramError::from)
    };
    let before = bytes_of(&rollup.meter);
    assert_eq!(
        pay(rollup.custody, 999, 0),
        refused_with(OrderbookError::CustodyShort)
    );
    assert_eq!(
        pay(Pubkey::new_unique(), 1_000, 0),
        refused_with(OrderbookError::WrongCustody)
    );
    assert_eq!(bytes_of(&rollup.meter), before, "a refusal books nothing");
    pay(rollup.custody, 1_000, 0).unwrap();
    assert_eq!(rollup.booked(), 990);
    pay(Pubkey::new_unique(), 0, 1).unwrap();
    assert_eq!(rollup.booked(), 990, "another token is not metered");
}

#[test]
fn only_the_exchange_admin_sets_the_cursor_mode_with_every_gate_closed() {
    let rollup = Rollup::new(0, 0, true);
    let call = |admin: Pubkey, mode: u8| {
        run(
            vec![
                signer(admin),
                rollup.exchange.clone(),
                rollup.root4.clone(),
                rollup.cursor.clone(),
            ],
            crate::instruction::SetInboxModeV4 { mode }.data(),
        )
    };
    assert_eq!(
        call(Pubkey::new_unique(), 0),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        call(rollup.admin, 2),
        refused_with(OrderbookError::InboxModeInvalid)
    );
    call(rollup.admin, 0).unwrap();
    assert_eq!(rollup.cursor().mode(), 0);
    call(rollup.admin, 1).unwrap();
    assert_eq!(rollup.cursor().mode(), 1);
}

#[test]
fn only_the_exchange_admin_skips_with_the_cursor_closed_and_only_a_record_no_credit_can_pass() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    rollup.deposit(owner, 500);
    let no_view = || at(view_address(&owner));
    let claim = claim_of(&owner, 0);
    let skip_accounts = |admin: Pubkey| {
        vec![
            signer(admin),
            rollup.exchange.clone(),
            rollup.root4.clone(),
            rollup.meter.clone(),
            rollup.cursor.clone(),
            rollup.base.inbox.clone(),
            rollup.ledger.clone(),
            no_view(),
            claim.clone(),
            at(EPHEMERAL_VAULT_ID),
            at(MAGIC_PROGRAM_ID),
        ]
    };
    let data = || crate::instruction::InboxSkipV4 {}.data();
    let before = rollup.state();
    assert_eq!(
        run(skip_accounts(Pubkey::new_unique()), data()),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        rollup.skip(rollup.admin, no_view(), claim.clone(), FINAL),
        refused_with(OrderbookError::InboxModeInvalid)
    );
    assert_eq!(rollup.state(), before);

    rollup.set_mode(0);
    let closed = rollup.state();
    let refusals = [
        (
            "not yet final",
            no_view(),
            claim.clone(),
            FINAL - 1,
            OrderbookError::InboxNotStuck,
        ),
        (
            "a view at another address",
            at(Pubkey::new_unique()),
            claim.clone(),
            FINAL,
            OrderbookError::InboxViewMismatch,
        ),
        (
            "creditable now",
            view_of(&owner, &owner, NO_SEAT),
            claim.clone(),
            FINAL,
            OrderbookError::InboxNotStuck,
        ),
        (
            "another depositor's claim",
            no_view(),
            claim_of(&Pubkey::new_unique(), 0),
            FINAL,
            OrderbookError::WrongDerivation,
        ),
    ];
    for (what, view, claim, now, error) in refusals {
        assert_eq!(
            rollup.skip(rollup.admin, view, claim, now),
            refused_with(error),
            "{what}"
        );
        assert_eq!(rollup.state(), closed, "{what}");
    }
    assert_eq!(claimed(&claim, &owner), (0, 0));
    let ledger = bytes_of(&rollup.ledger);
    rollup
        .skip(rollup.admin, no_view(), claim.clone(), FINAL)
        .unwrap();
    let cursor = rollup.cursor();
    assert_eq!(
        (
            cursor.next_seq(),
            cursor.disposition(1),
            cursor.credited_total()
        ),
        (2, 1, 500)
    );
    assert_eq!(
        (rollup.booked(), claimed(&claim, &owner)),
        (500, (500, 1)),
        "the deposit is the depositor's claim, booked as a credit is, never forfeit"
    );
    assert_eq!(bytes_of(&rollup.ledger), ledger);

    assert_eq!(
        rollup.skip(rollup.admin, no_view(), claim.clone(), FINAL),
        refused_with(OrderbookError::InboxNotStuck)
    );
    rollup.deposit_marked(owner, 500, 2);
    assert_eq!(
        rollup.skip(rollup.admin, no_view(), claim.clone(), FINAL),
        refused_with(OrderbookError::InboxNotStuck)
    );
    assert_eq!(claimed(&claim, &owner), (500, 1));
}

#[test]
fn a_skip_leaves_a_record_the_cap_would_stop_in_the_queue_for_a_cap_rise() {
    let rollup = Rollup::new(CORE4 | INBOX_CREDIT, 400, false);
    let owner = Pubkey::new_unique();
    rollup.deposit(owner, 500);
    rollup.set_mode(0);
    let claim = claim_of(&owner, 0);
    let before = rollup.state();
    assert_eq!(
        rollup.skip(rollup.admin, at(view_address(&owner)), claim.clone(), FINAL),
        refused_with(OrderbookError::InboxNotStuck)
    );
    assert_eq!(rollup.state(), before);
    assert_eq!(claimed(&claim, &owner), (0, 0));
}

#[test]
fn a_skip_moves_a_cursor_behind_the_ring_window_to_its_start_and_credits_resume() {
    let rollup = Rollup::open();
    let base = &rollup.base;
    let first = Pubkey::new_unique();
    let (view, seat) = rollup.seated(&first);
    let mut depositors = vec![first];
    depositors.extend((1..INBOX_CAPACITY).map(|_| Pubkey::new_unique()));
    for depositor in &depositors {
        base.deposit(*depositor, MIN_DEPOSIT).unwrap();
    }
    base.mark(&[1; INBOX_CAPACITY as usize]).unwrap();
    base.sweep(base.admin, base.sweep_account(), INBOX_CAPACITY)
        .unwrap();
    base.deposit(Pubkey::new_unique(), MIN_DEPOSIT).unwrap();
    assert_eq!(
        rollup.credit(vec![view.clone()], FINAL),
        refused_with(OrderbookError::InboxGap)
    );
    rollup.set_mode(0);
    let nobody = Pubkey::new_unique();
    rollup
        .skip(rollup.admin, at(nobody), claim_of(&nobody, 0), FINAL)
        .unwrap();
    let cursor = rollup.cursor();
    assert_eq!(
        (cursor.next_seq(), cursor.credited_total()),
        (2, MIN_DEPOSIT)
    );
    assert_eq!(rollup.booked(), 0);
    assert_eq!(rollup.collateral_of(seat), 0);

    rollup.set_mode(1);
    let second = depositors[1];
    let (view, seat) = rollup.seated(&second);
    rollup.credit(vec![view], FINAL).unwrap();
    assert_eq!(
        rollup.collateral_of(seat),
        i64::try_from(MIN_DEPOSIT).unwrap()
    );
    assert_eq!(rollup.cursor().next_seq(), 3);
}

#[test]
fn only_the_exchange_admin_sets_the_custody_cap_and_a_rise_needs_custody_to_cover_the_meter() {
    let rollup = Rollup::new(0, 1_000, true);
    load_mut::<Meter>(&rollup.meter, Scope::Global)
        .unwrap()
        .booked = 500;
    let custody_authority =
        Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID).0;
    let call = |admin: Pubkey, custody: Pubkey, held: u64, cap: u64, stage: u8| {
        run(
            vec![
                signer(admin),
                rollup.exchange.clone(),
                rollup.root4.clone(),
                rollup.meter.clone(),
                token(custody, &rollup.base.mint, &custody_authority, held),
                rollup.cursor.clone(),
            ],
            crate::instruction::SetCustodyCapV4 { cap, stage }.data(),
        )
    };
    let meter = || {
        let meter = load::<Meter>(&rollup.meter, Scope::Global).unwrap();
        (meter.cap, meter.stage)
    };
    let (admin, custody) = (rollup.admin, rollup.custody);
    let before = bytes_of(&rollup.meter);
    let refusals = [
        (
            Pubkey::new_unique(),
            custody,
            500,
            2_000,
            0,
            OrderbookError::NotAdmin,
        ),
        (
            admin,
            Pubkey::new_unique(),
            500,
            2_000,
            0,
            OrderbookError::WrongCustody,
        ),
        (admin, custody, 499, 2_000, 0, OrderbookError::CustodyShort),
        (
            admin,
            custody,
            500,
            499,
            0,
            OrderbookError::CustodyCapBelowBooked,
        ),
        (
            admin,
            custody,
            500,
            2_000,
            2,
            OrderbookError::CustodyCapInvalid,
        ),
        (
            admin,
            custody,
            500,
            MAX_CUSTODY_CAP + 1,
            0,
            OrderbookError::CustodyCapInvalid,
        ),
    ];
    for (signer_key, custody_key, held, cap, stage, error) in refusals {
        assert_eq!(
            call(signer_key, custody_key, held, cap, stage),
            refused_with(error),
            "{error:?}"
        );
        assert_eq!(bytes_of(&rollup.meter), before);
    }
    call(admin, custody, 0, 600, 0).unwrap();
    assert_eq!(meter(), (600, 0));
    call(admin, custody, 500, 2_000, 1).unwrap();
    assert_eq!(meter(), (2_000, 1));
    assert_eq!(
        call(admin, custody, 500, 2_000, 0),
        refused_with(OrderbookError::CustodyCapInvalid)
    );
    call(admin, custody, 500, 2_000, 2).unwrap();
    assert_eq!(
        call(admin, custody, 500, 2_000, 3),
        refused_with(OrderbookError::CustodyCapInvalid)
    );
}

#[cfg(feature = "test-oracle")]
#[test]
fn the_test_meter_books_what_custody_holds_and_refuses_a_cap_below_it() {
    use crate::instructions::v4_reconcile::METER_SEED;
    use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};
    let rollup = Rollup::new(0, 0, false);
    let custody_authority =
        Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID).0;
    let meter = Pubkey::find_program_address(&[METER_SEED], &crate::ID).0;
    let call = |admin: Pubkey, custody: Pubkey, cap: u64| {
        run(
            vec![
                signer(admin),
                rollup.exchange.clone(),
                at(meter),
                token(custody, &rollup.base.mint, &custody_authority, 500),
                at(EPHEMERAL_VAULT_ID),
                at(MAGIC_PROGRAM_ID),
            ],
            crate::instruction::DevMeterV4 { cap }.data(),
        )
    };
    assert_eq!(
        call(Pubkey::new_unique(), rollup.custody, 500),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        call(rollup.admin, Pubkey::new_unique(), 500),
        refused_with(OrderbookError::WrongCustody)
    );
    assert_eq!(
        call(rollup.admin, rollup.custody, 499),
        refused_with(OrderbookError::CustodyCapBelowBooked)
    );
}

#[test]
fn a_sweep_is_acknowledged_only_as_the_inbox_shows_it_and_while_custody_covers_the_meter() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let (view, _) = rollup.seated(&owner);
    rollup.deposit(owner, 500);
    rollup.credit(vec![view], FINAL).unwrap();
    let base = &rollup.base;
    base.sweep(base.admin, base.sweep_account(), 1).unwrap();
    let custody_authority =
        Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID).0;
    let call = |admin: Pubkey, custody: u64, swept_total: u64, extra: Vec<AccountInfo<'static>>| {
        let mut accounts = vec![
            signer(admin),
            rollup.exchange.clone(),
            rollup.root4.clone(),
            rollup.meter.clone(),
            rollup.cursor.clone(),
            token(rollup.custody, &base.mint, &custody_authority, custody),
        ];
        accounts.extend(extra);
        run(
            accounts,
            crate::instruction::AcknowledgeSweepV4 { swept_total }.data(),
        )
    };
    let inbox = || vec![base.inbox.clone()];
    assert_eq!(
        call(Pubkey::new_unique(), 500, 500, inbox()),
        refused_with(OrderbookError::NotAdmin)
    );
    assert_eq!(
        call(rollup.admin, 500, 500, vec![]),
        refused_with(OrderbookError::SweepMismatch)
    );
    assert_eq!(
        call(rollup.admin, 500, 400, inbox()),
        refused_with(OrderbookError::SweepMismatch)
    );
    assert_eq!(
        call(rollup.admin, 500, 600, inbox()),
        refused_with(OrderbookError::SweepMismatch)
    );
    assert_eq!(
        call(rollup.admin, 499, 500, inbox()),
        refused_with(OrderbookError::SweepMismatch)
    );
    assert_eq!(
        call(
            rollup.admin,
            500,
            500,
            vec![base.inbox.clone(), base.inbox.clone()]
        ),
        refused_with(OrderbookError::MalformedRemainingAccounts)
    );
    assert_eq!(rollup.cursor().swept_acked_total(), 0);
    call(rollup.admin, 500, 500, inbox()).unwrap();
    assert_eq!(rollup.cursor().swept_acked_total(), 500);
    call(rollup.admin, 500, 500, inbox()).unwrap();
    assert_eq!(rollup.cursor().swept_acked_total(), 500);
}

fn reconcile_accounts(rollup: &Rollup) -> Vec<AccountInfo<'static>> {
    vec![
        rollup.exchange.clone(),
        rollup.root4.clone(),
        rollup.ledger.clone(),
        rollup.meter.clone(),
    ]
}

#[test]
fn a_scan_reads_1_to_4096_seats_and_an_apply_with_no_sweep_pending_is_out_of_order() {
    let rollup = Rollup::new(0, 0, false);
    let scan = |count: u16| {
        run(
            reconcile_accounts(&rollup),
            crate::instruction::ReconcileScanV4 { count }.data(),
        )
    };
    for count in [0, 4_097, u16::MAX] {
        assert_eq!(
            scan(count),
            refused_with(OrderbookError::ScanRange),
            "{count}"
        );
    }
    scan(4_096).unwrap();
    assert_eq!(
        load::<Meter>(&rollup.meter, Scope::Global)
            .unwrap()
            .sweep_next,
        0
    );
    let page = Pubkey::find_program_address(&[RISK_SEED, &[0]], &crate::ID).0;
    let mut apply = reconcile_accounts(&rollup);
    apply.push(at(page));
    assert_eq!(
        run(
            apply,
            crate::instruction::ReconcileApplyV4 { page: 0 }.data()
        ),
        refused_with(OrderbookError::ApplyOutOfOrder)
    );
}

#[test]
fn an_order_that_may_claim_a_slot_reads_gate_bit_1_only_once_the_engine_says_it_may() {
    let source = include_str!("instructions/v4_trading.rs");
    let start = source.find("pub fn place_order_v4(").unwrap();
    let rest = &source[start..];
    let body = &rest[..rest.find("\n}\n").unwrap()];
    let gated = body.find("require_open(NEW_CLAIMS)?;").unwrap();
    let asked = body.find("if order_may_claim(").unwrap();
    assert!(asked < gated && body[..asked].contains("let mut overflow"));
    for (gates, open) in [
        (CORE4, false),
        (NEW_CLAIMS, false),
        (CORE4 | NEW_CLAIMS, true),
    ] {
        let root4 = global::<Root4Data>();
        load_mut::<Root4Data>(&root4, Scope::Global).unwrap().gates = gates;
        let outcome = load::<Root4Data>(&root4, Scope::Global)
            .unwrap()
            .require_open(NEW_CLAIMS)
            .map_err(ProgramError::from);
        let expected = if open {
            Ok(())
        } else {
            refused_with(OrderbookError::FeatureGateClosed)
        };
        assert_eq!(outcome, expected, "{gates:#b}");
    }
}

/// The text after `export const <name> = ` in `source`, up to its semicolon.
fn declared(source: &str, name: &str) -> String {
    let marker = format!("export const {name} = ");
    let start = source
        .find(&marker)
        .unwrap_or_else(|| panic!("the client declares no {name}"))
        + marker.len();
    let rest = &source[start..];
    rest[..rest.find(';').unwrap()].to_string()
}

#[test]
fn the_client_keeps_the_sizes_seeds_tags_and_limits_of_the_meter_and_the_inbox() {
    use crate::instructions::v4_inbox::{CURSOR_SEED, DEPOSIT_AUTHORITY_SEED};
    use crate::instructions::v4_reconcile::METER_SEED;
    use noirwire_orderbook_engine::{
        CURSOR_LEN, FINAL_SECONDS, MAX_CREDITS_PER_CALL, SCAN_SEATS_PER_CALL,
    };

    let meter = include_str!("../../../sdk/src/v4/meter.ts");
    let inbox = include_str!("../../../sdk/src/v4/inbox.ts");
    let text = |bytes: &[u8]| format!("\"{}\"", core::str::from_utf8(bytes).unwrap());
    let number = |source: &str, name: &str| declared(source, name).replace('_', "");
    assert_eq!(declared(meter, "METER_SEED"), text(METER_SEED));
    assert_eq!(declared(meter, "METER_TAG"), text(&Meter::TAG));
    assert_eq!(number(meter, "METER_LEN"), Meter::LEN.to_string());
    assert_eq!(
        number(meter, "SCAN_SEATS_PER_CALL"),
        SCAN_SEATS_PER_CALL.to_string()
    );
    assert!(INBOX_CREDIT.is_power_of_two());
    assert_eq!(
        declared(inbox, "INBOX_CREDIT"),
        format!("1 << {}", INBOX_CREDIT.trailing_zeros())
    );
    assert_eq!(declared(inbox, "INBOX_SEED"), text(INBOX_SEED));
    assert_eq!(declared(inbox, "INBOX_TAG"), text(&INBOX_TAG));
    assert_eq!(number(inbox, "INBOX_LEN"), INBOX_LEN.to_string());
    assert_eq!(number(inbox, "INBOX_CAPACITY"), INBOX_CAPACITY.to_string());
    assert_eq!(number(inbox, "FINAL_SECONDS"), FINAL_SECONDS.to_string());
    assert_eq!(
        number(inbox, "MAX_CREDITS_PER_CALL"),
        MAX_CREDITS_PER_CALL.to_string()
    );
    assert_eq!(
        declared(inbox, "DEPOSIT_AUTHORITY_SEED"),
        text(DEPOSIT_AUTHORITY_SEED)
    );
    assert_eq!(declared(inbox, "CURSOR_SEED"), text(CURSOR_SEED));
    assert_eq!(declared(inbox, "CURSOR_TAG"), text(&CursorData::TAG));
    assert_eq!(number(inbox, "CURSOR_LEN"), CURSOR_LEN.to_string());
}

use crate::instructions::v4_deposit_claims::{DepositClaimData, DEPOSIT_CLAIM_SEED};
use crate::instructions::v4_inbox::{claim_into, InboxClaimV4};
use ephemeral_rollups_sdk::consts::{EPHEMERAL_VAULT_ID, MAGIC_PROGRAM_ID};

/// A ready claim of `owner` at its address, holding `amount`.
fn claim_of(owner: &Pubkey, amount: u64) -> AccountInfo<'static> {
    let info = stamped(
        DepositClaimData::TAG,
        DEPOSIT_CLAIM_SEED,
        owner.as_ref(),
        0,
        DepositClaimData::LEN,
    );
    {
        let mut claim = load_mut::<DepositClaimData>(&info, Scope::Owner(owner)).unwrap();
        claim.depositor = owner.to_bytes();
        claim.amount = amount;
    }
    info
}

fn claimed(claim: &AccountInfo<'static>, owner: &Pubkey) -> (u64, u64) {
    let claim = load::<DepositClaimData>(claim, Scope::Owner(owner)).unwrap();
    (claim.amount, claim.records)
}

impl Rollup {
    fn claim(&self, view: AccountInfo<'static>, claim: AccountInfo<'static>, now: i64) -> Outcome {
        let accounts = InboxClaimV4 {
            exchange: Account::try_from(leak(self.exchange.clone())).unwrap(),
            root4: UncheckedAccount::try_from(leak(self.root4.clone())),
            meter: UncheckedAccount::try_from(leak(self.meter.clone())),
            cursor: UncheckedAccount::try_from(leak(self.cursor.clone())),
            inbox: UncheckedAccount::try_from(leak(self.base.inbox.clone())),
            ledger: UncheckedAccount::try_from(leak(self.ledger.clone())),
            view: UncheckedAccount::try_from(leak(view)),
            claim: UncheckedAccount::try_from(leak(claim)),
            rent_vault: UncheckedAccount::try_from(leak(at(EPHEMERAL_VAULT_ID))),
            magic_program: UncheckedAccount::try_from(leak(at(MAGIC_PROGRAM_ID))),
        };
        claim_into(&accounts, now).map_err(ProgramError::from)
    }
}

#[test]
fn a_depositor_who_closes_its_view_after_the_mark_holds_up_no_one_and_keeps_its_deposit_as_a_claim()
{
    let rollup = Rollup::open();
    let leaver = Pubkey::new_unique();
    let stayer = Pubkey::new_unique();
    let (view, seat) = rollup.seated(&stayer);
    rollup.deposit(leaver, 500);
    rollup.deposit(stayer, 300);
    let gone = || at(view_address(&leaver));
    rollup.credit(vec![gone(), view.clone()], FINAL).unwrap();
    assert_eq!(
        (rollup.cursor().next_seq(), rollup.collateral_of(seat)),
        (1, 0),
        "the closed view holds every record behind it"
    );
    let claim = claim_of(&leaver, 0);
    let before = rollup.state();
    let refusals = [
        (
            "not yet final",
            gone(),
            claim.clone(),
            FINAL - 1,
            OrderbookError::InboxNotStuck,
        ),
        (
            "a view at another address",
            at(Pubkey::new_unique()),
            claim.clone(),
            FINAL,
            OrderbookError::InboxViewMismatch,
        ),
        (
            "creditable now",
            view_of(&leaver, &leaver, NO_SEAT),
            claim.clone(),
            FINAL,
            OrderbookError::InboxNotStuck,
        ),
        (
            "another depositor's claim",
            gone(),
            claim_of(&stayer, 0),
            FINAL,
            OrderbookError::WrongDerivation,
        ),
    ];
    for (what, view, claim, now, error) in refusals {
        assert_eq!(
            rollup.claim(view, claim, now),
            refused_with(error),
            "{what}"
        );
        assert_eq!(rollup.state(), before, "{what}");
    }
    assert_eq!(claimed(&claim, &leaver), (0, 0));
    rollup.claim(gone(), claim.clone(), FINAL).unwrap();
    let cursor = rollup.cursor();
    assert_eq!(
        (cursor.next_seq(), cursor.credited_total(), rollup.booked()),
        (2, 500, 500),
        "the record left the queue, booked in the meter as a credit is"
    );
    assert_eq!(claimed(&claim, &leaver), (500, 1));
    rollup.credit(vec![view.clone()], FINAL).unwrap();
    assert_eq!(
        (rollup.collateral_of(seat), rollup.booked()),
        (300, 800),
        "the record behind it is credited"
    );
}

#[test]
fn a_record_that_waits_only_for_the_cap_stays_in_the_queue_and_no_claim_takes_it() {
    let rollup = Rollup::new(CORE4 | INBOX_CREDIT, 400, false);
    let owner = Pubkey::new_unique();
    rollup.deposit(owner, 500);
    let before = rollup.state();
    assert_eq!(
        rollup.claim(at(view_address(&owner)), claim_of(&owner, 0), FINAL),
        refused_with(OrderbookError::InboxNotStuck),
        "booking it would pass the cap, which only a cap rise clears"
    );
    assert_eq!(rollup.state(), before);
}

fn credit_claim_accounts(
    rollup: &Rollup,
    owner: Pubkey,
    view: AccountInfo<'static>,
    claim: AccountInfo<'static>,
) -> Vec<AccountInfo<'static>> {
    vec![
        signer(owner),
        rollup.exchange.clone(),
        rollup.root4.clone(),
        rollup.ledger.clone(),
        view,
        claim,
        at(EPHEMERAL_VAULT_ID),
        at(MAGIC_PROGRAM_ID),
    ]
}

#[test]
fn only_the_depositor_credits_its_claim_to_a_seat_and_the_meter_is_not_booked_twice() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let claim = claim_of(&owner, 500);
    load_mut::<Meter>(&rollup.meter, Scope::Global)
        .unwrap()
        .booked = 500;
    let data = || crate::instruction::CreditClaimV4 {}.data();
    let view = view_of(&owner, &owner, NO_SEAT);
    let stranger = Pubkey::new_unique();
    let before = rollup.state();
    assert!(
        run(
            credit_claim_accounts(&rollup, stranger, view.clone(), claim.clone()),
            data()
        )
        .is_err(),
        "another signer names neither the depositor's view nor its claim"
    );
    assert_eq!(
        run(
            credit_claim_accounts(&rollup, owner, view.clone(), claim_of(&owner, 0)),
            data()
        ),
        refused_with(OrderbookError::DepositClaimEmpty)
    );
    assert_eq!(rollup.state(), before);
    let head = rollup.free_head();
    run(
        credit_claim_accounts(&rollup, owner, view.clone(), claim.clone()),
        data(),
    )
    .unwrap();
    let seat = load::<ViewData>(&view, Scope::Owner(&owner)).unwrap().seat;
    assert_eq!(seat + 1, head, "the view took the free seat");
    assert_eq!(rollup.collateral_of(seat), 500);
    assert_eq!(claimed(&claim, &owner).0, 0);
    assert_eq!(
        rollup.booked(),
        500,
        "booked once, when the record left the queue"
    );
    let paused = Rollup::new(CORE4 | INBOX_CREDIT, u64::MAX >> 2, true);
    assert_eq!(
        run(
            credit_claim_accounts(
                &paused,
                owner,
                view_of(&owner, &owner, NO_SEAT),
                claim_of(&owner, 500)
            ),
            data()
        ),
        refused_with(OrderbookError::ExchangePaused)
    );
    let closed = Rollup::new(CORE4, u64::MAX >> 2, false);
    assert_eq!(
        run(
            credit_claim_accounts(
                &closed,
                owner,
                view_of(&owner, &owner, NO_SEAT),
                claim_of(&owner, 500)
            ),
            data()
        ),
        refused_with(OrderbookError::FeatureGateClosed)
    );
}

#[test]
fn only_the_depositor_takes_its_claim_back_to_an_account_it_holds_and_the_meter_books_it_out() {
    let rollup = Rollup::open();
    let owner = Pubkey::new_unique();
    let mint = rollup.base.mint;
    let authority =
        Pubkey::find_program_address(&[CUSTODY_SEED, &0u64.to_le_bytes()], &crate::ID).0;
    load_mut::<Meter>(&rollup.meter, Scope::Global)
        .unwrap()
        .booked = 500;
    let claim = claim_of(&owner, 500);
    let custody = token(rollup.custody, &mint, &authority, 500);
    let accounts = |signed: Pubkey, to: AccountInfo<'static>, claim: AccountInfo<'static>| {
        vec![
            signer(signed),
            rollup.exchange.clone(),
            rollup.root4.clone(),
            claim,
            at(authority),
            custody.clone(),
            to,
            at(TOKEN_PROGRAM_ID),
            rollup.meter.clone(),
            rollup.cursor.clone(),
            at(EPHEMERAL_VAULT_ID),
            at(MAGIC_PROGRAM_ID),
        ]
    };
    let data = || crate::instruction::RefundClaimV4 {}.data();
    let stranger = Pubkey::new_unique();
    let meter = bytes_of(&rollup.meter);
    assert!(
        run(
            accounts(stranger, holding(&stranger, &mint, 0), claim.clone()),
            data()
        )
        .is_err(),
        "another signer names no claim of its own"
    );
    assert_eq!(
        run(
            accounts(owner, holding(&stranger, &mint, 0), claim.clone()),
            data()
        ),
        refused_with(OrderbookError::WrongTokenAccountOwner),
        "the payout goes only to an account the depositor holds"
    );
    assert_eq!(
        run(
            accounts(owner, holding(&owner, &mint, 0), claim_of(&owner, 0)),
            data()
        ),
        refused_with(OrderbookError::DepositClaimEmpty)
    );
    assert_eq!(bytes_of(&rollup.meter), meter);
    let to = holding(&owner, &mint, 0);
    run(accounts(owner, to.clone(), claim.clone()), data()).unwrap();
    assert_eq!(
        (claimed(&claim, &owner).0, rollup.booked()),
        (0, 0),
        "the claim is paid and booked out"
    );
    assert_eq!(bytes_of(&to)[64..72], 500u64.to_le_bytes());
}

#[test]
fn a_test_build_cannot_target_the_chain() {
    assert!(include_str!("custody.rs")
        .contains("#[cfg(all(test, target_os = \"solana\"))]\ncompile_error!("));
}
