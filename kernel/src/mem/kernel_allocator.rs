//! The kernel's global allocator: a dummy allocator for the core map while
//! it starts, then subblocks on top of the frame allocator.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::dummy_allocator::DummyAllocatorSolution;
use super::frame_allocator::{CoreMapEntry, FrameAllocatorSolution, placement_algorithms::NextFit};
use super::subblock_allocator::SubblockAllocatorSolution;
use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
use alloc::{boxed::Box, vec};
use core::{
    alloc::{AllocError, GlobalAlloc, Layout},
    cell::UnsafeCell,
    mem::size_of,
    ops::Range,
    ptr,
    ptr::NonNull,
    sync::atomic::{AtomicUsize, Ordering},
};
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, PHYS_MAP_OFFSET};

static TOTAL_NUM_ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);
static TOTAL_NUM_DEALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

const MAX_SUPPORTED_ALIGN: usize = 4096;

pub(super) trait FrameAllocator {
    /// Allocates "frames_requested" number of contiguous frames
    ///
    /// This function should return a pointer to the start of the memory region on success and
    /// AllocError on failure
    fn alloc(&mut self, frames_requested: usize) -> Result<NonNull<u8>, AllocError>;

    /// Deallocates the frame or frames pointed to by "ptr_to_dealloc" according to layout
    ///
    /// This function should return the number of frames deallocated on success
    ///
    /// # Safety
    ///
    /// `ptr_to_dealloc` must have been returned by `alloc` on this allocator,
    /// and not deallocated since; nothing may use the frames afterwards.
    unsafe fn dealloc(&mut self, ptr_to_dealloc: NonNull<u8>) -> usize;
}

/// The frames the very first allocation (the core map, see
/// [`KernelAllocator::init`]) takes for `size` bytes with alignment `align`.
fn first_allocation_frames(size: usize, align: usize) -> usize {
    (size + align).div_ceil(PAGE_FRAME_SIZE)
}

/// How many of `total_frames` free frames can be handed out, given that the
/// core map, with an entry for each of them, comes out of `total_frames` too.
fn usable_frames(total_frames: usize) -> usize {
    let core_map_frames = |frames: usize| {
        first_allocation_frames(
            frames * size_of::<CoreMapEntry>(),
            align_of::<CoreMapEntry>(),
        )
    };
    // An estimate which ignores that the core map takes up whole frames, so
    // it is at most a few frames off.
    let mut frames = total_frames * PAGE_FRAME_SIZE / (size_of::<CoreMapEntry>() + PAGE_FRAME_SIZE);
    while frames > 0 && frames + core_map_frames(frames) > total_frames {
        frames -= 1;
    }
    frames
}

/// Where the kernel allocator is in its life.
enum KernelAllocatorState {
    /// Before [`KernelAllocator::init`]: the one allocation allowed is the
    /// core map, which the dummy allocator takes from the start of the
    /// memory `init` was given.
    Setup {
        dummy_allocator: DummyAllocatorSolution,
    },
    /// `init` has allocated the core map, and the frames start at
    /// `frames_start`. Nothing can be allocated until `init` is done.
    CoreMapAllocated { frames_start: usize },
    Initialized {
        subblock_allocator: SubblockAllocatorSolution<FrameAllocatorSolution<NextFit>>,
    },
    /// After [`KernelAllocator::deinit`].
    DeInitialized,
}

/// The kernel's allocator. There is one CPU, so what keeps threads and
/// interrupt handlers from using it at the same time is that everything that
/// uses `state` holds interrupts off.
///
/// Every method takes `&self`, like [`GlobalAlloc`]'s: the global allocator
/// can be called from inside them (`init` allocates the core map with `vec!`),
/// so a `&mut KernelAllocator`, or a `&mut` into `state` held across an
/// allocation, would alias the one `GlobalAlloc` makes. Each method borrows
/// `state` mutably only while it doesn't allocate (or panic, since the panic
/// handler may print).
pub struct KernelAllocator {
    state: UnsafeCell<KernelAllocatorState>,
}

