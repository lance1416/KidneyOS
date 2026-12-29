//! Loading ELF programs into new address spaces.

use crate::mem::address_space::{AddressSpace, MapError};
use crate::mem::frame::Frame;
use crate::mem::vma::{MMAP_MIN_ADDR, VMA, VMAInfo};
use crate::threading::thread_control_block::{
    USER_STACK_BOTTOM_VIRT, USER_STACK_TOP_VIRT, USER_THREAD_STACK_SIZE,
};
use crate::user_program::args::{InitialStack, ProgramArgs, ProgramInfo, random_seed};
use crate::user_program::elf::{
    Elf, ElfArchitecture, ElfClass, ElfEndianness, ElfProgramHeader, ElfProgramType, ElfUsage,
};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::ops::Range;
use core::ptr::NonNull;
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, USER_TOP};
use kidneyos_shared::paging::PageFlags;
use kidneyos_syscalls::defs::Errno;

/// A program in a new address space.
pub struct ProgramImage {
    pub entry: NonNull<u8>,
    pub stack_pointer: NonNull<u8>,
    pub space: AddressSpace,
}

#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The class, architecture, byte order or ELF version isn't supported.
    UnsupportedFormat,
    NotExecutable,
    /// The program needs an interpreter, such as a dynamic linker.
    NeedsInterpreter,
    InvalidEntryPoint,
    /// A loadable segment is below [`MMAP_MIN_ADDR`], isn't in the user half, or
    /// overlaps another one.
    InvalidSegment,
    /// There is no memory for the program.
    OutOfMemory,
}

impl From<LoadError> for Errno {
    fn from(error: LoadError) -> Self {
        match error {
            LoadError::OutOfMemory => Self::ENOMEM,
            _ => Self::ENOEXEC,
        }
    }
}

/// A page of the program, before it is mapped.
struct LoadedPage {
    frame: Frame,
    flags: PageFlags,
}

/// Where a position-independent executable (PIE) is loaded: its addresses start
/// at 0. The address is a multiple of 1 GiB, so it suits any alignment that a
/// segment asks for up to that.
const PIE_BASE: usize = 0x5555_4000_0000;

/// The segments of a program, before they are in an address space.
struct Segments {
    entry: NonNull<u8>,
    /// The address of the program headers, or 0 if no segment has them.
    headers: usize,
    pages: BTreeMap<usize, LoadedPage>,
}

/// Loads the program `elf`, from the file `path`, into a new address space, with
/// a stack that holds `args`.
pub fn load_program(elf: &Elf, path: &str, args: &ProgramArgs) -> Result<ProgramImage, LoadError> {
    let Segments {
        entry,
        headers,
        pages,
    } = load_segments(elf)?;
    let info = ProgramInfo {
        path,
        entry: entry.addr().get(),
        headers,
        header_size: elf.header.program_header_entry_size.into(),
        header_count: elf.program_headers.len(),
        random: random_seed(),
    };
    let space = AddressSpace::new().map_err(|_| LoadError::OutOfMemory)?;
    for (addr, vma) in program_vmas(&pages) {
        if !space.add_vma(addr, vma) {
            return Err(LoadError::InvalidSegment);
        }
    }
    let stack_pointer = add_stack(&space, args, &info)?;
    for (page, loaded) in pages {
        map_page(&space, page, loaded)?;
    }
    Ok(ProgramImage {
        entry,
        stack_pointer,
        space,
    })
}

/// Checks that the kernel can run `elf`, and fills the pages of its segments.
fn load_segments(elf: &Elf) -> Result<Segments, LoadError> {
    let header = &elf.header;
    if (header.class, header.architecture, header.endianness)
        != (
            ElfClass::Elf64,
            ElfArchitecture::X8664,
            ElfEndianness::Little,
        )
        || (header.header_version, header.elf_version) != (1, 1)
    {
        return Err(LoadError::UnsupportedFormat);
    }
    // The kernel doesn't relocate a PIE: a static one does it itself.
    let base = match header.usage {
        ElfUsage::Executable => 0,
        ElfUsage::Shared => PIE_BASE,
        ElfUsage::Relocatable | ElfUsage::Core => return Err(LoadError::NotExecutable),
    };
    if elf
        .program_headers
        .iter()
        .any(|header| header.program_type == ElfProgramType::Interpret)
    {
        return Err(LoadError::NeedsInterpreter);
    }
    let entry = usize::try_from(header.program_entry)
        .ok()
        .filter(|&entry| entry != 0)
        .and_then(|entry| entry.checked_add(base))
        .filter(|&entry| entry < USER_TOP)
        .and_then(|entry| NonNull::new(entry as *mut u8))
        .ok_or(LoadError::InvalidEntryPoint)?;

    let mut pages = BTreeMap::new();
    let mut ranges = Vec::new();
    for program_header in &elf.program_headers {
        if program_header.program_type == ElfProgramType::Load {
            load_segment(program_header, base, &mut pages, &mut ranges)?;
        }
    }
    Ok(Segments {
        entry,
        headers: program_headers_address(elf, base).unwrap_or(0),
        pages,
    })
}

