//! Decodes the input into a deposit inbox, fresh or with some of its counter and state
//! bytes overwritten, then a list of base-chain calls: configure, one deposit or a run of
//! them long enough to lap the ring, acknowledge, sweep and refund
//! (`docs/next-layout/03-deposits.md`).
//!
//! Checked after every call: nothing panics; a refused call changes no byte; an accepted
//! one leaves an inbox that opens again; no total ever falls. On a fresh inbox the calls
//! are also replayed on a plain map of records, which must agree with every answer: a
//! deposit is recorded as paid, an acknowledgment adds exactly the records bound for
//! credit, a sweep pays exactly the credited records it covers, a refund pays the
//! depositor exactly once, and no more leaves the inbox than came into it.
#![no_main]

mod world;

use std::collections::BTreeMap;

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use world::Input;

const BOUND_FOR_CREDIT: u8 = 1;
const REFUNDABLE: u8 = 2;
const REFUNDED: u8 = 3;

#[derive(Default)]
struct Model {
    records: BTreeMap<u64, (InboxRecord, u8)>,
    deposited: u64,
    credited: u64,
    refunded: u64,
    swept: u64,
}

fn amount(input: &mut Input) -> u64 {
    match input.byte() % 4 {
        0 => [0, 1, u64::MAX, u64::MAX / 2][usize::from(input.byte()) % 4],
        _ => input.within(0, 5_000),
    }
}

fn seq(input: &mut Input, view: &InboxView) -> u64 {
    let spread = input.within(0, INBOX_CAPACITY + 4);
    match input.byte() % 3 {
        0 => view.credit_ack().saturating_add(spread) % view.next_seq().saturating_add(2),
        1 => view.swept_seq().saturating_add(spread),
        _ => view.next_seq().saturating_sub(spread),
    }
}

fn dispositions(input: &mut Input, span: u64) -> Vec<u8> {
    let span = span.min(INBOX_CAPACITY + 4) as usize;
    if input.byte() % 8 == 0 {
        return (0..input.byte() % 40).map(|_| input.byte()).collect();
    }
    let mut packed = vec![0u8; span.div_ceil(4)];
    for pair in 0..span {
        let mark = [REFUNDABLE, BOUND_FOR_CREDIT][usize::from(input.flag())];
        packed[pair / 4] |= mark << ((pair % 4) * 2);
    }
    packed
}

fn mark_of(packed: &[u8], pair: usize) -> u8 {
    (packed[pair / 4] >> ((pair % 4) * 2)) & 3
}

fn totals(view: &InboxView) -> [u64; 4] {
    [
        view.deposited_total(),
        view.credited_total(),
        view.refunded_total(),
        view.swept_total(),
    ]
}

/// Deposits `paid` from `who` up to `times` times, stopping at the first refusal, and
/// returns how many were accepted.
fn deposits(
    inbox: &mut Inbox,
    mut model: Option<&mut Model>,
    who: [u8; 32],
    paid: u64,
    time: i64,
    times: u8,
) -> u8 {
    for accepted in 0..times {
        let next = inbox.view().next_seq();
        let Ok(seq) = inbox.deposit(who, paid, time) else {
            return accepted;
        };
        assert!(seq == next, "a deposit took number {seq}, not {next}");
        if let Some(model) = model.as_deref_mut() {
            let record = InboxRecord {
                depositor: who,
                amount: paid,
                time,
            };
            model.records.insert(seq, (record, 0));
            model.deposited += paid;
        }
    }
    times
}

