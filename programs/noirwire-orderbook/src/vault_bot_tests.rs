//! The vault's bot key trades the vault seat and moves none of its money. Every call that
//! moves cash is tried with the bot key against the vault seat; each is refused by name and
//! leaves the ledger and the vault account byte for byte as they were.
//!
//! `vault_claim_v4` runs through `entry`. The other calls read the clock or a token program,
//! so what runs here is the code that decides whose seat they act on, against a view that
//! names the vault seat for the bot, the most a signer could ever claim.

use anchor_lang::prelude::*;
use anchor_lang::InstructionData;
use bytemuck::Zeroable;
use noirwire_orderbook_engine::{
    deposit as engine_deposit, open_vault_seats, take_seat, wait_bits_of, Asset, Hold, MarketRisk,
    Trader, Vault, VaultLimits, MARKETS, VAULT_MODE_ALLOWLIST, VAULT_SHARE_MAX,
};

use crate::errors::OrderbookError;
use crate::growth_tests::{
    at, bytes_of, exchange_account, ledger_of, live_exchange, refused_with, run, signer, write,
};
use crate::instructions::trader::{debit_view_held, SeatPool};
use crate::instructions::trading::TransferInput;
use crate::instructions::v4_exits::transfer_next;
use crate::instructions::v4_seats::close_next_seat;
use crate::instructions::v4_vault::VaultData;
use crate::loader::{load_mut, load_next_ledger_mut, Scope};
use crate::market::env;
use crate::pool::{sidecar_len, SidecarData, HOME_PAGES_ON, SIDECAR_SEED};
use crate::state::RollupAccount;
use crate::state::{Exchange, TokenInfo, ViewData, LAYOUT_V4, MIN_SEATS};
use crate::trigger_tests::{global, stamped};
use crate::v4::{Root4Data, CORE4};
use crate::view::{seated_index, unseat, use_order_key};
use crate::withdraw_tests::read_only;

const NOW: i64 = 1_000_000;
const VAULT_CASH: u64 = 1_000;
const HOLDER_CLAIM: u64 = 500;
const BOT: Pubkey = Pubkey::new_from_array([0xB0; 32]);
const HOLDER: Pubkey = Pubkey::new_from_array([0x07; 32]);
const ADMIN: Pubkey = Pubkey::new_from_array([0xAD; 32]);

/// A bootstrapped vault with the bot key set: `VAULT_CASH` on the vault seat, and
/// `HOLDER_CLAIM` owed to a holder from the escrow seat. The bot has a funded seat too.
struct Floor {
    exchange: Exchange,
    root4: AccountInfo<'static>,
    ledger: AccountInfo<'static>,
    vault: AccountInfo<'static>,
    sidecar: AccountInfo<'static>,
    seat: u32,
    bot_seat: u32,
    holder_seat: u32,
}

impl Floor {
    fn new() -> Floor {
        let mut exchange = Exchange {
            layout: LAYOUT_V4,
            ..live_exchange(ADMIN)
        };
        exchange.quote.ok_until = i64::MAX;
        exchange.tokens[0] = TokenInfo {
            mint: Pubkey::new_unique(),
            custody: Pubkey::new_unique(),
            ..TokenInfo::default()
        };
        let root4 = global::<Root4Data>();
        load_mut::<Root4Data>(&root4, Scope::Global).unwrap().gates = CORE4;
        let ledger = ledger_of(MIN_SEATS);
        let vault = global::<VaultData>();
        let vault_owner = vault.key.to_bytes();
        let (seat, bot_seat, holder_seat) = {
            let mut loaded = load_next_ledger_mut(&exchange, &ledger).unwrap();
            let seats = open_vault_seats(&mut loaded.engine(), &vault_owner).unwrap();
            let mut funded = |owner: &Pubkey| {
                let seat = take_seat(&mut loaded.engine(), &owner.to_bytes()).unwrap();
                engine_deposit(&mut loaded.engine(), seat, Asset::Collateral, 10_000).unwrap();
                seat
            };
            let bot_seat = funded(&BOT);
            let holder_seat = funded(&HOLDER);
            let risks = vec![MarketRisk::NONE; MARKETS];
            let env = env(&exchange, NOW, &risks);
            let limits = VaultLimits {
                cap_total: 1 << 40,
                cap_holder: 1 << 40,
                min_dep: 1,
                floor: 1,
                epoch_seconds: 86_400,
                impair_grace: 86_400,
                mark_age: 60,
            };
            let mut core = Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap();
            let state = &mut load_mut::<VaultData>(&vault, Scope::Global).unwrap().state;
            state.init(seats, &limits, NOW).unwrap();
            let holder = HOLDER.to_bytes();
            let funder = Trader {
                seat: holder_seat,
                owner: &holder,
            };
            state
                .bootstrap(
                    &mut core,
                    &mut loaded.engine(),
                    None,
                    &env,
                    &vault_owner,
                    funder,
                    VAULT_CASH,
                    VAULT_CASH,
                )
                .unwrap();
            state.set_door(VAULT_MODE_ALLOWLIST).unwrap();
            state.allow(&holder, true).unwrap();
            state
                .request_deposit(
                    &mut core,
                    &mut loaded.engine(),
                    None,
                    &env,
                    &vault_owner,
                    funder,
                    HOLDER_CLAIM,
                )
                .unwrap();
            state.cancel_deposit(&mut core, &holder, NOW).unwrap();
            state.set_bot(&BOT.to_bytes());
            (seats.0, bot_seat, holder_seat)
        };
        Floor {
            exchange,
            root4,
            ledger,
            vault,
            sidecar: stamped(
                SidecarData::TAG,
                SIDECAR_SEED,
                &[],
                0,
                sidecar_len(MIN_SEATS).unwrap(),
            ),
            seat,
            bot_seat,
            holder_seat,
        }
    }

