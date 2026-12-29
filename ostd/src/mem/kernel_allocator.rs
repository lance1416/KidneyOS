//! The kernel's global allocator: subblocks on top of the frame allocator.

use super::dummy_allocator::DummyAllocatorSolution;
use super::frame_allocator::{CoreMapEntry, FrameAllocatorSolution, PlacementAlgorithm};
use super::subblock_allocator::SubblockAllocatorSolution;
use crate::interrupts::{
    IntrLevel,
    mutex_irq::{InterruptsGuard, hold_interrupts},
};
use crate::kernel::kernel;
use crate::mem::{
    PAGE_FRAME_SIZE, PHYS_MAP_OFFSET,
    regions::{PhysRegion, largest_region},
};
use alloc::vec;
use core::{
    alloc::{AllocError, GlobalAlloc, Layout},
    cell::UnsafeCell,
    iter::repeat_n,
    ops::Range,
    ptr,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// The number of frames that the frame allocator can hand out.
static TOTAL_FRAMES: AtomicUsize = AtomicUsize::new(0);

/// The placement policy of the kernel (see
/// [`Kernel::place_frames`](crate::kernel::Kernel::place_frames)).
#[derive(Default)]
struct KernelPolicy;

impl PlacementAlgorithm for KernelPolicy {
    fn place(
        &mut self,
        core_map: &[CoreMapEntry],
        frames_requested: usize,
    ) -> Result<Range<usize>, AllocError> {
        kernel().place_frames(core_map, frames_requested)
    }
}

#[cfg_attr(target_os = "none", global_allocator)]
static KERNEL_ALLOCATOR: KernelAllocator = KernelAllocator::new();

/// Returns the global kernel allocator.
pub fn kernel_allocator() -> &'static KernelAllocator {
    &KERNEL_ALLOCATOR
}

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

/// The core map of the frames from physical address `start` to the end of the
/// last of `regions`. Only the frames in `regions`, which are sorted, are free.
fn core_map(
    start: u64,
    regions: impl Iterator<Item = PhysRegion>,
) -> impl Iterator<Item = CoreMapEntry> {
    let frames = |bytes: u64| to_usize(bytes) / PAGE_FRAME_SIZE;
    regions
        .scan(start, move |end, region| {
            let hole = repeat_n(CoreMapEntry::hole(), frames(region.start - *end));
            *end = region.end;
            Some(hole.chain(repeat_n(CoreMapEntry::default(), frames(region.len()))))
        })
        .flatten()
}

fn to_usize(address: u64) -> usize {
    usize::try_from(address).expect("physical addresses fit in usize")
}

/// The stage that the kernel allocator is in.
enum KernelAllocatorState {
    /// Before [`KernelAllocator::init`]. The first allocation must be the core
    /// map, which comes from the dummy allocator.
    Setup {
        dummy_allocator: DummyAllocatorSolution,
    },
    /// During `init`, after the core map allocation. The free frames of its
    /// region start at `frames_start`, but nothing can be allocated yet.
    CoreMapAllocated { frames_start: usize },
    Initialized {
        subblock_allocator: SubblockAllocatorSolution<FrameAllocatorSolution<KernelPolicy>>,
    },
}

/// The kernel's allocator. Every method masks interrupts while it uses `state`.
///
/// The methods take `&self`, because `GlobalAlloc` can be called inside them
/// (`init` allocates the core map). Never hold a `&mut` into `state` across an
/// allocation or a panic (the panic handler may print).
pub struct KernelAllocator {
    state: UnsafeCell<KernelAllocatorState>,
    /// Whether a method uses `state`. The placement policy is code of the
    /// kernel, which must not allocate.
    in_use: AtomicBool,
}

/// Keeps other code out of [`KernelAllocator::state`] until it is dropped.
struct InUse<'a> {
    in_use: &'a AtomicBool,
    _interrupts: InterruptsGuard,
}

impl Drop for InUse<'_> {
    fn drop(&mut self) {
        self.in_use.store(false, Ordering::Relaxed);
    }
}

// SAFETY: There is one CPU, and interrupts are masked while `state` is used.
// `in_use` keeps out what the methods call.
unsafe impl Sync for KernelAllocator {}

impl KernelAllocator {
    pub const fn new() -> KernelAllocator {
        Self {
            state: UnsafeCell::new(KernelAllocatorState::Setup {
                dummy_allocator: DummyAllocatorSolution::new_in(0, 0),
            }),
            in_use: AtomicBool::new(false),
        }
    }

