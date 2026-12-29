//! Risk pages: the byte layout, each rule and refusal of the codec and of
//! the single reader, a plain array of 56 optional rows run against the pages on random
//! histories, and pages built from arbitrary bytes.

mod common;

use common::{le16, le32, le64};
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

const HEALTHY: u8 = 0;

fn sample(n: u8) -> RiskRow {
    let n64 = u64::from(n);
    RiskRow {
        mark: 1_000 + n64,
        publish_time: 1_700_000_000 + i64::from(n),
        uncovered_shortfall: 7 * n64,
        funding_index: -5 * i64::from(n),
        reopen_until: 100 + i64::from(n),
        session_changed_at: 50 + i64::from(n),
        max_price_age: 60 + u32::from(n),
        im_bps: 500 + u16::from(n),
        mm_bps: 250 + u16::from(n),
        close_guard_bps: 30 + u16::from(n),
        kind: 1 + n % 2,
        status: n % 3,
        oracle_health: n % 3,
        session: n % 3,
        incident_open: u8::from(n % 3 != 0),
        asset_class: n % 4,
        open_interest_cap: 4_000 + n64,
        liq_penalty_bps: 100 + u16::from(n),
        loss_capped: n % 2,
        debt_waits: u8::from(n % 4 == 1),
        wound_down: u8::from(n % 5 == 0),
        owing: u8::from(n % 3 == 2),
        insurance_spent: 9 * n64,
        settled_at: 1_600_000_000 + i64::from(n),
    }
}

fn empty_page(page: u8) -> Vec<u8> {
    let mut bytes = vec![0xAB; RISK_PAGE_SIZE];
    init_risk_page(&mut bytes, page).unwrap();
    bytes
}

fn pages_for(rows: &[Option<RiskRow>; 56]) -> Vec<Vec<u8>> {
    let mut pages: Vec<Vec<u8>> = (0..7).map(empty_page).collect();
    for (id, row) in rows.iter().enumerate() {
        if let Some(row) = row {
            write_risk_row(&mut pages[id / 8], id as u8, row, 9).unwrap();
        }
    }
    pages
}

fn created_of(rows: &[Option<RiskRow>; 56]) -> u64 {
    rows.iter()
        .enumerate()
        .fold(0, |mask, (id, row)| mask | (u64::from(row.is_some()) << id))
}

fn all_pages(pages: &[Vec<u8>]) -> Vec<Option<&[u8]>> {
    pages.iter().map(|page| Some(page.as_slice())).collect()
}

#[test]
fn the_page_and_row_sizes_are_fixed() {
    assert_eq!(RISK_PAGE_SIZE, 32 + 8 * 96);
    assert_eq!(RISK_ROW_SIZE, 96);
    assert_eq!(RISK_PAGES * RISK_ROWS_PER_PAGE, RISK_MARKETS);
    assert_eq!(RISK_MARKETS, 56);
}

#[test]
fn a_row_sits_at_the_fixed_offsets_and_widths() {
    let mut page = empty_page(2);
    let row = sample(5);
    write_risk_row(&mut page, 8 * 2 + 3, &row, 777).unwrap();
    let at = 32 + 96 * 3;
    assert_eq!(le64(&page, at), row.mark);
    assert_eq!(le64(&page, at + 8), row.publish_time as u64);
    assert_eq!(le64(&page, at + 16), row.uncovered_shortfall);
    assert_eq!(le64(&page, at + 24), row.funding_index as u64);
    assert_eq!(le64(&page, at + 32), row.reopen_until as u64);
    assert_eq!(le64(&page, at + 40), row.session_changed_at as u64);
    assert_eq!(le32(&page, at + 48), row.max_price_age);
    assert_eq!(le16(&page, at + 52), row.im_bps);
    assert_eq!(le16(&page, at + 54), row.mm_bps);
    assert_eq!(le16(&page, at + 56), row.close_guard_bps);
    assert_eq!(page[at + 58], row.kind);
    assert_eq!(page[at + 59], row.status);
    assert_eq!(page[at + 60], row.oracle_health);
    assert_eq!(page[at + 61], row.session);
    assert_eq!(page[at + 62], row.incident_open);
    assert_eq!(page[at + 63], row.asset_class);
    assert_eq!(le64(&page, at + 64), row.open_interest_cap);
    assert_eq!(le16(&page, at + 72), row.liq_penalty_bps);
    assert_eq!(page[at + 74], row.loss_capped);
    assert_eq!(page[at + 75], row.debt_waits);
    assert_eq!((row.wound_down, page[at + 76]), (1, 1));
    assert_eq!((row.owing, page[at + 77]), (1, 1));
    assert!(page[at + 78..at + 80].iter().all(|b| *b == 0));
    assert_eq!(le64(&page, at + 80), row.insurance_spent);
    assert_eq!(le64(&page, at + 88) as i64, row.settled_at);
}

#[test]
fn every_u64_and_i64_of_a_page_sits_at_a_multiple_of_eight() {
    let u64_offsets_in_row = [0usize, 8, 16, 24, 32, 40, 64];
    for r in 0..8usize {
        for offset in u64_offsets_in_row {
            assert_eq!((32 + 96 * r + offset) % 8, 0);
        }
    }
    let mut page = empty_page(0);
    write_risk_row(&mut page, 0, &sample(1), -42).unwrap();
    assert_eq!(le64(&page, 24) as i64, -42);
    assert_eq!(page[16], 0);
    assert_eq!(page[17], 1);
}

