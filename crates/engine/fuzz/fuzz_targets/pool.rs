//! Decodes the input into a pool image and a list of operations and runs them.
//!
//! The first byte picks the image. With the low bit clear the pool is built through its
//! own calls and every step is checked against a model with no free list, plus the
//! structure of the slice. With it set the image is the input's own bytes, headers
//! included, and the checks are the ones that hold for any bytes: nothing panics, a refused
//! call changes no byte, a claim never takes a live slot, a released handle never resolves
//! and a handle never resolves as the other kind.
#![no_main]

use libfuzzer_sys::fuzz_target;
use noirwire_orderbook_engine::*;
use std::collections::HashSet;

type Triple = (bool, u32, u32);

struct Cursor<'a>(&'a [u8]);

impl Cursor<'_> {
    fn byte(&mut self) -> u8 {
        let (first, rest) = self.0.split_first().map_or((0, self.0), |(b, r)| (*b, r));
        self.0 = rest;
        first
    }
}

fn claim_as(
    pool: &mut Pool,
    exit: bool,
    owner: u32,
    privileged: bool,
) -> Result<Triple, EngineError> {
    if exit {
        let h = pool.claim::<ExitKind>(owner, privileged)?;
        Ok((true, h.index, h.generation))
    } else {
        let h = pool.claim::<PositionKind>(owner, privileged)?;
        Ok((false, h.index, h.generation))
    }
}

fn release_as(pool: &mut Pool, (exit, index, generation): Triple) -> Result<(), EngineError> {
    if exit {
        pool.release(ExitHandle::new(index, generation))
    } else {
        pool.release(PositionHandle::new(index, generation))
    }
}

fn resolve_as(pool: &Pool, (exit, index, generation): Triple) -> bool {
    if exit {
        pool.resolve(ExitHandle::new(index, generation)).is_some()
    } else {
        pool.resolve(PositionHandle::new(index, generation))
            .is_some()
    }
}

fn resolve_mut_as(pool: &mut Pool, (exit, index, generation): Triple) -> bool {
    if exit {
        pool.resolve_mut(ExitHandle::new(index, generation))
            .is_some()
    } else {
        pool.resolve_mut(PositionHandle::new(index, generation))
            .is_some()
    }
}

fn flipped((exit, index, generation): Triple) -> Triple {
    (!exit, index, generation)
}

fn pick(issued: &[Triple], select: u8, flip: bool) -> Triple {
    match issued.get(usize::from(select).checked_rem(issued.len()).unwrap_or(0)) {
        Some(t) => {
            if flip {
                flipped(*t)
            } else {
                *t
            }
        }
        None => (flip, 0, 0),
    }
}

/// The counts agree with the slots, the free list is a simple path of exactly `free_len`
/// free-listed slots, and untouched slots are zero.
fn check_structure(pool: &Pool) {
    let header = pool.header();
    let slots = pool.slots();
    assert!(header.capacity as usize <= slots.len());
    assert!(header.bump <= header.capacity);
    let bump = header.bump as usize;
    let (mut positions, mut exits, mut listed, mut retired) = (0u32, 0u32, 0u32, 0u32);
    for (at, slot) in slots.iter().enumerate() {
        if at >= bump {
            assert!(bytemuck::bytes_of(slot).iter().all(|b| *b == 0));
            continue;
        }
        let cleared = slot.header.kind == 0
            && slot.header.owner_seat == 0
            && slot.body.iter().all(|b| *b == 0);
        match slot.header.tag {
            SLOT_UNUSED => {
                retired += 1;
                assert!(
                    slot.header.generation == u32::MAX && slot.header.next_free == 0 && cleared
                );
            }
            SLOT_FREE => {
                listed += 1;
                assert!(cleared);
            }
            SLOT_LIVE => match slot.header.kind {
                POOL_KIND_POSITION => positions += 1,
                POOL_KIND_EXIT => exits += 1,
                _ => panic!("a live slot has no kind"),
            },
            _ => panic!("unknown tag"),
        }
    }
    assert!(positions == header.live_position && exits == header.live_exit);
    assert!(listed == header.free_len);
    assert!(positions + exits + listed + retired == header.bump);
    let mut seen = vec![false; slots.len()];
    let (mut walked, mut cursor) = (0u32, header.free_head);
    while cursor != 0 {
        walked += 1;
        assert!(walked <= header.free_len);
        let at = (cursor - 1) as usize;
        assert!(at < bump && !seen[at] && slots[at].header.tag == SLOT_FREE);
        seen[at] = true;
        cursor = slots[at].header.next_free;
    }
    assert!(walked == header.free_len);
}

#[derive(Clone, Copy, PartialEq)]
enum Fate {
    NeverUsed,
    Free(u64),
    Live,
    Retired,
}

struct Model {
    fates: Vec<(Fate, u32)>,
    live: HashSet<Triple>,
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    clock: u64,
}

