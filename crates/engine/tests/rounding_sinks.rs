//! Where a division leaves a remainder, it stays with the fee seat, the insurance seat or
//! the vault's remaining holders, never with whoever chooses how an amount is cut up: the
//! taker or the maker who slices a fill, the counterparty who fills an order in pieces, the
//! holder who splits a request over several holders, the depositor at the holder cap.
//! Where a rounding only judges (a reach, a recorded gap, a value read at request time),
//! the judgment is the exact one, or is made again exactly before anything moves.

mod common;

use bytemuck::Zeroable;
use common::*;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const PLENTY: u64 = u64::MAX;

fn open_vault(cap_holder: u64, equity: u64, locked: u64) -> Vault {
    let mut vault = Vault::new(PLENTY, cap_holder, 1, 1, VAULT_SHARE_MAX).unwrap();
    assert_eq!(vault.bootstrap(equity, locked), VaultOutcome::Done);
    vault.set_mode(VaultMode::Open);
    vault
}

fn sealed(vault: &mut Vault, equity: u64) -> VaultSeal {
    match vault.seal(equity, PLENTY) {
        Ok(VaultOutcome::Sealed(seal)) => seal,
        other => panic!("the seal did not run: {other:?}"),
    }
}

/// The value of `shares` at the vault's price, rounded down, as a request reads it.
fn value_of(vault: &Vault, shares: u64) -> u64 {
    (u128::from(shares) * u128::from(vault.equity) / u128::from(vault.total)) as u64
}

/// Three shares at 1,011 atoms for 303 are worth 10.0099 atoms, read as 10, so a request
/// of 337 atoms meets the cap of 347 exactly. The close mints the 337 atoms exactly 101
/// shares, and 104 shares at its price are 347.0099 atoms: 104 * 1,011 = 105,144 is more
/// than 347 * 303 = 105,141, so nothing is minted and the deposit is refunded.
#[test]
fn a_holder_cap_passed_only_by_the_rounded_down_holder_value_is_refunded_whole_at_the_close() {
    let mut vault = open_vault(347, 1_000, 300);
    assert_eq!(vault.request_deposit(1, 11), Ok(VaultOutcome::Done));
    assert_eq!(sealed(&mut vault, 1_000).minted, 3, "11 * 300 / 1,000");
    assert_eq!((vault.total, vault.equity), (303, 1_011));

    assert_eq!(value_of(&vault, 3), 10);
    assert_eq!(vault.request_deposit(1, 337), Ok(VaultOutcome::Done));
    let seal = sealed(&mut vault, 1_011);
    assert_eq!((seal.minted, seal.refunded, seal.priced), (0, 337, 0));
    let holder = vault.holder(1);
    assert_eq!((holder.shares, holder.claim), (3, 337));
    assert_eq!((vault.total, vault.equity), (303, 1_011));
}

/// A vault whose holders `1..` hold `held` shares each, minted at exactly one atom a
/// share, then closed at `struck` with nothing pending, so its price is whatever `struck`
/// makes it.
fn holding(held: &[u64], struck: u64) -> Vault {
    let mut vault = open_vault(PLENTY, 1_000, 1_000);
    for (at, shares) in held.iter().enumerate() {
        vault.request_deposit(at as u64 + 1, *shares).unwrap();
    }
    let minted = sealed(&mut vault, 1_000).minted;
    assert_eq!(minted, held.iter().sum::<u64>());
    sealed(&mut vault, struck);
    vault
}

/// The price per share at a close never falls for the holders who stay: the equity after
/// it, per share after it, is at least the struck equity per share before it.
fn price_kept(vault: &Vault, struck: u64, total_before: u64) -> bool {
    vault.total == 0
        || u128::from(vault.equity) * u128::from(total_before)
            >= u128::from(struck) * u128::from(vault.total)
}

