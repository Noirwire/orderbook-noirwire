//! The slot pool against a plain reference: a map from slot index to its generation and
//! state, a stack of free slots, and the counts read off them. Random histories of every
//! pool call, `reissue`, `from_reserve`, `resolve_owned`, `admits`, `admits_both` and the
//! page supply included, must get the same answer from both after every step.
//!
//! The slots' generations start where the input says, so a slot can stand for one already
//! reused close to `u32::MAX` times, and retirement and a refused reissue are reached.

mod common;

use std::collections::BTreeMap;

use common::pool::{claim_as, release_as, resolve_as};
use noirwire_orderbook_engine::EngineError as E;
use noirwire_orderbook_engine::*;
use proptest::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Free,
    Live {
        exit: bool,
        owner: u32,
        from_reserve: bool,
        first: u8,
    },
    Retired,
}

#[derive(Clone)]
struct Reference {
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    starting: Vec<u32>,
    slots: BTreeMap<u32, (u32, State)>,
    free: Vec<u32>,
}

impl Reference {
    fn bump(&self) -> u32 {
        self.slots.len() as u32
    }

    fn live(&self, kind: bool) -> u32 {
        let live =
            |(_, state): &&(u32, State)| matches!(state, State::Live { exit, .. } if *exit == kind);
        self.slots.values().filter(live).count() as u32
    }

    fn limit(&self, exit: bool) -> u32 {
        if exit {
            self.limits.1
        } else {
            self.limits.0
        }
    }

    fn available(&self) -> u32 {
        self.free.len() as u32 + self.capacity - self.bump()
    }

    fn open(&self) -> u32 {
        self.available().saturating_sub(self.reserve)
    }

    fn claim(&mut self, exit: bool, owner: u32, privileged: bool) -> Result<(u32, u32), E> {
        if self.live(exit) >= self.limit(exit) {
            return Err(E::PoolKindLimit);
        }
        let available = self.available();
        if available == 0 {
            return Err(E::PoolFull);
        }
        let from_reserve = available <= self.reserve;
        if from_reserve && !privileged {
            return Err(E::PoolReserveOnly);
        }
        let index = self.free.pop().unwrap_or_else(|| self.bump());
        let first_generation = self.starting[index as usize];
        let entry = self
            .slots
            .entry(index)
            .or_insert((first_generation, State::Free));
        entry.1 = State::Live {
            exit,
            owner,
            from_reserve,
            first: 0,
        };
        Ok((index, entry.0))
    }

    fn live_slot(&self, exit: bool, index: u32, generation: u32) -> Option<State> {
        match self.slots.get(&index) {
            Some((at, state @ State::Live { exit: kind, .. }))
                if *at == generation && *kind == exit =>
            {
                Some(*state)
            }
            _ => None,
        }
    }

    fn release(&mut self, exit: bool, index: u32, generation: u32) -> Result<(), E> {
        self.live_slot(exit, index, generation)
            .ok_or(E::PoolStaleHandle)?;
        let entry = self.slots.get_mut(&index).unwrap();
        *entry = match generation.checked_add(1) {
            Some(next) => {
                self.free.push(index);
                (next, State::Free)
            }
            None => (generation, State::Retired),
        };
        Ok(())
    }

    fn reissue(&mut self, exit: bool, index: u32, generation: u32) -> Result<u32, E> {
        self.live_slot(exit, index, generation)
            .ok_or(E::PoolStaleHandle)?;
        let next = generation.checked_add(1).ok_or(E::MathOverflow)?;
        self.slots.get_mut(&index).unwrap().0 = next;
        Ok(next)
    }

    fn resolve(&self, exit: bool, index: u32, generation: u32) -> Option<u8> {
        match self.live_slot(exit, index, generation)? {
            State::Live { first, .. } => Some(first),
            _ => None,
        }
    }

    fn resolve_owned(&self, handle: Issued, owner: u32) -> Option<u8> {
        match self.live_slot(handle.exit, handle.index, handle.generation)? {
            State::Live {
                first, owner: held, ..
            } if held == owner => Some(first),
            _ => None,
        }
    }

    fn taken_from_reserve(&self, exit: bool, index: u32, generation: u32) -> Option<bool> {
        match self.live_slot(exit, index, generation)? {
            State::Live { from_reserve, .. } => Some(from_reserve),
            _ => None,
        }
    }

    /// Whether every claim in `turns`, each `(exit, privileged)`, is granted in that order.
    fn grants(&self, turns: &[(bool, bool)]) -> bool {
        let mut copy = self.clone();
        turns
            .iter()
            .all(|(exit, privileged)| copy.claim(*exit, 9, *privileged).is_ok())
    }

    /// Whether the claims are granted in every order they could be made in.
    fn grants_in_every_order(&self, claims: &[(bool, bool)]) -> bool {
        orders(claims).iter().all(|turns| self.grants(turns))
    }

