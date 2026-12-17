//! A parser for ELF files.

use nom::bytes::complete::{tag, take};
use nom::combinator::{map_opt, verify};
use nom::error::Error;
use nom::number::Endianness;
use nom::number::complete::{u8, u16, u32, u64};
use nom::{IResult, Parser};

use alloc::vec::Vec;

/// The byte order of the fields in the file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfEndianness {
    Little,
    Big,
}

impl ElfEndianness {
    fn to_nom(self) -> Endianness {
        match self {
            ElfEndianness::Little => Endianness::Little,
            ElfEndianness::Big => Endianness::Big,
        }
    }
}

/// The type of the file.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfUsage {
    /// An object file.
    Relocatable,
    /// An executable.
    Executable,
    /// A shared library, or a position-independent executable.
    Shared,
    /// A core dump.
    Core,
}

/// The machine of the file (see <https://wiki.osdev.org/ELF>).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfArchitecture {
    /// No machine.
    Generic,

    Sparc,
    Mips,
    PowerPC,
    RiscV,
    Ia64,
    X86,
    X8664,
    Arm,
    Arm64,
}

/// Whether the file is a 32-bit or 64-bit ELF. The size of addresses and offsets
/// and the layout of the program headers depend on it.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfClass {
    Elf32,
    Elf64,
}

impl ElfClass {
    /// The size of a program header in the file.
    const fn program_header_size(self) -> usize {
        match self {
            Self::Elf32 => 32,
            Self::Elf64 => 56,
        }
    }
}

impl ElfClass {
    /// Parses an address or offset: 4 bytes in 32-bit ELFs, 8 in 64-bit ones.
    fn word(self, endian: Endianness) -> impl Fn(&[u8]) -> IResult<&[u8], u64> {
        move |bytes| match self {
            ElfClass::Elf32 => u32(endian).map(u64::from).parse(bytes),
            ElfClass::Elf64 => u64(endian).parse(bytes),
        }
    }
}

/// The ELF header. Addresses and offsets are u64 for both classes.
#[expect(dead_code, reason = "not every parsed field is used yet")]
#[derive(Copy, Clone, Debug)]
pub struct ElfHeader {
    pub class: ElfClass,
    pub endianness: ElfEndianness,
    pub header_version: u8,
    pub abi: u8,
    pub usage: ElfUsage,
    pub architecture: ElfArchitecture,
    pub elf_version: u32,
    pub program_entry: u64,
    pub program_headers_offset: u64,
    pub section_headers_offset: u64,
    pub flags: u32,
    pub elf_header_size: u16,
    pub program_header_entry_size: u16,
    pub program_header_count: u16,
    pub section_header_entry_size: u16,
    pub section_header_count: u16,
    pub section_header_index: u16,
}