/// The address of the program headers, if a segment has them.
fn program_headers_address(elf: &Elf, base: usize) -> Option<usize> {
    let offset = elf.header.program_headers_offset;
    let size = u64::from(elf.header.program_header_entry_size)
        * u64::from(elf.header.program_header_count);
    let end = offset.checked_add(size)?;
    let segment = elf.program_headers.iter().find(|segment| {
        segment.program_type == ElfProgramType::Load
            && segment.file_offset <= offset
            && end <= segment.file_offset + segment.data.len() as u64
    })?;
    let address = segment.virtual_address + (offset - segment.file_offset);
    usize::try_from(address).ok()?.checked_add(base)
}

/// Maps a page that a VMA of `space` covers.
fn map_page(space: &AddressSpace, page: usize, loaded: LoadedPage) -> Result<(), LoadError> {
    space
        .map_frame(page, loaded.frame, loaded.flags)
        .map_err(|error| match error {
            MapError::OutOfMemory => LoadError::OutOfMemory,
            MapError::Mapped | MapError::NotUser | MapError::NoVma => {
                unreachable!("a VMA covers each page, which is mapped once")
            }
        })
}

/// Returns the VMAs that cover `pages`: one for each run of adjacent pages
/// with the same flags.
fn program_vmas(pages: &BTreeMap<usize, LoadedPage>) -> Vec<(usize, VMA)> {
    let mut vmas: Vec<(usize, VMA)> = Vec::new();
    for (&page, loaded) in pages {
        let flags = loaded.flags;
        match vmas.last_mut() {
            Some((start, vma)) if *start + vma.size() == page && vma.flags() == flags => {
                *vma = VMA::new(VMAInfo::Program, vma.size() + PAGE_FRAME_SIZE, flags);
            }
            _ => vmas.push((page, VMA::new(VMAInfo::Program, PAGE_FRAME_SIZE, flags))),
        }
    }
    vmas
}

/// Adds the stack, which holds `args` and `info`, and its guard page. Returns the
/// initial stack pointer.
fn add_stack(
    space: &AddressSpace,
    args: &ProgramArgs,
    info: &ProgramInfo,
) -> Result<NonNull<u8>, LoadError> {
    // The size of the stack is fixed, and it is never executable. So the
    // PT_GNU_STACK header doesn't matter.
    let stack = VMA::new(
        VMAInfo::Stack,
        USER_THREAD_STACK_SIZE,
        PageFlags::USER_WRITE,
    );
    // A stack overflow faults on the guard page, which kills the process.
    let guard = VMA::new(VMAInfo::Guard, PAGE_FRAME_SIZE, PageFlags::USER_READ);
    if !space.add_vma(USER_STACK_BOTTOM_VIRT, stack)
        || !space.add_vma(USER_STACK_BOTTOM_VIRT - PAGE_FRAME_SIZE, guard)
    {
        return Err(LoadError::InvalidSegment);
    }

    let InitialStack { pointer, data } = args
        .initial_stack(USER_STACK_TOP_VIRT, info)
        .map_err(|_| LoadError::OutOfMemory)?;
    // The data ends at a page boundary, the top of the stack.
    for (index, bytes) in data.rchunks(PAGE_FRAME_SIZE).enumerate() {
        let mut frame = Frame::new_zeroed().map_err(|_| LoadError::OutOfMemory)?;
        frame.bytes_mut()[PAGE_FRAME_SIZE - bytes.len()..].copy_from_slice(bytes);
        let flags = PageFlags::USER_WRITE;
        let page = USER_STACK_TOP_VIRT - (index + 1) * PAGE_FRAME_SIZE;
        map_page(space, page, LoadedPage { frame, flags })?;
    }
    Ok(NonNull::new(pointer as *mut u8).expect("not null"))
}

