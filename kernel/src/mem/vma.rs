//! Virtual memory areas (VMAs): the parts of a process's address space whose
//! pages are installed on the first access. An
//! [`AddressSpace`](super::address_space::AddressSpace) holds them.

use crate::fs::fs_manager::FileSystemID;
use crate::vfs::INodeNum;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ops::Range;
use kidneyos_shared::{
    mem::{PAGE_FRAME_SIZE, USER_TOP},
    paging::PageFlags,
};

/// The lowest address of a mapping, as Linux's default `vm.mmap_min_addr`. A
/// null pointer access always faults.
pub const MMAP_MIN_ADDR: usize = 0x1_0000;

/// The most VMAs of a process, as Linux's default `vm.max_map_count`. The
/// kernel heap holds them.
pub const MAX_MAP_COUNT: usize = 65530;

/// The most VMAs that one [`VMAList::remove_range`] removes, so that its
/// [`FileRefs`] stay small.
const REMOVE_BATCH: usize = 64;

/// The VMAs of a process, by start address.
#[derive(Debug, Default)]
pub struct VMAList(BTreeMap<usize, VMA>);

/// A virtual memory area.
#[derive(Clone, Debug)]
pub struct VMA {
    info: VMAInfo,
    size: usize,
    /// The flags of its pages, never both writable and executable.
    flags: PageFlags,
}

/// What a VMA contains.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VMAInfo {
    /// The stack.
    Stack,
    /// Nothing: an access faults, and no other VMA can be placed there. It is
    /// the guard page of the stack, or a mapping with `PROT_NONE`.
    Guard,
    /// Anonymous memory, which starts as zeroes.
    Anonymous,
    /// The loaded segments of the program. The loader maps all of their pages,
    /// so they never fault in.
    Program,
    /// A memory-mapped file, from byte `offset` of the file, which is a
    /// multiple of the page size.
    MMap {
        fs: FileSystemID,
        inode: INodeNum,
        offset: u64,
    },
}

/// A mapped file: its file system and inode.
pub type FileRef = (FileSystemID, INodeNum);

/// The references to mapped files that a change of the VMAs adds and drops.
/// The root file system applies them (`RootFileSystem::update_file_refs`).
#[derive(Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct FileRefs {
    pub added: Vec<FileRef>,
    pub dropped: Vec<FileRef>,
}

/// Why a page can't be faulted in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultError {
    /// No VMA covers the address, or a guard VMA does (`EFAULT`).
    NotMapped,
    /// There is no free frame (`ENOMEM`).
    OutOfMemory,
    /// The mapped file can't be read (`EIO`).
    Io,
}

/// What fills a page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageSource {
    /// Zeroes.
    Zero,
    /// The file's bytes from byte `offset`, and zeroes after its end.
    File {
        fs: FileSystemID,
        inode: INodeNum,
        offset: u64,
    },
}

/// How to fault in one page. It is a copy, so that the page can be filled
/// without the address space lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PagePlan {
    /// The page-aligned user address.
    pub page: usize,
    pub flags: PageFlags,
    pub source: PageSource,
}

impl VMAInfo {
    /// The file that the VMA maps, if any.
    pub fn file(self) -> Option<FileRef> {
        match self {
            Self::MMap { fs, inode, .. } => Some((fs, inode)),
            _ => None,
        }
    }

    /// The contents of the VMA from `bytes` bytes after its start on.
    fn skip(self, bytes: usize) -> Self {
        match self {
            Self::MMap { fs, inode, offset } => Self::MMap {
                fs,
                inode,
                offset: offset + bytes as u64,
            },
            other => other,
        }
    }
}

impl VMA {
    pub fn new(info: VMAInfo, size: usize, flags: PageFlags) -> Self {
        assert!(!(flags.write && flags.exec), "writable and executable");
        Self { info, size, flags }
    }
    pub fn info(&self) -> &VMAInfo {
        &self.info
    }
    pub fn size(&self) -> usize {
        self.size
    }
    pub fn flags(&self) -> PageFlags {
        self.flags
    }
}

impl VMAList {
    /// Returns an empty list.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the start address of the VMA that covers `addr`, and the VMA.
    pub fn vma_at(&self, addr: usize) -> Option<(usize, &VMA)> {
        let (&vma_addr, vma) = self.0.range(..=addr).next_back()?;
        (addr - vma_addr < vma.size).then_some((vma_addr, vma))
    }

    fn is_address_range_free(&self, range: Range<usize>) -> bool {
        // A VMA that starts before the range can overlap it.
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
        let source = match vma.info.skip(page - vma_addr) {
            VMAInfo::Guard | VMAInfo::Program => return Err(FaultError::NotMapped),
            VMAInfo::Stack | VMAInfo::Anonymous => PageSource::Zero,
            VMAInfo::MMap { fs, inode, offset } => PageSource::File { fs, inode, offset },
        };
        Ok(PagePlan {
            page,
            flags: vma.flags,
            source,
        })
    }

