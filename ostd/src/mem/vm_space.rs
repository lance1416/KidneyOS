//! [`VmSpace`], the page tables of a user address space.
//!
//! The kernel half belongs to the kernel's page tables, which every address
//! space shares. The user half maps only [`Frame`]s, which it owns. So no
//! mapping can reach the memory of the kernel.

use super::frame::{Frame, UserFrames};
#[cfg(target_os = "none")]
use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
use crate::mem::{PAGE_FRAME_SIZE, USER_TOP};
use crate::paging::{PageFlags, PageManager, Translation};
use core::alloc::AllocError;
use core::ops::Range;

/// The offset at which the kernel accesses the page tables. Host tests never
/// load them, and use the heap addresses as physical addresses.
#[cfg(target_os = "none")]
const TABLE_OFFSET: usize = crate::mem::PHYS_MAP_OFFSET;
#[cfg(not(target_os = "none"))]
const TABLE_OFFSET: usize = 0;

/// The page tables of a user address space, and the frames that they map.
pub struct VmSpace {
    pages: PageManager<UserFrames>,
}

// SAFETY: It owns its page tables and frames like a `Box`.
unsafe impl Send for VmSpace {}

/// Why [`VmSpace::map`] failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapError {
    /// The page is mapped already.
    Mapped,
    /// The page isn't in the user half.
    NotUser,
    /// There is no memory for a page table.
    OutOfMemory,
}

impl VmSpace {
    /// Returns an address space with nothing in the user half. In host tests,
    /// the kernel half is empty too.
    pub fn new() -> Result<Self, AllocError> {
        #[cfg_attr(
            not(target_os = "none"),
            expect(unused_mut, reason = "only the kernel build shares the kernel half")
        )]
        // SAFETY: UserFrames allocates from the kernel heap, which is in the
        // direct map at PHYS_MAP_OFFSET. Host tests never load the tables.
        let mut pages = unsafe { PageManager::new_in(UserFrames, TABLE_OFFSET) }?;
        #[cfg(target_os = "none")]
        // SAFETY: The page tables are accessed through the direct map.
        unsafe {
            crate::arch::share_kernel_half(&mut pages)
        };
        Ok(Self { pages })
    }

    /// Loads the page tables into the CPU, for user mode and the user copies.
    /// They stay loaded until another address space is activated, or this one
    /// is dropped.
    pub fn activate(&self) {
        #[cfg(target_os = "none")]
        // SAFETY: The page tables share the kernel half, where everything that
        // the kernel uses is. `drop` loads others before it frees them.
        unsafe {
            crate::arch::load_page_tables(self.pages.root_phys())
        };
    }

    /// Whether the page tables are loaded. Always false in host tests.
    pub fn is_active(&self) -> bool {
        #[cfg(target_os = "none")]
        let active = crate::arch::loaded_page_tables() == self.pages.root_phys();
        #[cfg(not(target_os = "none"))]
        let active = false;
        active
    }

    /// Maps `frame` at `page`, a page-aligned user address, with `flags`, which
    /// must be for user mode.
    pub fn map(&mut self, page: usize, frame: Frame, flags: PageFlags) -> Result<(), MapError> {
        assert_eq!(page % PAGE_FRAME_SIZE, 0, "page {page:#X} is not aligned");
        assert!(flags.user, "a user page needs user flags");
        if page >= USER_TOP {
            return Err(MapError::NotUser);
        }
        if self.pages.is_mapped(page) {
            return Err(MapError::Mapped);
        }
        // SAFETY: The page is in the user half and isn't mapped, so no pointer
        // or TLB entry refers to it. UserFrames allocated the frame with
        // FRAME_LAYOUT, as the page tables free it.
        unsafe { self.pages.map_owned(frame.as_ptr(), page, flags) }
            .map_err(|AllocError| MapError::OutOfMemory)?;
        // The page owns the frame now.
        core::mem::forget(frame);
        Ok(())
    }

    /// Unmaps the pages in `range`, a part of the user half, and frees their
    /// frames.
    pub fn unmap(&mut self, range: Range<usize>) {
        assert!(range.end <= USER_TOP, "{range:#X?} is not in the user half");
        // No other code runs between the change of a page and its flush.
        #[cfg(target_os = "none")]
        let _interrupts = hold_interrupts(IntrLevel::IntrOff);
        let active = self.is_active();
        let end = range.end as u64;
        let mut from = range.start as u64;
        while let Some(page) = self.pages.next_mapped(from..end) {
            // SAFETY: The kernel holds no reference into user memory, and the
            // page leaves the TLB below. If the page tables aren't active, it
            // isn't there: loading others flushed it.
            unsafe { self.pages.unmap(page) };
            if active {
                flush_tlb_page(page);
            }
            from = page + PAGE_FRAME_SIZE as u64;
        }
    }

    /// Whether the page of `addr` is mapped.
    pub fn is_mapped(&self, addr: usize) -> bool {
        self.pages.is_mapped(addr)
    }

    /// Whether user mode can access `addr`, for a write if `write`.
    pub fn user_can_access(&self, addr: usize, write: bool) -> bool {
        self.pages.can_access(addr, write, true)
    }

    /// Translates `addr` as the CPU does.
    pub fn translate(&self, addr: usize) -> Option<Translation> {
        self.pages.translate(addr)
    }
}

