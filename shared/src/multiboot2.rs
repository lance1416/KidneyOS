//! Parsing of the multiboot2 boot information.
//!
//! https://www.gnu.org/software/grub/manual/multiboot2/multiboot.html#Boot-information-format

use core::{
    ffi::{CStr, c_char},
    mem::size_of,
    ptr::{from_ref, read_unaligned},
};

/// The value that multiboot2 compatible bootloaders load into eax before
/// transferring control to the OS.
pub const EXPECTED_MAGIC: u32 = 0x36D7_6289;

#[repr(C)]
pub struct Info {
    pub total_size: u32,
    pub reserved: u32,
}

const END_TYPE: u32 = 0;
const COMMANDLINE_TYPE: u32 = 1;
const BOOT_LOADER_NAME_TYPE: u32 = 2;
const MEMORY_MAP_TYPE: u32 = 6;

#[repr(u32)]
#[repr(C)]
pub enum InfoTag {
    Commandline(CommandlineTag) = COMMANDLINE_TYPE,
    BootLoaderName(BootLoaderNameTag) = BOOT_LOADER_NAME_TYPE,
    MemoryMap(MemoryMapTag) = MEMORY_MAP_TYPE,
}

// NOTE: We can't properly represent InfoTag's native structure as a Rust type
// because Rust doesn't support unsized enum variant fields, which prevents us
// from describing tags that end with variable-sized data such as strings. See:
// https://github.com/rust-lang/rfcs/issues/1151. This is why the impls below
// are necessary.

#[repr(C)]
pub struct CommandlineTag {
    _size: u32,
    commandline_start: c_char,
}

impl From<&CommandlineTag> for &CStr {
    fn from(val: &CommandlineTag) -> Self {
        // SAFETY: multiboot guarantees that commandline tags will contain a
        // valid C string.
        unsafe { CStr::from_ptr(from_ref(val).cast::<u32>().offset(1).cast::<c_char>()) }
    }
}

#[repr(C)]
pub struct BootLoaderNameTag {
    _size: u32,
    boot_loader_name_start: c_char,
}

impl From<&BootLoaderNameTag> for &CStr {
    fn from(val: &BootLoaderNameTag) -> Self {
        // SAFETY: multiboot guarantees that boot loader name tags will contain
        // a valid C string.
        unsafe { CStr::from_ptr(from_ref(val).cast::<u32>().offset(1).cast::<c_char>()) }
    }
}

/// The memory map provided by the bootloader. It is followed by
/// `(size - 16) / entry_size` entries of `entry_size` bytes each, whose layout
/// starts with [`MemoryMapEntry`].
#[repr(C)]
pub struct MemoryMapTag {
    size: u32,
    entry_size: u32,
    _entry_version: u32,
    // Only u32 fields: a field with a larger alignment would move the variant's
    // data in InfoTag away from directly behind the type field.
}

/// Type of memory map entries that describe RAM available for use.
pub const MEMORY_AVAILABLE: u32 = 1;

#[derive(Clone, Copy, Debug)]
#[repr(C)]
pub struct MemoryMapEntry {
    pub base_addr: u64,
    pub length: u64,
    pub r#type: u32,
    _reserved: u32,
}

impl MemoryMapTag {
    /// Size of the tag (including its type and size fields) before the entries.
    const HEADER_SIZE: usize = 16;

    pub fn entries(&self) -> impl Iterator<Item = MemoryMapEntry> + '_ {
        let entry_size = self.entry_size as usize;
        let count = (self.size as usize)
            .saturating_sub(Self::HEADER_SIZE)
            .checked_div(entry_size)
            .unwrap_or(0);
        // `self` starts at the tag's size field, right after its type field.
        let first = from_ref(self)
            .cast::<u8>()
            .wrapping_add(Self::HEADER_SIZE - size_of::<u32>());
        (0..count).map(move |i| {
            // SAFETY: multiboot guarantees `count` entries of `entry_size`
            // bytes follow the header, each starting with the fields of
            // MemoryMapEntry. Entries are only guaranteed to be 4-byte
            // aligned, hence the unaligned read.
            unsafe { read_unaligned(first.add(i * entry_size).cast::<MemoryMapEntry>()) }
        })
    }
}

