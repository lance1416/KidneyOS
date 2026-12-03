//! The heap: fixed-size subblocks of frames, for small allocations.
//!
//! Each subblock size has a free list. If it is empty, a new frame is split
//! into subblocks of that size. A frame whose subblocks are all free goes back
//! to the frame allocator, if at least one frame's worth of free subblocks of
//! that size is left.

use super::FrameAllocator;
use core::ptr::NonNull;
use core::{
    alloc::{AllocError, Layout},
    mem::size_of,
};
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

const SUBBLOCK_TYPE_COUNT: usize = 8;
/// The subblock sizes. They must be powers of 2.
const SUBBLOCK_SIZES: [usize; SUBBLOCK_TYPE_COUNT] = [16, 32, 64, 128, 256, 512, 1024, 2048];

/// Returns the index in `SUBBLOCK_SIZES` of the smallest size that fits
/// `layout`, or `SUBBLOCK_TYPE_COUNT` if none does.
fn get_best_subblock_size_idx(layout: Layout) -> usize {
    let num_bytes = layout.size().max(layout.align());

    for (index, size) in SUBBLOCK_SIZES.into_iter().enumerate() {
        if num_bytes <= size {
            return index;
        }
    }
    SUBBLOCK_TYPE_COUNT
}

/// The number of subblocks of size index `index` in a frame.
const fn subblocks_per_frame(index: usize) -> usize {
    PAGE_FRAME_SIZE / SUBBLOCK_SIZES[index]
}

/// A free subblock.
struct ListNode {
    next: Option<NonNull<ListNode>>,
}

const _: () = assert!(size_of::<ListNode>() <= SUBBLOCK_SIZES[0]);
const _: () = assert!(align_of::<ListNode>() <= SUBBLOCK_SIZES[0]);

/// The subblock allocator, on top of a frame allocator.
pub struct SubblockAllocatorSolution<F: FrameAllocator> {
    /// The free list of each subblock size.
    list_heads: [Option<NonNull<ListNode>>; SUBBLOCK_TYPE_COUNT],
    /// The length of each free list.
    free_counts: [usize; SUBBLOCK_TYPE_COUNT],
    /// The start of the frame allocator's memory.
    region_start: usize,
    /// For each frame of that memory, the number of its subblocks in use.
    /// Allocated from the frame allocator.
    in_use: NonNull<[u16]>,
    frame_allocator: F,
}

impl<F: FrameAllocator> SubblockAllocatorSolution<F> {
    /// Creates a subblock allocator on top of `frame_allocator`, which hands
    /// out frames from `region`.
    pub fn new(mut frame_allocator: F, region: NonNull<[u8]>) -> Result<Self, AllocError> {
        let frames = region.len() / PAGE_FRAME_SIZE;
        let count_frames = (frames * size_of::<u16>()).div_ceil(PAGE_FRAME_SIZE).max(1);
        let counts = frame_allocator.alloc(count_frames)?.cast::<u16>();
        // SAFETY: These are new frames, which hold `frames` u16s at a
        // page-aligned address.
        unsafe { counts.write_bytes(0, frames) };

        Ok(SubblockAllocatorSolution {
            list_heads: [None; SUBBLOCK_TYPE_COUNT],
            free_counts: [0; SUBBLOCK_TYPE_COUNT],
            region_start: region.cast::<u8>().as_ptr() as usize,
            in_use: NonNull::slice_from_raw_parts(counts, frames),
            frame_allocator,
        })
    }

    /// The number of subblocks in use in the frame that contains `subblock`.
    fn in_use_count(&mut self, subblock: NonNull<ListNode>) -> &mut u16 {
        let frame = (subblock.as_ptr() as usize)
            .checked_sub(self.region_start)
            .map(|offset| offset / PAGE_FRAME_SIZE)
            .filter(|&frame| frame < self.in_use.len())
            .expect("subblock outside the frame allocator's memory");
        // SAFETY: `in_use` points to `in_use.len()` u16s that only this
        // allocator uses, and `frame` is in bounds.
        unsafe { &mut *self.in_use.cast::<u16>().as_ptr().add(frame) }
    }

