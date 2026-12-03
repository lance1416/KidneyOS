//! Physical memory and the kernel's page tables.
//!
//! The kernel half of every address space has:
//!
//! - the direct map: every physical address `p` in the multiboot2 memory map,
//!   and the first 1MiB, at `p + PHYS_MAP_OFFSET`, writable and not executable;
//! - the kernel image at `KERNEL_BASE + p`, with .text executable, .rodata
//!   read-only and the rest writable;
//! - the pages that [`map_fresh_frame`] maps at run time.
//!
//! These pages are global (see `kidneyos_shared::paging`), so a CR3 load
//! doesn't flush them from the TLB. Every change to a mapping after boot must
//! flush the page with `invlpg`, as [`map_fresh_frame`] and
//! [`unmap_kernel_page`] do.

use crate::interrupts::mutex_irq::SpinLockIrq;
use core::{
    alloc::{AllocError, Allocator, Layout},
    ptr::NonNull,
    sync::atomic::{AtomicU64, Ordering},
};
use kidneyos_shared::{
    mem::{
        KERNEL_BASE, PAGE_FRAME_SIZE, PHYS_MAP_OFFSET,
        frames::RegionFrameAllocator,
        regions::{PhysRegion, RegionList},
    },
    multiboot2::{MEMORY_AVAILABLE, MemoryMapTag},
    paging::{PAGE_SIZE, PageFlags, PageManager},
    println,
    sizes::{GB, MB},
};

/// The most regions that the frame allocator and the direct map can have.
const MAX_REGIONS: usize = 32;

/// The end of the boot stub's direct map. Frames above it are usable only after
/// the kernel's page tables are loaded.
const BOOT_DIRECT_MAP_END: u64 = GB as u64;

// Page fault fixups take both locks in an exception handler, so they mask
// interrupts. Lock order: KERNEL_PAGES, then FRAMES.
static FRAMES: SpinLockIrq<RegionFrameAllocator<MAX_REGIONS>> =
    SpinLockIrq::new(RegionFrameAllocator::new());
/// Allocated frames must end below this, so that they are in the direct map.
static FRAME_LIMIT: AtomicU64 = AtomicU64::new(BOOT_DIRECT_MAP_END);

/// The kernel's page tables, once loaded.
static KERNEL_PAGES: SpinLockIrq<Option<KernelPages>> = SpinLockIrq::new(None);

struct KernelPages(PageManager<FrameAllocator>);

// SAFETY: The page tables are accessed only through the lock.
unsafe impl Send for KernelPages {}

/// Returns the direct map address of physical address `phys`.
pub fn phys_to_virt(phys: u64) -> usize {
    usize::try_from(phys).expect("physical addresses fit in usize") + PHYS_MAP_OFFSET
}

/// Allocates page frames, addressed through the direct map, for the kernel's
/// page tables. An allocation is at most one page, and is never freed.
#[derive(Clone, Copy, Debug)]
pub struct FrameAllocator;

// SAFETY: Each frame is handed out at most once.
unsafe impl Allocator for FrameAllocator {
    fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, AllocError> {
        let page = PAGE_FRAME_SIZE;
        if layout.size() > page || layout.align() > page {
            return Err(AllocError);
        }
        let frame = FRAMES
            .lock()
            .allocate_below(FRAME_LIMIT.load(Ordering::Relaxed))
            .ok_or(AllocError)?;
        let pointer = NonNull::new(phys_to_virt(frame) as *mut u8).ok_or(AllocError)?;
        Ok(NonNull::slice_from_raw_parts(pointer, page))
    }

    unsafe fn deallocate(&self, _ptr: NonNull<u8>, _layout: Layout) {
        // The kernel's page tables are never freed.
    }
}

/// The physical memory in the memory map.
pub struct PhysicalMemory {
    /// What the direct map covers.
    direct_map: RegionList<MAX_REGIONS>,
}