// SAFETY: There is one CPU, and everything that uses `state` holds interrupts
// off, so it is never used from two places at once.
unsafe impl Sync for KernelAllocator {}

impl KernelAllocator {
    pub const fn new() -> KernelAllocator {
        Self {
            state: UnsafeCell::new(KernelAllocatorState::Setup {
                dummy_allocator: DummyAllocatorSolution::new_in(0, 0),
            }),
        }
    }

    /// Initialize the kernel allocator
    ///
    /// "memory" is the range of physical memory available for frames, i.e.
    /// the largest usable region from the bootloader's memory map. Memory used
    /// by the kernel image, its stack and the bootstrap heap is excluded here.
    ///
    /// # Safety
    ///
    /// This function can only be called once, before anything is allocated,
    /// and `memory` must be free memory that is in the direct map.
    pub unsafe fn init(&self, memory: Range<usize>) {
        let _guard = hold_interrupts(IntrLevel::IntrOff);

        // The exclusive max address is the end of the region in the direct map.
        let frames_ceil_address = PHYS_MAP_OFFSET + memory.end;

        // The region is the largest one of the boot frame allocator (see
        // RegionFrameAllocator::take_largest), which excludes everything in
        // use already.
        let frames_base_address = PHYS_MAP_OFFSET + memory.start;
        assert!(
            frames_base_address < frames_ceil_address,
            "no usable memory after the kernel"
        );

        {
            // SAFETY: Interrupts are off, and this borrow ends before the
            // allocation below.
            let state = unsafe { &mut *self.state.get() };
            let KernelAllocatorState::Setup { dummy_allocator } = state else {
                panic!("[KERNEL ALLOCATOR]: init called more than once");
            };
            // Set the proper start and end addresses
            *dummy_allocator =
                DummyAllocatorSolution::new_in(frames_base_address, frames_ceil_address);
        }

        let num_frames_in_system =
            usable_frames((frames_ceil_address - frames_base_address) / PAGE_FRAME_SIZE);

        // This must be the first allocation: GlobalAlloc::alloc gives it to
        // the dummy allocator, which moves its start address past it.
        let core_map: Box<[CoreMapEntry]> =
            vec![CoreMapEntry::default(); num_frames_in_system].into_boxed_slice();

        // SAFETY: Interrupts are off, and nothing else borrows `state` now.
        let KernelAllocatorState::CoreMapAllocated { frames_start } =
            (unsafe { &*self.state.get() })
        else {
            panic!("[KERNEL ALLOCATOR]: the core map wasn't the first allocation");
        };
        let frames_start = *frames_start;
        assert!(frames_start > frames_base_address);

        let region = NonNull::slice_from_raw_parts(
            NonNull::new(frames_start as *mut u8).expect("frames are in the direct map"),
            PAGE_FRAME_SIZE * num_frames_in_system,
        );
        let frame_allocator = FrameAllocatorSolution::<NextFit>::new(region, core_map);
        let subblock_allocator = SubblockAllocatorSolution::new(frame_allocator, region)
            .expect("[KERNEL ALLOCATOR]: no memory for the subblock counts");

        // SAFETY: Interrupts are off, and nothing else borrows `state` now.
        unsafe { *self.state.get() = KernelAllocatorState::Initialized { subblock_allocator } };
    }

    /// Runs `f` on the subblock allocator, with interrupts off. Panics if the
    /// allocator isn't initialized.
    fn with_subblocks<T>(
        &self,
        f: impl FnOnce(&mut SubblockAllocatorSolution<FrameAllocatorSolution<NextFit>>) -> T,
    ) -> T {
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are off, and `f` doesn't use the global
        // allocator (the subblock and frame allocators don't).
        let result = match unsafe { &mut *self.state.get() } {
            KernelAllocatorState::Initialized { subblock_allocator } => Some(f(subblock_allocator)),
            _ => None,
        };
        result.expect("[KERNEL ALLOCATOR]: used while not initialized")
    }

    /// Allocates `frames` contiguous frames, in the direct map.
    pub fn frame_alloc(&self, frames: usize) -> Result<NonNull<u8>, AllocError> {
        self.with_subblocks(|subblocks| subblocks.get_frame_allocator().alloc(frames))
    }