#[test]
fn the_page_header_is_page_present_pad_and_written_at() {
    let mut page = vec![0x55; RISK_PAGE_SIZE];
    init_risk_page(&mut page, 4).unwrap();
    assert!(
        page[..16].iter().all(|b| *b == 0x55),
        "common header untouched"
    );
    assert!(page[18..24].iter().all(|b| *b == 0));
    assert_eq!(
        risk_page_header(&page).unwrap(),
        RiskPageHeader {
            page: 4,
            present: 0,
            wide_at: 0,
            written_at: 0
        }
    );
    write_risk_row(&mut page, 8 * 4 + 7, &sample(2), 123).unwrap();
    write_risk_row(&mut page, 8 * 4, &sample(3), -9).unwrap();
    assert_eq!(
        risk_page_header(&page).unwrap(),
        RiskPageHeader {
            page: 4,
            present: 0b1000_0001,
            wide_at: 0,
            written_at: -9
        }
    );
}

#[test]
fn the_market_id_maps_to_a_page_and_a_row_and_back() {
    assert_eq!(risk_location(0), Some((0, 0)));
    assert_eq!(risk_location(7), Some((0, 7)));
    assert_eq!(risk_location(8), Some((1, 0)));
    assert_eq!(risk_location(55), Some((6, 7)));
    assert_eq!(risk_location(56), None);
    assert_eq!(risk_location(255), None);
    for id in 0..56u8 {
        let (page, row) = risk_location(id).unwrap();
        assert_eq!(usize::from(page), usize::from(id) / 8);
        assert_eq!(usize::from(row), usize::from(id) % 8);
    }
}

/// A market id, the page and row `risk_location` gives it and the bit `market_bit` gives it.
type IdCase = (u8, Option<(u8, u8)>, Option<u64>);

#[test]
fn the_mask_helpers_name_ids_0_to_55_and_nothing_past_them() {
    let cases: [IdCase; 7] = [
        (0, Some((0, 0)), Some(1)),
        (7, Some((0, 7)), Some(1 << 7)),
        (8, Some((1, 0)), Some(1 << 8)),
        (55, Some((6, 7)), Some(1 << 55)),
        (56, None, None),
        (63, None, None),
        (64, None, None),
    ];
    for (id, location, bit) in cases {
        assert_eq!(risk_location(id), location, "the page and row of {id}");
        assert_eq!(market_bit(id), bit, "the bit of {id}");
        assert_eq!(has_market(u64::MAX, id), bit.is_some(), "{id} in every bit");
        assert!(!has_market(0, id), "{id} in no bit");
        if let Some(bit) = bit {
            assert!(has_market(bit, id), "{id} in its own bit");
            assert!(!has_market(!bit, id), "{id} in every bit but its own");
        }
    }
    assert_eq!(MARKET_IDS, 56);
    assert_eq!(risk_pages_of(0), 0);
    assert_eq!(risk_pages_of(1), 0b1, "id 0 is on page 0");
    assert_eq!(risk_pages_of(1 << 7), 0b1, "id 7 is on page 0");
    assert_eq!(risk_pages_of(1 << 8), 0b10, "id 8 is on page 1");
    assert_eq!(risk_pages_of(1 << 55), 0b100_0000, "id 55 is on page 6");
    assert_eq!(
        risk_pages_of((1 << 0) | (1 << 8) | (1 << 9) | (1 << 17) | (1 << 55)),
        0b100_0111
    );
    assert_eq!(
        risk_pages_of(u64::MAX),
        0b111_1111,
        "bits 56 to 63 name no page"
    );
    assert_eq!(risk_pages_of(1 << 56), 0);
    assert_eq!(risk_pages_of(1 << 63), 0);
}

#[test]
fn a_row_reads_back_what_was_written() {
    let mut page = empty_page(1);
    let row = sample(4);
    write_risk_row(&mut page, 12, &row, 5).unwrap();
    assert_eq!(risk_row(&page, 12).unwrap(), row);
}

#[test]
fn a_row_whose_present_bit_is_clear_is_missing() {
    let mut page = empty_page(0);
    write_risk_row(&mut page, 1, &sample(1), 1).unwrap();
    assert_eq!(risk_row(&page, 0), Err(E::RiskRowMissing));
    assert_eq!(risk_row(&page, 1).unwrap(), sample(1));
}

#[test]
fn a_market_id_past_the_last_market_is_missing() {
    let mut page = empty_page(6);
    assert_eq!(risk_row(&page, 56), Err(E::RiskRowMissing));
    assert_eq!(
        write_risk_row(&mut page, 56, &sample(1), 1),
        Err(E::RiskRowMissing)
    );
}