/// Gives the available memory in `memory_map`, except for `reserved`, to
/// [`FrameAllocator`], and logs it.
pub fn init_frames(memory_map: &MemoryMapTag, reserved: &[PhysRegion]) -> PhysicalMemory {
    let mut direct_map = RegionList::new();
    // The memory map doesn't mention VGA memory, which is in the first 1MiB.
    direct_map
        .add(PhysRegion {
            start: 0,
            end: MB as u64,
        })
        .expect("empty");

    let mut frames = FRAMES.lock();
    for entry in memory_map.entries() {
        let entry_end = entry.base_addr.saturating_add(entry.length);
        // Extend a partly covered page to the whole page.
        direct_map
            .add(PhysRegion {
                start: entry.base_addr - entry.base_addr % PAGE_SIZE,
                end: entry_end.next_multiple_of(PAGE_SIZE),
            })
            .expect("too many memory regions");

        if entry.r#type == MEMORY_AVAILABLE {
            println!(
                "  available: {:#014X}..{:#014X}",
                entry.base_addr, entry_end
            );
            let available = PhysRegion {
                start: entry.base_addr,
                end: entry_end,
            };
            // The first 1MiB has BIOS data.
            if let Some(region) = available.clamp(MB as u64, u64::MAX) {
                frames.add_region(region).expect("too many memory regions");
            }
        }
    }
    for &region in reserved {
        frames.reserve(region).expect("too many memory regions");
    }

    println!(
        "Available memory: {} MiB in {} regions, {} MiB free for frames",
        memory_map
            .entries()
            .filter(|entry| entry.r#type == MEMORY_AVAILABLE)
            .map(|entry| entry.length)
            .sum::<u64>()
            / MB as u64,
        frames.free_regions().len(),
        frames.free_bytes() / MB as u64,
    );

    PhysicalMemory { direct_map }
}

/// Builds and loads the kernel's page tables (see the module documentation).
///
/// # Safety
///
/// Must be called once, after [`init_frames`]. Nothing in use may be in the
/// boot stub's identity map.
pub unsafe fn init_kernel_page_tables(memory: &PhysicalMemory) {
    unsafe extern "C" {
        static kernel_start: u8;
        static kernel_rodata_start: u8;
        static kernel_data_start: u8;
        static kernel_end: u8;
    }
    // Only the addresses of the linker symbols are used.
    let (text, rodata, data, end) = {
        (
            &raw const kernel_start as u64,
            &raw const kernel_rodata_start as u64,
            &raw const kernel_data_start as u64,
            &raw const kernel_end as u64,
        )
    };
    let kernel_base = KERNEL_BASE as u64;
    let phys_map_offset = PHYS_MAP_OFFSET as u64;

    let mut pages = PageManager::new_in(FrameAllocator, PHYS_MAP_OFFSET);
    // SAFETY: Not loaded yet.
    unsafe {
        let data_flags = PageFlags {
            write: true,
            user: false,
            exec: false,
        };
        for region in memory.direct_map.as_slice() {
            pages.map_range_flags(
                region.start,
                region.start + phys_map_offset,
                region.len(),
                data_flags,
            );
        }

        for (start, end, flags) in [
            (
                text,
                rodata,
                PageFlags {
                    write: false,
                    user: false,
                    exec: true,
                },
            ),
            (rodata, data, PageFlags::default()),
            (data, end, data_flags),
        ] {
            pages.map_range_flags(start - kernel_base, start, end - start, flags);
        }
    }
    // `share_kernel_half` copies the top-level entries of this half, so they
    // must all exist.
    pages.allocate_kernel_half();

    let direct_map_size = memory.direct_map.total_len();
    let direct_map_end = memory.direct_map.as_slice().last().map_or(0, |r| r.end);
    let identity_mapped = pages.is_mapped(0x10_0000_u64);

    // SAFETY: Everything in use is in the kernel image or the direct map, which
    // keep their addresses.
    unsafe { pages.load() };
    FRAME_LIMIT.store(u64::MAX, Ordering::Relaxed);

    println!(
        "Paging: direct map of {} MiB (up to {direct_map_end:#X}) at {PHYS_MAP_OFFSET:#X}, \
         kernel at {KERNEL_BASE:#X}, identity map {}",
        direct_map_size / MB as u64,
        if identity_mapped {
            "still there"
        } else {
            "removed"
        },
    );

    *KERNEL_PAGES.lock() = Some(KernelPages(pages));
}

