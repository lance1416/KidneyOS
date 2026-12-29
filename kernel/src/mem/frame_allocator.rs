//! The frame allocator. Its core map has one entry for each frame.

pub mod placement_algorithms;
#[cfg(test)]
mod placement_test;

pub use placement_algorithms::KernelPlacement;

use super::FrameAllocator;
use alloc::boxed::Box;
use core::alloc::AllocError;
use core::ops::Range;
use core::ptr::NonNull;
use ostd::{bit_array::BitArray, bitfield, mem::PAGE_FRAME_SIZE};

bitfield!(
    CoreMapEntry, u8
    {}
    {
        (allocated, 0),
        (pinned, 1),
        (is_kernel, 2),
        (next, 3),
    }
);

impl CoreMapEntry {
    /// The entry of a frame that isn't free memory. The allocator never hands it
    /// out. A placement algorithm sees it as an allocated frame.
    pub fn hole() -> Self {
        Self::default().with_allocated(true).with_pinned(true)
    }
}

/// A policy that chooses the frames of an allocation.
pub trait PlacementAlgorithm: Default {
    /// Returns the indexes in `core_map` of `frames_requested` adjacent free
    /// frames.
    ///
    /// # Errors
    ///
    /// If there is no such range.
    fn place(
        &mut self,
        core_map: &[CoreMapEntry],
        frames_requested: usize,
    ) -> Result<Range<usize>, AllocError>;
}

pub struct FrameAllocatorSolution<A: PlacementAlgorithm> {
    start: NonNull<[u8]>,
    core_map: Box<[CoreMapEntry]>,
    /// The number of frames without the holes.
    num_frames: usize,
    frames_allocated: usize,
    placement_algorithm: A,
}

impl<A> FrameAllocator for FrameAllocatorSolution<A>
where
    A: PlacementAlgorithm,
{
    fn alloc(&mut self, frames_requested: usize) -> Result<NonNull<u8>, AllocError> {
        if frames_requested == 0
            || self
                .frames_allocated
                .checked_add(frames_requested)
                .is_none_or(|total| total > self.num_frames)
        {
            return Err(AllocError);
        }

        let range = self
            .placement_algorithm
            .place(&self.core_map, frames_requested)?;
        assert!(
            range.len() == frames_requested && range.end <= self.core_map.len(),
            "[FRAME ALLOCATOR]: the placement algorithm returned {range:?} for {frames_requested} \
             frames of {}",
            self.core_map.len()
        );

        for i in range.clone() {
            assert!(!self.core_map[i].allocated());
            self.core_map[i] = self.core_map[i].with_allocated(true);

            if i != range.end - 1 {
                self.core_map[i] = self.core_map[i].with_next(true);
            }
        }

        self.frames_allocated += frames_requested;

        // SAFETY: The placement algorithm returns frames of the core map,
        // which has an entry for each frame of `start`.
        Ok(unsafe { self.start.cast::<u8>().add(range.start * PAGE_FRAME_SIZE) })
    }

    unsafe fn dealloc(&mut self, ptr_to_dealloc: NonNull<u8>) -> usize {
        let offset = (ptr_to_dealloc.as_ptr() as usize)
            .checked_sub(self.start.cast::<u8>().as_ptr() as usize)
            .filter(|&offset| offset < self.start.len())
            .expect("[FRAME ALLOCATOR]: freeing memory it doesn't manage");
        assert_eq!(
            offset % PAGE_FRAME_SIZE,
            0,
            "[FRAME ALLOCATOR]: freeing an address inside a frame"
        );
        let mut start = offset / PAGE_FRAME_SIZE;
        assert!(
            self.core_map[start].allocated(),
            "[FRAME ALLOCATOR]: freeing a free frame"
        );
        assert!(
            !self.core_map[start].pinned(),
            "[FRAME ALLOCATOR]: freeing a frame that isn't memory"
        );
        assert!(
            start == 0 || !self.core_map[start - 1].next(),
            "[FRAME ALLOCATOR]: freeing from the middle of an allocation"
        );
        let mut frames_freed = 1;

        while self.core_map[start].next() {
            assert!(self.core_map[start].allocated());
            self.core_map[start] = self.core_map[start].with_next(false).with_allocated(false);

            frames_freed += 1;
            start += 1;
        }

        self.core_map[start] = self.core_map[start].with_allocated(false);

        self.frames_allocated -= frames_freed;
        frames_freed
    }
}

