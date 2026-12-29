//! The kernel's global allocator: subblocks on top of the frame allocator.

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
/// The number of frames that the frame allocator manages.
static TOTAL_FRAMES: AtomicUsize = AtomicUsize::new(0);

/// The policy that places the kernel's frames.
type KernelPlacement = NextFit;

const MAX_SUPPORTED_ALIGN: usize = 4096;

pub(super) trait FrameAllocator {
    /// Allocates `frames_requested` contiguous frames, and returns their start.
    fn alloc(&mut self, frames_requested: usize) -> Result<NonNull<u8>, AllocError>;

    /// Frees the frames that [`alloc`](Self::alloc) returned at
    /// `ptr_to_dealloc`, and returns their number.
    ///
    /// # Safety
    ///
    /// `ptr_to_dealloc` must have been returned by `alloc` on this allocator,
    /// and not freed since. Nothing may use the frames afterwards.
    unsafe fn dealloc(&mut self, ptr_to_dealloc: NonNull<u8>) -> usize;
}

/// The frames that the first allocation (the core map) takes for `size` bytes
/// with alignment `align`.
fn first_allocation_frames(size: usize, align: usize) -> usize {
    (size + align).div_ceil(PAGE_FRAME_SIZE)
}

/// How many of `total_frames` frames are left for use after the core map, which
/// has an entry for each of them.
fn usable_frames(total_frames: usize) -> usize {
    let core_map_frames = |frames: usize| {
        first_allocation_frames(
            frames * size_of::<CoreMapEntry>(),
            align_of::<CoreMapEntry>(),
        )
    };
    // This ignores that the core map takes whole frames, so it can be a few
    // frames too high.
    let mut frames = total_frames * PAGE_FRAME_SIZE / (size_of::<CoreMapEntry>() + PAGE_FRAME_SIZE);
    while frames > 0 && frames + core_map_frames(frames) > total_frames {
        frames -= 1;
    }
    frames
}

/// The stage that the kernel allocator is in.
enum KernelAllocatorState {
    /// Before [`KernelAllocator::init`]. The first allocation must be the core
    /// map, which comes from the dummy allocator.
    Setup {
        dummy_allocator: DummyAllocatorSolution,
    },
    /// During `init`, after the core map allocation. The free frames start at
    /// `frames_start`, but nothing can be allocated yet.
    CoreMapAllocated { frames_start: usize },
    Initialized {
        subblock_allocator: SubblockAllocatorSolution<FrameAllocatorSolution<KernelPlacement>>,
    },
    /// After [`KernelAllocator::deinit`].
    DeInitialized,
}

/// The kernel's allocator. Every method masks interrupts while it uses `state`.
///
/// The methods take `&self`, because `GlobalAlloc` can be called inside them
/// (`init` allocates the core map). Never hold a `&mut` into `state` across an
/// allocation or a panic (the panic handler may print).
pub struct KernelAllocator {
    state: UnsafeCell<KernelAllocatorState>,
}

// SAFETY: There is one CPU, and interrupts are masked while `state` is used, so
// it is never used from two places at once.
unsafe impl Sync for KernelAllocator {}

impl KernelAllocator {
    pub const fn new() -> KernelAllocator {
        Self {
            state: UnsafeCell::new(KernelAllocatorState::Setup {
                dummy_allocator: DummyAllocatorSolution::new_in(0, 0),
            }),
        }
    }

