//! An exit cannot be replaced with a trigger that would cross the other exit of the same
//! position, even where the mark alone would allow it.

mod common;

use bytemuck::Zeroable;
use common::rig::{page, store};
use common::*;
use noirwire_orderbook_engine::*;

const HEAP_CAP: u32 = 16;

struct Desk {
    w: World,
    rows: Vec<u8>,
    pages: Vec<Vec<u64>>,
    undo: Vec<BodyUndo>,
    heap: Vec<u8>,
    seat: u32,
}

impl Desk {
    fn long() -> Desk {
        let (mut w, m) = perp_world(free_perp());
        let seat = funded(&mut w, 1_000_000);
        let seller = funded(&mut w, 1_000_000);
        buy_from(&mut w, m, seat, seller, MARK, 10);
        let mut heap = vec![0u8; TriggerHeap::byte_len(HEAP_CAP).unwrap()];
        TriggerHeap::init(&mut heap, HEAP_CAP).unwrap();
        let rows = vec![0; w.seats.len() * SIDECAR_ROW_LEN];
        Desk {
            w,
            rows,
            pages: (0..HOME_PAGES).map(|_| page(16)).collect(),
            undo: vec![BodyUndo::zeroed(); OVERFLOW_UNDO_ENTRIES],
            heap,
            seat,
        }
    }

    fn set(&mut self, kind: u8, trigger: u64) -> ExitHandle {
        let now = self.w.now;
        let key = self.w.key(self.seat);
        let mark = self.w.markets[0].price.price;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        let set = set_exits(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            Some(mark),
            now,
            Trader {
                seat: self.seat,
                owner: &key,
            },
            &[exit(kind, trigger)],
            Some(&parents),
        );
        set.unwrap().unwrap()[0].unwrap()
    }

    fn replace(
        &mut self,
        handle: ExitHandle,
        kind: u8,
        trigger: u64,
    ) -> EngineResult<Result<ExitHandle, EngineError>> {
        let now = self.w.now;
        let key = self.w.key(self.seat);
        let mark = self.w.markets[0].price.price;
        let mut store = store(&mut self.rows, &mut self.pages, &mut self.undo);
        let mut heap = TriggerHeap::open(&mut self.heap).unwrap();
        let view = self.w.markets[0].as_mut();
        let parents = Parents::of(&view, now);
        replace_exit(
            &mut self.w.seats,
            &mut store,
            &mut heap,
            &*view.params,
            Some(mark),
            now,
            Trader {
                seat: self.seat,
                owner: &key,
            },
            handle,
            &exit(kind, trigger),
            Some(&parents),
        )
    }
}

fn exit(kind: u8, trigger: u64) -> ExitSpec {
    ExitSpec {
        kind,
        flags: SPEC_WHOLE,
        trigger,
        secret: [7; 16],
        ..ExitSpec::default()
    }
}

#[test]
fn a_stop_cannot_be_replaced_above_the_take_profit_the_mark_has_passed() {
    let mut desk = Desk::long();
    desk.set(EXIT_TAKE_PROFIT, 1_100);
    let stop = desk.set(EXIT_STOP_LOSS, 900);
    desk.w.set_mark(0, 1_200);
    let before = (desk.rows.clone(), desk.pages.clone(), desk.heap.clone());

    let replaced = desk.replace(stop, EXIT_STOP_LOSS, 1_150);

    assert_eq!(replaced, Ok(Err(EngineError::ExitInvalid)));
    let after = (desk.rows.clone(), desk.pages.clone(), desk.heap.clone());
    assert!(before == after, "a refused replacement wrote something");
    assert!(desk.replace(stop, EXIT_STOP_LOSS, 1_000).unwrap().is_ok());
}
