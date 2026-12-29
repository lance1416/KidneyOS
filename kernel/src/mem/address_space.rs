//! The address space of a process: its page tables and its VMAs, which change
//! together. The pages of the kernel half belong to the kernel's page tables,
//! which every address space shares.
//!
//! Each mapped user page is in a VMA, so a new VMA never covers an old page.
//!
//! The lock of an address space masks interrupts, so [`AddressSpace::fault`]
//! releases it while it reads a file.

use super::vma::{FaultError, FileRefs, PagePlan, PageSource, VMA, VMAList};
use crate::system::root_filesystem;
use crate::threading::current_address_space;
use core::alloc::AllocError;
use core::ops::Range;
use ostd::interrupts::mutex_irq::SpinLockIrq;
use ostd::mem::frame::{Frame, can_grow};
use ostd::mem::vm_space::{MapError, VmSpace};
use ostd::mem::{PAGE_FRAME_SIZE, USER_TOP};
use ostd::paging::PageFlags;

/// The page tables and VMAs of a process. The threads of the process hold it
/// too, so it is freed after the last of them.
pub struct AddressSpace {
    mappings: SpinLockIrq<Mappings>,
}

/// The page tables and the VMAs, which the lock of an [`AddressSpace`] guards.
/// Host tests use them without the lock, which masks interrupts.
struct Mappings {
    pages: VmSpace,
    vmas: VMAList,
}

impl core::fmt::Debug for AddressSpace {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AddressSpace").finish_non_exhaustive()
    }
}

/// Where a new mapping goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placement {
    /// At the address if that range is free, or else elsewhere (see
    /// [`VMAList::place`]).
    Hint(usize),
    /// At the address, which must be page-aligned, in place of what is there.
    Fixed(usize),
}

impl AddressSpace {
    /// Returns an address space with nothing in the user half.
    pub fn new() -> Result<Self, AllocError> {
        Ok(Self {
            mappings: SpinLockIrq::new(Mappings::new()?),
        })
    }

    /// Loads the page tables into the CPU (see [`VmSpace::activate`]).
    pub fn load(&self) {
        self.mappings.lock().pages.activate();
    }

    /// Returns whether user mode can access `addr`, for a write if `write`.
    pub fn user_can_access(&self, addr: usize, write: bool) -> bool {
        self.mappings.lock().pages.user_can_access(addr, write)
    }

    /// Adds `vma` at `addr` (see [`VMAList::add_vma`]). The caller takes the
    /// reference to a mapped file that it holds.
    #[must_use]
    pub fn add_vma(&self, addr: usize, vma: VMA) -> bool {
        self.mappings.lock().vmas.add_vma(vma, addr)
    }

    /// Maps `frame` at `page`, a page-aligned user address that a VMA covers,
    /// with `flags`.
    pub fn map_frame(&self, page: usize, frame: Frame, flags: PageFlags) -> Result<(), MapError> {
        self.mappings.lock().map_frame(page, frame, flags)
    }

    /// Adds `vma` where `placement` says, and returns its address. Passes the
    /// changes to the references to mapped files, including the reference of
    /// `vma`, to `update_refs`, without the address space lock.
    ///
    /// Returns `None`, and changes nothing, if there is no free range for the
    /// VMA, or no room for more VMAs.
    pub fn mmap(
        &self,
        placement: Placement,
        vma: VMA,
        mut update_refs: impl FnMut(FileRefs),
    ) -> Option<usize> {
        let mut added = FileRefs::default();
        added.added.extend(vma.info().file());
        // Only the running thread changes the address space, so the range stays
        // the same without the lock.
        let range = self.mappings.lock().choose_range(placement, vma.size())?;
        let addr = range.start;
        self.remove(range, &mut update_refs);
        assert!(self.add_vma(addr, vma), "the range is free");
        update_refs(added);
        Some(addr)
    }

    /// Removes the VMAs and the pages in `range`, whose ends must be
    /// page-aligned and at most [`USER_TOP`]. Passes the changes to the
    /// references to mapped files to `update_refs`, without the address space
    /// lock.
    ///
    /// Fails, and changes nothing, if `range` splits a VMA and there is no room
    /// for one more.
    pub fn unmap(
        &self,
        range: Range<usize>,
        update_refs: impl FnMut(FileRefs),
    ) -> Result<(), AllocError> {
        self.mappings.lock().check_room(0, &range)?;
        self.remove(range, update_refs);
        Ok(())
    }

    /// Removes all of the user half, like [`unmap`](Self::unmap).
    pub fn unmap_all(&self, update_refs: impl FnMut(FileRefs)) {
        self.remove(0..USER_TOP, update_refs);
    }

    /// [`unmap`](Self::unmap) without the check for room.
    fn remove(&self, mut range: Range<usize>, mut update_refs: impl FnMut(FileRefs)) {
        while !range.is_empty() {
            let (refs, done) = self.mappings.lock().unmap(range.clone());
            update_refs(refs);
            range.start = done;
        }
    }