#[repr(C)]
struct Headers {
    r#type: u32,
    size: u32,
}

impl Info {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "a small constant, and try_from is not const"
    )]
    pub const fn iter(&self) -> InfoIterator<'_> {
        InfoIterator {
            info: self,
            offset: size_of::<Self>() as u32,
        }
    }
}

pub struct InfoIterator<'a> {
    info: &'a Info,
    offset: u32,
}

impl<'a> InfoIterator<'a> {
    /// The address of the tag at `offset`.
    ///
    /// # Safety
    ///
    /// `offset` must be at most the information's `total_size`.
    const unsafe fn curr_ptr(&self) -> *const u8 {
        // SAFETY: The caller makes sure that `offset` is in the information,
        // so the result is in the same allocation.
        unsafe { from_ref(self.info).cast::<u8>().add(self.offset as usize) }
    }

    const fn curr_headers(&self) -> &Headers {
        #[expect(
            clippy::cast_ptr_alignment,
            reason = "the tags are 8-byte aligned, as the SAFETY comment says"
        )]
        // SAFETY: The return value of curr_ptr depends on Info, which is
        // guaranteed by multiboot to have an alignment of 64, as well as on
        // offset, which is guaranteed by both multiboot and by our checks to be
        // a multiple of 8, meaning the result of curr_ptr is guaranteed to have
        // an alignment of at least 64, which is greater than what is required
        // by Headers.
        unsafe {
            &*self.curr_ptr().cast::<Headers>()
        }
    }
}

impl<'a> Iterator for InfoIterator<'a> {
    type Item = &'a InfoTag;