#[test]
fn a_page_that_is_not_the_one_holding_the_market_is_a_mismatch() {
    let mut page = empty_page(2);
    assert_eq!(risk_row(&page, 3), Err(E::RiskPageMismatch));
    assert_eq!(
        write_risk_row(&mut page, 3, &sample(1), 1),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn bad_page_bytes_are_corrupt_not_a_panic() {
    let good = empty_page(0);
    assert_eq!(risk_page_header(&good[..799]), Err(E::RiskPageCorrupt));
    let mut long = good.clone();
    long.push(0);
    assert_eq!(risk_page_header(&long), Err(E::RiskPageCorrupt));
    assert_eq!(risk_page_header(&[]), Err(E::RiskPageCorrupt));
    let mut bad_page = good.clone();
    bad_page[16] = 7;
    assert_eq!(risk_page_header(&bad_page), Err(E::RiskPageCorrupt));
    let mut bad_pad = good.clone();
    bad_pad[23] = 1;
    assert_eq!(risk_page_header(&bad_pad), Err(E::RiskPageCorrupt));
    assert_eq!(init_risk_page(&mut [0u8; 10], 0), Err(E::RiskPageCorrupt));
    assert_eq!(
        init_risk_page(&mut vec![0; RISK_PAGE_SIZE], 7),
        Err(E::RiskPageCorrupt)
    );
}

#[test]
fn a_stored_row_that_breaks_the_layout_is_corrupt() {
    let mut page = empty_page(0);
    write_risk_row(&mut page, 0, &sample(2), 1).unwrap();
    for (at, value) in [
        (58usize, 0u8),
        (58, 3),
        (61, 3),
        (62, 0),
        (74, 2),
        (75, 2),
        (76, 2),
        (77, 2),
        (78, 1),
        (79, 1),
    ] {
        let mut broken = page.clone();
        broken[32 + at] = value;
        assert_eq!(
            risk_row(&broken, 0),
            Err(E::RiskPageCorrupt),
            "{at} {value}"
        );
    }
    let mut dirty_tail = page.clone();
    dirty_tail[32 + 79] = 1;
    assert_eq!(risk_row(&dirty_tail, 0), Err(E::RiskPageCorrupt));
}

#[test]
fn a_row_is_refused_whose_incident_flag_disagrees_with_its_health() {
    let mut page = empty_page(0);
    let before = page.clone();
    for (health, incident) in [(HEALTHY, 1u8), (1, 0), (2, 0), (1, 2)] {
        let row = RiskRow {
            oracle_health: health,
            incident_open: incident,
            ..sample(3)
        };
        assert_eq!(
            write_risk_row(&mut page, 0, &row, 4),
            Err(E::RiskPageCorrupt)
        );
    }
    assert_eq!(page, before);
}

#[test]
fn a_row_is_refused_with_an_unknown_kind_or_session() {
    let mut page = empty_page(0);
    let before = page.clone();
    for row in [
        RiskRow {
            kind: 0,
            ..sample(1)
        },
        RiskRow {
            kind: 3,
            ..sample(1)
        },
        RiskRow {
            session: 3,
            ..sample(1)
        },
    ] {
        assert_eq!(
            write_risk_row(&mut page, 0, &row, 4),
            Err(E::RiskPageCorrupt)
        );
    }
    assert_eq!(page, before);
}

#[test]
fn a_row_that_is_not_96_bytes_does_not_decode_or_encode() {
    assert_eq!(RiskRow::decode(&[0; 95]), Err(E::RiskPageCorrupt));
    assert_eq!(RiskRow::decode(&[0; 97]), Err(E::RiskPageCorrupt));
    let mut short = [9u8; 95];
    assert_eq!(sample(1).encode(&mut short), Err(E::RiskPageCorrupt));
    assert_eq!(short, [9u8; 95]);
}

#[test]
fn rewriting_a_row_replaces_it_and_clears_the_reserved_tail() {
    let mut page = empty_page(0);
    write_risk_row(&mut page, 5, &sample(1), 1).unwrap();
    page[32 + 96 * 5 + 78] = 0xFF;
    write_risk_row(&mut page, 5, &sample(2), 2).unwrap();
    assert_eq!(risk_row(&page, 5).unwrap(), sample(2));
}

#[test]
fn a_row_with_wound_down_above_one_is_corrupt() {
    let mut page = empty_page(0);
    let before = page.clone();
    let row = RiskRow {
        wound_down: 2,
        ..sample(1)
    };
    assert_eq!(
        write_risk_row(&mut page, 0, &row, 4),
        Err(E::RiskPageCorrupt)
    );
    assert_eq!(page, before);
    let wound = RiskRow {
        wound_down: 1,
        ..sample(1)
    };
    write_risk_row(&mut page, 0, &wound, 4).unwrap();
    assert_eq!(risk_row(&page, 0), Ok(wound));
    assert!(wound.market_risk().wound_down);
    page[32 + 76] = 2;
    assert_eq!(risk_row(&page, 0), Err(E::RiskPageCorrupt));
}

/// A perp market's settings, price and book header, as a mirror reads them.
fn market_accounts(mark: u64, publish_time: i64) -> (MarketParams, Price, BookHeader) {
    use bytemuck::Zeroable;
    let mut params = MarketParams::zeroed();
    params.kind = KIND_PERP;
    params.max_price_age = 60;
    params.status = STATUS_PAUSED;
    params.oracle_health = ORACLE_SETTLING;
    params.uncovered_shortfall = 3;
    let price = Price {
        price: mark,
        publish_time,
        accepted_at: publish_time,
    };
    let mut book = BookHeader::zeroed();
    book.funding_index = 4;
    (params, price, book)
}

#[test]
fn a_later_mirror_keeps_the_settlement_price() {
    let settled = RiskRow {
        kind: 2,
        mark: 950,
        publish_time: 1_000,
        wound_down: 1,
        oracle_health: ORACLE_SETTLING,
        incident_open: 1,
        ..RiskRow::default()
    };
    let (params, price, book) = market_accounts(1_200, 9_000);
    let row = settled.mirrored(&params, &price, &book).unwrap();
    assert_eq!((row.mark, row.publish_time), (950, 1_000));
    assert_eq!(row.wound_down, 1);
    assert_eq!(
        (row.status, row.uncovered_shortfall, row.funding_index),
        (STATUS_PAUSED, 3, 4),
        "everything else is mirrored as for any market"
    );

    let open = RiskRow {
        wound_down: 0,
        ..settled
    };
    let row = open.mirrored(&params, &price, &book).unwrap();
    assert_eq!((row.mark, row.publish_time), (1_200, 9_000));
}

/// A perp row at a fresh mark, open, active and healthy, whose debt waits on its open.
fn marked_row(now: i64) -> RiskRow {
    RiskRow {
        kind: 2,
        mark: 1_000,
        publish_time: now,
        max_price_age: 60,
        debt_waits: 1,
        settled_at: 7,
        ..RiskRow::default()
    }
}

#[test]
fn a_marked_paused_row_clears_only_when_resumed_at_a_fresh_mark() {
    let now = 5_000;
    let marked = marked_row(now);
    let paused = RiskRow {
        status: STATUS_PAUSED,
        ..marked
    };
    let kept = paused.stamped(&paused, now);
    assert_eq!((kept.debt_waits, kept.settled_at), (1, now));

    for (row, why) in [
        (
            RiskRow {
                oracle_health: ORACLE_SETTLING,
                incident_open: 1,
                ..marked
            },
            "settling",
        ),
        (
            RiskRow {
                oracle_health: ORACLE_DISLOCATED,
                incident_open: 1,
                ..marked
            },
            "dislocated",
        ),
        (
            RiskRow {
                wound_down: 1,
                ..marked
            },
            "wound down",
        ),
        (
            RiskRow {
                session: SESSION_CLOSED,
                ..marked
            },
            "closed",
        ),
        (
            RiskRow {
                publish_time: now - 61,
                ..marked
            },
            "stale",
        ),
    ] {
        assert_eq!(row.stamped(&paused, now).debt_waits, 1, "{why}");
    }

    let resumed = marked.stamped(&kept, now + 1);
    assert_eq!((resumed.debt_waits, resumed.settled_at), (0, now + 1));
}

/// A perp row open, active and healthy, priced at 100 with a 60 second price age.
fn r0() -> RiskRow {
    RiskRow {
        kind: 2,
        mark: 1_000,
        publish_time: 100,
        max_price_age: 60,
        session: SESSION_OPEN,
        ..RiskRow::default()
    }
}

#[test]
fn an_owing_row_holds_profit_only_while_its_mark_may_not_act_and_lapses_after_its_lapse_of_acting()
{
    assert_eq!(OWING_LAPSE, 900);
    let armed = r0().owed(100).stamped(&r0(), 100);
    assert_eq!((armed.owing, armed.settled_at), (1, 100));
    assert!(!armed.is_unsettled_at(100), "its mark may act");
    assert!(armed.is_unsettled_at(161), "stale, read at the moment");
    assert!(!armed.is_unsettled(), "nothing stored holds it");

    let mut bytes = [0u8; RISK_ROW_SIZE];
    armed.encode(&mut bytes).unwrap();
    assert_eq!(bytes[77], 1);
    assert_eq!(RiskRow::decode(&bytes), Ok(armed));
    for (at, value) in [(77usize, 2u8), (78, 1)] {
        let mut broken = bytes;
        broken[at] = value;
        assert_eq!(
            RiskRow::decode(&broken),
            Err(EngineError::RiskPageCorrupt),
            "{at} {value}"
        );
    }

    let synced = RiskRow {
        publish_time: 130,
        ..armed
    }
    .stamped(&armed, 130);
    assert_eq!((synced.owing, synced.settled_at), (1, 100));
    let closed = RiskRow {
        session: SESSION_CLOSED,
        session_changed_at: 140,
        ..synced
    }
    .stamped(&synced, 140);
    assert_eq!((closed.owing, closed.settled_at), (1, 140));
    assert!(closed.is_unsettled_at(140));

    let opened = RiskRow {
        session: SESSION_OPEN,
        session_changed_at: 9_000,
        publish_time: 9_000,
        ..closed
    }
    .stamped(&closed, 9_000);
    assert_eq!((opened.owing, opened.settled_at), (1, 9_000));
    assert!(!opened.is_unsettled_at(9_000));

    let acting = RiskRow {
        publish_time: 9_870,
        ..opened
    };
    let short_of_the_lapse = RiskRow {
        publish_time: 9_899,
        ..acting
    }
    .stamped(&acting, 9_899);
    assert_eq!(
        (short_of_the_lapse.owing, short_of_the_lapse.settled_at),
        (1, 9_000)
    );
    let lapsed = RiskRow {
        publish_time: 9_900,
        ..short_of_the_lapse
    }
    .stamped(&short_of_the_lapse, 9_900);
    assert_eq!((lapsed.owing, lapsed.settled_at), (0, 9_000));
    let after_a_stale_stretch = RiskRow {
        publish_time: 9_940,
        ..acting
    }
    .stamped(&acting, 9_940);
    assert_eq!(
        (
            after_a_stale_stretch.owing,
            after_a_stale_stretch.settled_at
        ),
        (1, 9_940),
        "a stored row gone stale restarts the lapse"
    );

    let close_at = |stored: RiskRow| {
        RiskRow {
            session: SESSION_CLOSED,
            session_changed_at: 1_000,
            ..stored
        }
        .stamped(&stored, 1_000)
    };
    let after_acting = close_at(RiskRow {
        publish_time: 990,
        ..armed
    });
    assert_eq!((after_acting.owing, after_acting.settled_at), (0, 100));
    assert!(!after_acting.is_unsettled_at(1_000));
    let after_a_stale_mark = close_at(RiskRow {
        publish_time: 900,
        ..armed
    });
    assert_eq!(
        (after_a_stale_mark.owing, after_a_stale_mark.settled_at),
        (1, 1_000)
    );
    assert!(after_a_stale_mark.is_unsettled_at(1_000));

    let paused = RiskRow {
        status: STATUS_PAUSED,
        publish_time: 200,
        ..armed
    }
    .stamped(&armed, 200);
    assert_eq!((paused.owing, paused.settled_at), (1, 200));
    assert!(paused.is_unsettled_at(200));
    let resumed = RiskRow {
        status: STATUS_ACTIVE,
        publish_time: 400,
        ..paused
    }
    .stamped(&paused, 400);
    assert_eq!((resumed.owing, resumed.settled_at), (1, 400));
}

#[test]
fn a_debt_mark_turns_into_owing_at_the_first_write_that_may_act() {
    let marked = RiskRow {
        debt_waits: 1,
        session: SESSION_CLOSED,
        publish_time: 100,
        settled_at: 140,
        ..r0()
    };
    let opened = RiskRow {
        session: SESSION_OPEN,
        session_changed_at: 9_000,
        publish_time: 9_000,
        ..marked
    }
    .stamped(&marked, 9_000);
    assert_eq!(
        (opened.debt_waits, opened.owing, opened.settled_at),
        (0, 1, 9_000)
    );
    assert!(!opened.is_unsettled_at(9_030));
    assert!(
        opened.is_unsettled_at(9_061),
        "the feed gone stale after the open, with no write"
    );
}

#[test]
fn wide_at_round_trips_in_page_bytes_18_to_22() {
    let mut page = empty_page(3);
    write_risk_row(&mut page, 8 * 3 + 1, &r0(), 50).unwrap();
    page[18..22].copy_from_slice(&0x0102_0304u32.to_le_bytes());
    let header = risk_page_header(&page).unwrap();
    assert_eq!(
        (
            header.page,
            header.present,
            header.wide_at,
            header.written_at
        ),
        (3, 0b10, 0x0102_0304, 50)
    );
    let mut handed = Vec::new();
    let mut slots: Vec<Option<&[u8]>> = vec![None; 7];
    slots[3] = Some(&page);
    each_row_wait(&slots, 1 << 25, 1 << 25, |market, wait| {
        handed.push((market, wait));
        Ok(())
    })
    .unwrap();
    assert_eq!(
        handed,
        vec![(
            25,
            RowWait {
                row: r0(),
                wide_at: 0x0102_0304
            }
        )]
    );
    write_risk_row(&mut page, 8 * 3 + 1, &sample(4), 60).unwrap();
    assert_eq!(
        le32(&page, 18),
        0x0102_0304,
        "a row write keeps the page's stamp"
    );
    for at in [22usize, 23] {
        let mut dirty = page.clone();
        dirty[at] = 1;
        assert_eq!(risk_page_header(&dirty), Err(E::RiskPageCorrupt), "{at}");
    }
}

/// The page of market 9 with `stored` as its row, and `written` written over it at `now`
/// under `stamp`, as a call writes a row; returns the page's `wide_at` afterward.
fn stamped_page(stamp: PageStamp, stored: RiskRow, written: RiskRow, now: i64) -> u32 {
    let mut page = empty_page(1);
    write_risk_row(&mut page, 9, &stored, 1).unwrap();
    page[18..22].copy_from_slice(&500u32.to_le_bytes());
    write_risk_row(&mut page, 9, &written.stamped(&stored, now), now).unwrap();
    stamp.apply(&mut page, &stored, &written, now).unwrap();
    risk_page_header(&page).unwrap().wide_at
}

#[test]
fn wide_at_is_stamped_by_a_write_that_finds_or_leaves_a_record_and_not_by_an_incident() {
    let open = r0();
    let dislocated = RiskRow {
        oracle_health: ORACLE_DISLOCATED,
        incident_open: 1,
        ..open
    };
    assert!(!dislocated.stamps_page(&open, 130));
    assert_eq!(stamped_page(PageStamp::On, open, dislocated, 130), 500);
    assert_eq!(stamped_page(PageStamp::On, dislocated, open, 130), 500);

    let recorded = RiskRow {
        uncovered_shortfall: 7,
        ..open
    };
    let marked = RiskRow {
        debt_waits: 1,
        ..open
    };
    for record in [recorded, marked] {
        assert!(record.has_record() && record.has_record_at(130));
        assert_eq!(
            stamped_page(PageStamp::On, open, record, 1_000),
            1_000,
            "leaves"
        );
        assert_eq!(
            stamped_page(PageStamp::On, record, open, 1_000),
            1_000,
            "finds"
        );
        assert_eq!(
            stamped_page(PageStamp::Off, open, record, 1_000),
            500,
            "off"
        );
    }

    let repriced = RiskRow {
        publish_time: 130,
        ..open
    };
    assert_eq!(stamped_page(PageStamp::On, open, repriced, 130), 500);
    let armed = open.owed(130);
    assert!(!armed.has_record_at(130), "its mark may act");
    assert!(armed.stamps_page(&open, 130));
    let fresh = RiskRow {
        publish_time: 1_000,
        ..open
    };
    assert_eq!(
        stamped_page(PageStamp::On, fresh, fresh.owed(1_000), 1_000),
        1_000,
        "a write that arms an owing mark"
    );
    let stale_owing = RiskRow {
        owing: 1,
        settled_at: 100,
        ..open
    };
    assert!(stale_owing.has_record_at(161) && !stale_owing.has_record());
    let fed = RiskRow {
        publish_time: 900,
        ..stale_owing
    };
    assert_eq!(
        stamped_page(PageStamp::On, stale_owing, fed, 900),
        900,
        "the first write after a stretch its owing market could not act"
    );

    assert_eq!(
        stamped_page(PageStamp::On, open, recorded, 400),
        500,
        "the stamp never moves back"
    );
    assert_eq!(stamped_page(PageStamp::On, open, recorded, -5), 500);
    assert_eq!(
        stamped_page(PageStamp::On, open, recorded, i64::from(u32::MAX) + 7),
        u32::MAX
    );
}

#[test]
fn an_owing_mark_stamps_its_page_only_at_a_write_that_leaves_settled_at_at_the_moment() {
    let fresh = RiskRow {
        publish_time: 1_000,
        ..r0()
    };
    let owing = fresh.owed(1_000);
    assert_eq!(
        stamped_page(PageStamp::On, fresh, owing, 1_000),
        1_000,
        "the arming write"
    );
    let same_second = RiskRow {
        mark: 1_010,
        ..owing
    };
    assert_eq!(
        stamped_page(PageStamp::On, owing, same_second, 1_000),
        1_000,
        "a write in the second of the arming"
    );

    let later = RiskRow {
        publish_time: 1_030,
        ..owing
    };
    assert!(later.may_act(1_030) && !later.has_record_at(1_030));
    assert_eq!(later.stamped(&owing, 1_030).settled_at, 1_000);
    assert!(!later.stamps_page(&owing, 1_030));
    assert_eq!(
        stamped_page(PageStamp::On, owing, later, 1_030),
        500,
        "a later write that carries the mark while its mark may act"
    );
    let paused = RiskRow {
        status: STATUS_PAUSED,
        ..later
    };
    assert_eq!(paused.stamped(&owing, 1_030).settled_at, 1_030);
    assert_eq!(
        stamped_page(PageStamp::On, owing, paused, 1_030),
        1_030,
        "a pausing write inside the lapse keeps the mark and the moment"
    );

    let acting = RiskRow {
        publish_time: 13_590,
        ..r0()
    }
    .owed(10_000);
    let paused_past_the_lapse = RiskRow {
        status: STATUS_PAUSED,
        publish_time: 13_600,
        ..acting
    };
    assert!(acting.may_act(13_600) && paused_past_the_lapse.has_record_at(13_600));
    let written = paused_past_the_lapse.stamped(&acting, 13_600);
    assert_eq!(
        (written.owing, written.settled_at),
        (0, 10_000),
        "the lapse ends the mark"
    );
    assert!(!paused_past_the_lapse.stamps_page(&acting, 13_600));
    assert_eq!(
        stamped_page(PageStamp::On, acting, paused_past_the_lapse, 13_600),
        500,
        "a pausing write past the lapse"
    );
}

fn full_set() -> [Option<RiskRow>; 56] {
    let mut rows = [None; 56];
    for id in 0..56u8 {
        rows[usize::from(id)] = Some(sample(id));
    }
    rows
}

#[test]
fn the_reader_returns_exactly_the_needed_rows() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    let needed = (1u64 << 3) | (1 << 20) | (1 << 55);
    read_risk_rows(&all_pages(&pages), created_of(&rows), needed, &mut table).unwrap();
    assert_eq!(table.present(), needed);
    assert_eq!(*table.get(3).unwrap(), sample(3));
    assert_eq!(*table.get(20).unwrap(), sample(20));
    assert_eq!(*table.get(55).unwrap(), sample(55));
    assert_eq!(table.get(4), Err(E::RiskRowMissing));
    assert_eq!(table.get(56), Err(E::RiskRowMissing));
}

#[test]
fn the_reader_needs_only_the_pages_of_the_needed_markets() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    let mut partial = all_pages(&pages);
    partial[1] = None;
    partial[4] = None;
    read_risk_rows(&partial, created_of(&rows), 1 | (1 << 17), &mut table).unwrap();
    assert_eq!(table.present(), 1 | (1 << 17));
    assert_eq!(
        read_risk_rows(&partial, created_of(&rows), 1 << 9, &mut table),
        Err(E::RiskPageMismatch)
    );
    assert_eq!(table.present(), 0);
    let short: Vec<Option<&[u8]>> = vec![Some(pages[0].as_slice())];
    read_risk_rows(&short, created_of(&rows), 1, &mut table).unwrap();
    assert_eq!(
        read_risk_rows(&short, created_of(&rows), 1 << 8, &mut table),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn the_reader_refuses_a_page_presented_twice() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    let mut twice = all_pages(&pages);
    twice[3] = Some(pages[2].as_slice());
    assert_eq!(
        read_risk_rows(&twice, created_of(&rows), 1 << 17, &mut table),
        Err(E::RiskPageMismatch)
    );
    assert_eq!(
        read_risk_rows(&twice, created_of(&rows), 1 << 25, &mut table),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn the_reader_refuses_a_page_whose_stored_index_disagrees_with_its_position() {
    let rows = full_set();
    let mut pages = pages_for(&rows);
    pages.swap(0, 1);
    let mut table = RiskTable::EMPTY;
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&rows), 1, &mut table),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn the_reader_refuses_a_present_byte_that_differs_from_the_created_mask() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    let mut fewer = rows;
    fewer[10] = None;
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&fewer), 1, &mut table),
        Err(E::RiskPageMismatch)
    );
    let mut sparse = fewer;
    sparse[10] = None;
    let sparse_pages = pages_for(&sparse);
    assert_eq!(
        read_risk_rows(&all_pages(&sparse_pages), created_of(&rows), 1, &mut table),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn the_reader_refuses_a_needed_market_that_is_not_created() {
    let mut rows = full_set();
    rows[30] = None;
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&rows), 1 << 30, &mut table),
        Err(E::RiskRowMissing)
    );
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&rows), 1 << 56, &mut table),
        Err(E::RiskRowMissing)
    );
    read_risk_rows(&all_pages(&pages), created_of(&rows), 1 << 29, &mut table).unwrap();
}