impl Model {
    fn handed_out(&self) -> u32 {
        self.fates
            .iter()
            .filter(|(f, _)| *f != Fate::NeverUsed)
            .count() as u32
    }

    fn live_of(&self, exit: bool) -> u32 {
        self.live.iter().filter(|(k, _, _)| *k == exit).count() as u32
    }

    fn claim(&mut self, exit: bool, privileged: bool) -> Result<(u32, u32), EngineError> {
        let limit = if exit { self.limits.1 } else { self.limits.0 };
        if self.live_of(exit) >= limit {
            return Err(EngineError::PoolKindLimit);
        }
        let freed = self
            .fates
            .iter()
            .filter(|(f, _)| matches!(f, Fate::Free(_)))
            .count() as u32;
        let available = freed + (self.capacity - self.handed_out());
        if available == 0 {
            return Err(EngineError::PoolFull);
        }
        if !privileged && available <= self.reserve {
            return Err(EngineError::PoolReserveOnly);
        }
        let latest = self
            .fates
            .iter()
            .enumerate()
            .filter_map(|(at, (f, _))| match f {
                Fate::Free(stamp) => Some((*stamp, at)),
                _ => None,
            })
            .max();
        let at = latest.map_or(self.handed_out() as usize, |(_, at)| at);
        self.fates[at].0 = Fate::Live;
        let generation = self.fates[at].1;
        self.live.insert((exit, at as u32, generation));
        Ok((at as u32, generation))
    }

    fn release(&mut self, (exit, index, generation): Triple) -> Result<(), EngineError> {
        if !self.live.remove(&(exit, index, generation)) {
            return Err(EngineError::PoolStaleHandle);
        }
        self.clock += 1;
        let entry = &mut self.fates[index as usize];
        match entry.1.checked_add(1) {
            Some(next) => *entry = (Fate::Free(self.clock), next),
            None => entry.0 = Fate::Retired,
        }
        Ok(())
    }

    fn grow(&mut self, target: u32) -> Result<(), EngineError> {
        if target < self.capacity || target as usize > self.fates.len() {
            return Err(EngineError::PoolCapacity);
        }
        self.capacity = target;
        Ok(())
    }
}

enum Step {
    Claim(bool, bool, u32),
    ReleaseIssued(u8, bool),
    ReleaseAny(Triple),
    ResolveIssued(u8, bool),
    ResolveAny(Triple),
    Grow(i32),
    Limits(u32, u32),
    Reserve(u32),
}

fn decode_step(cursor: &mut Cursor) -> Step {
    let (op, a, b, c) = (cursor.byte(), cursor.byte(), cursor.byte(), cursor.byte());
    match op % 8 {
        0 => Step::Claim(a & 1 == 1, a & 2 == 2, u32::from(b)),
        1 => Step::ReleaseIssued(a, b & 1 == 1 && c % 8 == 0),
        2 => Step::ReleaseAny((a & 1 == 1, u32::from(b % 10), u32::from(c % 4))),
        3 => Step::ResolveIssued(a, b & 1 == 1 && c % 8 == 0),
        4 => Step::ResolveAny((a & 1 == 1, u32::from(b % 10), u32::from(c % 4))),
        5 => Step::Grow(i32::from(a as i8 % 8)),
        6 => Step::Limits(u32::from(a % 10), u32::from(b % 10)),
        _ => Step::Reserve(u32::from(a % 6)),
    }
}

fn run_checked(cursor: &mut Cursor) {
    let slots = 1 + usize::from(cursor.byte() % 8);
    let capacity = 1 + u32::from(cursor.byte()) % slots as u32;
    let limits = (u32::from(cursor.byte() % 10), u32::from(cursor.byte() % 10));
    let reserve = u32::from(cursor.byte() % 5);
    let mut words = vec![0u32; (POOL_HEADER_SIZE + slots * POOL_SLOT_SIZE) / 4];
    let mut model = Model {
        fates: vec![(Fate::NeverUsed, 0); slots],
        live: HashSet::new(),
        capacity,
        limits,
        reserve,
        clock: 0,
    };
    {
        let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
        pool.grow(capacity).unwrap();
        pool.set_limits(limits.0, limits.1);
        pool.set_reserve(reserve);
    }
    let mut issued: Vec<Triple> = Vec::new();
    let mut released: Vec<Triple> = Vec::new();
    while !cursor.0.is_empty() {
        let step = decode_step(cursor);
        let before = words.clone();
        let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
        let refused = match step {
            Step::Claim(exit, privileged, owner) => {
                let got = claim_as(&mut pool, exit, owner, privileged);
                assert_eq!(got.map(|(_, i, g)| (i, g)), model.claim(exit, privileged));
                if let Ok(t) = got {
                    issued.push(t);
                }
                got.is_err()
            }
            Step::ReleaseIssued(select, flip) => release_step(
                &mut pool,
                &mut model,
                &mut released,
                pick(&issued, select, flip),
            ),
            Step::ReleaseAny(t) => release_step(&mut pool, &mut model, &mut released, t),
            Step::ResolveIssued(select, flip) => {
                resolve_step(&mut pool, &model, pick(&issued, select, flip))
            }
            Step::ResolveAny(t) => resolve_step(&mut pool, &model, t),
            Step::Grow(delta) => {
                let target = (i64::from(model.capacity) + i64::from(delta)).max(0) as u32;
                let got = pool.grow(target);
                assert_eq!(got, model.grow(target));
                got.is_err()
            }
            Step::Limits(p, e) => {
                pool.set_limits(p, e);
                model.limits = (p, e);
                false
            }
            Step::Reserve(r) => {
                pool.set_reserve(r);
                model.reserve = r;
                false
            }
        };
        let header = *pool.header();
        assert_eq!(header.bump, model.handed_out());
        assert_eq!(header.capacity, model.capacity);
        assert_eq!(header.live_position, model.live_of(false));
        assert_eq!(header.live_exit, model.live_of(true));
        check_structure(&pool);
        for gone in &released {
            assert!(!resolve_as(&pool, *gone));
        }
        if refused {
            assert!(words == before, "a refused call wrote");
        }
    }
}