    /// Initializes the allocator with the frames in the physical range `memory`.
    ///
    /// # Safety
    ///
    /// Must be called once, before anything is allocated. `memory` must be free
    /// and in the direct map.
    pub unsafe fn init(&self, memory: Range<usize>) {
        let _guard = hold_interrupts(IntrLevel::IntrOff);

        let frames_ceil_address = PHYS_MAP_OFFSET + memory.end;

        let frames_base_address = PHYS_MAP_OFFSET + memory.start;
        assert!(
            frames_base_address < frames_ceil_address,
            "no usable memory after the kernel"
        );

        {
            // SAFETY: Interrupts are masked, and this borrow ends before the
            // allocation below.
            let state = unsafe { &mut *self.state.get() };
            let KernelAllocatorState::Setup { dummy_allocator } = state else {
                panic!("[KERNEL ALLOCATOR]: init called more than once");
            };
            *dummy_allocator =
                DummyAllocatorSolution::new_in(frames_base_address, frames_ceil_address);
        }

        let num_frames_in_system =
            usable_frames((frames_ceil_address - frames_base_address) / PAGE_FRAME_SIZE);
        TOTAL_FRAMES.store(num_frames_in_system, Ordering::Relaxed);

        // This must be the first allocation: it comes from the dummy allocator.
        let core_map: Box<[CoreMapEntry]> =
            vec![CoreMapEntry::default(); num_frames_in_system].into_boxed_slice();

        // SAFETY: Interrupts are masked, and nothing else borrows `state` now.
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
        let frame_allocator = FrameAllocatorSolution::<KernelPlacement>::new(region, core_map);
        let subblock_allocator = SubblockAllocatorSolution::new(frame_allocator, region)
            .expect("[KERNEL ALLOCATOR]: no memory for the subblock counts");

        // SAFETY: Interrupts are masked, and nothing else borrows `state` now.
        unsafe { *self.state.get() = KernelAllocatorState::Initialized { subblock_allocator } };
    }

    /// Runs `f` on the subblock allocator, with interrupts masked. Panics if
    /// the allocator isn't initialized.
    fn with_subblocks<T>(
        &self,
        f: impl FnOnce(&mut SubblockAllocatorSolution<FrameAllocatorSolution<KernelPlacement>>) -> T,
    ) -> T {
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are masked, and `f` doesn't use the global
        // allocator (the subblock and frame allocators don't).
        let result = match unsafe { &mut *self.state.get() } {
            KernelAllocatorState::Initialized { subblock_allocator } => Some(f(subblock_allocator)),
            _ => None,
        };
        result.expect("[KERNEL ALLOCATOR]: used while not initialized")
    }

    /// Allocates `frames` contiguous frames, and returns their direct map
    /// address.
    pub fn frame_alloc(&self, frames: usize) -> Result<NonNull<u8>, AllocError> {
        self.with_subblocks(|subblocks| subblocks.get_frame_allocator().alloc(frames))
    }

    /// Frees frames that [`frame_alloc`](Self::frame_alloc) returned.
    ///
    /// # Safety
    ///
    /// Nothing may use the frames afterwards.
    ///
    /// # Panics
    ///
    /// If `ptr` isn't the start of frames that `frame_alloc` handed out.
    pub unsafe fn frame_dealloc(&self, ptr: NonNull<u8>) {
        // SAFETY: Per the caller. The frame allocator checks that `ptr` is the
        // start of allocated frames.
        self.with_subblocks(|subblocks| unsafe { subblocks.get_frame_allocator().dealloc(ptr) });
    }

    /// The number of allocated frames, including those of the heap.
    pub fn frames_in_use(&self) -> usize {
        self.with_subblocks(|subblocks| subblocks.get_frame_allocator().num_allocated())
    }

    /// The number of free frames.
    pub fn frames_free(&self) -> usize {
        TOTAL_FRAMES.load(Ordering::Relaxed) - self.frames_in_use()
    }

    /// Stops the allocator.
    ///
    /// # Panics
    ///
    /// If a heap allocation hasn't been freed.
    pub fn deinit(&self) {
        self.with_subblocks(SubblockAllocatorSolution::deinit);
        assert_eq!(
            TOTAL_NUM_ALLOCATIONS.load(Ordering::Relaxed),
            TOTAL_NUM_DEALLOCATIONS.load(Ordering::Relaxed),
            "[KERNEL ALLOCATOR]: leaks detected"
        );
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are masked, and nothing borrows `state` now.
        unsafe { *self.state.get() = KernelAllocatorState::DeInitialized };
    }
}

impl Default for KernelAllocator {
    fn default() -> Self {
        Self::new()
    }
}

// SAFETY: `alloc` returns null, or a block that fits `layout` and that nothing
// else uses. The kernel doesn't unwind (`panic = "abort"`).
unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if layout.align() > MAX_SUPPORTED_ALIGN {
            return ptr::null_mut();
        }
        let _guard = hold_interrupts(IntrLevel::IntrOff);
        // SAFETY: Interrupts are masked, and the borrow ends before the panic
        // below, which could allocate.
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
        // SAFETY: Per the caller, `alloc` returned `ptr` for `layout`. It came
        // from the subblock allocator: the core map is never freed.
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