fn held_and_asked() -> impl Strategy<Value = (u64, u64)> {
    (1u64..5_000).prop_flat_map(|held| (Just(held), 1..=held))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// The value a deposit request reads is rounded down, by under one atom, but the close
    /// checks the cap again on the exact figures, so no mint ever leaves its holder past the
    /// cap at the close's own price.
    #[test]
    fn no_close_mints_a_holder_past_its_cap_at_the_closing_price(
        boot_equity in 1u64..10_000,
        boot_locked in 1u64..10_000,
        first in 1u64..10_000,
        first_close in 1u64..20_000,
        headroom in 1u64..20_000,
        slack in 0u64..=2,
        second_close in 1u64..20_000,
    ) {
        let cap = first + headroom;
        let mut vault = open_vault(cap, boot_equity, boot_locked);
        prop_assert_eq!(vault.request_deposit(1, first), Ok(VaultOutcome::Done));
        sealed(&mut vault, first_close);
        let value = value_of(&vault, vault.holder(1).shares);
        prop_assume!(value + slack < cap);
        prop_assert_eq!(vault.request_deposit(1, cap - value - slack), Ok(VaultOutcome::Done));
        let total = vault.total;
        let shares_before = vault.holder(1).shares;
        let seal = sealed(&mut vault, second_close);
        let shares = vault.holder(1).shares;
        prop_assert_eq!(shares, shares_before + seal.minted);
        if seal.minted > 0 {
            prop_assert!(
                u128::from(shares) * u128::from(second_close) <= u128::from(cap) * u128::from(total)
            );
        }
    }

    /// One withdrawal split over several holders is paid no more than the same shares asked
    /// for by one holder: each part is rounded down on its own. What the parts leave over
    /// stays with the vault, whose price per share does not fall.
    #[test]
    fn splitting_a_withdrawal_over_holders_pays_no_more_than_one_request(
        parts in prop::collection::vec(held_and_asked(), 1..8),
        struck in 1u64..50_000,
        close in 1u64..50_000,
    ) {
        let held: Vec<u64> = parts.iter().map(|(held, _)| *held).collect();
        let mut split = holding(&held, struck);
        let mut whole = holding(&[held.iter().sum()], struck);
        prop_assert_eq!((split.total, split.equity), (whole.total, whole.equity));
        let total = split.total;
        for (at, (_, asked)) in parts.iter().enumerate() {
            prop_assert_eq!(split.request_withdraw(at as u64 + 1, *asked), Ok(VaultOutcome::Done));
        }
        let asked: u64 = parts.iter().map(|(_, asked)| *asked).sum();
        prop_assert_eq!(whole.request_withdraw(1, asked), Ok(VaultOutcome::Done));
        let (by_parts, at_once) = (sealed(&mut split, close), sealed(&mut whole, close));
        prop_assert!(by_parts.paid <= at_once.paid, "{:?} against {:?}", by_parts, at_once);
        prop_assert!(
            u128::from(by_parts.paid) * u128::from(total) <= u128::from(by_parts.burned) * u128::from(close)
        );
        prop_assert!(price_kept(&split, close, total));
        prop_assert!(price_kept(&whole, close, total));
    }

    /// One deposit split over several holders mints no more shares than the same atoms
    /// deposited by one holder: each part is rounded down on its own, and a part that mints
    /// nothing is refunded. What the parts leave over stays with the vault, whose price per
    /// share does not fall for the holder who was there before.
    #[test]
    fn splitting_a_deposit_over_holders_mints_no_more_than_one_request(
        amounts in prop::collection::vec(1u64..5_000, 1..8),
        struck in 1u64..50_000,
        close in 1u64..50_000,
    ) {
        let mut split = holding(&[1_000], struck);
        let mut whole = split.clone();
        let total = split.total;
        for (at, amount) in amounts.iter().enumerate() {
            prop_assert_eq!(split.request_deposit(at as u64 + 2, *amount), Ok(VaultOutcome::Done));
        }
        prop_assert_eq!(whole.request_deposit(2, amounts.iter().sum()), Ok(VaultOutcome::Done));
        let (by_parts, at_once) = (sealed(&mut split, close), sealed(&mut whole, close));
        prop_assert!(by_parts.minted <= at_once.minted, "{:?} against {:?}", by_parts, at_once);
        prop_assert!(
            u128::from(by_parts.minted) * u128::from(close) <= u128::from(by_parts.priced) * u128::from(total)
        );
        prop_assert!(price_kept(&split, close, total));
        prop_assert!(price_kept(&whole, close, total));
    }
}

const VAULT_OWNER: [u8; 32] = [0xAA; 32];

struct VaultRig {
    w: World,
    vault: Box<VaultState>,
    core: Box<Vault>,
}

fn vault_env<'a>(w: &World, risks: &'a [MarketRisk]) -> Env<'a> {
    Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: 8,
        markets: risks,
        hash: sha,
    }
}

impl VaultRig {
    /// A vault open to anyone on a fee-free perp with a tick of one, bootstrapped with
    /// `boot` atoms for `boot` shares.
    fn new(boot: u64) -> VaultRig {
        let mut params = free_perp();
        params.tick = 1;
        let mut w = World::new(16, 8);
        w.add_market(params);
        let operator = funded(&mut w, 10 * boot);
        let seats =
            open_vault_seats(&mut ledger(&mut w.header, &mut w.seats), &VAULT_OWNER).unwrap();
        w.keys[seats.0 as usize] = VAULT_OWNER;
        w.keys[seats.1 as usize] = VAULT_OWNER;
        let limits = VaultLimits {
            cap_total: 1 << 40,
            cap_holder: 1 << 40,
            min_dep: 1,
            floor: 1,
            epoch_seconds: 86_400,
            impair_grace: 86_400,
            mark_age: 60,
        };
        let mut vault = Box::new(VaultState::zeroed());
        vault.init(seats, &limits, w.now).unwrap();
        vault.mode = VAULT_MODE_OPEN;
        let mut core = Box::new(Vault::new(0, 0, 0, 0, VAULT_SHARE_MAX).unwrap());
        let key = w.key(operator);
        let risks = w.risks();
        let env = vault_env(&w, &risks);
        vault
            .bootstrap(
                &mut core,
                &mut ledger(&mut w.header, &mut w.seats),
                None,
                &env,
                &VAULT_OWNER,
                Trader {
                    seat: operator,
                    owner: &key,
                },
                boot,
                boot,
            )
            .unwrap();
        w.check_invariants();
        VaultRig { w, vault, core }
    }

