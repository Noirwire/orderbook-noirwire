use anchor_lang::prelude::*;
use noirwire_orderbook_engine::{
    market_bit, wait_scope, GroupWaits, MarketRisk, RowWait, GROUPS, MARKET_IDS,
};

use crate::errors::{engine, OrderbookError};
use crate::loader::{load, load_market_ref, Scope};
use crate::state::{BookData, MarketData, PriceData, MAX_MARKETS};
use crate::v4;

/// RULES 6: a cross-margin account is valued over every market it holds a
/// position on, so the caller passes the other markets as groups of three
/// accounts, market then book then price feed. Each group gets the same checks
/// as the market being traded; a market not supplied stays unknown to the
/// engine, which refuses to value a position on it rather than guess. Indexed by
/// market id: the current layout's `MAX_MARKETS` ids, or the next layout's `MARKET_IDS`.
pub struct RiskTable {
    pub markets: Vec<MarketRisk>,
    /// Each group's planned gap in basis points, which `add_pages` gives every row it reads;
    /// zero unless the table is built `with_gaps`.
    gaps: [u16; GROUPS],
    /// Every row `add_pages` read, the traded market's included, as the pages held it
    /// before the call wrote any, with its page's `wide_at`: what the wait bits of a trade
    /// are read from (`group_waits`).
    waits: Vec<RowWait>,
    /// The markets of `waits`, as a mask.
    read: u64,
}

impl Default for RiskTable {
    fn default() -> Self {
        Self::new()
    }
}

impl RiskTable {
    /// The current layout's table, ids 0 to 7.
    pub fn new() -> Self {
        Self::of(MAX_MARKETS)
    }

    /// The next layout's table, ids 0 to 55.
    pub fn next_layout() -> Self {
        Self::of(MARKET_IDS)
    }

    fn of(ids: usize) -> Self {
        RiskTable {
            markets: vec![MarketRisk::NONE; ids],
            gaps: [0; GROUPS],
            waits: Vec::new(),
            read: 0,
        }
    }

    /// This table with `gaps`, each group's planned gap, given to every row `add_pages`
    /// reads (`RiskRow::market_risk_gapped`), so a liquidation counts a leg whose mark may
    /// not act at the edge of its group's gap.
    pub fn with_gaps(self, gaps: [u16; GROUPS]) -> Self {
        RiskTable { gaps, ..self }
    }

    fn slot(&mut self, market_id: u8) -> Result<&mut MarketRisk> {
        self.markets
            .get_mut(usize::from(market_id))
            .ok_or(OrderbookError::InvalidMarketParams.into())
    }

    pub fn set(&mut self, market_id: u8, risk: MarketRisk) -> Result<()> {
        let slot = self.slot(market_id)?;
        require!(*slot == MarketRisk::NONE, OrderbookError::DuplicateMarket);
        *slot = risk;
        Ok(())
    }

    /// Every perp market the exchange has must be in the table.
    pub fn require_all(&self, perp_markets: u8) -> Result<()> {
        for (market_id, risk) in self.markets.iter().enumerate() {
            let required = perp_markets & (1 << market_id) != 0;
            require!(
                !required || *risk != MarketRisk::NONE,
                OrderbookError::MarketDataMissing
            );
        }
        Ok(())
    }

    /// The next layout's way to fill the table: the rows of the markets in `needed`, read
    /// from the risk pages in `pages` (see `v4::read_rows`) with the table's planned gaps,
    /// except market `traded` if one is named, whose values the caller sets from its own
    /// accounts and whose row it rewrites. `pages` are exactly the pages of `needed` and of
    /// `traded`, by rising number. Every row read, `traded`'s included, is kept as the page
    /// held it for `group_waits`.
    pub fn add_pages(
        &mut self,
        pages: &[AccountInfo],
        created_mask: u64,
        needed: u64,
        traded: Option<u8>,
    ) -> Result<()> {
        let written = traded.and_then(market_bit).unwrap_or(0);
        let gaps = self.gaps;
        let mut duplicate = false;
        let mut outside = false;
        self.waits.reserve(needed.count_ones() as usize);
        v4::each_row_wait(pages, created_mask, needed, written, |market_id, wait| {
            self.waits.push(wait);
            self.read |= market_bit(market_id).unwrap_or(0);
            if traded == Some(market_id) {
                return Ok(());
            }
            match self.markets.get_mut(usize::from(market_id)) {
                Some(slot) if *slot == MarketRisk::NONE => {
                    *slot = wait.row.market_risk_gapped(&gaps)
                }
                Some(_) => duplicate = true,
                None => outside = true,
            }
            Ok(())
        })?;
        require!(!outside, OrderbookError::InvalidMarketParams);
        require!(!duplicate, OrderbookError::DuplicateMarket);
        Ok(())
    }

