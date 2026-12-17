//! Loading ELF programs into new address spaces.

use crate::mem::address_space::{AddressSpace, MapError};
use crate::mem::frame::Frame;
use crate::mem::vma::{VMA, VMAInfo};
use crate::threading::thread_control_block::{USER_STACK_BOTTOM_VIRT, USER_THREAD_STACK_SIZE};
use crate::user_program::elf::{
    Elf, ElfArchitecture, ElfClass, ElfProgramHeader, ElfProgramType, ElfUsage,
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
    pub space: AddressSpace,
}

#[derive(Debug)]
pub enum LoadError {
    UnsupportedArchitecture,
    NotExecutable,
    InvalidEntryPoint,
    /// A loadable segment isn't in the user half, or overlaps another one.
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

/// Loads the program `elf` into a new address space, with a stack.
pub fn load_program(elf: &Elf) -> Result<ProgramImage, LoadError> {
    // Position-independent executables have the type `Shared`.
    if !matches!(elf.header.usage, ElfUsage::Executable | ElfUsage::Shared) {
        return Err(LoadError::NotExecutable);
    }
    if (elf.header.class, elf.header.architecture) != (ElfClass::Elf64, ElfArchitecture::X8664) {
        return Err(LoadError::UnsupportedArchitecture);
    }
    let entry = usize::try_from(elf.header.program_entry)
        .ok()
        .filter(|&entry| entry < USER_TOP)
        .and_then(|entry| NonNull::new(entry as *mut u8))
        .ok_or(LoadError::InvalidEntryPoint)?;

    let mut pages = BTreeMap::new();
    let mut segments = Vec::new();
    for program_header in &elf.program_headers {
        if program_header.program_type == ElfProgramType::Load {
            load_segment(program_header, &mut pages, &mut segments)?;
        }
    }

    let space = AddressSpace::new().map_err(|_| LoadError::OutOfMemory)?;
    add_stack(&space)?;
    for (page, LoadedPage { frame, flags }) in pages {
        space
            .map_frame(page, frame, flags)
            .map_err(|error| match error {
                MapError::OutOfMemory => LoadError::OutOfMemory,
                MapError::Mapped | MapError::NotUser => LoadError::InvalidSegment,
            })?;
    }
    Ok(ProgramImage { entry, space })
}

/// Adds the stack and its guard page.
fn add_stack(space: &AddressSpace) -> Result<(), LoadError> {
    // TODO: Use the stack segment of the ELF file.
    let stack = VMA::new(VMAInfo::Stack, USER_THREAD_STACK_SIZE, true);
    // A stack overflow faults on the guard page, which kills the process.
    let guard = VMA::new(VMAInfo::Guard, PAGE_FRAME_SIZE, false);
    if space.add_vma(USER_STACK_BOTTOM_VIRT, stack)
        && space.add_vma(USER_STACK_BOTTOM_VIRT - PAGE_FRAME_SIZE, guard)
    {
        Ok(())
    } else {
        Err(LoadError::InvalidSegment)
    }
}

/// Fills the pages of a loadable segment, and adds its pages to `segments`.
/// Two segments can share a page. It then has the flags of both, but can't be
/// both writable and executable.
fn load_segment(
    program_header: &ElfProgramHeader,
    pages: &mut BTreeMap<usize, LoadedPage>,
    segments: &mut Vec<Range<usize>>,
) -> Result<(), LoadError> {
    let start =
        usize::try_from(program_header.virtual_address).map_err(|_| LoadError::InvalidSegment)?;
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
    if segment_pages.end > USER_TOP {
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