impl Drop for VmSpace {
    fn drop(&mut self) {
        #[cfg(target_os = "none")]
        if self.is_active() {
            crate::arch::load_kernel_page_tables();
        }
        // The page tables and the frames are freed after this.
    }
}

fn flush_tlb_page(page: u64) {
    #[cfg(target_os = "none")]
    crate::arch::flush_tlb_page(page);
    #[cfg(not(target_os = "none"))]
    let _ = page;
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = 0x40_0000;

    fn frame() -> Frame {
        Frame::new_zeroed().expect("memory")
    }

    #[test]
    fn a_page_is_mapped_until_it_is_unmapped() {
        let mut space = VmSpace::new().expect("memory");
        let flags = PageFlags::USER_READ;
        assert_eq!(space.map(PAGE, frame(), flags), Ok(()));
        assert!(space.user_can_access(PAGE, false));
        assert!(!space.user_can_access(PAGE, true));
        assert_eq!(space.map(PAGE, frame(), flags), Err(MapError::Mapped));
        space.unmap(0..USER_TOP);
        assert!(!space.is_mapped(PAGE));
        assert_eq!(space.map(PAGE, frame(), flags), Ok(()));
    }

    #[test]
    fn only_user_addresses_are_mapped() {
        let mut space = VmSpace::new().expect("memory");
        for page in [USER_TOP, crate::mem::PHYS_MAP_OFFSET] {
            assert_eq!(
                space.map(page, frame(), PageFlags::USER_WRITE),
                Err(MapError::NotUser)
            );
        }
    }

    #[test]
    #[should_panic = "needs user flags"]
    fn a_kernel_page_is_refused() {
        let mut space = VmSpace::new().expect("memory");
        let _ = space.map(PAGE, frame(), PageFlags::w_xor_x(true, false));
    }
}

#[cfg(target_os = "none")]
mod ktests {
    use super::VmSpace;

    kernel_test! {
        /// Dropping the loaded page tables loads the kernel's first.
        fn a_loaded_vm_space_can_be_dropped() {
            use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};

            let space = VmSpace::new().expect("memory");
            // A thread switch would load others.
            let _interrupts = hold_interrupts(IntrLevel::IntrOff);
            let root = crate::arch::loaded_page_tables();
            space.activate();
            assert!(space.is_active());
            drop(space);
            // SAFETY: They were loaded before.
            unsafe { crate::arch::load_page_tables(root) };
        }
    }
}