impl ElfHeader {
    pub fn parse(bytes: &[u8]) -> IResult<&[u8], ElfHeader> {
        let (bytes, _) = tag(&b"\x7FELF"[..]).parse(bytes)?;

        let (bytes, class) = map_opt(u8, |value| match value {
            1 => Some(ElfClass::Elf32),
            2 => Some(ElfClass::Elf64),
            _ => None,
        })
        .parse(bytes)?;

        let (bytes, endianness) = map_opt(u8, |value| match value {
            1 => Some(ElfEndianness::Little),
            2 => Some(ElfEndianness::Big),
            _ => None,
        })
        .parse(bytes)?;

        let endian = endianness.to_nom();

        let (bytes, header_version) = u8(bytes)?;
        let (bytes, abi) = u8(bytes)?;

        let (bytes, _) = take(8usize).parse(bytes)?;

        let (bytes, usage) = map_opt(u16(endian), |value| match value {
            1 => Some(ElfUsage::Relocatable),
            2 => Some(ElfUsage::Executable),
            3 => Some(ElfUsage::Shared),
            4 => Some(ElfUsage::Core),
            _ => None,
        })
        .parse(bytes)?;

        let (bytes, architecture) = map_opt(u16(endian), |value| match value {
            0x00 => Some(ElfArchitecture::Generic),
            0x02 => Some(ElfArchitecture::Sparc),
            0x03 => Some(ElfArchitecture::X86),
            0x08 => Some(ElfArchitecture::Mips),
            0x14 => Some(ElfArchitecture::PowerPC),
            0x28 => Some(ElfArchitecture::Arm),
            0x32 => Some(ElfArchitecture::Ia64),
            0x3E => Some(ElfArchitecture::X8664),
            0xB7 => Some(ElfArchitecture::Arm64),
            0xF3 => Some(ElfArchitecture::RiscV),
            _ => None, // Could be Some(ElfArchitecture::Generic)
        })
        .parse(bytes)?;

        let (bytes, elf_version) = u32(endian).parse(bytes)?;
        let word = class.word(endian);
        let (bytes, program_entry) = word(bytes)?;
        let (bytes, program_headers_offset) = word(bytes)?;
        let (bytes, section_headers_offset) = word(bytes)?;

        let (bytes, flags) = u32(endian).parse(bytes)?;

        let (bytes, elf_header_size) = u16(endian).parse(bytes)?;
        let (bytes, program_header_entry_size) = u16(endian).parse(bytes)?;
        let (bytes, program_header_count) = u16(endian).parse(bytes)?;
        let (bytes, section_header_entry_size) = u16(endian).parse(bytes)?;
        let (bytes, section_header_count) = u16(endian).parse(bytes)?;
        let (bytes, section_header_index) = u16(endian).parse(bytes)?;

        Ok((
            bytes,
            ElfHeader {
                class,
                endianness,
                header_version,
                abi,
                usage,
                architecture,
                elf_version,
                program_entry,
                program_headers_offset,
                section_headers_offset,
                flags,
                elf_header_size,
                program_header_entry_size,
                program_header_count,
                section_header_entry_size,
                section_header_count,
                section_header_index,
            },
        ))
    }
}

/// The type of a segment. Only `Load` segments are loaded.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ElfProgramType {
    Ignore,
    Load,
    Dynamic,
    Interpret,
    Note,
    ProgramHeaderTable,
    OsSpecific(u32),
}

/// A program header, which describes a segment.
#[expect(dead_code, reason = "not every parsed field is used yet")]
#[derive(Copy, Clone, Debug)]
pub struct ElfProgramHeader<'a> {
    pub program_type: ElfProgramType,

    /// The offset of the data in the file.
    pub file_offset: u64,

    pub virtual_address: u64,

    /// Unused.
    pub physical_address: u64,

    /// The data in the file.
    pub data: &'a [u8], // avoid copying large sections of the ELF

    /// The size in memory, which is at least the size of the data.
    pub memory_size: u64,

    pub executable: bool,
    pub writable: bool,
    pub readable: bool,

    pub alignment: u64,
}

impl<'a> ElfProgramHeader<'a> {
    /// Parses the program header at the start of `bytes`. `full_file` is the
    /// whole file, which has the segment's data.
    pub fn parse(
        bytes: &'a [u8],
        class: ElfClass,
        endian: Endianness,
        full_file: &'a [u8],
    ) -> IResult<&'a [u8], Self> {
        let (bytes, program_type) = map_opt(u32(endian), |value| match value {
            0 => Some(ElfProgramType::Ignore),
            1 => Some(ElfProgramType::Load),
            2 => Some(ElfProgramType::Dynamic),
            3 => Some(ElfProgramType::Interpret),
            4 => Some(ElfProgramType::Note),
            // Reserved, and thread-local storage, which isn't supported.
            5 | 7 => Some(ElfProgramType::Ignore),
            6 => Some(ElfProgramType::ProgramHeaderTable),
            0x60000000.. => Some(ElfProgramType::OsSpecific(value)), // OS Specific Headers
            _ => None,
        })
        .parse(bytes)?;

        // The flags are the second field in 64-bit ELFs, and the seventh in
        // 32-bit ones.
        let (bytes, flags64) = match class {
            ElfClass::Elf32 => (bytes, 0),
            ElfClass::Elf64 => u32(endian).parse(bytes)?,
        };
        let word = class.word(endian);
        let (bytes, file_offset) = word(bytes)?;
        let (bytes, virtual_address) = word(bytes)?;
        let (bytes, physical_address) = word(bytes)?;
        let (bytes, file_size) = word(bytes)?;
        // The data must fit in the segment.
        let (bytes, memory_size) = verify(&word, |size| file_size <= *size).parse(bytes)?;
        let (bytes, flags) = match class {
            ElfClass::Elf32 => u32(endian).parse(bytes)?,
            ElfClass::Elf64 => (bytes, flags64),
        };
        let (bytes, alignment) = word(bytes)?;