    fn deposit(&mut self, seat: u32, amount: u64) {
        let key = self.w.key(seat);
        let risks = self.w.risks();
        let env = vault_env(&self.w, &risks);
        let w = &mut self.w;
        self.vault
            .request_deposit(
                &mut self.core,
                &mut ledger(&mut w.header, &mut w.seats),
                None,
                &env,
                &VAULT_OWNER,
                Trader { seat, owner: &key },
                amount,
            )
            .unwrap();
        self.w.check_invariants();
    }

    fn withdraw(&mut self, seat: u32, shares: u64) {
        let key = self.w.key(seat);
        self.vault
            .request_withdraw(&mut self.core, &key, shares, self.w.now)
            .unwrap();
    }

    /// The close at the cutoff, every mark published then.
    fn close(&mut self) -> VaultClose {
        self.w.now = self.vault.next_cutoff;
        let now = self.w.now;
        for market in &mut self.w.markets {
            market.price.publish_time = now;
        }
        let risks = self.w.risks();
        let env = vault_env(&self.w, &risks);
        let w = &mut self.w;
        let closed = self
            .vault
            .close_epoch(
                &mut self.core,
                &mut ledger(&mut w.header, &mut w.seats),
                None,
                &env,
                &VAULT_OWNER,
            )
            .unwrap();
        self.w.check_invariants();
        closed
    }

    /// The vault seat buys `lots` at `mark`, the mark, as the maker, so it pays no fee and
    /// its equity does not move.
    fn vault_buys(&mut self, lots: u64, mark: u64) {
        self.w.set_price(0, mark);
        let seller = funded(&mut self.w, 1 << 30);
        let seat = self.vault.seat;
        self.w.place(0, seat, limit(Side::Bid, mark, lots)).unwrap();
        let sold = self.w.place(0, seller, ioc(Side::Ask, mark, lots)).unwrap();
        assert_eq!(sold.filled, lots);
    }
}

/// 1,000 atoms bootstrap 1,000 shares and a holder's 2,000 atoms mint 2,000 more, so a
/// share is worth one atom. Thirteen lots at a mark of 1,001 need 1,301.3 atoms of initial
/// margin: the vault seat can give up 3,000 - 1,302 = 1,698 atoms, and 1,699 would leave it
/// 1,301, under the margin, so a withdrawal of 1,699 shares is returned unpaid.
#[test]
fn a_vault_pays_withdrawals_down_to_its_initial_margin_and_not_one_atom_past_it() {
    let initial_margin_times_bps = 13 * 1_001 * 1_000;
    for (asked, paid) in [(1_698u64, 1_698u64), (1_699, 0)] {
        let mut rig = VaultRig::new(1_000);
        let holder = funded(&mut rig.w, 10_000);
        rig.deposit(holder, 2_000);
        rig.close();
        rig.vault_buys(13, 1_001);
        let seat = rig.vault.seat;
        assert_eq!(rig.w.equity(seat), 3_000);
        rig.withdraw(holder, asked);
        let closed = rig.close();
        assert_eq!(closed.struck, 3_000);
        let burned = if paid > 0 { asked } else { 0 };
        assert_eq!((closed.seal.burned, closed.seal.paid), (burned, paid));
        let left = rig.w.equity(seat);
        assert_eq!(left, 3_000 - i128::from(paid));
        assert!(left * 10_000 >= initial_margin_times_bps);
        let shares = rig.vault.entry(&rig.w.key(holder)).shares;
        assert_eq!(shares, 2_000 - burned);
    }
    assert!((3_000 - 1_699) * 10_000 < initial_margin_times_bps);
}

/// A feed marked at `mark` by its first print, the market resumed, with a move limit of
/// 300 basis points.
fn feed_at(mark: i64) -> (PriceFeed, MarketParams) {
    let mut params = perp_params(0);
    params.settle_window = 900;
    let mut feed = PriceFeed::zeroed();
    let first = Observation {
        price: mark,
        publish_time: START,
    };
    sync_source(&mut feed, &mut params, &first, START).unwrap();
    resume_market(&mut params, &[]).unwrap();
    assert_eq!(params.max_move_bps, 300);
    (feed, params)
}