    /// The refusal `claim` would give first: the kind limit for any kind whose claims pass
    /// it, then a full pool, then the reserve.
    fn refusal(&self, claims: &[(bool, bool)]) -> E {
        let over = |kind: bool| {
            let wanted = claims.iter().filter(|(exit, _)| *exit == kind).count() as u32;
            wanted > 0 && self.live(kind) + wanted > self.limit(kind)
        };
        if over(false) || over(true) {
            E::PoolKindLimit
        } else if self.available() < claims.len() as u32 {
            E::PoolFull
        } else {
            E::PoolReserveOnly
        }
    }

    fn admits(&self, claims: &[(bool, bool)]) -> Result<(), E> {
        if self.grants_in_every_order(claims) {
            Ok(())
        } else {
            Err(self.refusal(claims))
        }
    }
}

/// Every distinct order of `claims`.
fn orders(claims: &[(bool, bool)]) -> Vec<Vec<(bool, bool)>> {
    if claims.is_empty() {
        return vec![Vec::new()];
    }
    let mut all = Vec::new();
    for (at, first) in claims.iter().enumerate() {
        if claims[..at].contains(first) {
            continue;
        }
        let mut rest = claims.to_vec();
        rest.remove(at);
        for mut tail in orders(&rest) {
            tail.insert(0, *first);
            all.push(tail);
        }
    }
    all
}

#[derive(Clone, Copy, Debug)]
struct Issued {
    exit: bool,
    index: u32,
    generation: u32,
    owner: u32,
}

#[derive(Clone, Debug)]
enum Op {
    Claim {
        exit: bool,
        owner: u32,
        privileged: bool,
    },
    Release {
        pick: usize,
        flip_kind: bool,
    },
    ReleaseAny {
        exit: bool,
        index: u32,
        generation: u32,
    },
    Reissue {
        pick: usize,
        flip_kind: bool,
    },
    Write {
        pick: usize,
        other_owner: bool,
        value: u8,
    },
    Admits {
        exit: bool,
        ordinary: u32,
        privileged: u32,
    },
    AdmitsBoth {
        positions: u32,
        privileged: u32,
        exits: u32,
    },
    Grow(i32),
    SetLimits(u32, u32),
    SetReserve(u32),
}

fn op() -> impl Strategy<Value = Op> {
    let limit = || prop_oneof![3 => 0u32..=12, 1 => Just(u32::MAX)];
    prop_oneof![
        8 => (any::<bool>(), 0u32..4, any::<bool>())
            .prop_map(|(exit, owner, privileged)| Op::Claim { exit, owner, privileged }),
        4 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Op::Release { pick, flip_kind }),
        1 => (any::<bool>(), 0u32..20, prop_oneof![0u32..3, Just(u32::MAX)])
            .prop_map(|(exit, index, generation)| Op::ReleaseAny { exit, index, generation }),
        3 => (any::<usize>(), prop::bool::weighted(0.1))
            .prop_map(|(pick, flip_kind)| Op::Reissue { pick, flip_kind }),
        2 => (any::<usize>(), prop::bool::weighted(0.2), any::<u8>())
            .prop_map(|(pick, other_owner, value)| Op::Write { pick, other_owner, value }),
        2 => (any::<bool>(), 0u32..=3, 0u32..=3)
            .prop_filter("a check of no claim", |(_, o, p)| o + p > 0)
            .prop_map(|(exit, ordinary, privileged)| Op::Admits { exit, ordinary, privileged }),
        2 => (0u32..=2, 0u32..=2, 0u32..=2).prop_map(|(positions, privileged, exits)| {
            Op::AdmitsBoth { positions, privileged, exits }
        }),
        1 => (-2i32..=4).prop_map(Op::Grow),
        1 => (limit(), limit()).prop_map(|(position, exit)| Op::SetLimits(position, exit)),
        1 => (0u32..=6).prop_map(Op::SetReserve),
    ]
}

struct Storage(Vec<u64>);

impl Storage {
    fn new(starting: &[u32], capacity: u32, limits: (u32, u32), reserve: u32) -> Self {
        let mut storage = Self(vec![0; Pool::byte_len(starting.len()).unwrap() / 8]);
        let bytes: &mut [u8] = bytemuck::cast_slice_mut(&mut storage.0);
        for (index, generation) in starting.iter().enumerate() {
            let at = POOL_HEADER_SIZE + index * POOL_SLOT_SIZE + 4;
            bytes[at..at + 4].copy_from_slice(&generation.to_le_bytes());
        }
        let mut pool = storage.pool();
        pool.grow(capacity).unwrap();
        pool.set_limits(limits.0, limits.1);
        pool.set_reserve(reserve);
        storage
    }

    fn bytes(&self) -> Vec<u8> {
        bytemuck::cast_slice(&self.0).to_vec()
    }

