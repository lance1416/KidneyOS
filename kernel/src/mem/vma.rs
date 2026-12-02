//! Virtual memory areas (VMAs): the parts of a process's address space that
//! are filled in lazily, on the first page fault in each page.
//!
//! # Lock order
//!
//! The syscall path takes the root file system lock and then the PCB lock
//! (for example `mmap_inode`). So a page fault must never take the root file
//! system lock while it holds the PCB lock. [`fault_in_user_page`] copies what
//! it needs out of the VMA, drops the PCB lock, reads the file into a new frame
//! with only the root file system lock, and then takes the PCB lock again
//! (and the running thread's lock inside it, for the page tables) to install
//! the page. The order is: root file system → PCB → running thread.
//!
//! Because the fault path takes the root file system lock, nothing may touch
//! an mmapped user page while it holds that lock (see the modernization plan,
//! "user copies").

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::fs::fs_manager::FileSystemID;
use crate::system::unwrap_system;
use crate::threading::process;
use crate::vfs::INodeNum;
use alloc::alloc::Global;
use alloc::collections::BTreeMap;
use core::{alloc::Allocator, mem::ManuallyDrop, ops::Range, ptr::NonNull};
use kidneyos_shared::{
    mem::{PAGE_FRAME_SIZE, USER_TOP},
    paging::{FRAME_LAYOUT, PageFlags},
};

/// A list of virtual memory areas for a process
#[derive(Debug, Default)]
pub struct VMAList(BTreeMap<usize, VMA>);

/// A virtual memory area
#[derive(Debug)]
pub struct VMA {
    info: VMAInfo,
    size: usize,
    writeable: bool,
    // no point in having other permissions since x86 only supports RWX and RX by default.
}

/// Type of VMA and any specific data associated with it
#[derive(Debug)]
pub enum VMAInfo {
    /// This VMA contains the stack
    Stack,
    /// Never mapped: reserves addresses (below the stack) so that accessing
    /// them faults, and nothing else is placed there.
    Guard,
    /// This VMA contains the heap
    Heap,
    /// This VMA contains a memory-mapped file
    ///
    /// `offset` is in units of pages
    MMap {
        fs: FileSystemID,
        inode: INodeNum,
        offset: u32,
    },
}

/// Why a page couldn't be faulted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultError {
    /// No VMA covers the address, or a guard VMA does (`EFAULT`).
    NotMapped,
    /// There was no free frame for the page (`ENOMEM`).
    OutOfMemory,
    /// Reading the mapped file failed (`EIO`).
    Io,
}

/// What fills a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSource {
    /// Zeroes, so that no data leaks between processes.
    Zero,
    /// The file's bytes from `offset` (in bytes), and zeroes past its end.
    File {
        fs: FileSystemID,
        inode: INodeNum,
        offset: u64,
    },
}

/// How to fault in one page: everything needed from its VMA, copied out so
/// that the page can be filled without the PCB lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagePlan {
    /// The page-aligned user address.
    pub page: usize,
    pub flags: PageFlags,
    pub source: PageSource,
}

impl VMA {
    pub fn new(info: VMAInfo, size: usize, writeable: bool) -> Self {
        Self {
            info,
            size,
            writeable,
        }
    }
    pub fn info(&self) -> &VMAInfo {
        &self.info
    }
    pub fn size(&self) -> usize {
        self.size
    }
    pub fn writeable(&self) -> bool {
        self.writeable
    }
}

impl VMAList {
    /// New empty list of VMAs.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the start address of the VMA that covers `addr`, and the VMA.
    pub fn vma_at(&self, addr: usize) -> Option<(usize, &VMA)> {
        // find VMA whose address is closest to addr without going over
        let (&vma_addr, vma) = self.0.range(..=addr).next_back()?;
        // check if addr actually lies in the VMA
        (addr - vma_addr < vma.size).then_some((vma_addr, vma))
    }

    fn is_address_range_free(&self, range: Range<usize>) -> bool {
        // make sure there is no VMA whose address is before the start of range, but still
        // overlaps range because of its length
        if self.vma_at(range.start).is_some() {
            return false;
        }
        self.0.range(range.start..range.end).next().is_none()
    }

