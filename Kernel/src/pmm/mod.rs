//! Physical memory management (PMM).
//!
//! This module wires up frame abstraction and physical frame allocation.
//!
//! Frame/reservation helpers are staged for upcoming memory-management paths.
#![allow(dead_code)]

use spin::Mutex;

pub mod frame;
pub mod phys_alloc;

#[cfg(test)]
mod tests;

static PMM_ALLOCATOR: Mutex<phys_alloc::PhysFrameAllocator> =
    Mutex::new(phys_alloc::PhysFrameAllocator::new());

pub fn init_from_memory_map(regions: &[bootloader_api::info::MemoryRegion]) -> bool {
    PMM_ALLOCATOR.lock().init(regions)
}

pub fn with_allocator<F, R>(f: F) -> R
where
    F: FnOnce(&mut phys_alloc::PhysFrameAllocator) -> R,
{
    f(&mut PMM_ALLOCATOR.lock())
}

pub fn reserve_frame(addr: u64) {
    with_allocator(|alloc| alloc.reserve_frame(addr));
}