    /// Adds a VMA at `addr`, which must be a multiple of `PAGE_FRAME_SIZE`.
    ///
    /// Returns false if the VMA is empty, overlaps another one, or isn't in the
    /// user half of the address space.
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

    /// Whether [`remove_range`](Self::remove_range) of `range` makes two VMAs
    /// of one.
    pub fn splits(&self, range: &Range<usize>) -> bool {
        !range.is_empty()
            && self
                .vma_at(range.start)
                .is_some_and(|(start, vma)| start < range.start && range.end < start + vma.size)
    }

    /// Whether `new` more VMAs keep the list within [`MAX_MAP_COUNT`].
    pub fn has_room(&self, new: usize) -> bool {
        self.0.len() + new <= MAX_MAP_COUNT
    }

    /// Removes the parts of the first VMAs in `range`, whose ends must be
    /// multiples of `PAGE_FRAME_SIZE`. A VMA that `range` splits becomes two.
    ///
    /// Returns the changes to the file references, and the address up to which
    /// `range` is free now. Call it again for the rest.
    pub fn remove_range(&mut self, range: Range<usize>) -> (FileRefs, usize) {
        assert_eq!(range.start % PAGE_FRAME_SIZE, 0);
        assert_eq!(range.end % PAGE_FRAME_SIZE, 0);
        let mut refs = FileRefs::default();
        if range.is_empty() {
            return (refs, range.end);
        }
        let mut next = self
            .vma_at(range.start)
            .map_or(range.start, |(addr, _)| addr);
        for _ in 0..REMOVE_BATCH {
            let Some((&start, _)) = self.0.range(next..range.end).next() else {
                return (refs, range.end);
            };
            let vma = self.0.remove(&start).expect("just found");
            let end = start + vma.size;
            let mut parts = 0;
            if start < range.start {
                self.0.insert(
                    start,
                    VMA {
                        size: range.start - start,
                        ..vma.clone()
                    },
                );
                parts += 1;
            }
            if range.end < end {
                self.0.insert(
                    range.end,
                    VMA {
                        info: vma.info.skip(range.end - start),
                        size: end - range.end,
                        flags: vma.flags,
                    },
                );
                parts += 1;
            }
            if let Some(file) = vma.info.file() {
                match parts {
                    0 => refs.dropped.push(file),
                    2 => refs.added.push(file),
                    _ => {}
                }
            }
            next = end.min(range.end);
        }
        (refs, next)
    }

    /// Returns the address for a new VMA of `len` bytes, a multiple of
    /// `PAGE_FRAME_SIZE`: `hint` rounded up to a page, if that range is free and
    /// at or above [`MMAP_MIN_ADDR`], or else the highest free range.
    pub fn place(&self, hint: usize, len: usize) -> Option<usize> {
        assert_eq!(len % PAGE_FRAME_SIZE, 0);
        let fits = |addr: usize| {
            addr >= MMAP_MIN_ADDR
                && addr
                    .checked_add(len)
                    .is_some_and(|end| end <= USER_TOP && self.is_address_range_free(addr..end))
        };
        hint.checked_next_multiple_of(PAGE_FRAME_SIZE)
            .filter(|&addr| len > 0 && fits(addr))
            .or_else(|| self.find_free(len))
    }

    /// Returns the start of the highest free range of `len` bytes at or above
    /// [`MMAP_MIN_ADDR`].
    fn find_free(&self, len: usize) -> Option<usize> {
        if len == 0 {
            return None;
        }
        let mut gap_end = USER_TOP;
        for (&start, vma) in self.0.iter().rev() {
            let end = start + vma.size;
            if let Some(addr) = gap_end.checked_sub(len).filter(|&addr| addr >= end) {
                return Some(addr).filter(|&addr| addr >= MMAP_MIN_ADDR);
            }
            gap_end = start;
        }
        gap_end
            .checked_sub(len)
            .filter(|&addr| addr >= MMAP_MIN_ADDR)
    }

    pub fn iter(&self) -> impl '_ + Iterator<Item = (usize, &VMA)> {
        self.0.iter().map(|(&k, v)| (k, v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = PAGE_FRAME_SIZE;

    fn file(offset: usize) -> VMAInfo {
        VMAInfo::MMap {
            fs: 1,
            inode: 7,
            offset: offset as u64,
        }
    }

    fn list() -> VMAList {
        let mut vmas = VMAList::new();
        assert!(vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, 4 * PAGE, PageFlags::USER_WRITE),
            0x10_0000
        ));
        assert!(vmas.add_vma(
            VMA::new(VMAInfo::Guard, PAGE, PageFlags::USER_READ),
            0x20_0000
        ));
        assert!(vmas.add_vma(
            VMA::new(file(2 * PAGE), 3 * PAGE, PageFlags::USER_READ),
            0x30_0000
        ));
        vmas
    }