    fn next(&mut self) -> Option<Self::Item> {
        // Stop at the end of the information even without an end tag.
        let headers_end = self.offset as usize + size_of::<Headers>();
        if headers_end > self.info.total_size as usize {
            return None;
        }
        let curr_headers = self.curr_headers();
        // A tag is at least its headers long, and must fit.
        if (curr_headers.size as usize) < size_of::<Headers>()
            || self.offset as usize + curr_headers.size as usize > self.info.total_size as usize
        {
            return None;
        }
        let curr = match curr_headers.r#type {
            END_TYPE => return None,
            COMMANDLINE_TYPE | BOOT_LOADER_NAME_TYPE | MEMORY_MAP_TYPE => {
                #[expect(
                    clippy::cast_ptr_alignment,
                    reason = "the tags are 8-byte aligned, as for curr_headers"
                )]
                // SAFETY: Same as curr_headers.
                unsafe {
                    &*self.curr_ptr().cast::<InfoTag>()
                }
            }
            _ => {
                // It is UB to cast this to a variant since its discriminant is
                // not in the type definition for InfoTag, so we skip it.
                self.offset += curr_headers.size;
                self.offset = self.offset.next_multiple_of(8);
                return self.next();
            }
        };
        self.offset += curr_headers.size;
        self.offset = self.offset.next_multiple_of(8);
        Some(curr)
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::vec::Vec;

    /// Boot information as a bootloader lays it out, 8-byte aligned.
    #[repr(C, align(8))]
    struct Buffer([u8; 256]);

    /// Builds boot information from `(type, payload)` tags, without an end
    /// tag if `end` is false.
    fn boot_info(tags: &[(u32, Vec<u8>)], end: bool) -> std::boxed::Box<Buffer> {
        let mut bytes = Vec::from([0_u8; 8]);
        let tag = |bytes: &mut Vec<u8>, r#type: u32, payload: &[u8]| {
            bytes.extend(r#type.to_le_bytes());
            bytes.extend(u32::try_from(8 + payload.len()).unwrap().to_le_bytes());
            bytes.extend(payload);
            bytes.resize(bytes.len().next_multiple_of(8), 0);
        };
        for (r#type, payload) in tags {
            tag(&mut bytes, *r#type, payload);
        }
        if end {
            tag(&mut bytes, END_TYPE, &[]);
        }
        let total = u32::try_from(bytes.len()).unwrap();
        bytes[..4].copy_from_slice(&total.to_le_bytes());
        let mut buffer = std::boxed::Box::new(Buffer([0; 256]));
        buffer.0[..bytes.len()].copy_from_slice(&bytes);
        buffer
    }

    fn info(buffer: &Buffer) -> &Info {
        // SAFETY: The buffer starts with an Info and is 8-byte aligned.
        unsafe { &*core::ptr::from_ref(buffer).cast::<Info>() }
    }

    fn memory_map_payload(entries: &[(u64, u64, u32)]) -> Vec<u8> {
        // entry_size, entry_version, then the entries.
        let mut payload = Vec::new();
        payload.extend(24_u32.to_le_bytes());
        payload.extend(0_u32.to_le_bytes());
        for &(base, length, r#type) in entries {
            payload.extend(base.to_le_bytes());
            payload.extend(length.to_le_bytes());
            payload.extend(r#type.to_le_bytes());
            payload.extend(0_u32.to_le_bytes());
        }
        payload
    }

    #[test]
    fn parses_tags_and_skips_unknown_ones() {
        let buffer = boot_info(
            &[
                (COMMANDLINE_TYPE, b"init=bss\0".to_vec()),
                (99, Vec::from([1, 2, 3])),
                (BOOT_LOADER_NAME_TYPE, b"GRUB\0".to_vec()),
                (
                    MEMORY_MAP_TYPE,
                    memory_map_payload(&[
                        (0, 0x9_FC00, MEMORY_AVAILABLE),
                        (0x10_0000, 0x7EE_0000, 2),
                    ]),
                ),
            ],
            true,
        );
        let tags: Vec<&InfoTag> = info(&buffer).iter().collect();
        assert_eq!(tags.len(), 3);
        let InfoTag::Commandline(commandline) = tags[0] else {
            panic!("expected the command line");
        };
        assert_eq!(<&CStr>::from(commandline), c"init=bss");
        let InfoTag::BootLoaderName(name) = tags[1] else {
            panic!("expected the boot loader name");
        };
        assert_eq!(<&CStr>::from(name), c"GRUB");
        let InfoTag::MemoryMap(memory_map) = tags[2] else {
            panic!("expected the memory map");
        };
        let entries: Vec<(u64, u64, u32)> = memory_map
            .entries()
            .map(|entry| (entry.base_addr, entry.length, entry.r#type))
            .collect();
        assert_eq!(
            entries,
            [(0, 0x9_FC00, MEMORY_AVAILABLE), (0x10_0000, 0x7EE_0000, 2)]
        );
    }

    #[test]
    fn stops_at_the_total_size_without_an_end_tag() {
        let buffer = boot_info(&[(BOOT_LOADER_NAME_TYPE, b"x\0".to_vec())], false);
        assert_eq!(info(&buffer).iter().count(), 1);
    }

    #[test]
    fn stops_at_a_tag_that_is_too_short_or_too_long() {
        let mut buffer = boot_info(
            &[(99, Vec::new()), (BOOT_LOADER_NAME_TYPE, b"x\0".to_vec())],
            true,
        );
        // The unknown tag's size: 0 would loop forever.
        buffer.0[12..16].copy_from_slice(&0_u32.to_le_bytes());
        assert_eq!(info(&buffer).iter().count(), 0);
        buffer.0[12..16].copy_from_slice(&1000_u32.to_le_bytes());
        assert_eq!(info(&buffer).iter().count(), 0);
    }

    #[test]
    fn empty_memory_map() {
        let buffer = boot_info(&[(MEMORY_MAP_TYPE, memory_map_payload(&[]))], true);
        let Some(InfoTag::MemoryMap(memory_map)) = info(&buffer).iter().next() else {
            panic!("expected the memory map");
        };
        assert_eq!(memory_map.entries().count(), 0);
    }
}
