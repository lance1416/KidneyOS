//! The allocator of the core map.

use core::alloc::AllocError;
use core::ptr::NonNull;
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

/// Hands out frames from `start_address` on, and never frees them.
pub struct DummyAllocatorSolution {
    start_address: usize,
    end_address: usize,
}

impl DummyAllocatorSolution {
    pub const fn new_in(start_address: usize, end_address: usize) -> Self {
        DummyAllocatorSolution {
            start_address,
            end_address,
        }
    }

    /// Allocates `total_frames` frames at the start address, and moves the start
    /// address past them.
    pub fn alloc(&mut self, total_frames: usize) -> Result<NonNull<[u8]>, AllocError> {
        if self.start_address + (PAGE_FRAME_SIZE * total_frames) > self.end_address {
            return Err(AllocError);
        }

        let new_addr = (self.start_address + (PAGE_FRAME_SIZE * total_frames))
            .next_multiple_of(PAGE_FRAME_SIZE);

        let ret = Ok(NonNull::slice_from_raw_parts(
            NonNull::new(self.start_address as *mut u8).ok_or(AllocError)?,
            total_frames * PAGE_FRAME_SIZE,
        ));

        self.start_address = new_addr;
        ret
    }

    pub fn get_start_address(&self) -> usize {
        self.start_address
    }
}