#[test]
fn the_reader_refuses_more_than_seven_pages_and_a_created_mask_past_56() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut eight = all_pages(&pages);
    eight.push(Some(pages[0].as_slice()));
    let mut table = RiskTable::EMPTY;
    assert_eq!(
        read_risk_rows(&eight, created_of(&rows), 0, &mut table),
        Err(E::RiskPageMismatch)
    );
    assert_eq!(
        read_risk_rows(
            &all_pages(&pages),
            created_of(&rows) | 1 << 56,
            0,
            &mut table
        ),
        Err(E::RiskPageMismatch)
    );
}

#[test]
fn the_reader_refuses_a_corrupt_page_even_when_nothing_is_needed_from_it() {
    let rows = full_set();
    let mut pages = pages_for(&rows);
    pages[5][23] = 9;
    let mut table = RiskTable::EMPTY;
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&rows), 1, &mut table),
        Err(E::RiskPageCorrupt)
    );
}

#[test]
fn an_empty_need_reads_no_rows_and_a_failed_read_leaves_none() {
    let rows = full_set();
    let pages = pages_for(&rows);
    let mut table = RiskTable::EMPTY;
    read_risk_rows(&all_pages(&pages), created_of(&rows), 0, &mut table).unwrap();
    assert_eq!(table.present(), 0);
    read_risk_rows(
        &all_pages(&pages),
        created_of(&rows),
        u64::MAX >> 8,
        &mut table,
    )
    .unwrap();
    assert_eq!(table.present(), u64::MAX >> 8);
    assert!(read_risk_rows(&[], 1, 1, &mut table).is_err());
    assert_eq!(table.present(), 0);
}