    fn custody(&self) -> (Vec<u8>, Vec<u8>) {
        (bytes_of(&self.ledger), bytes_of(&self.vault))
    }

    fn vault_cash(&self) -> i64 {
        load_next_ledger_mut(&self.exchange, &self.ledger)
            .unwrap()
            .seats[self.seat as usize]
            .collateral
    }

    /// The bot's own view, made to name the vault seat.
    fn view_naming_the_vault_seat(&self) -> ViewData {
        let mut view = ViewData::zeroed();
        view.owner = BOT.to_bytes();
        unseat(&mut view);
        view.seat = self.seat;
        view.used = 1;
        view
    }

    fn claim(
        &self,
        claimant: AccountInfo<'static>,
        seat: u32,
    ) -> core::result::Result<(), ProgramError> {
        self.claim_naming(claimant, seat, read_only(&self.sidecar))
    }

    /// `vault_claim_v4` into `seat`, the sidecar named as `sidecar`.
    fn claim_naming(
        &self,
        claimant: AccountInfo<'static>,
        seat: u32,
        sidecar: AccountInfo<'static>,
    ) -> core::result::Result<(), ProgramError> {
        let accounts = vec![
            claimant,
            exchange_account(self.exchange.clone()),
            self.vault.clone(),
            self.ledger.clone(),
            self.root4.clone(),
            sidecar,
        ];
        run(accounts, crate::instruction::VaultClaimV4 { seat }.data())
    }

    /// The pool turned on, the sidecar's rows set up for the ledger.
    fn pool_on(&self) {
        load_mut::<Root4Data>(&self.root4, Scope::Global)
            .unwrap()
            .home_pages = HOME_PAGES_ON;
        let seats = u32::try_from(MIN_SEATS).unwrap();
        write(&self.sidecar, 16, &seats.to_le_bytes());
        write(&self.sidecar, 20, &seats.to_le_bytes());
    }

    fn wait_bits(&self, seat: u32) -> u8 {
        wait_bits_of(&bytes_of(&self.sidecar)[SidecarData::LEN..], seat).unwrap()
    }
}

/// A claim reads no risk row, so once the pool is on it binds the claimant's seat to
/// every group: its next withdrawal waits on exactly the groups then waiting. It names the
/// sidecar writable for that (`PrincipalUnnamed` otherwise, writing nothing); before the
/// pool is on the sidecar is named read only and never read.
#[test]
fn vault_claim_v4_binds_the_claimant_to_every_waiting_group() {
    let floor = Floor::new();
    floor.pool_on();
    let before = (floor.custody(), bytes_of(&floor.sidecar));
    assert_eq!(
        floor.claim(signer(HOLDER), floor.holder_seat),
        refused_with(OrderbookError::PrincipalUnnamed)
    );
    assert_eq!((floor.custody(), bytes_of(&floor.sidecar)), before);
    assert_eq!(
        floor.claim_naming(signer(HOLDER), floor.holder_seat, floor.sidecar.clone()),
        Ok(())
    );
    assert_eq!(floor.wait_bits(floor.holder_seat), 0b111);
    assert_eq!(floor.wait_bits(floor.bot_seat), 0, "no other seat is bound");
}