    /// Pops a subblock off free list `index`.
    fn pop(&mut self, index: usize) -> Option<NonNull<ListNode>> {
        let node = self.list_heads[index]?;
        // SAFETY: Nodes on the free lists hold a ListNode.
        self.list_heads[index] = unsafe { node.as_ref().next };
        self.free_counts[index] -= 1;
        *self.in_use_count(node) += 1;
        Some(node)
    }

    /// Pushes `node`, a free subblock, onto free list `index`.
    ///
    /// # Safety
    ///
    /// `node` must be a subblock of size index `index`, which nothing uses.
    unsafe fn push(&mut self, index: usize, node: NonNull<ListNode>) {
        // SAFETY: Per the caller. Subblocks are aligned to their size, which is
        // enough for a ListNode.
        unsafe {
            node.write(ListNode {
                next: self.list_heads[index],
            });
        }
        self.list_heads[index] = Some(node);
        self.free_counts[index] += 1;
    }

    /// Splits a new frame into free subblocks of size index `index`.
    fn split_new_frame(&mut self, index: usize) -> Result<(), AllocError> {
        let frame = self.frame_allocator.alloc(1)?;
        *self.in_use_count(frame.cast()) = 0;
        for i in (0..subblocks_per_frame(index)).rev() {
            // SAFETY: The frame is new, and the subblocks are inside it.
            unsafe { self.push(index, frame.byte_add(i * SUBBLOCK_SIZES[index]).cast()) };
        }
        Ok(())
    }

    /// Removes the subblocks of `frame` from free list `index`, and gives the
    /// frame back to the frame allocator.
    ///
    /// # Safety
    ///
    /// All subblocks of `frame` must be free and of size index `index`.
    unsafe fn release_frame(&mut self, index: usize, frame: usize) {
        let in_frame = |node: NonNull<ListNode>| {
            (frame..frame + PAGE_FRAME_SIZE).contains(&(node.as_ptr() as usize))
        };
        let mut previous: Option<NonNull<ListNode>> = None;
        let mut current = self.list_heads[index];
        while let Some(node) = current {
            // SAFETY: Nodes on the free lists hold a ListNode.
            let next = unsafe { node.as_ref().next };
            if in_frame(node) {
                match previous {
                    // SAFETY: As above; `previous` is a node on the list.
                    Some(mut previous) => unsafe { previous.as_mut().next = next },
                    None => self.list_heads[index] = next,
                }
                self.free_counts[index] -= 1;
            } else {
                previous = Some(node);
            }
            current = next;
        }
        let frame = NonNull::new(frame as *mut u8).expect("frames are non-null");
        // SAFETY: The frame came from this frame allocator, and none of its
        // subblocks are on a list or in use.
        unsafe { self.frame_allocator.dealloc(frame) };
    }

    /// Allocates a subblock for `layout`, or whole frames if it is larger than
    /// the largest subblock.
    pub fn allocate(&mut self, layout: Layout) -> Result<*mut u8, AllocError> {
        let index = get_best_subblock_size_idx(layout);

        if index == SUBBLOCK_TYPE_COUNT {
            let num_frames = layout.size().max(layout.align()).div_ceil(PAGE_FRAME_SIZE);
            return Ok(self.frame_allocator.alloc(num_frames)?.as_ptr());
        }

        if self.list_heads[index].is_none() {
            self.split_new_frame(index)?;
        }
        let node = self.pop(index).expect("the free list isn't empty");
        Ok(node.as_ptr().cast::<u8>())
    }

