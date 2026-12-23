//! Pool calls that take the handle kind as a flag, so a test can draw it at random.

use noirwire_orderbook_engine::*;

pub fn claim_as(
    pool: &mut Pool,
    exit: bool,
    owner: u32,
    privileged: bool,
) -> Result<(u32, u32), EngineError> {
    if exit {
        let h = pool.claim::<ExitKind>(owner, privileged)?;
        Ok((h.index, h.generation))
    } else {
        let h = pool.claim::<PositionKind>(owner, privileged)?;
        Ok((h.index, h.generation))
    }
}

pub fn release_as(
    pool: &mut Pool,
    exit: bool,
    index: u32,
    generation: u32,
) -> Result<(), EngineError> {
    if exit {
        pool.release(ExitHandle::new(index, generation))
    } else {
        pool.release(PositionHandle::new(index, generation))
    }
}

/// Byte 2 of a slot's header: bit 0 marks a slot taken from the page's reserve.
pub fn reserve_mark(slot: &PoolSlot) -> u8 {
    bytemuck::bytes_of(&slot.header)[2]
}

/// The first body byte of the live slot the handle names, or `None` when none is live.
pub fn resolve_as(pool: &Pool, exit: bool, index: u32, generation: u32) -> Option<u8> {
    if exit {
        pool.resolve(ExitHandle::new(index, generation))
            .map(|body| body[0])
    } else {
        pool.resolve(PositionHandle::new(index, generation))
            .map(|body| body[0])
    }
}