    /// Masks interrupts, and marks `state` as used.
    ///
    /// # Panics
    ///
    /// If it is in use.
    fn enter(&self) -> InUse<'_> {
        let _interrupts = hold_interrupts(IntrLevel::IntrOff);
        assert!(
            !self.in_use.swap(true, Ordering::Relaxed),
            "[KERNEL ALLOCATOR]: used by the placement policy"
        );
        InUse {
            in_use: &self.in_use,
            _interrupts,
        }
    }

    /// Initializes the allocator with the frames in `regions`, which are sorted
    /// by address. The core map goes at the start of the largest one, and has an
    /// entry for each frame between the first and the last region too.
    ///
    /// # Safety
    ///
    /// Must be called once, before anything is allocated. `regions` must be free
    /// and in the direct map, and start and end at frame boundaries.
    pub unsafe fn init(&self, regions: &[PhysRegion]) {
        let _guard = hold_interrupts(IntrLevel::IntrOff);

        let largest = largest_region(regions.iter().copied(), 0, u64::MAX)
            .expect("no usable memory after the kernel");
        let (start, end) = (regions[0].start, regions[regions.len() - 1].end);
        let num_frames = to_usize(end - start) / PAGE_FRAME_SIZE;

        {
            // SAFETY: Interrupts are masked, and this borrow ends before the
            // allocation below.
            let state = unsafe { &mut *self.state.get() };
            let KernelAllocatorState::Setup { dummy_allocator } = state else {
                panic!("[KERNEL ALLOCATOR]: init called more than once");
            };
            *dummy_allocator = DummyAllocatorSolution::new_in(
                PHYS_MAP_OFFSET + to_usize(largest.start),
                PHYS_MAP_OFFSET + to_usize(largest.end),
            );
        }

        // This must be the first allocation: it comes from the dummy allocator.
        let mut entries = vec![CoreMapEntry::hole(); num_frames].into_boxed_slice();

        // SAFETY: Interrupts are masked, and nothing else borrows `state` now.
        let KernelAllocatorState::CoreMapAllocated { frames_start } =
            (unsafe { &*self.state.get() })
        else {
            panic!("[KERNEL ALLOCATOR]: the core map wasn't the first allocation");
        };
        let frames_start = (*frames_start - PHYS_MAP_OFFSET) as u64;
        assert!(frames_start > largest.start);

        // The core map isn't free.
        let free = regions.iter().filter_map(|&region| {
            if region == largest {
                region.clamp(frames_start, region.end)
            } else {
                Some(region)
            }
        });
        for (entry, new) in entries.iter_mut().zip(core_map(start, free)) {
            *entry = new;
        }

        let region = NonNull::slice_from_raw_parts(
            NonNull::new((PHYS_MAP_OFFSET + to_usize(start)) as *mut u8)
                .expect("frames are in the direct map"),
            PAGE_FRAME_SIZE * num_frames,
        );
        let frame_allocator = FrameAllocatorSolution::<KernelPolicy>::new(region, entries);
        TOTAL_FRAMES.store(frame_allocator.num_frames(), Ordering::Relaxed);
        let subblock_allocator = SubblockAllocatorSolution::new(frame_allocator, region)
            .expect("[KERNEL ALLOCATOR]: no memory for the subblock counts");

        // SAFETY: Interrupts are masked, and nothing else borrows `state` now.
        unsafe { *self.state.get() = KernelAllocatorState::Initialized { subblock_allocator } };
    }

    /// Runs `f` on the subblock allocator, with interrupts masked. Panics if
    /// the allocator isn't initialized.
    fn with_subblocks<T>(
        &self,
        f: impl FnOnce(&mut SubblockAllocatorSolution<FrameAllocatorSolution<KernelPolicy>>) -> T,
    ) -> T {
        let _guard = self.enter();
        // SAFETY: Nothing else uses `state` while `_guard` lives.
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
        let _guard = self.enter();
        // SAFETY: Nothing else uses `state` while `_guard` lives.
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
                .unwrap_or(ptr::null_mut())),
        };
        result.unwrap_or_else(|error| panic!("[KERNEL ALLOCATOR]: {error}"))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: Per the caller, `alloc` returned `ptr` for `layout`. It came
        // from the subblock allocator: the core map is never freed.
        self.with_subblocks(|subblocks| unsafe { subblocks.deallocate(ptr, layout) });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    #[test]
    fn the_core_map_has_holes_between_the_regions() {
        const PAGE: u64 = PAGE_FRAME_SIZE as u64;
        let region = |start: u64, end: u64| PhysRegion {
            start: start * PAGE,
            end: end * PAGE,
        };
        let regions = [region(3, 5), region(5, 6), region(8, 9)];
        // The map starts below the first region.
        let free: Vec<bool> = core_map(2 * PAGE, regions.into_iter())
            .map(|entry| !entry.allocated())
            .collect();
        assert_eq!(free, [false, true, true, true, false, false, true]);
        assert_eq!(core_map(0, core::iter::empty()).count(), 0);
    }
}