    /// Returns how to fault in the page that contains `addr`.
    pub fn page_plan(&self, addr: usize) -> Result<PagePlan, FaultError> {
        if addr >= USER_TOP {
            return Err(FaultError::NotMapped);
        }
        let page = addr & !(PAGE_FRAME_SIZE - 1);
        let (vma_addr, vma) = self.vma_at(page).ok_or(FaultError::NotMapped)?;
        let source = match vma.info {
            VMAInfo::Guard => return Err(FaultError::NotMapped),
            VMAInfo::Stack | VMAInfo::Heap => PageSource::Zero,
            VMAInfo::MMap { fs, inode, offset } => PageSource::File {
                fs,
                inode,
                // Each page reads its own part of the file.
                offset: (u64::from(offset) * PAGE_FRAME_SIZE as u64) + (page - vma_addr) as u64,
            },
        };
        Ok(PagePlan {
            page,
            flags: PageFlags::w_xor_x(vma.writeable, true),
            source,
        })
    }

    /// Add a VMA to the list.
    ///
    /// `addr` must be a multiple of `PAGE_FRAME_SIZE`. If there is already a VMA anywhere in the address range,
    /// the VMA is empty, or the range isn't in the user half of the address space, returns `false`.
    #[must_use]
    pub fn add_vma(&mut self, vma: VMA, addr: usize) -> bool {
        assert_eq!(addr % PAGE_FRAME_SIZE, 0);
        let Some(end) = addr.checked_add(vma.size).filter(|&end| end <= USER_TOP) else {
            return false;
        };
        if vma.size == 0 || !self.is_address_range_free(addr..end) {
            return false;
        }
        self.0.insert(addr, vma);
        true
    }

    pub fn iter(&self) -> impl '_ + Iterator<Item = (usize, &VMA)> {
        self.0.iter().map(|(&k, v)| (k, v))
    }
}

/// A frame from the kernel heap that isn't mapped yet; dropping it frees it.
struct NewFrame(NonNull<u8>);

impl NewFrame {
    fn allocate() -> Result<Self, FaultError> {
        Global
            .allocate(FRAME_LAYOUT)
            .map(|frame| Self(frame.cast()))
            .map_err(|_| FaultError::OutOfMemory)
    }

    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: The frame is FRAME_LAYOUT.size() bytes, and only this
        // NewFrame refers to it.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_ptr(), FRAME_LAYOUT.size()) }
    }

    /// Fills the frame from `source`. Takes the root file system lock for a
    /// file: the caller must not hold the PCB lock (see the module
    /// documentation).
    fn fill(&mut self, source: PageSource) -> Result<(), FaultError> {
        let data = self.bytes();
        let PageSource::File { fs, inode, offset } = source else {
            data.fill(0);
            return Ok(());
        };
        let mut root = unwrap_system().root_filesystem.lock();
        let mut bytes_read = 0;
        while bytes_read < data.len() {
            match root.read_direct(
                fs,
                inode,
                offset + bytes_read as u64,
                &mut data[bytes_read..],
            ) {
                Ok(0) => break,
                Ok(n) => bytes_read += n,
                Err(_) => return Err(FaultError::Io),
            }
        }
        drop(root);
        // Past the end of the file, the page is zero.
        data[bytes_read..].fill(0);
        Ok(())
    }

    /// Gives up the frame without freeing it.
    fn into_raw(self) -> NonNull<u8> {
        ManuallyDrop::new(self).0
    }
}

impl Drop for NewFrame {
    fn drop(&mut self) {
        // SAFETY: Allocated by `allocate` with Global and FRAME_LAYOUT.
        unsafe { Global.deallocate(self.0, FRAME_LAYOUT) };
    }
}