    fn pool(&mut self) -> Pool<'_> {
        Pool::from_bytes(bytemuck::cast_slice_mut(&mut self.0)).unwrap()
    }
}

fn pick(issued: &[Issued], at: usize, flip_kind: bool) -> Issued {
    let mut handle = issued
        .get(at % issued.len().max(1))
        .copied()
        .unwrap_or(Issued {
            exit: false,
            index: 0,
            generation: 0,
            owner: 0,
        });
    handle.exit ^= flip_kind;
    handle
}

fn reissue_as(pool: &mut Pool, handle: Issued) -> Result<u32, E> {
    if handle.exit {
        let reissued = pool.reissue(ExitHandle::new(handle.index, handle.generation))?;
        Ok(reissued.generation)
    } else {
        let reissued = pool.reissue(PositionHandle::new(handle.index, handle.generation))?;
        Ok(reissued.generation)
    }
}

fn from_reserve_as(pool: &Pool, handle: Issued) -> Option<bool> {
    if handle.exit {
        pool.from_reserve(ExitHandle::new(handle.index, handle.generation))
    } else {
        pool.from_reserve(PositionHandle::new(handle.index, handle.generation))
    }
}

fn resolve_owned_as(pool: &Pool, handle: Issued, owner: u32) -> Option<u8> {
    if handle.exit {
        let found = pool.resolve_owned(ExitHandle::new(handle.index, handle.generation), owner);
        found.map(|body| body[0])
    } else {
        let found = pool.resolve_owned(PositionHandle::new(handle.index, handle.generation), owner);
        found.map(|body| body[0])
    }
}

fn write_owned_as(pool: &mut Pool, handle: Issued, owner: u32, value: u8) -> bool {
    let body = if handle.exit {
        pool.resolve_owned_mut(ExitHandle::new(handle.index, handle.generation), owner)
    } else {
        pool.resolve_owned_mut(PositionHandle::new(handle.index, handle.generation), owner)
    };
    body.map(|body| body[0] = value).is_some()
}

fn admits_as(pool: &Pool, exit: bool, ordinary: u32, privileged: u32) -> Result<(), E> {
    if exit {
        pool.admits::<ExitKind>(ordinary, privileged)
    } else {
        pool.admits::<PositionKind>(ordinary, privileged)
    }
}

fn claims(kinds: &[(bool, bool, u32)]) -> Vec<(bool, bool)> {
    kinds
        .iter()
        .flat_map(|(exit, privileged, count)| (0..*count).map(move |_| (*exit, *privileged)))
        .collect()
}

/// Every handle ever issued, of either kind, reads the same from both; and exactly one
/// issued handle names each live slot.
fn agree(pool: &Pool, reference: &Reference, issued: &[Issued]) -> Result<(), TestCaseError> {
    let header = *pool.header();
    prop_assert_eq!(header.capacity, reference.capacity);
    prop_assert_eq!(header.bump, reference.bump());
    prop_assert_eq!(header.free_len, reference.free.len() as u32);
    prop_assert_eq!(header.live_position, reference.live(false));
    prop_assert_eq!(header.live_exit, reference.live(true));
    prop_assert_eq!(header.open(), Ok(reference.open()));
    let mut resolving = 0u32;
    for handle in issued {
        for flip in [false, true] {
            let h = Issued {
                exit: handle.exit ^ flip,
                ..*handle
            };
            let (exit, index, generation) = (h.exit, h.index, h.generation);
            let found = resolve_as(pool, exit, index, generation);
            prop_assert_eq!(found, reference.resolve(exit, index, generation));
            resolving += u32::from(found.is_some());
            prop_assert_eq!(
                from_reserve_as(pool, h),
                reference.taken_from_reserve(exit, index, generation)
            );
            for owner in [h.owner, h.owner + 1] {
                prop_assert_eq!(
                    resolve_owned_as(pool, h, owner),
                    reference.resolve_owned(h, owner)
                );
            }
        }
    }
    prop_assert_eq!(
        resolving,
        header.live_position + header.live_exit,
        "a live slot with no handle or two"
    );
    Ok(())
}