    /// Frees the allocation at `ptr`.
    ///
    /// # Safety
    ///
    /// `ptr` must have been returned by `allocate` with the same `layout`, and
    /// not freed since. Nothing may use the memory afterwards.
    pub unsafe fn deallocate(&mut self, ptr: *mut u8, layout: Layout) {
        let index = get_best_subblock_size_idx(layout);
        let ptr = NonNull::new(ptr).expect("deallocated pointer is non-null");

        if index == SUBBLOCK_TYPE_COUNT {
            // SAFETY: Per the caller. `allocate` got it from the frame
            // allocator.
            unsafe { self.frame_allocator.dealloc(ptr) };
            return;
        }

        let node = ptr.cast::<ListNode>();
        let count = self.in_use_count(node);
        *count = count.checked_sub(1).expect("subblock freed twice");
        let frame_empty = *count == 0;
        // SAFETY: Per the caller, the subblock has this size and is unused.
        unsafe { self.push(index, node) };

        if frame_empty && self.free_counts[index] >= 2 * subblocks_per_frame(index) {
            let frame = (ptr.as_ptr() as usize) & !(PAGE_FRAME_SIZE - 1);
            // SAFETY: No subblock of the frame is in use.
            unsafe { self.release_frame(index, frame) };
        }
    }

    /// Returns the frame allocator, to allocate whole frames.
    pub fn get_frame_allocator(&mut self) -> &mut F {
        &mut self.frame_allocator
    }

    /// Does nothing, and returns true.
    ///
    /// TODO: Return whether everything has been freed.
    pub fn deinit(&mut self) -> bool {
        true
    }