        let executable = flags & 1 != 0;
        let writable = flags & 2 != 0;
        let readable = flags & 4 != 0;

        let (data_start, _) = take(to_usize(file_offset, full_file)?).parse(full_file)?;
        let (_, data) = take(to_usize(file_size, full_file)?).parse(data_start)?;

        Ok((
            bytes,
            ElfProgramHeader {
                program_type,
                file_offset,
                virtual_address,
                physical_address,
                data,
                memory_size,
                executable,
                writable,
                readable,
                alignment,
            },
        ))
    }
}

/// Converts an offset or size from the file to `usize`. The parse fails if it
/// doesn't fit.
fn to_usize(value: u64, input: &[u8]) -> Result<usize, nom::Err<Error<&[u8]>>> {
    usize::try_from(value)
        .map_err(|_| nom::Err::Failure(Error::new(input, nom::error::ErrorKind::TooLarge)))
}

/// An ELF file, without its sections.
#[derive(Clone, Debug)]
pub struct Elf<'a> {
    pub header: ElfHeader,

    pub program_headers: Vec<ElfProgramHeader<'a>>,
}

impl<'a> Elf<'a> {
    pub fn parse(full_bytes: &'a [u8]) -> IResult<&'a [u8], Elf<'a>> {
        let (bytes, header) = ElfHeader::parse(full_bytes)?;

        let (mut program_header_bytes, _) =
            take(to_usize(header.program_headers_offset, full_bytes)?).parse(full_bytes)?;

        // Each entry must be at least a whole program header, and all of them
        // must be in the file. So the list takes memory in proportion to the
        // file, and not to the count that the file claims.
        let count = usize::from(header.program_header_count);
        let entry_size = usize::from(header.program_header_entry_size);
        let too_large =
            || nom::Err::Failure(Error::new(full_bytes, nom::error::ErrorKind::TooLarge));
        if count > 0
            && (entry_size < header.class.program_header_size()
                || count * entry_size > program_header_bytes.len())
        {
            return Err(too_large());
        }
        let mut program_headers = Vec::new();
        program_headers
            .try_reserve_exact(count)
            .map_err(|_| too_large())?;

        for _ in 0..header.program_header_count {
            let (_, program_header) = ElfProgramHeader::parse(
                program_header_bytes,
                header.class,
                header.endianness.to_nom(),
                full_bytes,
            )?;

            program_headers.push(program_header);

            let (next, _) = take(header.program_header_entry_size).parse(program_header_bytes)?;

            program_header_bytes = next;
        }

        Ok((
            bytes,
            Elf {
                header,
                program_headers,
            },
        ))
    }

    pub fn parse_bytes(bytes: &'a [u8]) -> Result<Elf<'a>, nom::Err<Error<&'a [u8]>>> {
        Ok(Self::parse(bytes)?.1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An x86-64 executable whose program headers start at byte 64, followed
    /// by `table` bytes of zeroes.
    fn elf(entry_size: u16, count: u16, table: usize) -> alloc::vec::Vec<u8> {
        let mut bytes = alloc::vec![0; 64 + table];
        bytes[..8].copy_from_slice(b"\x7FELF\x02\x01\x01\x00");
        bytes[16..20].copy_from_slice(&[2, 0, 0x3E, 0]);
        bytes[20] = 1;
        bytes[32] = 64;
        bytes[52] = 64;
        bytes[54..56].copy_from_slice(&entry_size.to_le_bytes());
        bytes[56..58].copy_from_slice(&count.to_le_bytes());
        bytes
    }

    #[test]
    fn program_headers_must_be_in_the_file() {
        let elf_ok = elf(56, 2, 112);
        let parsed = Elf::parse_bytes(&elf_ok).expect("valid");
        assert_eq!(parsed.program_headers.len(), 2);
        // Entries that overlap, so that a small file has many of them.
        assert!(Elf::parse_bytes(&elf(0, u16::MAX, 56)).is_err());
        assert!(Elf::parse_bytes(&elf(8, u16::MAX, 56 + 8 * 0xFFFF)).is_err());
        // More entries than the file has.
        assert!(Elf::parse_bytes(&elf(56, 3, 112)).is_err());
    }
}