#[test]
fn the_reader_refuses_a_stored_row_that_breaks_the_layout() {
    let rows = full_set();
    let mut pages = pages_for(&rows);
    pages[0][32 + 58] = 0;
    let mut table = RiskTable::EMPTY;
    assert_eq!(
        read_risk_rows(&all_pages(&pages), created_of(&rows), 1, &mut table),
        Err(E::RiskPageCorrupt)
    );
    read_risk_rows(&all_pages(&pages), created_of(&rows), 2, &mut table).unwrap();
}

#[test]
fn a_row_mirrors_its_market_and_keeps_what_only_an_extension_holds() {
    use bytemuck::Zeroable;
    let mut params = MarketParams::zeroed();
    params.kind = KIND_PERP;
    params.max_price_age = 3_600;
    params.im_bps = 1_000;
    params.mm_bps = 500;
    params.uncovered_shortfall = 9;
    params.status = STATUS_REDUCE_ONLY;
    params.oracle_health = ORACLE_SETTLING;
    params.open_interest_cap = 4_571;
    params.liq_penalty_bps = 100;
    let price = Price {
        price: 150_000,
        publish_time: 77,
        accepted_at: 78,
    };
    let mut book = BookHeader::zeroed();
    book.funding_index = -12;
    let before = RiskRow {
        reopen_until: 5,
        session_changed_at: 6,
        close_guard_bps: 7,
        session: 1,
        asset_class: 2,
        ..RiskRow::default()
    };
    let row = before.mirrored(&params, &price, &book).unwrap();
    assert_eq!(
        row,
        RiskRow {
            mark: 150_000,
            publish_time: 77,
            uncovered_shortfall: 9,
            funding_index: -12,
            max_price_age: 3_600,
            im_bps: 1_000,
            mm_bps: 500,
            kind: 2,
            status: STATUS_REDUCE_ONLY,
            oracle_health: ORACLE_SETTLING,
            incident_open: 1,
            open_interest_cap: 4_571,
            liq_penalty_bps: 100,
            ..before
        }
    );
    let risk = row.market_risk();
    assert!(risk.is_perp);
    assert_eq!(
        (risk.mark, risk.publish_time, risk.max_price_age),
        (150_000, 77, 3_600)
    );
    assert_eq!(risk.funding_index, -12);
    assert_eq!(risk.uncovered_shortfall, 9);
    assert_eq!(risk.oracle_health, ORACLE_SETTLING);

    params.kind = 0;
    assert_eq!(
        before.mirrored(&params, &price, &book),
        Err(E::RiskPageCorrupt)
    );
    params.kind = KIND_PERP;
    params.max_price_age = i64::from(u32::MAX) + 1;
    assert_eq!(
        before.mirrored(&params, &price, &book),
        Err(E::RiskPageCorrupt)
    );
}