impl<A: PlacementAlgorithm> FrameAllocatorSolution<A> {
    /// Creates an allocator of the frames in `start`. `core_map` has an entry
    /// for each: a free one, or a [`CoreMapEntry::hole`].
    pub fn new(start: NonNull<[u8]>, core_map: Box<[CoreMapEntry]>) -> Self {
        FrameAllocatorSolution {
            start,
            num_frames: core_map.iter().filter(|entry| !entry.pinned()).count(),
            core_map,
            frames_allocated: 0,
            placement_algorithm: Default::default(),
        }
    }
}

impl<A> FrameAllocatorSolution<A>
where
    A: PlacementAlgorithm,
{
    /// The number of frames, without the holes.
    pub fn num_frames(&self) -> usize {
        self.num_frames
    }

    /// The number of frames handed out.
    pub fn num_allocated(&self) -> usize {
        self.frames_allocated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::mem::frame_allocator::placement_algorithms::{BestFit, FirstFit, NextFit};
    use std::{
        alloc::{Allocator, Global, Layout},
        error::Error,
    };

    fn check_coremap(core_map: &[CoreMapEntry], indices: Range<usize>, check: bool) {
        for i in indices.clone() {
            assert_eq!(core_map[i].allocated(), check);

            if i != indices.end - 1 {
                assert_eq!(core_map[i].next(), check);
            }
        }
        assert!(!core_map[indices.end - 1].next());
    }

    // All placement algorithms give the same frames for these allocations.
    fn setup<A>(frame_allocator: &mut FrameAllocatorSolution<A>, region: &NonNull<[u8]>)
    where
        A: PlacementAlgorithm,
    {
        let allocation_1 = frame_allocator.alloc(3).unwrap();
        assert_eq!(allocation_1.cast::<u8>(), region.cast::<u8>());
        assert_eq!(frame_allocator.frames_allocated, 3);
        check_coremap(&frame_allocator.core_map, 0..3, true);

        let allocation_2 = frame_allocator.alloc(4).unwrap();
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 3) };
        assert_eq!(allocation_2.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 7);
        check_coremap(&frame_allocator.core_map, 3..7, true);

        let allocation_3 = frame_allocator.alloc(5).unwrap();
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 7) };
        assert_eq!(allocation_3.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 12);
        check_coremap(&frame_allocator.core_map, 7..12, true);

        let allocation_4 = frame_allocator.alloc(1).unwrap();
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 12) };
        assert_eq!(allocation_4.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 13);
        check_coremap(&frame_allocator.core_map, 12..13, true);

        let allocation_5 = frame_allocator.alloc(2).unwrap();
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 13) };
        assert_eq!(allocation_5.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 15);
        check_coremap(&frame_allocator.core_map, 13..15, true);

        // SAFETY: `allocation_2` came from this allocator and is unused.
        unsafe {
            let deallocation_2 = frame_allocator.dealloc(allocation_2.cast::<u8>());
            assert_eq!(deallocation_2, 4);
        };

        assert_eq!(frame_allocator.frames_allocated, 11);
        check_coremap(&frame_allocator.core_map, 3..7, false);

        // SAFETY: `allocation_4` came from this allocator and is unused.
        unsafe {
            let deallocation_4 = frame_allocator.dealloc(allocation_4.cast::<u8>());
            assert_eq!(deallocation_4, 1);
        };

        assert_eq!(frame_allocator.frames_allocated, 10);
        check_coremap(&frame_allocator.core_map, 12..13, false);
    }

    #[test]
    fn test_alloc_next_fit() -> Result<(), Box<dyn Error>> {
        const NUM_FRAMES: usize = 18;

        let core_map = [CoreMapEntry::default(); NUM_FRAMES];
        let layout = Layout::from_size_align(PAGE_FRAME_SIZE * NUM_FRAMES, PAGE_FRAME_SIZE)?;
        let region = Global.allocate(layout)?;

        let mut frame_allocator =
            FrameAllocatorSolution::<NextFit>::new(region, Box::new(core_map));

        // SAFETY: `start` is `region`, which is still allocated.
        let len = unsafe { frame_allocator.start.as_ref().len() };
        assert_eq!(len, PAGE_FRAME_SIZE * NUM_FRAMES);

        setup(&mut frame_allocator, &region);

        let diff_alloc = frame_allocator.alloc(1)?;
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 15) };
        assert_eq!(diff_alloc.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 11);
        check_coremap(&frame_allocator.core_map, 15..16, true);

        Ok(())
    }

    #[test]
    fn test_alloc_first_fit() -> Result<(), Box<dyn Error>> {
        const NUM_FRAMES: usize = 18;

        let core_map = [CoreMapEntry::default(); NUM_FRAMES];
        let layout = Layout::from_size_align(PAGE_FRAME_SIZE * NUM_FRAMES, PAGE_FRAME_SIZE)?;
        let region = Global.allocate(layout)?;

        let mut frame_allocator =
            FrameAllocatorSolution::<FirstFit>::new(region, Box::new(core_map));

        // SAFETY: `start` is `region`, which is still allocated.
        let len = unsafe { frame_allocator.start.as_ref().len() };
        assert_eq!(len, PAGE_FRAME_SIZE * NUM_FRAMES);

        setup(&mut frame_allocator, &region);

        let diff_alloc = frame_allocator.alloc(1)?;
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 3) };
        assert_eq!(diff_alloc.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 11);
        check_coremap(&frame_allocator.core_map, 3..4, true);

        Ok(())
    }

    #[test]
    fn test_alloc_best_fit() -> Result<(), Box<dyn Error>> {
        const NUM_FRAMES: usize = 18;

        let core_map = [CoreMapEntry::default(); NUM_FRAMES];
        let layout = Layout::from_size_align(PAGE_FRAME_SIZE * NUM_FRAMES, PAGE_FRAME_SIZE)?;
        let region = Global.allocate(layout)?;

        let mut frame_allocator =
            FrameAllocatorSolution::<BestFit>::new(region, Box::new(core_map));

        // SAFETY: `start` is `region`, which is still allocated.
        let len = unsafe { frame_allocator.start.as_ref().len() };
        assert_eq!(len, PAGE_FRAME_SIZE * NUM_FRAMES);

        setup(&mut frame_allocator, &region);

        let diff_alloc = frame_allocator.alloc(1)?;
        // SAFETY: The offset stays inside `region`.
        let expected = unsafe { region.cast::<u8>().byte_add(PAGE_FRAME_SIZE * 12) };
        assert_eq!(diff_alloc.cast::<u8>(), expected);
        assert_eq!(frame_allocator.frames_allocated, 11);
        check_coremap(&frame_allocator.core_map, 12..13, true);

        Ok(())
    }

    /// Returns `START..END` for every request.
    #[derive(Default)]
    struct Fixed<const START: usize, const END: usize>;

    impl<const START: usize, const END: usize> PlacementAlgorithm for Fixed<START, END> {
        fn place(&mut self, _: &[CoreMapEntry], _: usize) -> Result<Range<usize>, AllocError> {
            Ok(START..END)
        }
    }

    fn allocator<A: PlacementAlgorithm>() -> FrameAllocatorSolution<A> {
        const NUM_FRAMES: usize = 4;
        let layout = Layout::from_size_align(PAGE_FRAME_SIZE * NUM_FRAMES, PAGE_FRAME_SIZE)
            .expect("valid layout");
        let region = Global.allocate(layout).expect("host memory");
        FrameAllocatorSolution::new(region, Box::new([CoreMapEntry::default(); NUM_FRAMES]))
    }

    #[test]
    fn alloc_of_no_frames_fails() {
        let mut frames = allocator::<FirstFit>();
        assert!(frames.alloc(0).is_err());
        assert_eq!(frames.num_allocated(), 0);
    }

    #[test]
    #[should_panic(expected = "returned 0..1 for 4 frames")]
    fn short_placement_panics() {
        allocator::<Fixed<0, 1>>().alloc(4).ok();
    }

    #[test]
    #[should_panic(expected = "returned 3..5 for 2 frames of 4")]
    fn placement_past_the_core_map_panics() {
        allocator::<Fixed<3, 5>>().alloc(2).ok();
    }

    #[test]
    #[should_panic(expected = "doesn't manage")]
    fn dealloc_outside_the_region_panics() {
        let mut frames = allocator::<FirstFit>();
        // SAFETY: One past the region: the offset stays in the same allocation.
        let outside = unsafe { frames.start.cast::<u8>().byte_add(4 * PAGE_FRAME_SIZE) };
        // SAFETY: The call panics before it touches `outside`.
        unsafe { frames.dealloc(outside) };
    }

    #[test]
    #[should_panic(expected = "inside a frame")]
    fn dealloc_misaligned_panics() {
        let mut frames = allocator::<FirstFit>();
        let frame = frames.alloc(1).unwrap();
        // SAFETY: The offset stays inside the frame, and the call panics
        // before it frees anything.
        unsafe { frames.dealloc(frame.byte_add(8)) };
    }

    #[test]
    #[should_panic(expected = "free frame")]
    fn double_dealloc_panics() {
        let mut frames = allocator::<FirstFit>();
        let frame = frames.alloc(1).unwrap();
        // SAFETY: The frame came from this allocator, and the second call
        // panics before it frees anything.
        unsafe {
            frames.dealloc(frame);
            frames.dealloc(frame);
        }
    }

    #[test]
    #[should_panic(expected = "middle of an allocation")]
    fn dealloc_from_the_middle_panics() {
        let mut frames = allocator::<FirstFit>();
        let frame = frames.alloc(3).unwrap();
        // SAFETY: The offset stays inside the 3-frame allocation, and the
        // call panics before it frees anything.
        unsafe { frames.dealloc(frame.byte_add(PAGE_FRAME_SIZE)) };
    }

    /// An allocator of six frames, of which the third isn't memory.
    fn with_hole() -> (FrameAllocatorSolution<FirstFit>, NonNull<u8>) {
        let region = Box::leak(alloc::vec![0_u8; 6 * PAGE_FRAME_SIZE].into_boxed_slice());
        let region = NonNull::from(region);
        let mut core_map = [CoreMapEntry::default(); 6];
        core_map[2] = CoreMapEntry::hole();
        let allocator = FrameAllocatorSolution::new(region, Box::new(core_map));
        (allocator, region.cast())
    }

    #[test]
    fn holes_are_not_handed_out() {
        let (mut allocator, start) = with_hole();
        assert_eq!((allocator.num_frames(), allocator.num_allocated()), (5, 0));
        assert!(allocator.alloc(4).is_err(), "only three are adjacent");
        let frame = |index: usize| Ok(start.map_addr(|a| a.checked_add(index * 4096).unwrap()));
        assert_eq!(allocator.alloc(3), frame(3));
        assert_eq!(allocator.alloc(2), frame(0));
        assert!(allocator.alloc(1).is_err());
        assert_eq!(allocator.num_allocated(), 5);
    }

    #[test]
    #[should_panic(expected = "isn't memory")]
    fn a_hole_cannot_be_freed() {
        let (mut allocator, start) = with_hole();
        // SAFETY: It panics before it changes anything.
        unsafe { allocator.dealloc(start.add(2 * PAGE_FRAME_SIZE)) };
    }
}