/// 300 basis points of 10,001 are 300.03 atoms: a print 300 atoms away follows, and one
/// 301 atoms away, 300.97 basis points, opens an incident whose recorded gap, rounded down,
/// reads as the limit itself. The limit is judged on the exact distance, never on the
/// recorded figure.
#[test]
fn a_print_a_fraction_of_a_basis_point_past_the_move_limit_opens_an_incident_recording_the_limit() {
    for (print, opens) in [
        (10_301, false),
        (10_302, true),
        (9_701, false),
        (9_700, true),
    ] {
        let (mut feed, mut params) = feed_at(10_001);
        let next = Observation {
            price: print,
            publish_time: START + 1,
        };
        sync_source(&mut feed, &mut params, &next, START + 1).unwrap();
        if opens {
            assert_eq!(params.oracle_health, ORACLE_DISLOCATED, "{print}");
            assert_eq!(feed.price.price, 10_001, "the mark stays");
            assert_eq!(feed.incident.reason, INCIDENT_MOVE_BEYOND_LIMIT);
            assert_eq!(feed.incident.gap_bps, 300);
        } else {
            assert_eq!(params.oracle_health, ORACLE_HEALTHY, "{print}");
            assert_eq!(feed.price.price, print as u64);
        }
    }
}

/// A perp whose taker fee is `fee_bps`, `insurance_bps` of it to the insurance seat, with
/// room for eight orders a side.
fn fee_market(fee_bps: u16, insurance_bps: u16) -> MarketParams {
    let mut params = free_perp();
    params.taker_fee_bps = fee_bps;
    params.fee_insurance_share_bps = insurance_bps;
    params.max_open_orders = 8;
    params
}

/// What one way of slicing a trade cost and paid: the taker's fees, what the fee seat and
/// the insurance seat gained, and the maker's and the taker's equity after.
#[derive(Debug)]
struct Taken {
    fees: i128,
    fee_seat: i128,
    insurance: i128,
    maker: i128,
    taker: i128,
}

/// The maker rests one order of each size in `quotes` at `price` and the taker takes them
/// with one order of each size in `takes`, buying when `buys`.
fn take(params: MarketParams, price: u64, buys: bool, quotes: &[u64], takes: &[u64]) -> Taken {
    let (mut w, m) = perp_world(params);
    let maker = funded(&mut w, 1 << 30);
    let taker = funded(&mut w, 1 << 30);
    let house = |w: &World| {
        (
            i128::from(w.collateral(FEE_SEAT)),
            i128::from(w.collateral(INSURANCE_SEAT)),
        )
    };
    let before = house(&w);
    let (maker_side, taker_side) = if buys {
        (Side::Ask, Side::Bid)
    } else {
        (Side::Bid, Side::Ask)
    };
    for lots in quotes {
        w.place(m, maker, limit(maker_side, price, *lots)).unwrap();
    }
    let mut fees = 0;
    for lots in takes {
        let outcome = w.place(m, taker, ioc(taker_side, price, *lots)).unwrap();
        assert_eq!(outcome.filled, *lots);
        fees += i128::from(outcome.fee_paid);
    }
    let after = house(&w);
    Taken {
        fees,
        fee_seat: after.0 - before.0,
        insurance: after.1 - before.1,
        maker: w.equity(maker),
        taker: w.equity(taker),
    }
}

/// `total` lots cut wherever `cuts` says, the first cut after the first lot.
fn partition(total: u64, cuts: &[bool]) -> Vec<u64> {
    let mut parts = vec![1];
    for cut in cuts.iter().take(total as usize - 1) {
        if *cut {
            parts.push(1);
        } else {
            *parts.last_mut().unwrap() += 1;
        }
    }
    parts
}

/// The fills that orders of `quotes` lots, resting in that order, and orders of `takes`
/// lots taking them in turn make: a fill ends wherever either order ends.
fn fill_sizes(quotes: &[u64], takes: &[u64]) -> Vec<u64> {
    let ends = |sizes: &[u64]| {
        sizes
            .iter()
            .scan(0, |sum, lots| {
                *sum += lots;
                Some(*sum)
            })
            .collect::<Vec<u64>>()
    };
    let mut cuts = ends(quotes);
    cuts.extend(ends(takes));
    cuts.sort_unstable();
    cuts.dedup();
    cuts.iter()
        .scan(0, |last, end| {
            let size = end - *last;
            *last = *end;
            Some(size)
        })
        .collect()
}