fn row_strategy() -> impl Strategy<Value = RiskRow> {
    (
        (any::<u64>(), any::<i64>(), any::<u64>(), any::<i64>()),
        (any::<i64>(), any::<i64>(), any::<u32>()),
        (any::<u16>(), any::<u16>(), any::<u16>()),
        (1u8..=2, any::<u8>(), any::<u8>(), 0u8..=2, any::<u8>()),
        (any::<u64>(), any::<u16>(), any::<u64>(), any::<i64>()),
    )
        .prop_map(|(a, b, c, d, e)| RiskRow {
            mark: a.0,
            publish_time: a.1,
            uncovered_shortfall: a.2,
            funding_index: a.3,
            reopen_until: b.0,
            session_changed_at: b.1,
            max_price_age: b.2,
            im_bps: c.0,
            mm_bps: c.1,
            close_guard_bps: c.2,
            kind: d.0,
            status: d.1,
            oracle_health: d.2,
            session: d.3,
            incident_open: u8::from(d.2 != HEALTHY),
            asset_class: d.4,
            open_interest_cap: e.0,
            liq_penalty_bps: e.1,
            loss_capped: u8::from(e.2 % 2 == 1),
            debt_waits: u8::from(e.3 % 2 == 1),
            wound_down: u8::from(e.0 % 2 == 1),
            owing: u8::from(e.1 % 2 == 1),
            insurance_spent: e.2,
            settled_at: e.3,
        })
}