/// Maps the page that contains user address `vaddr` in the running process,
/// filled from the VMA that covers it. Does nothing if the page is mapped
/// already (by another fault meanwhile).
///
/// The caller must not hold the PCB lock, the running thread's lock or the
/// root file system lock (see the module documentation for the lock order).
pub fn fault_in_user_page(vaddr: usize) -> Result<(), FaultError> {
    let process = process::current();
    let pcb = &process.pcb;
    // The address space the running thread runs in (its process's).
    let address_space = unwrap_system()
        .threads
        .running_thread
        .lock()
        .as_ref()
        .expect("no running thread")
        .address_space
        .clone();
    loop {
        let plan = pcb.lock().vmas.page_plan(vaddr)?;
        // Filled with no lock but the file system's.
        let mut frame = NewFrame::allocate()?;
        frame.fill(plan.source)?;

        let pcb_guard = pcb.lock();
        if pcb_guard.vmas.page_plan(vaddr) != Ok(plan) {
            // The VMA changed while the PCB lock wasn't held: start again.
            continue;
        }
        let mut page_manager = address_space.lock();
        if page_manager.is_mapped(plan.page) {
            // Another fault installed it; `frame` is freed.
            return Ok(());
        }
        // SAFETY: The page isn't mapped, so mapping it doesn't change what
        // existing pointers refer to, and there is no stale TLB entry for it.
        // The frame was allocated by Global with FRAME_LAYOUT, which the page
        // manager's allocator (Global) frees.
        unsafe { page_manager.map_owned(frame.into_raw(), plan.page, plan.flags) };
        return Ok(());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = PAGE_FRAME_SIZE;

    fn list() -> VMAList {
        let mut vmas = VMAList::new();
        assert!(vmas.add_vma(VMA::new(VMAInfo::Heap, 4 * PAGE, true), 0x10_0000));
        assert!(vmas.add_vma(VMA::new(VMAInfo::Guard, PAGE, false), 0x20_0000));
        assert!(vmas.add_vma(
            VMA::new(
                VMAInfo::MMap {
                    fs: 1,
                    inode: 7,
                    offset: 2
                },
                3 * PAGE,
                false
            ),
            0x30_0000
        ));
        vmas
    }

    #[test]
    fn vma_at_finds_the_covering_vma() {
        let vmas = list();
        assert_eq!(vmas.vma_at(0x10_0000).map(|(a, _)| a), Some(0x10_0000));
        assert_eq!(vmas.vma_at(0x10_3FFF).map(|(a, _)| a), Some(0x10_0000));
        assert!(vmas.vma_at(0x10_4000).is_none(), "one past the end");
        assert!(vmas.vma_at(0x0F_FFFF).is_none(), "below the first");
        assert!(vmas.vma_at(0).is_none());
        assert_eq!(vmas.vma_at(0x30_2000).map(|(a, _)| a), Some(0x30_0000));
        assert!(vmas.vma_at(usize::MAX).is_none());
    }

    #[test]
    fn add_vma_refuses_overlaps() {
        let mut vmas = list();
        let heap = || VMA::new(VMAInfo::Heap, 2 * PAGE, true);
        // Overlapping the start, the end, the inside, or all of a VMA.
        assert!(!vmas.add_vma(heap(), 0x0F_F000));
        assert!(!vmas.add_vma(heap(), 0x10_3000));
        assert!(!vmas.add_vma(heap(), 0x10_1000));
        assert!(!vmas.add_vma(VMA::new(VMAInfo::Heap, 0x10_0000, true), 0x0F_0000));
        // Right before and right after are fine.
        assert!(vmas.add_vma(heap(), 0x0F_E000));
        assert!(vmas.add_vma(heap(), 0x10_4000));
        assert_eq!(vmas.iter().count(), 5);
    }

    #[test]
    fn add_vma_refuses_bad_ranges() {
        let mut vmas = VMAList::new();
        assert!(!vmas.add_vma(VMA::new(VMAInfo::Heap, 2 * PAGE, true), USER_TOP - PAGE));
        assert!(!vmas.add_vma(VMA::new(VMAInfo::Heap, usize::MAX - PAGE, true), 2 * PAGE));
        assert!(!vmas.add_vma(VMA::new(VMAInfo::Heap, 0, true), PAGE));
        assert!(vmas.add_vma(VMA::new(VMAInfo::Heap, PAGE, true), USER_TOP - PAGE));
        assert_eq!(vmas.iter().count(), 1);
    }

    #[test]
    #[should_panic]
    fn add_vma_needs_an_aligned_address() {
        let _ = VMAList::new().add_vma(VMA::new(VMAInfo::Heap, PAGE, true), 0x1234);
    }

    #[test]
    fn page_plans() {
        let vmas = list();
        assert_eq!(
            vmas.page_plan(0x10_1234),
            Ok(PagePlan {
                page: 0x10_1000,
                flags: PageFlags::w_xor_x(true, true),
                source: PageSource::Zero,
            })
        );
        assert_eq!(vmas.page_plan(0x20_0000), Err(FaultError::NotMapped));
        assert_eq!(vmas.page_plan(0x40_0000), Err(FaultError::NotMapped));
        assert_eq!(vmas.page_plan(USER_TOP), Err(FaultError::NotMapped));
    }

    #[test]
    fn each_mmap_page_reads_its_own_part_of_the_file() {
        let vmas = list();
        for page in 0..3 {
            let plan = vmas.page_plan(0x30_0000 + page * PAGE + 0x10).unwrap();
            assert_eq!(plan.page, 0x30_0000 + page * PAGE);
            assert_eq!(plan.flags, PageFlags::w_xor_x(false, true));
            assert_eq!(
                plan.source,
                PageSource::File {
                    fs: 1,
                    inode: 7,
                    offset: ((2 + page) * PAGE) as u64,
                }
            );
        }
    }
}