/// 30 basis points of 1,010 are 3.03 atoms, 4 a lot rounded up: 40 for ten one-lot fills
/// against 31 for one fill of ten. Half of each fee goes to the insurance seat, rounded
/// down, and the fee seat takes the rest.
#[test]
fn a_taker_who_takes_ten_lots_one_at_a_time_pays_the_rounding_of_each_to_the_house() {
    let params = fee_market(30, 5_000);
    let once = take(params, 1_010, true, &[10], &[10]);
    let sliced = take(params, 1_010, true, &[10], &[1; 10]);
    assert_eq!((once.fees, once.fee_seat, once.insurance), (31, 16, 15));
    assert_eq!(
        (sliced.fees, sliced.fee_seat, sliced.insurance),
        (40, 20, 20)
    );
    assert_eq!(sliced.maker, once.maker);
    assert_eq!(once.taker - sliced.taker, 9);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// However the maker cuts its quotes and the taker its orders, each fill's fee is
    /// rounded up on its own, so slicing never makes the taker pay less than one fill
    /// would, and every atom it pays reaches the fee seat or the insurance seat: the
    /// insurance share of each fee is rounded down and the fee seat keeps the rest. The
    /// maker pays and gains nothing either way.
    #[test]
    fn no_slicing_of_a_trade_pays_its_taker_or_maker_any_rounding(
        fee_bps in 1u16..=100,
        insurance_bps in 0u16..=10_000,
        price in (96u64..=104).prop_map(|tens| tens * 10),
        buys in any::<bool>(),
        total in 1u64..=8,
        quote_cuts in prop::collection::vec(any::<bool>(), 7),
        take_cuts in prop::collection::vec(any::<bool>(), 7),
    ) {
        let params = fee_market(fee_bps, insurance_bps);
        let (quotes, takes) = (partition(total, &quote_cuts), partition(total, &take_cuts));
        let once = take(params, price, buys, &[total], &[total]);
        let sliced = take(params, price, buys, &quotes, &takes);
        let fee_of = |lots: u64| i128::from((price * lots * u64::from(fee_bps)).div_ceil(10_000));
        let fills = fill_sizes(&quotes, &takes);
        let fees: i128 = fills.iter().map(|lots| fee_of(*lots)).sum();
        let insurance: i128 = fills
            .iter()
            .map(|lots| fee_of(*lots) * i128::from(insurance_bps) / 10_000)
            .sum();
        prop_assert_eq!(sliced.fees, fees);
        prop_assert_eq!(sliced.insurance, insurance);
        prop_assert_eq!(sliced.fee_seat + sliced.insurance, sliced.fees);
        prop_assert_eq!(once.fee_seat + once.insurance, once.fees);
        prop_assert!(sliced.fees >= once.fees);
        prop_assert_eq!(sliced.maker, once.maker);
        prop_assert_eq!(once.taker - sliced.taker, sliced.fees - once.fees);
    }
}

/// A target that bought, when `long`, or sold `lots` lots to the house seat at `MARK`
/// with `collateral` atoms, the mark then moved to `mark`; the insurance seat holds 1,000.
/// Returns (world, target, house, keeper).
fn bankrupt_against_the_house(
    long: bool,
    lots: u64,
    collateral: u64,
    mark: u64,
) -> (World, u32, u32, u32) {
    let (mut w, m) = perp_world(free_perp());
    let target = funded(&mut w, collateral);
    let house = funded(&mut w, 1_000_000);
    let keeper = funded(&mut w, 1_000_000);
    w.deposit(INSURANCE_SEAT, Asset::Collateral, 1_000).unwrap();
    if long {
        buy_from(&mut w, m, target, house, MARK, lots);
    } else {
        buy_from(&mut w, m, house, target, MARK, lots);
    }
    w.set_price(m, mark);
    (w, target, house, keeper)
}

/// The keeper liquidates `target` on market 0, the house seat taking first.
fn liquidate_with_the_house(
    w: &mut World,
    keeper: u32,
    target: u32,
    house: u32,
) -> (LiquidationOutcome, LossTally) {
    let risks = w.risks();
    let env = Env {
        now: w.now,
        exchange_paused: false,
        quote_ok: true,
        max_steps: w.max_steps,
        markets: &risks,
        hash: sha,
    };
    let key = w.key(keeper);
    let request = LiquidationRequest {
        target,
        size: u64::MAX,
        worst_price: if w.slot(target, 0).base > 0 {
            u64::MAX
        } else {
            0
        },
    };
    let rules = LossRules {
        house: Some(house),
        ..LossRules::default()
    };
    let done = {
        let mut view = w.markets[0].as_mut();
        let mut ledger = ledger(&mut w.header, &mut w.seats);
        let mut journal = Journal::new(&mut w.journal);
        liquidate_with(
            &mut ledger,
            &mut view,
            &mut journal,
            None,
            &env,
            Trader {
                seat: keeper,
                owner: &key,
            },
            &request,
            &rules,
        )
        .unwrap()
    };
    w.check_invariants();
    done
}