#[test]
fn a_claim_signed_by_the_bot_key_takes_nothing_from_the_vault() {
    let floor = Floor::new();
    let before = floor.custody();
    for (seat, error) in [
        (floor.seat, OrderbookError::VaultSeat),
        (floor.bot_seat, OrderbookError::VaultNothingPending),
        (floor.holder_seat, OrderbookError::NotSeatOwner),
    ] {
        assert_eq!(
            floor.claim(signer(BOT), seat),
            refused_with(error),
            "into seat {seat}"
        );
        assert_eq!(floor.custody(), before, "into seat {seat}");
    }
    assert_eq!(floor.claim(signer(HOLDER), floor.holder_seat), Ok(()));
    assert_ne!(floor.custody(), before, "the holder's own claim is paid");
    assert_eq!(floor.vault_cash(), VAULT_CASH as i64);
}

#[test]
fn a_withdrawal_by_the_bot_cannot_debit_the_vault_seat() {
    let floor = Floor::new();
    let before = floor.custody();
    let mut view = floor.view_naming_the_vault_seat();
    let stored = view;
    let risks = vec![MarketRisk::NONE; MARKETS];
    let mut ledger = load_next_ledger_mut(&floor.exchange, &floor.ledger).unwrap();
    let refused = debit_view_held(
        &env(&floor.exchange, NOW, &risks),
        &mut view,
        &mut ledger.engine(),
        Asset::Collateral,
        1,
        SeatPool::Off,
        &Hold::default(),
    );
    assert_eq!(refused.unwrap_err(), error!(OrderbookError::NotSeated));
    drop(ledger);
    assert_eq!(floor.custody(), before);
    assert_eq!(bytemuck::bytes_of(&view), bytemuck::bytes_of(&stored));
}

#[test]
fn the_bot_key_is_no_order_key_of_a_view_it_was_not_installed_in() {
    let mut view = ViewData::zeroed();
    view.owner = HOLDER.to_bytes();
    let stored = view;
    assert_eq!(
        use_order_key(&mut view, &BOT, &Pubkey::new_unique()).unwrap_err(),
        error!(OrderbookError::NotOrderKey)
    );
    assert_eq!(bytemuck::bytes_of(&view), bytemuck::bytes_of(&stored));
}

#[test]
fn a_move_to_spot_by_the_bot_cannot_debit_the_vault_seat() {
    let floor = Floor::new();
    let before = floor.custody();
    let mut view = floor.view_naming_the_vault_seat();
    let refused = transfer_next(
        &floor.exchange,
        &floor.root4,
        &floor.ledger,
        &mut view,
        &BOT.to_bytes(),
        NOW,
        &[],
        0,
        TransferInput {
            to_collateral: false,
            spot_token: 0,
            amount: 1,
        },
    );
    assert_eq!(refused.unwrap_err(), error!(OrderbookError::NotSeated));
    assert_eq!(floor.custody(), before);
}

/// `set_margin_mode_v4` and `move_isolated_v4` act on the seat `seated_index` answers.
#[test]
fn no_view_of_the_bot_answers_with_the_vault_seat_for_a_margin_move() {
    let floor = Floor::new();
    let view = floor.view_naming_the_vault_seat();
    let ledger = load_next_ledger_mut(&floor.exchange, &floor.ledger).unwrap();
    assert_eq!(
        seated_index(&view, &ledger.seats).unwrap_err(),
        error!(OrderbookError::NotSeated)
    );
}

#[test]
fn a_close_by_the_bot_cannot_give_back_the_vault_seat() {
    let floor = Floor::new();
    let before = floor.custody();
    let bot = BOT.to_bytes();
    let trader = Trader {
        seat: floor.seat,
        owner: &bot,
    };
    let sidecar = at(Pubkey::new_unique());
    let mut ledger = load_next_ledger_mut(&floor.exchange, &floor.ledger).unwrap();
    let refused = close_next_seat(false, &sidecar, &mut ledger.engine(), trader);
    assert_eq!(refused.unwrap_err(), error!(OrderbookError::NotSeatOwner));
    drop(ledger);
    assert_eq!(floor.custody(), before);
}

/// The vault seat's owner is the vault's address, which no key signs for.
#[test]
fn the_vault_address_cannot_be_named_as_an_owner_without_its_signature() {
    let floor = Floor::new();
    let before = floor.custody();
    let unsigned = || at(*floor.vault.key);
    let not_signed = Err(ProgramError::Custom(
        anchor_lang::error::ErrorCode::AccountNotSigner.into(),
    ));
    assert_eq!(floor.claim(unsigned(), floor.seat), not_signed);
    for data in [
        crate::instruction::WithdrawV4 {
            asset: crate::instructions::trader::AssetKind::Collateral,
            amount: 1,
        }
        .data(),
        crate::instruction::CloseTraderV4 {}.data(),
    ] {
        assert_eq!(run(vec![unsigned()], data), not_signed);
    }
    assert_eq!(floor.custody(), before);
}