    /// Frees frames that [`frame_alloc`](Self::frame_alloc) returned.
    ///
    /// # Panics
    ///
    /// If `ptr` isn't the start of frames that `frame_alloc` handed out.
    pub fn frame_dealloc(&self, ptr: NonNull<u8>) {
        // SAFETY: The frame allocator checks that `ptr` is the start of
        // allocated frames. That nothing uses them any more is the caller's
        // promise.
        // TODO(WS-S): make this `unsafe fn`, since a use after free is
        // possible.
        self.with_subblocks(|subblocks| unsafe { subblocks.get_frame_allocator().dealloc(ptr) });
    }

    /// The number of frames in use (handed out by `frame_alloc`, or holding
    /// heap allocations).
    pub fn frames_in_use(&self) -> usize {
        self.with_subblocks(|subblocks| subblocks.get_frame_allocator().num_allocated())
    }

    /// Checks that everything allocated has been freed, and stops the
    /// allocator.
    ///
    /// # Panics
    ///
    /// If something is still allocated.
    pub fn deinit(&self) {
        self.with_subblocks(SubblockAllocatorSolution::deinit);
        assert_eq!(
            TOTAL_NUM_ALLOCATIONS.load(Ordering::Relaxed),
            TOTAL_NUM_DEALLOCATIONS.load(Ordering::Relaxed),
            "[KERNEL ALLOCATOR]: leaks detected"
        );
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are off, and nothing borrows `state` now.
        unsafe { *self.state.get() = KernelAllocatorState::DeInitialized };
    }
}

impl Default for KernelAllocator {
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY:
//
// - We don't unwind: the kernel panics with `panic = "abort"`, and only on
//   bugs (using the allocator before or during `init`, or after `deinit`).
// - We don't mess up layout calculations.
// - We never rely on allocations happening.
// - Running out of memory returns null.
unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // The alignment of the layout should never be larger than the size of a page
        if layout.align() > MAX_SUPPORTED_ALIGN {
            return ptr::null_mut();
        }
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are off, and the borrow ends before anything
        // that could allocate (the panic below).
        let state = unsafe { &mut *self.state.get() };
        let result = match state {
            KernelAllocatorState::Setup { dummy_allocator } => {
                let frames = first_allocation_frames(layout.size(), layout.align());
                let region = dummy_allocator.alloc(frames);
                let frames_start = dummy_allocator.get_start_address();
                *state = KernelAllocatorState::CoreMapAllocated { frames_start };
                region
                    .map(|region| region.cast::<u8>().as_ptr())
                    .map_err(|_| "no memory for the core map")
            }
            KernelAllocatorState::CoreMapAllocated { .. } => {
                Err("allocation while init sets up the frame allocator")
            }
            KernelAllocatorState::Initialized { subblock_allocator } => Ok(subblock_allocator
                .allocate(layout)
                .map_or(ptr::null_mut(), |block| {
                    TOTAL_NUM_ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
                    block
                })),
            KernelAllocatorState::DeInitialized => Err("allocation after deinit"),
        };
        result.unwrap_or_else(|error| panic!("[KERNEL ALLOCATOR]: {error}"))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The caller guarantees that `ptr` was allocated with
        // `layout`, by `alloc`, which only the subblock allocator does once
        // initialized (the core map is never freed).
        self.with_subblocks(|subblocks| unsafe { subblocks.deallocate(ptr, layout) });
        TOTAL_NUM_DEALLOCATIONS.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_frames_and_core_map_fit() {
        let core_map_frames = |frames: usize| {
            first_allocation_frames(
                frames * size_of::<CoreMapEntry>(),
                align_of::<CoreMapEntry>(),
            )
        };
        for total_frames in (1..20_000).chain([1 << 20, (1 << 20) + 1, 1 << 24]) {
            let frames = usable_frames(total_frames);
            assert!(frames + core_map_frames(frames) <= total_frames);
            assert!(frames + 1 + core_map_frames(frames + 1) > total_frames);
        }
    }
}