/// A deficit of 13 atoms over 50 lots is under one atom a lot: the house takes the lots at
/// the mark itself and pays none of it, the insurance seat pays the 13, the target ends at
/// exactly zero and the keeper gains nothing. Rounded up instead, the house would pay 50
/// and the target would keep 37.
#[test]
fn a_deficit_under_one_atom_a_lot_is_taken_by_the_house_at_the_mark_and_paid_by_insurance() {
    for (long, mark) in [(true, 899), (false, 1_101)] {
        let (mut w, target, house, keeper) = bankrupt_against_the_house(long, 50, 5_037, mark);
        assert_eq!(w.equity(target), -13);
        let (house_before, keeper_before) = (w.equity(house), w.equity(keeper));
        let (outcome, tally) = liquidate_with_the_house(&mut w, keeper, target, house);
        assert_eq!((tally.house_lots, tally.house_price), (50, mark));
        assert_eq!((outcome.liquidated, outcome.insurance_paid), (0, 13));
        assert_eq!(w.equity(house), house_before);
        assert_eq!(w.equity(keeper), keeper_before);
        assert_eq!((w.slot(target, 0).base, w.collateral(target)), (0, 0));
        assert_eq!(w.collateral(INSURANCE_SEAT), 1_000 - 13);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// However a bankrupt target's deficit divides over its lots, the house takes them at
    /// the mark moved by the deficit per lot rounded down: the house pays at most the
    /// deficit and less than one atom a lot short of it, the insurance seat pays the rest,
    /// the target ends flat at exactly zero and the keeper gains nothing. No atom of the
    /// rounding stays with the target or the keeper, and the house and the insurance seat
    /// together pay exactly the deficit.
    #[test]
    fn the_house_and_insurance_pay_exactly_a_bankrupt_targets_deficit_and_its_rounding_leaves_the_target_nothing(
        long in any::<bool>(),
        lots in 1u64..=60,
        spare in 0u64..6_000,
        past_zero in 0u64..=300,
    ) {
        let collateral = lots * 100 + spare % (lots * 100);
        let drop = collateral.div_ceil(lots) + past_zero;
        let mark = if long { MARK - drop } else { MARK + drop };
        let (mut w, target, house, keeper) = bankrupt_against_the_house(long, lots, collateral, mark);
        let deficit = i128::from(lots * drop) - i128::from(collateral);
        prop_assert_eq!(w.equity(target), -deficit);
        let (house_before, keeper_before) = (w.equity(house), w.equity(keeper));
        let (outcome, tally) = liquidate_with_the_house(&mut w, keeper, target, house);
        let per_lot = (deficit / i128::from(lots)) as u64;
        let price = if long { mark + per_lot } else { mark - per_lot };
        prop_assert_eq!((tally.house_lots, tally.house_price), (lots, price));
        let house_paid = house_before - w.equity(house);
        prop_assert_eq!(house_paid, i128::from(lots * per_lot));
        prop_assert!(house_paid <= deficit && deficit - house_paid < i128::from(lots));
        prop_assert_eq!(i128::from(outcome.insurance_paid), deficit - house_paid);
        prop_assert_eq!(outcome.liquidated, 0);
        prop_assert_eq!(w.equity(keeper), keeper_before);
        prop_assert_eq!((w.slot(target, 0).base, w.collateral(target)), (0, 0));
    }
}

const EXIT_SEATS: usize = 12;
const EXIT_BID: u64 = 990;
const EXIT_TRIGGER: u64 = 1_100;

/// A world whose market 0 is a fee-free perp with a tick of one, with the sidecar rows,
/// the pool pages and the market's trigger heap. After every call the heap and the exit
/// records agree and every invariant holds.
#[derive(Clone)]
struct Exits {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heap: Vec<u8>,
}

fn page() -> Vec<u64> {
    let slots = 32u32;
    let bytes = Pool::byte_len(slots as usize).unwrap();
    let mut storage = vec![0u64; bytes / 8];
    let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut storage)).unwrap();
    pool.grow(slots).unwrap();
    pool.set_limits(u32::MAX, u32::MAX);
    storage
}

fn store<'a>(
    rows: &'a mut [u8],
    pages: &'a mut [Vec<u64>],
    undo: &'a mut [BodyUndo],
) -> OverflowStore<'a> {
    let mut supplied = pages
        .iter_mut()
        .map(|page| bytemuck::cast_slice_mut::<u64, u8>(page.as_mut_slice()));
    let pages: [Option<&mut [u8]>; HOME_PAGES] = core::array::from_fn(|_| supplied.next());
    let mut store = OverflowStore::new(rows, pages, undo).unwrap();
    store.set_group_waits(GroupWaits::known(0));
    store
}

fn take_share(trigger: u64, share_bps: u16) -> ExitSpec {
    ExitSpec {
        kind: EXIT_TAKE_PROFIT,
        share_bps,
        trigger,
        secret: [7; 16],
        ..ExitSpec::default()
    }
}

fn whole(kind: u8, trigger: u64) -> ExitSpec {
    ExitSpec {
        kind,
        flags: SPEC_WHOLE,
        trigger,
        secret: [7; 16],
        ..ExitSpec::default()
    }
}

impl Exits {
    /// An owner long ten lots at the mark, and the seller it bought them from.
    fn new() -> (Exits, u32, u32) {
        let mut params = free_perp();
        params.tick = 1;
        params.max_open_orders = 8;
        let mut w = World::new(EXIT_SEATS, 8);
        w.add_market(params);
        let cap = 2 * EXIT_SEATS as u32 + 8;
        let mut heap = vec![0u8; TriggerHeap::byte_len(cap).unwrap()];
        TriggerHeap::init(&mut heap, cap).unwrap();
        let mut r = Exits {
            w,
            rows: vec![0; EXIT_SEATS * SIDECAR_ROW_LEN],
            pages: (0..HOME_PAGES).map(|_| page()).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
        };
        let owner = funded(&mut r.w, 1_000_000);
        let seller = funded(&mut r.w, 1_000_000);
        r.place(seller, limit(Side::Ask, MARK, 10));
        assert_eq!(r.place(owner, ioc(Side::Bid, MARK, 10)).filled, 10);
        (r, owner, seller)
    }