/// Fills the pages of a loadable segment, whose addresses are relative to
/// `base`, and adds its pages to `segments`.
/// Two segments can share a page. It then has the flags of both, but can't be
/// both writable and executable.
fn load_segment(
    program_header: &ElfProgramHeader,
    base: usize,
    pages: &mut BTreeMap<usize, LoadedPage>,
    segments: &mut Vec<Range<usize>>,
) -> Result<(), LoadError> {
    let start = usize::try_from(program_header.virtual_address)
        .ok()
        .and_then(|address| address.checked_add(base))
        .ok_or(LoadError::InvalidSegment)?;
    let memory_size =
        usize::try_from(program_header.memory_size).map_err(|_| LoadError::InvalidSegment)?;
    if memory_size == 0 {
        return Ok(());
    }
    // The first `data.len()` bytes come from the file. The rest (for example,
    // .bss) is zero. The parser checks that the data fits in `memory_size`.
    let end = start
        .checked_add(memory_size)
        .ok_or(LoadError::InvalidSegment)?;
    let data_end = start + program_header.data.len();

    let segment_pages = start - start % PAGE_FRAME_SIZE
        ..end
            .checked_next_multiple_of(PAGE_FRAME_SIZE)
            .ok_or(LoadError::InvalidSegment)?;
    if segment_pages.start < MMAP_MIN_ADDR || segment_pages.end > USER_TOP {
        return Err(LoadError::InvalidSegment);
    }
    // W^X: a writable segment is never executable.
    let flags = PageFlags {
        write: program_header.writable,
        user: true,
        exec: program_header.executable && !program_header.writable,
    };
    // Segments may overlap only in the pages at their ends.
    if segments.iter().any(|other| {
        let overlap_start = other.start.max(segment_pages.start);
        let overlap_end = other.end.min(segment_pages.end);
        overlap_end > overlap_start + PAGE_FRAME_SIZE
    }) {
        return Err(LoadError::InvalidSegment);
    }

    for page in segment_pages.clone().step_by(PAGE_FRAME_SIZE) {
        let loaded = match pages.entry(page) {
            alloc::collections::btree_map::Entry::Occupied(entry) => {
                let loaded = entry.into_mut();
                loaded.flags = PageFlags {
                    write: loaded.flags.write || flags.write,
                    user: true,
                    exec: loaded.flags.exec || flags.exec,
                };
                if loaded.flags.write && loaded.flags.exec {
                    return Err(LoadError::InvalidSegment);
                }
                loaded
            }
            alloc::collections::btree_map::Entry::Vacant(entry) => entry.insert(LoadedPage {
                frame: Frame::new_zeroed().map_err(|_| LoadError::OutOfMemory)?,
                flags,
            }),
        };

        // Fill the segment's part of the page. A shared page isn't zero.
        let page_end = page + PAGE_FRAME_SIZE;
        let (part_start, part_end) = (start.max(page), end.min(page_end));
        let data_part_end = data_end.clamp(part_start, part_end);
        let data = program_header
            .data
            .get(part_start - start..data_part_end - start)
            .unwrap_or_default();
        let bytes = &mut loaded.frame.bytes_mut()[part_start - page..part_end - page];
        let (from_file, zero) = bytes.split_at_mut(data.len());
        from_file.copy_from_slice(data);
        zero.fill(0);
    }
    segments.push(segment_pages);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: usize = PAGE_FRAME_SIZE;

    fn pages(list: &[(usize, PageFlags)]) -> BTreeMap<usize, LoadedPage> {
        list.iter()
            .map(|&(page, flags)| {
                let frame = Frame::new_zeroed().expect("memory");
                (page, LoadedPage { frame, flags })
            })
            .collect()
    }

    fn layout(vmas: &[(usize, VMA)]) -> Vec<(usize, usize, PageFlags)> {
        vmas.iter()
            .map(|(addr, vma)| (*addr, vma.size(), vma.flags()))
            .collect()
    }

    #[test]
    fn each_run_of_pages_is_a_vma() {
        const READ: PageFlags = PageFlags::USER_READ;
        const WRITE: PageFlags = PageFlags::USER_WRITE;
        const EXEC: PageFlags = PageFlags::USER_EXEC;
        let vmas = program_vmas(&pages(&[
            (0x3F_F000, READ),
            (0x40_0000, EXEC),
            (0x40_1000, EXEC),
            (0x40_2000, WRITE),
            (0x40_3000, WRITE),
            (0x50_0000, WRITE),
        ]));
        assert_eq!(
            layout(&vmas),
            [
                (0x3F_F000, PAGE, READ),
                (0x40_0000, 2 * PAGE, EXEC),
                (0x40_2000, 2 * PAGE, WRITE),
                (0x50_0000, PAGE, WRITE),
            ]
        );
        assert!(vmas.iter().all(|(_, vma)| *vma.info() == VMAInfo::Program));
        assert!(program_vmas(&BTreeMap::new()).is_empty());
    }

    const LOAD: u32 = 1;
    const INTERPRET: u32 = 3;
    const ENTRY: usize = 0x40_1000;

    /// An ELF file with the program headers `headers` (type, address), each for
    /// one executable page that starts with the bytes of the file.
    fn elf(headers: &[(u32, usize)]) -> Vec<u8> {
        let mut bytes = alloc::vec![0; 64 + 56 * headers.len()];
        bytes[..8].copy_from_slice(b"\x7FELF\x02\x01\x01\x00");
        bytes[16..20].copy_from_slice(&[2, 0, 0x3E, 0]);
        bytes[20] = 1;
        bytes[24..32].copy_from_slice(&ENTRY.to_le_bytes());
        bytes[32] = 64;
        bytes[52] = 64;
        bytes[54] = 56;
        bytes[56] = u8::try_from(headers.len()).unwrap();
        let size = bytes.len();
        for (index, &(program_type, address)) in headers.iter().enumerate() {
            let header = &mut bytes[64 + 56 * index..][..56];
            header[..4].copy_from_slice(&program_type.to_le_bytes());
            header[4] = 5;
            header[16..24].copy_from_slice(&address.to_le_bytes());
            header[32..40].copy_from_slice(&size.to_le_bytes());
            header[40..48].copy_from_slice(&PAGE.to_le_bytes());
        }
        bytes
    }

    /// The entry point and the addresses of the pages of `file`.
    fn load(file: &[u8]) -> Result<(usize, Vec<usize>), LoadError> {
        let segments = load_segments(&Elf::parse_bytes(file).expect("an ELF file"))?;
        let pages = segments.pages.keys().copied().collect();
        Ok((segments.entry.addr().get(), pages))
    }

    #[test]
    fn an_executable_is_loaded_at_its_addresses() {
        let file = elf(&[(LOAD, 0x40_0000), (LOAD, ENTRY)]);
        assert_eq!(load(&file), Ok((ENTRY, alloc::vec![0x40_0000, ENTRY])));
    }

    #[test]
    fn a_pie_is_loaded_at_its_base() {
        let mut file = elf(&[(LOAD, 0), (LOAD, ENTRY)]);
        file[16] = 3;
        assert_eq!(
            load(&file),
            Ok((PIE_BASE + ENTRY, alloc::vec![PIE_BASE, PIE_BASE + ENTRY]))
        );
        // The addresses wrap around.
        let mut file = elf(&[(LOAD, usize::MAX - PAGE + 1)]);
        file[16] = 3;
        assert_eq!(load(&file), Err(LoadError::InvalidSegment));
    }

    #[test]
    fn a_segment_can_have_the_program_headers() {
        let headers = |file: &[u8]| {
            let elf = Elf::parse_bytes(file).expect("an ELF file");
            load_segments(&elf).expect("valid").headers
        };
        let mut file = elf(&[(LOAD, 0x40_0000)]);
        assert_eq!(headers(&file), 0x40_0000 + 64);
        file[16] = 3;
        assert_eq!(headers(&file), PIE_BASE + 0x40_0000 + 64);
        assert_eq!(headers(&elf(&[])), 0);
        // The segment ends inside the table.
        file[64 + 32] = 100;
        assert_eq!(headers(&file), 0);
    }

    #[test]
    fn segments_are_in_the_user_half() {
        for address in [0, MMAP_MIN_ADDR - PAGE, USER_TOP] {
            let file = elf(&[(LOAD, address)]);
            assert_eq!(load(&file), Err(LoadError::InvalidSegment));
        }
        assert!(load(&elf(&[(LOAD, MMAP_MIN_ADDR)])).is_ok());
    }

    #[test]
    fn other_formats_are_refused() {
        let dynamic = elf(&[(INTERPRET, 0), (LOAD, 0x40_0000)]);
        assert_eq!(load(&dynamic), Err(LoadError::NeedsInterpreter));
        // The version in the identification, the file version, the
        // architecture, and the type of an object file.
        let file = elf(&[(LOAD, 0x40_0000)]);
        for (index, value, error) in [
            (6, 2, LoadError::UnsupportedFormat),
            (20, 2, LoadError::UnsupportedFormat),
            (18, 0xB7, LoadError::UnsupportedFormat),
            (16, 1, LoadError::NotExecutable),
        ] {
            let mut file = file.clone();
            file[index] = value;
            assert_eq!(load(&file), Err(error), "byte {index}");
        }
        // Big-endian: swap the bytes of each field that is parsed.
        let mut file = elf(&[]);
        file[5] = 2;
        file[16..18].reverse();
        file[18..20].reverse();
        file[20..24].reverse();
        file[24..32].reverse();
        file[32..40].reverse();
        file[54..56].reverse();
        assert_eq!(load(&file), Err(LoadError::UnsupportedFormat));
    }
}