#[derive(Clone, Debug)]
enum Op {
    Write(u8, RiskRow, i64),
    Read(u8),
    Reader(u64, u8),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (0u8..56, row_strategy(), any::<i64>()).prop_map(|(m, r, t)| Op::Write(m, r, t)),
        (0u8..60).prop_map(Op::Read),
        (any::<u64>(), any::<u8>()).prop_map(|(needed, pages)| Op::Reader(needed, pages)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 5000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn pages_agree_with_a_plain_array_of_optional_rows(ops in prop::collection::vec(op_strategy(), 1..30)) {
        let mut model: [Option<RiskRow>; 56] = [None; 56];
        let mut written_at = [0i64; 7];
        let mut pages: Vec<Vec<u8>> = (0..7).map(empty_page).collect();
        let mut table = RiskTable::EMPTY;
        for op in ops {
            match op {
                Op::Write(market, row, now) => {
                    write_risk_row(&mut pages[usize::from(market) / 8], market, &row, now).unwrap();
                    model[usize::from(market)] = Some(row);
                    written_at[usize::from(market) / 8] = now;
                }
                Op::Read(market) => {
                    let got = if market < 56 {
                        risk_row(&pages[usize::from(market) / 8], market)
                    } else {
                        Err(E::RiskRowMissing)
                    };
                    match model.get(usize::from(market)).copied().flatten() {
                        Some(row) => prop_assert_eq!(got, Ok(row)),
                        None => prop_assert_eq!(got, Err(E::RiskRowMissing)),
                    }
                }
                Op::Reader(needed, passed) => {
                    let passed = passed & 0x7F;
                    let slots: Vec<Option<&[u8]>> = (0..7)
                        .map(|p| (passed >> p & 1 == 1).then_some(pages[p].as_slice()))
                        .collect();
                    let created = created_of(&model);
                    let result = read_risk_rows(&slots, created, needed, &mut table);
                    let high = needed >> 56 != 0 || needed & !created != 0;
                    let missing_page = (0..56).any(|m| {
                        needed >> m & 1 == 1 && passed >> (m / 8) & 1 == 0
                    });
                    if high {
                        prop_assert_eq!(result, Err(E::RiskRowMissing));
                        prop_assert_eq!(table.present(), 0);
                    } else if missing_page {
                        prop_assert_eq!(result, Err(E::RiskPageMismatch));
                        prop_assert_eq!(table.present(), 0);
                    } else {
                        prop_assert_eq!(result, Ok(()));
                        prop_assert_eq!(table.present(), needed);
                        for m in 0..56u8 {
                            if needed >> m & 1 == 1 {
                                prop_assert_eq!(Some(*table.get(m).unwrap()), model[usize::from(m)]);
                            } else {
                                prop_assert_eq!(table.get(m), Err(E::RiskRowMissing));
                            }
                        }
                    }
                }
            }
        }
        for (p, page) in pages.iter().enumerate() {
            let header = risk_page_header(page).unwrap();
            prop_assert_eq!(usize::from(header.page), p);
            prop_assert_eq!(header.written_at, written_at[p]);
            let expected = (0..8).fold(0u8, |m, r| m | (u8::from(model[p * 8 + r].is_some()) << r));
            prop_assert_eq!(header.present, expected);
        }
    }

    #[test]
    fn arbitrary_page_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..900),
        market in any::<u8>(),
        needed in any::<u64>(),
        created in any::<u64>(),
    ) {
        let _ = risk_page_header(&bytes);
        let _ = risk_row(&bytes, market);
        let _ = RiskRow::decode(&bytes);
        let mut copy = bytes.clone();
        let _ = write_risk_row(&mut copy, market, &sample(market), 1);
        let _ = init_risk_page(&mut copy, market);
        let slots = [Some(bytes.as_slice()), None, Some(bytes.as_slice())];
        let mut table = RiskTable::EMPTY;
        let _ = read_risk_rows(&slots, created, needed, &mut table);
    }

    #[test]
    fn full_size_random_pages_never_panic_and_a_good_read_is_self_consistent(
        bytes in prop::collection::vec(any::<u8>(), 800..=800),
        page in 0u8..7,
        market in 0u8..60,
    ) {
        let mut forced = bytes.clone();
        forced[16] = page;
        forced[18..24].fill(0);
        if let Ok(row) = risk_row(&forced, market) {
            let mut other = empty_page(page);
            write_risk_row(&mut other, market, &row, 0).unwrap();
            prop_assert_eq!(risk_row(&other, market), Ok(row));
        }
        let mut copy = forced.clone();
        if write_risk_row(&mut copy, market, &sample(market), 3).is_err() {
            prop_assert_eq!(copy, forced);
        }
    }
}