    fn risks(&self) -> Vec<MarketRisk> {
        let mut risks = vec![MarketRisk::NONE; MARKET_IDS];
        for market in &self.w.markets {
            risks[usize::from(market.params.market_id)] =
                MarketRisk::new(&market.params, &market.price, &market.book);
        }
        risks
    }

    fn mark(&self) -> Option<u64> {
        self.risks()[0].usable_mark(self.w.now)
    }

    fn check(&self) {
        let (mut rows, mut pages, mut undo) =
            (self.rows.clone(), self.pages.clone(), self.undo.clone());
        let mut heap = self.heap.clone();
        let store = store(&mut rows, &mut pages, &mut undo);
        let heap = TriggerHeap::open(&mut heap).unwrap();
        audit_exits(&heap, &store, &self.w.seats, 0, self.w.now).unwrap();
        self.w.check_invariants();
    }

    fn place(&mut self, seat: u32, order: NewOrder) -> PlaceOutcome {
        let key = self.w.key(seat);
        let risks = self.risks();
        let w = &mut self.w;
        let env = Env {
            now: w.now,
            exchange_paused: false,
            quote_ok: true,
            max_steps: 8,
            markets: &risks,
            hash: sha,
        };
        let placed = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let mut view = w.markets[0].as_mut();
            let mut ledger = ledger(&mut w.header, &mut w.seats);
            let mut journal = Journal::new(&mut w.journal);
            place_order_within(
                &mut ledger,
                &mut view,
                &mut journal,
                Some(&mut store),
                &env,
                Trader { seat, owner: &key },
                &order,
                MinimumNotional::EveryOrderAtItsPrice,
                Trading::Open,
                false,
                Some(&mut heap),
                &mut w.fills,
            )
            .unwrap()
        };
        self.check();
        placed
    }

    /// The seat's `order` with the exits `specs` riding on it: judged before the order
    /// runs, given to what it did once it has.
    fn place_with_exits(
        &mut self,
        seat: u32,
        order: NewOrder,
        specs: &[ExitSpec],
    ) -> (PlaceOutcome, [AttachedExit; EXITS_PER_CALL]) {
        let key = self.w.key(seat);
        let (mark, now) = (self.mark(), self.w.now);
        let plan = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[0].as_mut();
            let parents = Parents::of(&view, now);
            check_attached(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader { seat, owner: &key },
                &order,
                specs,
                Some(&parents),
            )
            .unwrap()
            .unwrap()
        };
        let placed = self.place(seat, order);
        let attached = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let mut view = self.w.markets[0].as_mut();
            attach_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &mut view,
                Trader { seat, owner: &key },
                specs,
                &plan,
                placed.resting_order_seq,
            )
            .unwrap()
        };
        self.check();
        (placed, attached)
    }

    /// Sets `spec` on the seat's position: `Ok` when an exit was made, the refusal if not.
    fn set(&mut self, seat: u32, spec: ExitSpec) -> Result<(), EngineError> {
        let key = self.w.key(seat);
        let (mark, now) = (self.mark(), self.w.now);
        let set = {
            let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
            let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
            let view = self.w.markets[0].as_mut();
            let parents = Parents::of(&view, now);
            set_exits(
                &mut self.w.seats,
                &mut store,
                &mut heap,
                &*view.params,
                mark,
                now,
                Trader { seat, owner: &key },
                &[spec],
                Some(&parents),
            )
        };
        self.check();
        set.and_then(|made| made).map(|_| ())
    }

    fn views(&mut self, seat: u32) -> Vec<ExitView> {
        let key = self.w.key(seat);
        let now = self.w.now;
        let store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        exit_views(
            &self.w.seats,
            &store,
            0,
            Trader { seat, owner: &key },
            now,
            Some(&parents),
        )
        .unwrap()
        .listed()
        .to_vec()
    }
}

/// The owner rests a bid at `EXIT_BID` for the total of `fills`, carrying a take profit
/// on `share_bps` of what it fills, and the seller fills it one slice of `fills` at a time.
/// Returns the take profit's (fills seen, lots armed) after each slice, or `None` once it
/// is no longer listed: its order filled in full and left it nothing to close.
fn armed_after_each_fill(share_bps: u16, fills: &[u64]) -> Vec<Option<(u32, u32)>> {
    let (mut r, owner, seller) = Exits::new();
    let total = fills.iter().sum();
    let (placed, attached) = r.place_with_exits(
        owner,
        limit(Side::Bid, EXIT_BID, total),
        &[take_share(EXIT_TRIGGER, share_bps)],
    );
    assert_eq!(placed.rested, total);
    assert!(matches!(attached[0], Ok(Some(_))), "{:?}", attached[0]);
    fills
        .iter()
        .map(|lots| {
            assert_eq!(
                r.place(seller, ioc(Side::Ask, EXIT_BID, *lots)).filled,
                *lots
            );
            let views = r.views(owner);
            assert!(views.len() <= 1);
            views.first().map(|view| (view.cum, view.armed))
        })
        .collect()
}