fn call(inbox: &mut Inbox, input: &mut Input, model: Option<&mut Model>) -> bool {
    let view = inbox.view();
    match input.byte() % 6 {
        0 => {
            let (open, minimum) = (input.byte() % 4 != 0, amount(input));
            inbox.configure(open, minimum).is_ok()
        }
        kind @ (1 | 2) => {
            let who = [input.byte(); 32];
            let (paid, time) = (amount(input), input.within(0, 1_000) as i64);
            let times = if kind == 2 { 1 + input.byte() % 48 } else { 1 };
            deposits(inbox, model, who, paid, time, times) > 0
        }
        3 => {
            let to = seq(input, &view);
            let from = view.credit_ack() + 1;
            let packed = dispositions(input, to.saturating_sub(view.credit_ack()));
            let done = inbox.acknowledge(to, &packed);
            if let (Ok(added), Some(model)) = (done, model) {
                let mut expected = 0;
                for (pair, seq) in (from..=to).enumerate() {
                    let (record, mark) = model.records.get_mut(&seq).unwrap();
                    assert!(*mark == 0, "record {seq} was marked twice");
                    *mark = mark_of(&packed, pair);
                    if *mark == BOUND_FOR_CREDIT {
                        expected += record.amount;
                    }
                }
                assert!(added == expected, "acknowledged {added}, not {expected}");
                model.credited += added;
            }
            done.is_ok()
        }
        4 => {
            let (from, to) = (view.swept_seq() + 1, seq(input, &view));
            let done = inbox.sweep(to);
            if let (Ok(paid), Some(model)) = (done, model) {
                let expected: u64 = model
                    .records
                    .range(from..=to)
                    .filter(|(_, (_, mark))| *mark == BOUND_FOR_CREDIT)
                    .map(|(_, (record, _))| record.amount)
                    .sum();
                assert!(paid == expected, "a sweep paid {paid}, not {expected}");
                model.swept += paid;
            }
            done.is_ok()
        }
        _ => {
            let seq = seq(input, &view);
            let done = inbox.refund(seq);
            if let Some(model) = model {
                let held = model.records.get_mut(&seq);
                match (done, held) {
                    (Ok(paid), Some((record, mark))) => {
                        assert!(*mark == REFUNDABLE, "record {seq} refunded at mark {mark}");
                        assert!(paid == *record, "a refund paid another record");
                        *mark = REFUNDED;
                        model.refunded += paid.amount;
                    }
                    (Ok(_), None) => panic!("record {seq} refunded without a deposit"),
                    (Err(_), held) => assert!(
                        held.is_none_or(|(_, mark)| *mark != REFUNDABLE),
                        "a refundable record in the window was refused"
                    ),
                }
            }
            done.is_ok()
        }
    }
}

fn check_model(view: &InboxView, model: &Model) {
    let paid = [model.deposited, model.credited, model.refunded, model.swept];
    let held = totals(view);
    assert!(held == paid, "the totals {held:?} are not {paid:?}");
    let (out, deposited) = (model.swept + model.refunded, model.deposited);
    assert!(out <= deposited, "{out} left the inbox of {deposited}");
    let swept_credit = model.swept <= model.credited;
    assert!(swept_credit, "swept more than was credited");
    for (seq, (record, mark)) in model.records.range(view.window_start()..) {
        assert!(view.record(*seq) == Some(*record), "record {seq} changed");
        let state = view.state(*seq);
        assert!(state == Some(*mark), "record {seq} at {state:?}");
    }
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut bytes = vec![0u8; INBOX_LEN];
    let minimum = input.within(1, 100);
    Inbox::init(&mut bytes, minimum).unwrap();
    let mut opened = Inbox::open(&mut bytes).unwrap();
    opened.configure(true, minimum).unwrap();
    let corrupt = input.byte() % 4 == 0;
    if corrupt {
        for _ in 0..input.byte() % 6 {
            let at = 16 + usize::from(input.byte()) % 208;
            bytes[at] = input.byte();
        }
    }
    let mut model = (!corrupt).then(Model::default);
    for _ in 0..64 {
        if input.0.is_empty() {
            break;
        }
        let before = bytes.clone();
        let Ok(mut inbox) = Inbox::open(&mut bytes) else {
            assert!(corrupt, "a fresh inbox stopped opening");
            return;
        };
        let was = totals(&inbox.view());
        let accepted = call(&mut inbox, &mut input, model.as_mut());
        if !accepted {
            assert!(bytes == before, "a refused call changed the inbox");
            continue;
        }
        let view = InboxView::new(&bytes).expect("an accepted call left an inbox that opens");
        let now = totals(&view);
        let rose = was.iter().zip(&now).all(|(was, now)| was <= now);
        assert!(rose, "a total fell");
        if let Some(model) = &model {
            check_model(&view, model);
        }
    }
});