    /// Maps the page that contains `addr`, a user address, from the VMA that
    /// covers it. Does nothing if the page is mapped already.
    ///
    /// The caller must hold no lock of a file system and no spinlock.
    pub fn fault(&self, addr: usize) -> Result<(), FaultError> {
        loop {
            let Some(plan) = self.mappings.lock().fault_plan(addr)? else {
                return Ok(());
            };
            let mut frame = Frame::new_zeroed().map_err(|_| FaultError::OutOfMemory)?;
            fill(&mut frame, plan.source)?;
            if self.mappings.lock().install(addr, plan, frame)? {
                return Ok(());
            }
            // The VMA changed meanwhile: start again.
        }
    }
}

impl Mappings {
    fn new() -> Result<Self, AllocError> {
        Ok(Self {
            pages: VmSpace::new()?,
            vmas: VMAList::new(),
        })
    }

    fn map_frame(&mut self, page: usize, frame: Frame, flags: PageFlags) -> Result<(), MapError> {
        assert!(self.vmas.vma_at(page).is_some(), "no VMA covers {page:#X}");
        self.pages.map(page, frame, flags)
    }

    /// Fails if the list has no room for `new` more VMAs after `removed` is
    /// unmapped, or the kernel heap no memory.
    fn check_room(&self, new: usize, removed: &Range<usize>) -> Result<(), AllocError> {
        let new = new + usize::from(self.vmas.splits(removed));
        if new == 0 || (self.vmas.has_room(new) && can_grow(new * PAGE_FRAME_SIZE)) {
            Ok(())
        } else {
            Err(AllocError)
        }
    }

    /// Returns the range of a new VMA of `size` bytes, or `None` if there is no
    /// room for it. With [`Placement::Fixed`], VMAs can be in the range.
    fn choose_range(&self, placement: Placement, size: usize) -> Option<Range<usize>> {
        let addr = match placement {
            Placement::Hint(hint) => self.vmas.place(hint, size)?,
            Placement::Fixed(addr) => addr,
        };
        let range = addr..addr.checked_add(size)?;
        self.check_room(1, &range).ok()?;
        Some(range)
    }

    /// Removes the first VMAs in `range` and their pages, and returns the
    /// changes to the file references and the end of what is done (see
    /// [`VMAList::remove_range`]).
    fn unmap(&mut self, range: Range<usize>) -> (FileRefs, usize) {
        let start = range.start;
        let (refs, done) = self.vmas.remove_range(range);
        self.pages.unmap(start..done);
        (refs, done)
    }

    /// Returns how to fault in the page of `addr`, or `None` if it is mapped.
    fn fault_plan(&self, addr: usize) -> Result<Option<PagePlan>, FaultError> {
        let plan = self.vmas.page_plan(addr)?;
        Ok((!self.pages.is_mapped(plan.page)).then_some(plan))
    }

    /// Maps `frame`, filled for `plan`, at the page of `addr`. Returns false
    /// if `plan` is no longer the plan for the page.
    fn install(&mut self, addr: usize, plan: PagePlan, frame: Frame) -> Result<bool, FaultError> {
        if self.vmas.page_plan(addr) != Ok(plan) {
            return Ok(false);
        }
        match self.map_frame(plan.page, frame, plan.flags) {
            // Another fault installed it.
            Ok(()) | Err(MapError::Mapped) => Ok(true),
            Err(MapError::OutOfMemory) => Err(FaultError::OutOfMemory),
            Err(MapError::NotUser) => unreachable!("VMAs are in the user half"),
        }
    }
}

/// Fills `frame` from `source`. Locks the file system of a file.
fn fill(frame: &mut Frame, source: PageSource) -> Result<(), FaultError> {
    let PageSource::File { fs, inode, offset } = source else {
        return Ok(());
    };
    let data = frame.bytes_mut();
    // After the end of the file, the frame stays zero.
    root_filesystem()
        .read_direct(fs, inode, offset, data)
        .map_err(|_| FaultError::Io)?;
    Ok(())
}