    /// Removes all of `range`, which has fewer than `REMOVE_BATCH` VMAs.
    fn remove(vmas: &mut VMAList, range: Range<usize>) -> FileRefs {
        let end = range.end;
        let (refs, done) = vmas.remove_range(range);
        assert_eq!(done, end);
        refs
    }

    /// The start, size and contents of each VMA.
    fn layout(vmas: &VMAList) -> Vec<(usize, usize, VMAInfo)> {
        vmas.iter()
            .map(|(addr, vma)| (addr, vma.size(), *vma.info()))
            .collect()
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
        let anonymous = || VMA::new(VMAInfo::Anonymous, 2 * PAGE, PageFlags::USER_WRITE);
        // Overlapping the start, the end, the inside, or all of a VMA.
        assert!(!vmas.add_vma(anonymous(), 0x0F_F000));
        assert!(!vmas.add_vma(anonymous(), 0x10_3000));
        assert!(!vmas.add_vma(anonymous(), 0x10_1000));
        assert!(!vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, 0x10_0000, PageFlags::USER_WRITE),
            0x0F_0000
        ));
        // Right before and right after are fine.
        assert!(vmas.add_vma(anonymous(), 0x0F_E000));
        assert!(vmas.add_vma(anonymous(), 0x10_4000));
        assert_eq!(vmas.iter().count(), 5);
    }

    #[test]
    fn add_vma_refuses_bad_ranges() {
        let mut vmas = VMAList::new();
        assert!(!vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, 2 * PAGE, PageFlags::USER_WRITE),
            USER_TOP - PAGE
        ));
        assert!(!vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, usize::MAX - PAGE, PageFlags::USER_WRITE),
            2 * PAGE
        ));
        assert!(!vmas.add_vma(VMA::new(VMAInfo::Anonymous, 0, PageFlags::USER_WRITE), PAGE));
        assert!(vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, PAGE, PageFlags::USER_WRITE),
            USER_TOP - PAGE
        ));
        assert_eq!(vmas.iter().count(), 1);
    }

    #[test]
    #[should_panic]
    fn add_vma_needs_an_aligned_address() {
        let _ = VMAList::new().add_vma(
            VMA::new(VMAInfo::Anonymous, PAGE, PageFlags::USER_WRITE),
            0x1234,
        );
    }

    #[test]
    fn page_plans() {
        let vmas = list();
        assert_eq!(
            vmas.page_plan(0x10_1234),
            Ok(PagePlan {
                page: 0x10_1000,
                flags: PageFlags::USER_WRITE,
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
            assert_eq!(plan.flags, PageFlags::USER_READ);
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

    #[test]
    fn a_free_hint_is_used() {
        let vmas = list();
        assert_eq!(vmas.place(0x40_0000, PAGE), Some(0x40_0000));
        assert_eq!(vmas.place(0x40_0001, PAGE), Some(0x40_1000), "rounded up");
        // Right after a VMA.
        assert_eq!(vmas.place(0x10_4000, 2 * PAGE), Some(0x10_4000));
        assert_eq!(vmas.place(USER_TOP - PAGE, PAGE), Some(USER_TOP - PAGE));
        assert_eq!(vmas.place(MMAP_MIN_ADDR, PAGE), Some(MMAP_MIN_ADDR));
    }

    #[test]
    fn a_bad_hint_gives_the_highest_free_range() {
        let vmas = list();
        let highest = Some(USER_TOP - 2 * PAGE);
        // Null, below the lowest address, in use, overlapping, past the end
        // of the user half, and wrapping around.
        for hint in [
            0,
            MMAP_MIN_ADDR - PAGE,
            0x10_0000,
            0x0F_F000,
            0x30_2000,
            USER_TOP - PAGE,
            USER_TOP,
            usize::MAX - 10,
        ] {
            assert_eq!(vmas.place(hint, 2 * PAGE), highest, "hint {hint:#X}");
        }
    }

    #[test]
    fn find_free_takes_the_highest_gap_that_fits() {
        let mut vmas = VMAList::new();
        assert!(vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, PAGE, PageFlags::USER_WRITE),
            USER_TOP - PAGE
        ));
        assert!(vmas.add_vma(
            VMA::new(VMAInfo::Anonymous, PAGE, PageFlags::USER_WRITE),
            USER_TOP - 3 * PAGE
        ));
        // The one-page gap between them.
        assert_eq!(vmas.place(0, PAGE), Some(USER_TOP - 2 * PAGE));
        // Two pages fit only below the lower one.
        assert_eq!(vmas.place(0, 2 * PAGE), Some(USER_TOP - 5 * PAGE));
        // Nothing fits, and nothing goes below MMAP_MIN_ADDR.
        assert_eq!(vmas.place(0, USER_TOP), None);
        assert_eq!(
            vmas.place(0, USER_TOP - 3 * PAGE - MMAP_MIN_ADDR),
            Some(MMAP_MIN_ADDR)
        );
        assert_eq!(
            vmas.place(0, USER_TOP - 3 * PAGE - MMAP_MIN_ADDR + PAGE),
            None
        );
        assert_eq!(
            VMAList::new().place(0, USER_TOP - MMAP_MIN_ADDR),
            Some(MMAP_MIN_ADDR)
        );
        assert_eq!(VMAList::new().place(0, 0), None);
    }

    #[test]
    fn removing_whole_vmas() {
        let mut vmas = list();
        assert_eq!(
            remove(&mut vmas, 0x10_0000..0x30_3000),
            FileRefs {
                added: Vec::new(),
                dropped: alloc::vec![(1, 7)],
            }
        );
        assert_eq!(vmas.iter().count(), 0);
        // Nothing there.
        assert_eq!(remove(&mut vmas, 0..USER_TOP), FileRefs::default());
    }

    #[test]
    fn removing_the_ends_of_vmas() {
        let mut vmas = list();
        assert_eq!(remove(&mut vmas, 0x30_0000..0x30_1000), FileRefs::default());
        assert_eq!(remove(&mut vmas, 0x30_2000..0x30_5000), FileRefs::default());
        assert_eq!(remove(&mut vmas, 0x0F_0000..0x10_1000), FileRefs::default());
        assert_eq!(
            layout(&vmas),
            [
                (0x10_1000, 3 * PAGE, VMAInfo::Anonymous),
                (0x20_0000, PAGE, VMAInfo::Guard),
                (0x30_1000, PAGE, file(3 * PAGE)),
            ]
        );
    }

    #[test]
    fn splitting_a_vma() {
        let mut vmas = list();
        // The middle page of the file mapping: both parts refer to the file.
        assert_eq!(
            remove(&mut vmas, 0x30_1000..0x30_2000),
            FileRefs {
                added: alloc::vec![(1, 7)],
                dropped: Vec::new(),
            }
        );
        assert_eq!(remove(&mut vmas, 0x10_1000..0x10_3000), FileRefs::default());
        assert_eq!(
            layout(&vmas),
            [
                (0x10_0000, PAGE, VMAInfo::Anonymous),
                (0x10_3000, PAGE, VMAInfo::Anonymous),
                (0x20_0000, PAGE, VMAInfo::Guard),
                (0x30_0000, PAGE, file(2 * PAGE)),
                (0x30_2000, PAGE, file(4 * PAGE)),
            ]
        );
        assert!(vmas.vma_at(0x30_1000).is_none());
        assert!(
            vmas.iter()
                .all(|(_, vma)| vma.flags().write == (*vma.info() == VMAInfo::Anonymous))
        );
    }

    #[test]
    fn a_long_range_is_removed_in_batches() {
        let mut vmas = VMAList::new();
        let count = REMOVE_BATCH + 1;
        for i in 0..count {
            let vma = VMA::new(file(0), PAGE, PageFlags::USER_READ);
            assert!(vmas.add_vma(vma, 0x10_0000 + 2 * i * PAGE));
        }
        let (refs, done) = vmas.remove_range(0..USER_TOP);
        assert_eq!(refs.dropped.len(), REMOVE_BATCH);
        assert!(vmas.vma_at(done).is_none() && vmas.iter().all(|(addr, _)| addr >= done));
        let (refs, done) = vmas.remove_range(done..USER_TOP);
        assert_eq!(refs.dropped.len(), 1);
        assert_eq!(done, USER_TOP);
        assert_eq!(vmas.iter().count(), 0);
    }

    #[test]
    fn only_a_range_inside_a_vma_splits_it() {
        let vmas = list();
        assert!(vmas.splits(&(0x10_1000..0x10_3000)));
        assert!(!vmas.splits(&(0x10_0000..0x10_3000)));
        assert!(!vmas.splits(&(0x10_1000..0x10_4000)));
        assert!(!vmas.splits(&(0x10_1000..0x10_1000)));
        assert!(!vmas.splits(&(0x40_0000..0x40_1000)));
    }

    #[test]
    fn the_number_of_vmas_has_a_limit() {
        let mut vmas = VMAList::new();
        for i in 0..MAX_MAP_COUNT - 1 {
            let vma = VMA::new(VMAInfo::Anonymous, PAGE, PageFlags::USER_WRITE);
            assert!(vmas.add_vma(vma, MMAP_MIN_ADDR + i * PAGE));
        }
        assert!(vmas.has_room(1));
        assert!(!vmas.has_room(2));
    }
}