/// Makes `pages` share the kernel half of the kernel's page tables. Panics
/// before [`init_kernel_page_tables`].
///
/// # Safety
///
/// `pages` must access its page tables through the direct map.
pub unsafe fn share_kernel_half<A: Allocator>(pages: &mut PageManager<A>) {
    let kernel_pages = KERNEL_PAGES.lock();
    let KernelPages(kernel_pages) = kernel_pages
        .as_ref()
        .expect("the kernel's page tables are set up");
    // SAFETY: The kernel's page tables are never freed.
    unsafe { pages.share_kernel_half(kernel_pages) };
}

/// Takes the largest free physical region, for the kernel allocator. The rest
/// stays with [`FrameAllocator`].
pub fn take_largest_region() -> PhysRegion {
    let region = FRAMES
        .lock()
        .take_largest()
        .expect("no free physical memory");
    println!(
        "Kernel allocator: {:#X}..{:#X} ({} MiB)",
        region.start,
        region.end,
        region.len() / MB as u64
    );
    region
}

/// Maps a zeroed frame at the page containing `virt`, writable and not
/// executable. Returns false if [`map_fresh_frame`] fails.
///
/// # Safety
///
/// Mapping memory at `virt` must not change what any existing pointer refers
/// to.
pub unsafe fn map_fresh_page(virt: u64) -> bool {
    let flags = PageFlags {
        write: true,
        user: false,
        exec: false,
    };
    // SAFETY: Per the caller.
    unsafe { map_fresh_frame(virt, flags) }.is_some()
}

/// Maps a zeroed frame at the page containing `virt` in the kernel's page
/// tables, with `flags`, and returns the frame's physical address. Returns
/// `None` if the page is already mapped or there is no free memory.
///
/// # Safety
///
/// Mapping memory at `virt` must not change what any existing pointer refers
/// to.
pub unsafe fn map_fresh_frame(virt: u64, flags: PageFlags) -> Option<u64> {
    let page = virt - virt % PAGE_SIZE;
    let mut kernel_pages = KERNEL_PAGES.lock();
    let KernelPages(pages) = kernel_pages.as_mut()?;
    if pages.is_mapped(page) {
        return None;
    }
    let frame = FRAMES.lock().allocate()?;
    // SAFETY: The frame was free, and the page wasn't mapped.
    unsafe {
        (phys_to_virt(frame) as *mut u8).write_bytes(0, PAGE_FRAME_SIZE);
        pages.map_flags(frame, page, flags);
        invlpg(page);
    }
    Some(frame)
}

/// Removes the mapping of the page containing `virt` from the kernel's page
/// tables. Its frame isn't freed. Returns false if it wasn't mapped.
///
/// # Safety
///
/// Nothing may use the page afterwards.
pub unsafe fn unmap_kernel_page(virt: u64) -> bool {
    let page = virt - virt % PAGE_SIZE;
    let mut kernel_pages = KERNEL_PAGES.lock();
    let Some(KernelPages(pages)) = kernel_pages.as_mut() else {
        return false;
    };
    // SAFETY: Per the caller, nothing uses the page. `map_fresh_frame` maps
    // frames that the page tables don't own, so `unmap` doesn't free it.
    unsafe {
        let unmapped = pages.unmap(page);
        invlpg(page);
        unmapped
    }
}

/// Flushes `page` from the TLB, also if it is global.
///
/// # Safety
///
/// None: this only removes a TLB entry.
unsafe fn invlpg(page: u64) {
    // SAFETY: Per the function's documentation.
    unsafe { core::arch::asm!("invlpg [{}]", in(reg) page, options(nostack, preserves_flags)) };
}
