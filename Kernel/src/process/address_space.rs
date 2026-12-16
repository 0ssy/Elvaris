//! Per-process x86-64 address spaces.

#![allow(dead_code)]

use crate::process::process::{AddressSpace, MAX_OWNED_FRAMES};
use crate::pmm::{self, phys_alloc::PhysFrameAllocator};
use crate::serial;
use crate::user::address::{
    USER_CODE_BASE, USER_DATA_BASE, USER_DATA_FLAGS, USER_STACK_BASE, USER_STACK_PAGES,
};
use crate::vmm::mapper::{MapError, Mapper};
use crate::vmm::page_table::{PAGE_SIZE, pml4_index};

impl AddressSpace {
    /// Create a private user mapping while retaining the kernel mappings.
    pub fn create(phys_offset: u64) -> Result<Self, MapError> {
        pmm::with_allocator(|allocator| create_with_allocator(allocator, phys_offset))
    }

    /// Clean up user address space mappings and release owned frames.
    /// Preserves kernel mappings.
    pub fn cleanup(&mut self, _phys_offset: u64) -> usize {
        unsafe {
            serial::write_str("Elvaris kernel: process: cleaning up address space\r\n");
        }
        let failures = release_tracked_frames(
            &mut self.owned_frames,
            &mut self.owned_frames_count,
            |frame| pmm::with_allocator(|allocator| allocator.deallocate_frame(frame)),
        );
        self.owned_count = self.owned_frames_count;
        if failures == 0 {
            self.user_pages = 0;
        } else {
            unsafe {
                serial::write_str("Elvaris kernel: resource: address-space frame release failures=");
                serial::write_fmt(core::format_args!("{}", failures));
                serial::write_newline();
            }
        }
        failures
    }
}

fn release_tracked_frames(
    frames: &mut [u64; MAX_OWNED_FRAMES],
    count: &mut usize,
    mut release: impl FnMut(u64) -> bool,
) -> usize {
    let mut remaining = [0; MAX_OWNED_FRAMES];
    let mut remaining_count = 0;
    let mut failures = 0;

    for frame in frames.iter().copied().take(*count) {
        if frame != 0 && !release(frame) {
            remaining[remaining_count] = frame;
            remaining_count += 1;
            failures += 1;
        }
    }

    *frames = remaining;
    *count = remaining_count;
    failures
}

fn create_with_allocator(
    allocator: &mut PhysFrameAllocator,
    phys_offset: u64,
) -> Result<AddressSpace, MapError> {
    let mut owned_frames = [0; crate::process::process::MAX_OWNED_FRAMES];
    let (result, frame_count) = {
        // SAFETY: this operation runs in kernel mode under the allocator lock.
        // The current root's direct map remains present in every cloned root.
        let mut mapper = unsafe { Mapper::new(allocator, Some(phys_offset)) }?;
        mapper.begin_frame_tracking()?;

        let result = (|| {
            let source_root = mapper.pml4_address();
            let process_root = mapper.allocate_table_frame()?;
            mapper.copy_pml4(process_root)?;
            mapper.retarget(process_root);
            mapper.clear_pml4_entry(pml4_index(USER_CODE_BASE))?;

            for index in 0..crate::user::address::USER_CODE_PAGES {
                mapper.map_page(
                    USER_CODE_BASE + index as u64 * PAGE_SIZE,
                    crate::user::USER_CODE_WRITE_FLAGS,
                )?;
            }
            for index in 0..crate::user::address::USER_DATA_PAGES {
                mapper.map_page(USER_DATA_BASE + index as u64 * PAGE_SIZE, USER_DATA_FLAGS)?;
            }
            for index in 0..USER_STACK_PAGES {
                mapper.map_page(
                    USER_STACK_BASE + index as u64 * PAGE_SIZE,
                    USER_DATA_FLAGS,
                )?;
            }

            mapper.retarget(source_root);
            Ok(process_root)
        })();

        let frame_count = mapper.copy_allocated_frames(&mut owned_frames);
        (result, frame_count)
    };

    let process_root = match result {
        Ok(root) => root,
        Err(error) => {
            for frame in owned_frames.iter().copied().take(frame_count) {
                let _ = allocator.deallocate_frame(frame);
            }
            return Err(error);
        }
    };

    let mut address_space = AddressSpace::new(process_root);
    for frame in owned_frames.iter().copied().take(frame_count) {
        if !address_space.track_frame(frame) {
            for owned in owned_frames.iter().copied().take(frame_count) {
                let _ = allocator.deallocate_frame(owned);
            }
            return Err(MapError::OutOfMemory);
        }
    }
    address_space.user_pages =
        (crate::user::address::USER_CODE_PAGES + crate::user::address::USER_DATA_PAGES
            + USER_STACK_PAGES) as u64;
    Ok(address_space)
}

#[cfg(test)]
mod tests {
    use super::release_tracked_frames;
    use crate::process::process::MAX_OWNED_FRAMES;

    #[test]
    fn cleanup_retains_only_failed_frames_for_retry() {
        let mut frames = [0; MAX_OWNED_FRAMES];
        frames[..3].copy_from_slice(&[0x1000, 0x2000, 0x3000]);
        let mut count = 3;

        let failures =
            release_tracked_frames(&mut frames, &mut count, |frame| frame != 0x2000);
        assert_eq!(failures, 1);
        assert_eq!(count, 1);
        assert_eq!(frames[0], 0x2000);
        assert_eq!(&frames[1..], &[0; MAX_OWNED_FRAMES - 1]);

        let failures = release_tracked_frames(&mut frames, &mut count, |_| true);
        assert_eq!(failures, 0);
        assert_eq!(count, 0);
        assert_eq!(frames, [0; MAX_OWNED_FRAMES]);
    }

    #[test]
    fn cleanup_retains_multiple_failures_without_losing_successes() {
        let mut frames = [0; MAX_OWNED_FRAMES];
        frames[..5].copy_from_slice(&[0x1000, 0x2000, 0x3000, 0x4000, 0x5000]);
        let mut count = 5;

        let failures = release_tracked_frames(&mut frames, &mut count, |frame| {
            frame != 0x2000 && frame != 0x4000
        });
        assert_eq!(failures, 2);
        assert_eq!(count, 2);
        assert_eq!(&frames[..count], &[0x2000, 0x4000]);
        assert_eq!(&frames[count..], &[0; MAX_OWNED_FRAMES - 2]);

        let failures = release_tracked_frames(&mut frames, &mut count, |frame| frame == 0x4000);
        assert_eq!(failures, 1);
        assert_eq!(count, 1);
        assert_eq!(frames[0], 0x2000);

        let failures = release_tracked_frames(&mut frames, &mut count, |_| true);
        assert_eq!(failures, 0);
        assert_eq!(count, 0);
        assert_eq!(frames, [0; MAX_OWNED_FRAMES]);
    }
}
