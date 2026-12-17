//! The frames of user address spaces, and the reserve of frames that they
//! leave to the kernel.

use alloc::alloc::Global;
use core::alloc::{AllocError, Allocator, Layout};
use core::ptr::NonNull;
use kidneyos_shared::paging::FRAME_LAYOUT;

/// The frames (1 MiB) that user memory and file data leave free. The kernel
/// uses them for the stacks, page tables and heap of the work that is in
/// progress, such as the exit of a process that ran out of memory. It is less
/// than 2% of the 64 MiB of the smallest test machine.
pub const RESERVED_FRAMES: usize = 256;

/// Whether `wanted` frames can be allocated while `free` frames are free, and
/// leave [`RESERVED_FRAMES`].
fn leaves_reserve(free: usize, wanted: usize) -> bool {
    free.checked_sub(wanted)
        .is_some_and(|left| left >= RESERVED_FRAMES)
}

/// Whether `bytes` more bytes of user memory or file data leave the reserve.
/// Always true in host tests.
pub fn can_grow(bytes: usize) -> bool {
    #[cfg(target_os = "none")]
    let free = crate::kernel_allocator().frames_free();
    #[cfg(not(target_os = "none"))]
    let free = usize::MAX;
    leaves_reserve(free, bytes.div_ceil(FRAME_LAYOUT.size()))
}

/// The allocator of the page tables and frames of user address spaces. It
/// fails if the allocation doesn't leave the reserve.
#[derive(Clone, Copy, Debug, Default)]
pub struct UserFrames;

// SAFETY: Forwards to Global.
unsafe impl Allocator for UserFrames {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        if !can_grow(layout.size()) {
            return Err(AllocError);
        }
        Global.allocate(layout)
    }

    unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
        // SAFETY: Per the caller, `allocate` returned `ptr` for `layout`, from
        // Global.
        unsafe { Global.deallocate(ptr, layout) };
    }
}

/// A frame for a user page that isn't mapped yet. Dropping it frees it.
pub struct Frame(NonNull<u8>);

// SAFETY: It owns its frame like a `Box<[u8; 4096]>`.
unsafe impl Send for Frame {}

impl Frame {
    /// Allocates a frame of zeroes.
    pub fn new_zeroed() -> Result<Self, AllocError> {
        Ok(Self(UserFrames.allocate_zeroed(FRAME_LAYOUT)?.cast()))
    }

    pub fn bytes(&self) -> &[u8] {
        // SAFETY: The frame has FRAME_LAYOUT.size() bytes, which it owns.
        unsafe { core::slice::from_raw_parts(self.0.as_ptr(), FRAME_LAYOUT.size()) }
    }

    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: As in `bytes`, and `&mut self` makes the access unique.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_ptr(), FRAME_LAYOUT.size()) }
    }

    /// The address that [`UserFrames`] returned for the frame, with
    /// [`FRAME_LAYOUT`].
    pub(super) fn as_ptr(&self) -> NonNull<u8> {
        self.0
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: `new_zeroed` allocated it with UserFrames and FRAME_LAYOUT.
        unsafe { UserFrames.deallocate(self.0, FRAME_LAYOUT) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allocations_leave_the_reserve() {
        assert!(leaves_reserve(RESERVED_FRAMES + 1, 1));
        assert!(leaves_reserve(RESERVED_FRAMES + 10, 10));
        assert!(!leaves_reserve(RESERVED_FRAMES + 10, 11));
        assert!(!leaves_reserve(RESERVED_FRAMES, 1));
        assert!(!leaves_reserve(5, 10));
        assert!(leaves_reserve(RESERVED_FRAMES, 0));
    }

    #[test]
    fn a_new_frame_is_zero() {
        let mut frame = Frame::new_zeroed().expect("memory");
        assert_eq!(frame.bytes().len(), 4096);
        assert!(frame.bytes().iter().all(|&byte| byte == 0));
        frame.bytes_mut()[4095] = 7;
        assert_eq!(frame.bytes()[4095], 7);
    }
}