#[test]
fn a_quarter_share_of_four_one_lot_fills_arms_the_lot_that_one_fill_of_four_arms() {
    assert_eq!(
        armed_after_each_fill(2_500, &[1, 1, 1, 1]),
        [Some((1, 0)), Some((2, 0)), Some((3, 0)), Some((4, 1))]
    );
    assert_eq!(armed_after_each_fill(2_500, &[4]), [Some((4, 1))]);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// The lots an exit riding on an order may close are its share of the order's fills
    /// rounded down on their running total, never fill by fill, so however the fills are
    /// sliced it arms after each exactly its share of all so far, and in the end what one
    /// fill of the same total arms. An exit whose filled order left it under one lot is
    /// gone, sliced or not.
    #[test]
    fn no_slicing_of_an_orders_fills_changes_what_its_exit_closes(
        share_bps in 1u16..=10_000,
        fills in prop::collection::vec(1u64..=5, 1..=6),
    ) {
        let total: u64 = fills.iter().sum();
        let expected = |filled: u64| {
            let entitled = (filled * u64::from(share_bps) / 10_000) as u32;
            let gone = filled == total && entitled == 0;
            (!gone).then_some((filled as u32, entitled))
        };
        prop_assert_eq!(armed_after_each_fill(share_bps, &[total]), vec![expected(total)]);
        let mut filled = 0;
        for (seen, lots) in armed_after_each_fill(share_bps, &fills).into_iter().zip(&fills) {
            filled += lots;
            prop_assert_eq!(seen, expected(filled));
        }
    }
}

#[test]
fn an_order_that_rests_not_gets_no_exit_for_a_share_under_one_lot_of_what_it_opened() {
    for (opened, armed) in [(1u64, None), (2, Some(1u32)), (3, Some(1))] {
        let (mut r, owner, seller) = Exits::new();
        r.place(seller, limit(Side::Ask, MARK, opened));
        let (placed, attached) = r.place_with_exits(
            owner,
            ioc(Side::Bid, MARK, opened),
            &[take_share(EXIT_TRIGGER, 5_000)],
        );
        assert_eq!((placed.filled, placed.resting_order_seq), (opened, None));
        assert_eq!(matches!(attached[0], Ok(Some(_))), armed.is_some());
        let views = r.views(owner);
        assert_eq!(views.first().map(|view| view.armed), armed, "{opened} lots");
    }
}

/// At a half share, one lot opened on placement covers nothing yet; one more filled while
/// the order rests makes two, which cover one lot, as two opened at once do.
#[test]
fn what_an_order_opens_as_it_is_placed_and_what_it_opens_resting_count_as_one_total() {
    let spec = [take_share(EXIT_TRIGGER, 5_000)];
    let (mut r, owner, seller) = Exits::new();
    r.place(seller, limit(Side::Ask, MARK, 1));
    let (placed, attached) = r.place_with_exits(owner, limit(Side::Bid, MARK, 4), &spec);
    assert_eq!((placed.filled, placed.rested), (1, 3));
    assert!(matches!(attached[0], Ok(Some(_))));
    let waiting = r.views(owner)[0];
    assert_eq!(
        (waiting.cum, waiting.armed, waiting.state),
        (1, 0, EXIT_VIEW_WAITING)
    );
    assert_eq!(r.place(seller, ioc(Side::Ask, MARK, 1)).filled, 1);
    let armed = r.views(owner)[0];
    assert_eq!(
        (armed.cum, armed.armed, armed.state),
        (2, 1, EXIT_VIEW_ARMED)
    );

    let (mut at_once, owner, seller) = Exits::new();
    at_once.place(seller, limit(Side::Ask, MARK, 2));
    let (placed, _) = at_once.place_with_exits(owner, limit(Side::Bid, MARK, 4), &spec);
    assert_eq!((placed.filled, placed.rested), (2, 2));
    let view = at_once.views(owner)[0];
    assert_eq!((view.cum, view.armed), (2, 1));
}

/// The reach is rounded down to a whole atom, and a trigger's distance is a whole number of
/// atoms, so the rounding refuses nothing the exact comparison accepts and accepts nothing
/// it refuses.
#[test]
fn an_exit_trigger_is_within_reach_exactly_when_its_distance_is_at_most_eight_tenths_of_the_mark() {
    let (base, owner, _) = Exits::new();
    for mark in 1_000u64..=1_009 {
        let mut at_mark = base.clone();
        at_mark.w.set_price(0, mark);
        let reach = mark * 8_000 / 10_000;
        for distance in reach - 1..=reach + 2 {
            let within = distance * 10_000 <= mark * 8_000;
            for (kind, trigger) in [
                (EXIT_TAKE_PROFIT, mark + distance),
                (EXIT_STOP_LOSS, mark - distance),
            ] {
                let set = at_mark.clone().set(owner, whole(kind, trigger));
                let expected = if within {
                    Ok(())
                } else {
                    Err(EngineError::ExitInvalid)
                };
                assert_eq!(set, expected, "mark {mark}, kind {kind}, trigger {trigger}");
            }
        }
    }
}