    /// Whether every free list is empty.
    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.list_heads.iter().all(Option::is_none)
    }

    /// The length of the free list of `subblock_size`.
    #[cfg(test)]
    pub fn length_of_lst(&self, subblock_size: usize) -> usize {
        let index = SUBBLOCK_SIZES
            .iter()
            .position(|&size| size == subblock_size)
            .expect("not a subblock size");
        let mut length = 0;
        let mut head = self.list_heads[index];
        while let Some(node) = head {
            length += 1;
            // SAFETY: Nodes on the free lists hold a ListNode.
            head = unsafe { node.as_ref().next };
        }
        assert_eq!(length, self.free_counts[index]);
        length
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::boxed::Box;
    use alloc::vec::Vec;

    use crate::mem::frame_allocator::placement_algorithms::NextFit;
    use crate::mem::frame_allocator::{CoreMapEntry, FrameAllocatorSolution};
    use std::{
        alloc::{Allocator, Global, Layout},
        error::Error,
    };

    type Subblocks = SubblockAllocatorSolution<FrameAllocatorSolution<NextFit>>;

    /// A subblock allocator over `FRAMES` frames. The counts take one of them.
    fn allocator<const FRAMES: usize>() -> Result<Subblocks, Box<dyn Error>> {
        let core_map = [CoreMapEntry::default(); FRAMES];
        let layout = Layout::from_size_align(PAGE_FRAME_SIZE * FRAMES, PAGE_FRAME_SIZE)?;
        // Leaked: the allocator's frames must outlive it.
        let region = Global.allocate(layout)?;
        let frame_allocator = FrameAllocatorSolution::<NextFit>::new(region, Box::new(core_map));
        let mut subblocks = SubblockAllocatorSolution::new(frame_allocator, region)?;
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 1);
        Ok(subblocks)
    }

    #[test]
    fn test_subblock_allocator() -> Result<(), Box<dyn Error>> {
        let mut subblock_allocator = allocator::<25>()?;
        assert!(subblock_allocator.is_empty());

        // A request for 5 bytes should use a 16 byte subblock
        let layout_5_bytes = Layout::from_size_align(5, 2)?;
        let ptr_16_bytes = subblock_allocator.allocate(layout_5_bytes)?;

        assert!(!subblock_allocator.is_empty());
        assert_eq!(subblock_allocator.length_of_lst(16), 255);
        assert_eq!(subblock_allocator.get_frame_allocator().num_allocated(), 2);

        // A request for 97 bytes should use a 128 byte subblock
        let layout_97_bytes = Layout::from_size_align(97, 2)?;
        let ptr_128_bytes = subblock_allocator.allocate(layout_97_bytes)?;

        assert_eq!(subblock_allocator.length_of_lst(128), 31);
        assert_eq!(subblock_allocator.get_frame_allocator().num_allocated(), 3);

        // A request for 5000 bytes should use 2 frames
        let layout_5000_bytes = Layout::from_size_align(5000, 2)?;
        let frame_ptr = subblock_allocator.allocate(layout_5000_bytes)?;
        assert_eq!(subblock_allocator.get_frame_allocator().num_allocated(), 5);

        // SAFETY: Each pointer came from this allocator with that layout, and
        // nothing uses it.
        unsafe {
            subblock_allocator.deallocate(ptr_16_bytes, layout_5_bytes);
            subblock_allocator.deallocate(ptr_128_bytes, layout_97_bytes);
            subblock_allocator.deallocate(frame_ptr, layout_5000_bytes);
        }

        // The last frame of each size stays.
        assert!(!subblock_allocator.is_empty());
        assert_eq!(subblock_allocator.length_of_lst(16), 256);
        assert_eq!(subblock_allocator.length_of_lst(128), 32);
        assert_eq!(subblock_allocator.get_frame_allocator().num_allocated(), 3);

        Ok(())
    }

    #[test]
    fn empty_frames_are_released() -> Result<(), Box<dyn Error>> {
        let mut subblocks = allocator::<16>()?;
        let layout = Layout::from_size_align(64, 64)?;
        let per_frame = PAGE_FRAME_SIZE / 64;

        let blocks: Vec<*mut u8> = (0..4 * per_frame)
            .map(|_| subblocks.allocate(layout))
            .collect::<Result<_, _>>()?;
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 1 + 4);
        assert_eq!(subblocks.length_of_lst(64), 0);
        let mut distinct = blocks.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(
            distinct.len(),
            blocks.len(),
            "no subblock is handed out twice"
        );

        for (i, &block) in blocks.iter().enumerate() {
            // SAFETY: `block` came from this allocator with `layout`, and is
            // freed once.
            unsafe { subblocks.deallocate(block, layout) };
            // Every frame but the first is released once it is empty.
            let frames_freed = ((i + 1) / per_frame).saturating_sub(1);
            assert_eq!(
                subblocks.get_frame_allocator().num_allocated(),
                1 + 4 - frames_freed
            );
        }
        assert_eq!(subblocks.length_of_lst(64), per_frame);

        // Released frames can be used again, by any size.
        let big = subblocks.allocate(Layout::from_size_align(3 * PAGE_FRAME_SIZE, 8)?)?;
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 1 + 1 + 3);
        // SAFETY: `big` came from this allocator with that layout.
        unsafe { subblocks.deallocate(big, Layout::from_size_align(3 * PAGE_FRAME_SIZE, 8)?) };
        Ok(())
    }

    #[test]
    fn a_frame_in_use_is_kept() -> Result<(), Box<dyn Error>> {
        let mut subblocks = allocator::<16>()?;
        let layout = Layout::from_size_align(2048, 8)?;
        // Three frames of two subblocks each.
        let blocks: Vec<*mut u8> = (0..6)
            .map(|_| subblocks.allocate(layout))
            .collect::<Result<_, _>>()?;
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 4);
        // Free one subblock of each frame: no frame is empty.
        for &block in blocks.iter().step_by(2) {
            // SAFETY: `block` came from this allocator with `layout`, and is
            // freed once.
            unsafe { subblocks.deallocate(block, layout) };
        }
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 4);
        assert_eq!(subblocks.length_of_lst(2048), 3);
        // The free subblocks are used again before a new frame.
        let again = subblocks.allocate(layout)?;
        assert!(blocks.contains(&again));
        assert_eq!(subblocks.get_frame_allocator().num_allocated(), 4);
        Ok(())
    }

    #[test]
    #[should_panic(expected = "freed twice")]
    fn double_free_panics() {
        let mut subblocks = allocator::<4>().unwrap();
        let layout = Layout::from_size_align(16, 8).unwrap();
        let a = subblocks.allocate(layout).unwrap();
        // SAFETY: `a` came from this allocator with `layout`, and the second
        // call panics before it frees anything.
        unsafe {
            subblocks.deallocate(a, layout);
            subblocks.deallocate(a, layout);
        }
    }
}
