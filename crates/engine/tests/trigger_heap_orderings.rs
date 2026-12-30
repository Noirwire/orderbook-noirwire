//! The trigger heap hands out the entry that fires first, over every ordering of a few
//! entries. The heap only compares and copies `(price, tie)` keys, so what it does depends
//! on how the keys order and not on their values: a run over every order of a small set
//! of distinct keys stands for every price that orders the same way.
//!
//! In every region the earlier tie fires first at one price. The regions that fire above
//! a price take the lowest price first, those that fire below it the highest, and the
//! retry region the earliest time. After every call the heap's own audit of the region
//! must pass, so each entry's stored position is the place it sits at, and each id still
//! names the entry it was given for.

use noirwire_orderbook_engine::*;

/// Distinct `(price, tie)` keys. The first `n` are the set of size `n`: several share a
/// price and differ only in tie, and ties do not rise with prices.
const KEYS: [(u64, u64); 7] = [
    (200, 5),
    (200, 9),
    (100, 7),
    (300, 2),
    (200, 1),
    (100, 3),
    (300, 8),
];
const CAP: u32 = KEYS.len() as u32;

fn owner(key: usize) -> HeapOwner {
    let n = key as u32;
    HeapOwner {
        seat: n,
        slot: n + 1,
        generation: n * 7,
    }
}

/// The keys of `keys`, as indices into `KEYS`, in the order `region` fires them.
fn fire_order(region: HeapRegion, mut keys: Vec<usize>) -> Vec<usize> {
    let falling = matches!(region, HeapRegion::ExitBelow | HeapRegion::StopBelow);
    keys.sort_by_key(|&key| {
        let (price, tie) = KEYS[key];
        (if falling { u64::MAX - price } else { price }, tie)
    });
    keys
}

fn permutations(n: usize) -> Vec<Vec<usize>> {
    if n == 0 {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for shorter in permutations(n - 1) {
        for at in 0..=shorter.len() {
            let mut order = shorter.clone();
            order.insert(at, n - 1);
            out.push(order);
        }
    }
    out
}

/// A heap with one region in use and the list of what that region must hold.
struct Run {
    bytes: Vec<u8>,
    region: HeapRegion,
    present: Vec<(u32, usize)>,
    calls: Vec<String>,
}

impl Run {
    fn new(region: HeapRegion) -> Self {
        let mut bytes = vec![0; TriggerHeap::byte_len(CAP).unwrap()];
        TriggerHeap::init(&mut bytes, CAP).unwrap();
        Self {
            bytes,
            region,
            present: Vec::new(),
            calls: Vec::new(),
        }
    }

    fn fork(&self) -> Self {
        Self {
            bytes: self.bytes.clone(),
            region: self.region,
            present: self.present.clone(),
            calls: self.calls.clone(),
        }
    }

    fn context(&self) -> String {
        format!("{:?} after {}", self.region, self.calls.join(", "))
    }

    fn insert(&mut self, key: usize) {
        let (price, tie) = KEYS[key];
        self.calls.push(format!("insert {price}/{tie}"));
        let id = TriggerHeap::open(&mut self.bytes)
            .unwrap()
            .insert(self.region, price, tie, owner(key))
            .unwrap_or_else(|error| panic!("{error:?}: {}", self.context()));
        self.present.push((id, key));
        self.check();
    }

    fn pop(&mut self) {
        self.calls.push("pop".to_string());
        let popped = TriggerHeap::open(&mut self.bytes)
            .unwrap()
            .pop(self.region)
            .unwrap_or_else(|error| panic!("{error:?}: {}", self.context()));
        let keys = self.present.iter().map(|&(_, key)| key).collect();
        let expected = fire_order(self.region, keys).first().copied();
        let expected = expected.map(|key| {
            let at = self.present.iter().position(|&(_, k)| k == key).unwrap();
            let (id, key) = self.present.remove(at);
            self.entry(id, key)
        });
        assert_eq!(popped, expected, "{}", self.context());
        self.check();
    }

    /// Cancels one entry by its id and owner, wherever it sits.
    fn remove(&mut self, key: usize) {
        let (price, tie) = KEYS[key];
        self.calls.push(format!("remove {price}/{tie}"));
        let at = self.present.iter().position(|&(_, k)| k == key).unwrap();
        let (id, _) = self.present.remove(at);
        TriggerHeap::open(&mut self.bytes)
            .unwrap()
            .remove(self.region, id, owner(key))
            .unwrap_or_else(|error| panic!("{error:?}: {}", self.context()));
        self.check();
    }

    fn drain(&mut self) {
        while !self.present.is_empty() {
            self.pop();
        }
        self.pop();
    }

    fn entry(&self, id: u32, key: usize) -> HeapEntry {
        let (price, tie) = KEYS[key];
        HeapEntry {
            id,
            key: self.region.key(price),
            tie,
            owner: owner(key),
        }
    }

    fn check(&self) {
        let mut held = Vec::new();
        HeapReader::open(&self.bytes)
            .unwrap()
            .audit_range(self.region, 0, CAP as u16, |entry| {
                held.push(*entry);
                Ok(())
            })
            .unwrap_or_else(|error| panic!("{error:?}: {}", self.context()));
        held.sort_by_key(|entry| entry.id);
        let mut expected: Vec<HeapEntry> = self
            .present
            .iter()
            .map(|&(id, key)| self.entry(id, key))
            .collect();
        expected.sort_by_key(|entry| entry.id);
        assert_eq!(held, expected, "{}", self.context());
    }
}

#[test]
fn every_insertion_order_pops_in_fire_order() {
    for region in HeapRegion::ALL {
        for n in 1..=7 {
            for order in permutations(n) {
                let mut run = Run::new(region);
                for key in order {
                    run.insert(key);
                }
                run.drain();
            }
        }
    }
}

#[test]
fn cancelling_any_entry_leaves_the_rest_popping_in_fire_order() {
    for region in HeapRegion::ALL {
        for n in 1..=6 {
            for order in permutations(n) {
                let mut filled = Run::new(region);
                for &key in &order {
                    filled.insert(key);
                }
                for cancelled in 0..n {
                    let mut run = filled.fork();
                    run.remove(cancelled);
                    run.drain();
                }
            }
        }
    }
}

/// Inserts the rest of `order`, taking every number of pops the heap allows after each
/// insert, and drains at the end.
fn insert_and_pop(run: Run, order: &[usize]) {
    let Some((&key, rest)) = order.split_first() else {
        let mut run = run;
        run.drain();
        return;
    };
    let mut run = run;
    run.insert(key);
    if rest.is_empty() {
        run.drain();
        return;
    }
    loop {
        insert_and_pop(run.fork(), rest);
        if run.present.is_empty() {
            return;
        }
        run.pop();
    }
}

#[test]
fn every_mix_of_inserts_and_pops_pops_the_first_to_fire() {
    for region in HeapRegion::ALL {
        for n in 1..=5 {
            for order in permutations(n) {
                insert_and_pop(Run::new(region), &order);
            }
        }
    }
}