    /// The wait bits a call that trades writes into every seat it touches
    /// (`OverflowStore::set_group_waits`, `docs/next-layout/08-loss-bounds.md`, 4.2): each
    /// group with a perp market unsettled at `now` or inside its wait `wait`
    /// (`wait_scope`), read from the rows `add_pages` kept, so before the call writes any.
    /// That needs the row of every market of `perp_mask`; a table short of one binds a
    /// trade to every group and clears none (`GroupWaits::UNKNOWN`).
    pub fn group_waits(&self, perp_mask: u64, now: i64, wait: u32) -> Result<GroupWaits> {
        if self.read & perp_mask != perp_mask {
            return Ok(GroupWaits::UNKNOWN);
        }
        let (_, waiting) = wait_scope(self.waits.iter().copied(), now, wait).map_err(engine)?;
        Ok(GroupWaits::known(waiting))
    }

    pub fn add_remaining(&mut self, remaining: &[AccountInfo]) -> Result<()> {
        require!(
            remaining.len() % 3 == 0,
            OrderbookError::MalformedRemainingAccounts
        );
        for group in remaining.chunks_exact(3) {
            let (market_id, market) = load_market_ref::<MarketData>(&group[0])?;
            let scope = Scope::Market(market_id);
            let book = load::<BookData>(&group[1], scope)?;
            let price = load::<PriceData>(&group[2], scope)?;
            self.set(
                market_id,
                MarketRisk::new(&market.params, &price.price, &book.book.header),
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;
    use noirwire_orderbook_engine::{MarketParams, Price, KIND_PERP, KIND_SPOT};

    use crate::state::{Header, RollupAccount, HEADER_LEN, READY};

    /// One account as the runtime hands it to the program.
    struct Stored {
        key: Pubkey,
        owner: Pubkey,
        lamports: u64,
        data: Vec<u64>,
    }

    impl Stored {
        fn bytes(&mut self) -> &mut [u8] {
            bytemuck::cast_slice_mut(&mut self.data)
        }

        fn body<T: RollupAccount>(&mut self) -> &mut T {
            bytemuck::from_bytes_mut(&mut self.bytes()[HEADER_LEN..])
        }

        fn info(&mut self) -> AccountInfo<'_> {
            let Stored {
                key,
                owner,
                lamports,
                data,
            } = self;
            AccountInfo::new(
                key,
                false,
                false,
                lamports,
                bytemuck::cast_slice_mut(data),
                owner,
                false,
            )
        }
    }

    /// A ready account of kind `T` at its address in market `market_id`.
    fn ready<T: RollupAccount>(market_id: u8) -> Stored {
        let (key, bump) = Pubkey::find_program_address(&[T::SEED, &[market_id]], &crate::ID);
        let mut stored = Stored {
            key,
            owner: crate::ID,
            lamports: 0,
            data: vec![0; T::LEN / 8],
        };
        let header = Header {
            tag: T::TAG,
            ready: READY,
            market_id,
            bump,
            _padding: [0; 5],
        };
        stored.bytes()[..HEADER_LEN].copy_from_slice(bytemuck::bytes_of(&header));
        stored
    }

    /// A market's three accounts, market then book then price feed.
    fn triple(market_id: u8, kind: u8, mark: u64) -> Vec<Stored> {
        let mut market = ready::<MarketData>(market_id);
        market.body::<MarketData>().params = MarketParams {
            kind,
            market_id,
            im_bps: 1_000,
            mm_bps: 500,
            max_price_age: 60,
            ..MarketParams::zeroed()
        };
        let mut price = ready::<PriceData>(market_id);
        price.body::<PriceData>().price = Price {
            price: mark,
            publish_time: 1,
            accepted_at: 1,
        };
        vec![market, ready::<BookData>(market_id), price]
    }

    const PERP: u8 = 1;
    const SPOT: u8 = 0;
    const MARK: u64 = 150_000;

    fn loaded(accounts: &mut [Stored]) -> Result<RiskTable> {
        let infos: Vec<AccountInfo> = accounts.iter_mut().map(Stored::info).collect();
        let mut table = RiskTable::new();
        table.add_remaining(&infos)?;
        table.require_all(1 << PERP)?;
        Ok(table)
    }

    fn refusal(mut accounts: Vec<Stored>) -> Error {
        match loaded(&mut accounts) {
            Ok(_) => panic!("the risk accounts were accepted"),
            Err(error) => error,
        }
    }

    #[test]
    fn the_real_accounts_value_the_market_at_its_own_mark() {
        let mut accounts = triple(PERP, KIND_PERP, MARK);
        accounts.extend(triple(SPOT, KIND_SPOT, 1));
        let table = loaded(&mut accounts).unwrap();
        assert_eq!(table.markets[usize::from(PERP)].mark, MARK);
        assert!(table.markets[usize::from(PERP)].is_perp);
    }

    #[test]
    fn a_missing_or_repeated_market_is_refused() {
        let mut spot_only = triple(SPOT, KIND_SPOT, 1);
        assert_eq!(
            loaded(&mut spot_only).err(),
            Some(error!(OrderbookError::MarketDataMissing))
        );
        assert_eq!(
            loaded(&mut []).err(),
            Some(error!(OrderbookError::MarketDataMissing))
        );
        let mut twice = triple(PERP, KIND_PERP, MARK);
        twice.extend(triple(PERP, KIND_PERP, MARK));
        assert_eq!(refusal(twice), error!(OrderbookError::DuplicateMarket));
    }

    #[test]
    fn another_markets_feed_is_refused_in_a_triple() {
        let mut crossed = triple(PERP, KIND_PERP, MARK);
        crossed[2] = triple(SPOT, KIND_SPOT, MARK * 10).remove(2);
        assert_eq!(refusal(crossed), error!(OrderbookError::WrongDerivation));

        let mut crossed_book = triple(PERP, KIND_PERP, MARK);
        crossed_book[1] = triple(SPOT, KIND_SPOT, MARK).remove(1);
        assert_eq!(
            refusal(crossed_book),
            error!(OrderbookError::WrongDerivation)
        );
    }

    #[test]
    fn a_lookalike_feed_with_a_raised_mark_is_refused_wherever_it_lives() {
        let lookalike = |owner: Pubkey, key: Pubkey| {
            let mut accounts = triple(PERP, KIND_PERP, MARK);
            accounts[2].body::<PriceData>().price.price = MARK * 10;
            accounts[2].owner = owner;
            accounts[2].key = key;
            accounts
        };
        let feed = triple(PERP, KIND_PERP, MARK).remove(2).key;
        let elsewhere = Pubkey::new_unique();
        for owner in [anchor_lang::system_program::ID, Pubkey::new_unique()] {
            for key in [feed, elsewhere] {
                assert_eq!(
                    refusal(lookalike(owner, key)),
                    error!(OrderbookError::WrongOwner)
                );
            }
        }
        assert_eq!(
            refusal(lookalike(crate::ID, elsewhere)),
            error!(OrderbookError::WrongDerivation),
            "this program's own bytes at an address no seed derives"
        );
    }

    #[test]
    fn a_triple_out_of_order_or_short_is_refused() {
        let mut reversed = triple(PERP, KIND_PERP, MARK);
        reversed.reverse();
        assert_eq!(refusal(reversed), error!(OrderbookError::WrongKind));

        let mut short = triple(PERP, KIND_PERP, MARK);
        short.pop();
        assert_eq!(
            refusal(short),
            error!(OrderbookError::MalformedRemainingAccounts)
        );
    }

    #[test]
    fn a_market_that_is_not_ready_is_refused() {
        let mut unready = triple(PERP, KIND_PERP, MARK);
        unready[2].bytes()[8] = 0;
        assert_eq!(refusal(unready), error!(OrderbookError::NotReady));
    }

    mod waits {
        use anchor_lang::prelude::*;
        use bytemuck::Zeroable;
        use noirwire_orderbook_engine::{
            init_risk_page, BookHeader, GroupWaits, MarketRisk, Price, RiskRow, ORACLE_DISLOCATED,
        };

        use crate::risk::RiskTable;
        use crate::state::RollupAccount;
        use crate::trigger_tests::{market_stamped, perp_params};
        use crate::v4::{put_row, PageStamp, RiskPageData};

        const NOW: i64 = 1_000_000;
        const WAIT: u32 = 3_600;
        /// The oldest moment of `NOW` still inside the wait.
        const TRAILING: i64 = NOW - WAIT as i64 + 1;
        const CRYPTO: u8 = 0;
        const STOCK: u8 = 1;
        const METAL: u8 = 3;
        /// Markets 0, 1 and 2, one of each group.
        const ALL: u64 = 0b111;

        /// Perp market `id`'s row, of asset class `class`, its mark published at `NOW` and
        /// so fresh until `NOW + 60`, settled since time began.
        fn perp(id: u8, class: u8) -> RiskRow {
            let price = Price {
                price: 1_000,
                publish_time: NOW,
                accepted_at: NOW,
            };
            let row = RiskRow::default()
                .mirrored(&perp_params(id), &price, &BookHeader::zeroed())
                .unwrap();
            RiskRow {
                asset_class: class,
                ..row
            }
        }

        fn dislocated(row: RiskRow) -> RiskRow {
            RiskRow {
                oracle_health: ORACLE_DISLOCATED,
                incident_open: 1,
                ..row
            }
        }

        /// Risk page 0 holding `rows`, market `id` at row `id`.
        fn page(rows: &[RiskRow]) -> AccountInfo<'static> {
            let page = market_stamped::<RiskPageData>(0, RiskPageData::LEN);
            init_risk_page(&mut page.try_borrow_mut_data().unwrap(), 0).unwrap();
            for (id, row) in (0u8..).zip(rows) {
                put_row(&page, id, row, 0, PageStamp::Off).unwrap();
            }
            page
        }

        /// The table of a call that reads the rows of `needed` among `rows`, `traded`'s
        /// values taken from its own accounts.
        fn table(rows: &[RiskRow], needed: u64, traded: Option<u8>) -> RiskTable {
            let created = (1u64 << rows.len()) - 1;
            let mut table = RiskTable::next_layout();
            table
                .add_pages(&[page(rows)], created, needed, traded)
                .unwrap();
            table
        }

        fn waits_at(rows: &[RiskRow], now: i64) -> GroupWaits {
            table(rows, ALL, None).group_waits(ALL, now, WAIT).unwrap()
        }

        /// A trade binds its seats to each group with a perp market unsettled now or inside
        /// its wait, an incident whose stamp is long past included, whatever group it trades.
        #[test]
        fn a_trade_binds_each_group_with_an_unsettled_market_or_one_inside_its_wait() {
            let rows = [
                dislocated(perp(0, CRYPTO)),
                RiskRow {
                    settled_at: TRAILING,
                    ..perp(1, STOCK)
                },
                RiskRow {
                    settled_at: TRAILING - 1,
                    ..perp(2, METAL)
                },
            ];
            assert_eq!(waits_at(&rows, NOW), GroupWaits::known(0b011));
            assert_eq!(
                waits_at(&rows, NOW + 1),
                GroupWaits::known(0b001),
                "the stocks' wait has passed"
            );
        }

        /// A recorded shortfall or a debt mark binds its group however long ago its row was
        /// stamped.
        #[test]
        fn a_record_binds_its_group_however_long_ago_it_was_stamped() {
            let rows = [
                perp(0, CRYPTO),
                RiskRow {
                    debt_waits: 1,
                    ..perp(1, STOCK)
                },
                RiskRow {
                    uncovered_shortfall: 5,
                    ..perp(2, METAL)
                },
            ];
            assert_eq!(waits_at(&rows, NOW), GroupWaits::known(0b110));
        }

        /// An `owing` mark binds its group from the moment the market's mark may not act,
        /// read then: no write has to see the feed stop.
        #[test]
        fn an_owing_mark_binds_its_group_once_its_mark_may_not_act_with_no_write_between() {
            let rows = [
                perp(0, CRYPTO),
                RiskRow {
                    owing: 1,
                    ..perp(1, STOCK)
                },
                perp(2, METAL),
            ];
            assert_eq!(waits_at(&rows, NOW + 60), GroupWaits::known(0));
            assert_eq!(waits_at(&rows, NOW + 61), GroupWaits::known(0b010));
        }

        /// The traded market's row binds as its page holds it, though the table takes the
        /// market's values from its own accounts.
        #[test]
        fn the_traded_markets_own_row_binds_its_group() {
            let rows = [perp(0, CRYPTO), dislocated(perp(1, STOCK)), perp(2, METAL)];
            let table = table(&rows, ALL, Some(1));
            assert_eq!(table.markets[1], MarketRisk::NONE);
            assert_eq!(
                table.group_waits(ALL, NOW, WAIT).unwrap(),
                GroupWaits::known(0b010)
            );
        }

        /// A table that did not read every perp market's row knows no group's wait, so a
        /// trade binds to every group and the call clears no bit; a spot order's table reads
        /// none. With no perp market nothing waits.
        #[test]
        fn a_table_short_of_a_perp_row_binds_every_group_and_clears_none() {
            let rows = [perp(0, CRYPTO), perp(1, STOCK), perp(2, METAL)];
            let short = table(&rows, 0b011, None);
            assert_eq!(
                short.group_waits(ALL, NOW, WAIT).unwrap(),
                GroupWaits::UNKNOWN
            );
            let spot = RiskTable::next_layout();
            assert_eq!(
                spot.group_waits(ALL, NOW, WAIT).unwrap(),
                GroupWaits::UNKNOWN
            );
            assert_eq!(
                spot.group_waits(0, NOW, WAIT).unwrap(),
                GroupWaits::known(0)
            );
        }
    }
}