/// Maps the page that contains user address `addr` in the running thread's
/// address space (see [`AddressSpace::fault`]). The caller must not hold the
/// running thread's lock either.
pub fn fault_in_user_page(addr: usize) -> Result<(), FaultError> {
    current_address_space().fault(addr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mem::vma::VMAInfo;

    const PAGE: usize = PAGE_FRAME_SIZE;

    fn anonymous(pages: usize) -> VMA {
        VMA::new(VMAInfo::Anonymous, pages * PAGE, PageFlags::USER_WRITE)
    }

    impl Mappings {
        /// [`AddressSpace::fault`] for pages of zeroes.
        fn fault(&mut self, addr: usize) -> Result<(), FaultError> {
            let Some(plan) = self.fault_plan(addr)? else {
                return Ok(());
            };
            assert_eq!(plan.source, PageSource::Zero);
            let frame = Frame::new_zeroed().expect("memory");
            assert!(self.install(addr, plan, frame)?);
            Ok(())
        }

        /// [`AddressSpace::mmap`] for a range with few VMAs.
        fn mmap(&mut self, placement: Placement, vma: VMA) -> Option<(usize, FileRefs)> {
            let range = self.choose_range(placement, vma.size())?;
            let addr = range.start;
            let mut refs = self.unmap_few(range);
            refs.added.extend(vma.info().file());
            assert!(self.vmas.add_vma(vma, addr));
            Some((addr, refs))
        }

        /// [`unmap`](Self::unmap) of all of a range with few VMAs.
        fn unmap_few(&mut self, range: Range<usize>) -> FileRefs {
            let end = range.end;
            let (refs, done) = self.unmap(range);
            assert_eq!(done, end);
            refs
        }

        fn user_can_access(&self, addr: usize, write: bool) -> bool {
            self.pages.user_can_access(addr, write)
        }
    }

    #[test]
    fn faults_fill_pages_from_their_vma() {
        let mut space = Mappings::new().expect("memory");
        assert!(space.vmas.add_vma(anonymous(2), 0x40_0000));
        assert!(!space.user_can_access(0x40_1000, true));
        assert_eq!(space.fault(0x40_1234), Ok(()));
        assert!(space.user_can_access(0x40_1000, true));
        assert!(!space.user_can_access(0x40_0000, false), "only that page");
        // Mapped already.
        assert_eq!(space.fault_plan(0x40_1000), Ok(None));
        assert_eq!(space.fault(0x40_2000), Err(FaultError::NotMapped));
        assert_eq!(space.fault(USER_TOP), Err(FaultError::NotMapped));
    }

    #[test]
    fn a_fault_starts_again_if_the_vma_changed() {
        let mut space = Mappings::new().expect("memory");
        assert!(space.vmas.add_vma(anonymous(1), 0x40_0000));
        let plan = space.fault_plan(0x40_0000).unwrap().unwrap();
        let _ = space.vmas.remove_range(0x40_0000..0x40_1000);
        let frame = Frame::new_zeroed().expect("memory");
        assert_eq!(space.install(0x40_0000, plan, frame), Ok(false));
        assert!(!space.user_can_access(0x40_0000, false));
    }

    #[test]
    fn unmap_removes_pages_and_vmas() {
        let mut space = Mappings::new().expect("memory");
        assert!(space.vmas.add_vma(anonymous(3), 0x40_0000));
        for page in 0..3 {
            assert_eq!(space.fault(0x40_0000 + page * PAGE), Ok(()));
        }
        assert_eq!(space.unmap_few(0x40_1000..0x40_2000), FileRefs::default());
        assert!(!space.user_can_access(0x40_1000, false));
        assert_eq!(space.fault(0x40_1000), Err(FaultError::NotMapped));
        assert!(space.user_can_access(0x40_0000, true));
        assert!(space.user_can_access(0x40_2000, true));
        assert_eq!(space.unmap_few(0..USER_TOP), FileRefs::default());
        assert!(!space.user_can_access(0x40_0000, false));
        assert!(
            space.vmas.add_vma(anonymous(3), 0x40_0000),
            "the range is free"
        );
    }

    #[test]
    fn a_fixed_mapping_replaces_what_is_there() {
        let mut space = Mappings::new().expect("memory");
        assert_eq!(
            space.mmap(Placement::Hint(0x40_0000), anonymous(3)),
            Some((0x40_0000, FileRefs::default()))
        );
        for page in 0..3 {
            assert_eq!(space.fault(0x40_0000 + page * PAGE), Ok(()));
        }
        let file = VMA::new(
            VMAInfo::MMap {
                fs: 1,
                inode: 2,
                offset: 0,
            },
            PAGE,
            PageFlags::USER_READ,
        );
        let (addr, refs) = space
            .mmap(Placement::Fixed(0x40_1000), file.clone())
            .expect("placed");
        assert_eq!(addr, 0x40_1000);
        assert_eq!(refs.added, [(1, 2)]);
        // The old page is gone: the new one is faulted in from the file.
        assert!(!space.user_can_access(0x40_1000, false));
        assert!(space.user_can_access(0x40_0000, true));
        assert!(space.user_can_access(0x40_2000, true));
        // The hint is in use now.
        let (addr, refs) = space
            .mmap(Placement::Hint(0x40_1000), file)
            .expect("placed");
        assert_ne!(addr, 0x40_1000);
        assert_eq!(refs.added, [(1, 2)]);
        // Replacing a file mapping drops its reference.
        let (_, refs) = space
            .mmap(Placement::Fixed(0x40_1000), anonymous(1))
            .expect("placed");
        assert_eq!(
            refs,
            FileRefs {
                added: alloc::vec![],
                dropped: alloc::vec![(1, 2)],
            }
        );
    }

    #[test]
    #[should_panic = "no VMA covers 0x400000"]
    fn map_frame_needs_a_vma() {
        let mut space = Mappings::new().expect("memory");
        let frame = Frame::new_zeroed().expect("memory");
        let _ = space.map_frame(0x40_0000, frame, PageFlags::USER_WRITE);
    }
}