fn run(
    starting: &[u32],
    capacity: u32,
    limits: (u32, u32),
    reserve: u32,
    ops: &[Op],
) -> Result<(), TestCaseError> {
    let mut storage = Storage::new(starting, capacity, limits, reserve);
    let mut reference = Reference {
        capacity,
        limits,
        reserve,
        starting: starting.to_vec(),
        slots: BTreeMap::new(),
        free: Vec::new(),
    };
    let mut issued: Vec<Issued> = Vec::new();
    for step in ops {
        let before = storage.bytes();
        let mut pool = storage.pool();
        let refused = match *step {
            Op::Claim {
                exit,
                owner,
                privileged,
            } => {
                let got = claim_as(&mut pool, exit, owner, privileged);
                prop_assert_eq!(got, reference.claim(exit, owner, privileged));
                if let Ok((index, generation)) = got {
                    issued.push(Issued {
                        exit,
                        index,
                        generation,
                        owner,
                    });
                }
                got.is_err()
            }
            Op::Release {
                pick: at,
                flip_kind,
            } => {
                let h = pick(&issued, at, flip_kind);
                let got = release_as(&mut pool, h.exit, h.index, h.generation);
                prop_assert_eq!(got, reference.release(h.exit, h.index, h.generation));
                got.is_err()
            }
            Op::ReleaseAny {
                exit,
                index,
                generation,
            } => {
                let got = release_as(&mut pool, exit, index, generation);
                prop_assert_eq!(got, reference.release(exit, index, generation));
                got.is_err()
            }
            Op::Reissue {
                pick: at,
                flip_kind,
            } => {
                let h = pick(&issued, at, flip_kind);
                let got = reissue_as(&mut pool, h);
                prop_assert_eq!(got, reference.reissue(h.exit, h.index, h.generation));
                if let Ok(generation) = got {
                    issued.push(Issued { generation, ..h });
                }
                got.is_err()
            }
            Op::Write {
                pick: at,
                other_owner,
                value,
            } => {
                let h = pick(&issued, at, false);
                let owner = h.owner + u32::from(other_owner);
                let wrote = write_owned_as(&mut pool, h, owner, value);
                prop_assert_eq!(wrote, reference.resolve_owned(h, owner).is_some());
                if wrote {
                    if let Some((_, State::Live { first, .. })) = reference.slots.get_mut(&h.index)
                    {
                        *first = value;
                    }
                }
                !wrote
            }
            Op::Admits {
                exit,
                ordinary,
                privileged,
            } => {
                let wanted = claims(&[(exit, false, ordinary), (exit, true, privileged)]);
                let got = admits_as(&pool, exit, ordinary, privileged);
                prop_assert_eq!(got, reference.admits(&wanted), "admits {:?}", wanted);
                true
            }
            Op::AdmitsBoth {
                positions,
                privileged,
                exits,
            } => {
                let wanted = claims(&[
                    (false, false, positions),
                    (false, true, privileged),
                    (true, false, exits),
                ]);
                let got = pool.admits_both(positions, privileged, exits);
                prop_assert_eq!(got, reference.admits(&wanted), "admits_both {:?}", wanted);
                true
            }
            Op::Grow(delta) => {
                let target = (i64::from(reference.capacity) + i64::from(delta)).max(0) as u32;
                let got = pool.grow(target);
                let fits = target >= reference.capacity && target as usize <= starting.len();
                prop_assert_eq!(got.is_ok(), fits);
                if fits {
                    reference.capacity = target;
                }
                got.is_err()
            }
            Op::SetLimits(position, exit) => {
                pool.set_limits(position, exit);
                reference.limits = (position, exit);
                false
            }
            Op::SetReserve(value) => {
                pool.set_reserve(value);
                reference.reserve = value;
                false
            }
        };
        agree(&pool, &reference, &issued)?;
        if refused {
            prop_assert!(storage.bytes() == before, "a refused call or a check wrote");
        }
    }
    Ok(())
}

fn generation() -> impl Strategy<Value = u32> {
    prop_oneof![4 => Just(0u32), 1 => (0u32..3).prop_map(|below| u32::MAX - below)]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    #[test]
    fn the_pool_answers_as_a_plain_map_of_slots(
        starting in prop::collection::vec(generation(), 1..=12),
        capacity_share in 0u32..=100,
        limits in (0u32..=12, 0u32..=12),
        reserve in 0u32..=4,
        ops in prop::collection::vec(op(), 0..=120),
    ) {
        let capacity = (starting.len() as u32 * capacity_share).div_ceil(100);
        run(&starting, capacity, limits, reserve, &ops)?;
    }
}

#[test]
fn a_slot_at_the_top_generation_retires_and_refuses_a_reissue() {
    let claim = Op::Claim {
        exit: false,
        owner: 1,
        privileged: false,
    };
    let reissue = |pick| Op::Reissue {
        pick,
        flip_kind: false,
    };
    let ops = [
        claim.clone(),
        reissue(0),
        reissue(1),
        Op::Release {
            pick: 1,
            flip_kind: false,
        },
        claim.clone(),
        claim,
    ];
    run(&[u32::MAX - 1, 0], 2, (2, 2), 0, &ops).unwrap();
}

#[test]
fn every_order_of_a_mixed_set_of_claims_is_listed_once() {
    let claims = [(false, false), (false, true), (false, true), (true, false)];
    let listed = orders(&claims);
    assert_eq!(listed.len(), 12);
    let mut sorted = listed.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(sorted.len(), listed.len());
}