fn release_step(pool: &mut Pool, model: &mut Model, released: &mut Vec<Triple>, t: Triple) -> bool {
    let got = release_as(pool, t);
    assert_eq!(got, model.release(t));
    if got.is_ok() {
        released.push(t);
    }
    got.is_err()
}

fn resolve_step(pool: &mut Pool, model: &Model, t: Triple) -> bool {
    let expected = model.live.contains(&t);
    assert_eq!(resolve_as(pool, t), expected);
    assert_eq!(resolve_mut_as(pool, t), expected);
    assert!(!(resolve_as(pool, t) && resolve_as(pool, flipped(t))));
    false
}

fn run_raw(cursor: &mut Cursor) {
    let slots = 1 + usize::from(cursor.byte() % 8);
    let mut words = vec![0u32; (POOL_HEADER_SIZE + slots * POOL_SLOT_SIZE) / 4];
    let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut words);
    for byte in bytes.iter_mut() {
        if cursor.0.is_empty() {
            break;
        }
        *byte = cursor.byte();
    }
    let mut released: Vec<Triple> = Vec::new();
    let mut issued: Vec<Triple> = Vec::new();
    while !cursor.0.is_empty() {
        let step = decode_step(cursor);
        let before = words.clone();
        let mut pool = Pool::from_bytes(bytemuck::cast_slice_mut(&mut words)).unwrap();
        let live_before: Vec<bool> = pool
            .slots()
            .iter()
            .map(|s| s.header.tag == SLOT_LIVE)
            .collect();
        let refused = match step {
            Step::Claim(exit, privileged, owner) => {
                match claim_as(&mut pool, exit, owner, privileged) {
                    Ok(t) => {
                        assert!(!live_before.get(t.1 as usize).copied().unwrap_or(true));
                        issued.push(t);
                        false
                    }
                    Err(_) => true,
                }
            }
            Step::ReleaseIssued(select, flip) => {
                raw_release(&mut pool, &mut released, pick(&issued, select, flip))
            }
            Step::ReleaseAny(t) => raw_release(&mut pool, &mut released, t),
            Step::ResolveIssued(select, flip) => {
                raw_resolve(&mut pool, pick(&issued, select, flip))
            }
            Step::ResolveAny(t) => raw_resolve(&mut pool, t),
            Step::Grow(delta) => {
                let target = (i64::from(pool.header().capacity) + i64::from(delta))
                    .clamp(0, i64::from(u32::MAX)) as u32;
                pool.grow(target).is_err()
            }
            Step::Limits(p, e) => {
                pool.set_limits(p, e);
                false
            }
            Step::Reserve(r) => {
                pool.set_reserve(r);
                false
            }
        };
        for gone in &released {
            assert!(!resolve_as(&pool, *gone));
        }
        if refused {
            assert!(words == before, "a refused call wrote");
        }
    }
}

fn raw_release(pool: &mut Pool, released: &mut Vec<Triple>, t: Triple) -> bool {
    let could = resolve_as(pool, t);
    let got = release_as(pool, t);
    if got.is_ok() {
        assert!(could);
        released.push(t);
    }
    got.is_err()
}

fn raw_resolve(pool: &mut Pool, t: Triple) -> bool {
    assert_eq!(resolve_as(pool, t), resolve_mut_as(pool, t));
    assert!(!(resolve_as(pool, t) && resolve_as(pool, flipped(t))));
    false
}

fuzz_target!(|data: &[u8]| {
    let mut cursor = Cursor(data);
    if cursor.byte() & 1 == 1 {
        run_raw(&mut cursor);
    } else {
        run_checked(&mut cursor);
    }
});
