//! MBR partition tables, and the block device of a partition.
//!
//! Reference: <https://wiki.osdev.org/MBR_(x86)>

use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block, BlockDevice, BlockSector, BlockType};
use crate::block::block_error::BlockError;
use crate::block::partitions::partition_utils::{chs_from_bytes, chs_to_bytes, lba_to_chs};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

/// The offset of the first partition table entry in the MBR.
const ENTRIES_OFFSET: usize = 446;
/// The size of a partition table entry.
const ENTRY_SIZE: usize = 16;
/// The signature at the end of the MBR.
const SIGNATURE: u16 = 0xAA55;
/// The most partition tables that [`scan`] reads, because they can form a loop.
const MAX_TABLES: usize = 64;
/// The type of the entry that protects a GPT from programs that know only MBRs.
const GPT_PROTECTIVE: u8 = 0xEE;
/// The number of the first partition in an extended partition. 1 to 4 are the
/// entries of the MBR.
const FIRST_LOGICAL: u32 = 5;

/// A partition table entry in the MBR.
///
/// Reference: <https://wiki.osdev.org/MBR_(x86)#Partition_table_entry_format>
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct PartitionTableEntry {
    /// The drive attributes. Bit 7 marks a bootable partition.
    pub bootable: u8,
    /// The CHS address of the first sector.
    pub start_chs: (u16, u8, u8),
    pub partition_type: u8,
    /// The CHS address of the last sector.
    pub end_chs: (u16, u8, u8),
    /// The LBA of the first sector (see [`scan`]).
    pub offset: u32,
    /// The number of sectors.
    pub size: u32,
}

impl PartitionTableEntry {
    /// A new entry. Returns `None` if `size` is 0 or the last sector number does
    /// not fit in a [`BlockSector`].
    pub(crate) fn new(partition_type: u8, start: BlockSector, size: u32) -> Option<Self> {
        let last = start.checked_add(size.checked_sub(1)?)?;
        Some(Self {
            bootable: 0,
            start_chs: lba_to_chs(start),
            partition_type,
            end_chs: lba_to_chs(last),
            offset: start,
            size,
        })
    }

    pub(crate) fn parse(buf: &[u8; ENTRY_SIZE]) -> Self {
        Self {
            bootable: buf[0],
            start_chs: chs_from_bytes([buf[1], buf[2], buf[3]]),
            partition_type: buf[4],
            end_chs: chs_from_bytes([buf[5], buf[6], buf[7]]),
            offset: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
            size: u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]),
        }
    }

    pub(crate) fn serialize(&self) -> [u8; ENTRY_SIZE] {
        let mut buf = [0; ENTRY_SIZE];
        buf[0] = self.bootable;
        buf[1..4].copy_from_slice(&chs_to_bytes(self.start_chs));
        buf[4] = self.partition_type;
        buf[5..8].copy_from_slice(&chs_to_bytes(self.end_chs));
        buf[8..12].copy_from_slice(&self.offset.to_le_bytes());
        buf[12..16].copy_from_slice(&self.size.to_le_bytes());
        buf
    }

    /// Whether the entry describes no partition.
    pub(crate) fn is_empty(&self) -> bool {
        self.size == 0 || self.partition_type == 0
    }

    /// Whether the entry is an extended partition, which has more tables.
    fn is_extended(&self) -> bool {
        matches!(self.partition_type, 0x05 | 0x0F | 0x85 | 0xC5)
    }
}

impl fmt::Display for PartitionTableEntry {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "bootable: {}, start: {:?}, type: {}, end: {:?}, offset: {}, size: {}",
            self.bootable,
            self.start_chs,
            partition_type_name(self.partition_type),
            self.end_chs,
            self.offset,
            self.size
        )
    }
}

/// The partition table in the MBR or in an extended boot record.
pub(crate) struct PartitionTable {
    /// The whole sector, to keep the boot code and the disk ID.
    sector: [u8; BLOCK_SECTOR_SIZE],
    pub entries: [PartitionTableEntry; 4],
}

impl PartitionTable {
    /// Parses `sector`. Returns `None` if it has no signature.
    pub(crate) fn parse(sector: &[u8; BLOCK_SECTOR_SIZE]) -> Option<Self> {
        let signature = u16::from_le_bytes([sector[510], sector[511]]);
        if signature != SIGNATURE {
            return None;
        }
        let entries = core::array::from_fn(|i| {
            let start = ENTRIES_OFFSET + i * ENTRY_SIZE;
            let entry = sector[start..start + ENTRY_SIZE]
                .try_into()
                .expect("an entry is ENTRY_SIZE bytes");
            PartitionTableEntry::parse(entry)
        });
        Some(Self {
            sector: *sector,
            entries,
        })
    }

    /// Whether each boot byte has a valid value. The boot sector of a file
    /// system has the same signature as an MBR, but has code in this place.
    pub(crate) fn has_valid_boot_bytes(&self) -> bool {
        self.entries
            .iter()
            .all(|entry| matches!(entry.bootable, 0 | 0x80))
    }

    /// The sector with the entries.
    pub(crate) fn serialize(&self) -> [u8; BLOCK_SECTOR_SIZE] {
        let mut sector = self.sector;
        for (i, entry) in self.entries.iter().enumerate() {
            let start = ENTRIES_OFFSET + i * ENTRY_SIZE;
            sector[start..start + ENTRY_SIZE].copy_from_slice(&entry.serialize());
        }
        sector[510..512].copy_from_slice(&SIGNATURE.to_le_bytes());
        sector
    }
}

/// A partition that [`scan`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoundPartition {
    /// The partition number, as on Linux: 1 to 4 for the entries of the MBR, and
    /// from 5 for the partitions in extended partitions.
    pub number: u32,
    pub partition_type: u8,
    /// The first sector on the disk.
    pub start: BlockSector,
    /// The size in sectors.
    pub size: u32,
}

impl FoundPartition {
    pub fn block_type(&self) -> BlockType {
        match self.partition_type {
            0x20 => BlockType::Kernel,
            0x21 => BlockType::FileSystem,
            0x22 => BlockType::Scratch,
            0x23 => BlockType::Swap,
            _ => BlockType::Raw,
        }
    }
}

/// A problem in a partition table. [`scan`] skips the bad part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartitionProblem {
    /// An extended boot record is past the end of the disk.
    TableOutOfRange { sector: u64 },
    /// An extended boot record has no valid signature.
    BadSignature { sector: BlockSector },
    /// An extended boot record could not be read.
    ReadFailed {
        sector: BlockSector,
        error: BlockError,
    },
    /// A partition does not fit on the disk.
    PartitionOutOfRange { start: u64, size: u32 },
    /// The disk has a GPT, which the kernel does not support.
    Gpt,
    /// The disk has more than [`MAX_TABLES`] partition tables.
    TooManyTables,
}

impl fmt::Display for PartitionProblem {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::TableOutOfRange { sector } => {
                write!(f, "partition table at sector {sector} past end of device")
            }
            Self::BadSignature { sector } => {
                write!(f, "invalid extended partition table in sector {sector}")
            }
            Self::ReadFailed { sector, error } => {
                write!(f, "cannot read partition table in sector {sector}: {error}")
            }
            Self::PartitionOutOfRange { start, size } => write!(
                f,
                "partition of {size} sectors at sector {start} past end of device"
            ),
            Self::Gpt => write!(f, "GUID partition tables are not supported"),
            Self::TooManyTables => write!(f, "more than {MAX_TABLES} partition tables"),
        }
    }
}

/// The reason that [`scan`] found no partition table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanError {
    /// The MBR could not be read.
    Read(BlockError),
    /// Sector 0 is not an MBR.
    NoPartitionTable,
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Self::Read(error) => write!(f, "cannot read the partition table: {error}"),
            Self::NoPartitionTable => write!(f, "no partition table"),
        }
    }
}

impl core::error::Error for ScanError {}

/// The result of [`scan`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct PartitionScan {
    pub partitions: Vec<FoundPartition>,
    pub problems: Vec<PartitionProblem>,
}

/// Reads the partition tables of `block`: the MBR, and the extended boot
/// records of each extended partition.
///
/// Offsets in the MBR are absolute. In an extended boot record, the offset of a
/// partition is from the sector of the record, and the offset of the next record
/// is from the start of the extended partition.
pub fn scan(block: &Block) -> Result<PartitionScan, ScanError> {
    let mut buf = [0; BLOCK_SECTOR_SIZE];
    block.read(0, &mut buf).map_err(ScanError::Read)?;
    let mbr = PartitionTable::parse(&buf)
        .filter(PartitionTable::has_valid_boot_bytes)
        .ok_or(ScanError::NoPartitionTable)?;

    let mut result = PartitionScan::default();
    let mut tables_read = 1;
    let mut next_logical = FIRST_LOGICAL;
    for (number, entry) in (1..).zip(&mbr.entries) {
        if entry.is_empty() {
            continue;
        }
        if entry.is_extended() {
            scan_extended(
                block,
                entry.offset,
                &mut tables_read,
                &mut next_logical,
                &mut result,
            );
        } else if entry.partition_type == GPT_PROTECTIVE {
            result.problems.push(PartitionProblem::Gpt);
        } else {
            add_partition(block, number, 0, entry, &mut result);
        }
    }
    Ok(result)
}

/// Reads the extended boot records of the extended partition at
/// `extended_start`.
fn scan_extended(
    block: &Block,
    extended_start: BlockSector,
    tables_read: &mut usize,
    next_logical: &mut u32,
    result: &mut PartitionScan,
) {
    let mut next = Some(u64::from(extended_start));
    while let Some(sector) = next.take() {
        let Some(sector) = BlockSector::try_from(sector)
            .ok()
            .filter(|&sector| sector < block.get_size())
        else {
            result
                .problems
                .push(PartitionProblem::TableOutOfRange { sector });
            return;
        };
        if *tables_read >= MAX_TABLES {
            result.problems.push(PartitionProblem::TooManyTables);
            return;
        }
        *tables_read += 1;

        let mut buf = [0; BLOCK_SECTOR_SIZE];
        if let Err(error) = block.read(sector, &mut buf) {
            result
                .problems
                .push(PartitionProblem::ReadFailed { sector, error });
            return;
        }
        let Some(table) = PartitionTable::parse(&buf) else {
            result
                .problems
                .push(PartitionProblem::BadSignature { sector });
            return;
        };
        for entry in table.entries.iter().filter(|entry| !entry.is_empty()) {
            if entry.is_extended() {
                // A valid record has only one link.
                if next.is_none() {
                    next = Some(u64::from(extended_start) + u64::from(entry.offset));
                }
            } else {
                add_partition(block, *next_logical, sector, entry, result);
                *next_logical += 1;
            }
        }
    }
}

/// Adds partition `number`, of `entry` in the table at `table_sector`, to
/// `result`, or a problem if the partition does not fit on the disk.
fn add_partition(
    block: &Block,
    number: u32,
    table_sector: BlockSector,
    entry: &PartitionTableEntry,
    result: &mut PartitionScan,
) {
    let start = u64::from(table_sector) + u64::from(entry.offset);
    let end = start + u64::from(entry.size);
    match BlockSector::try_from(start) {
        Ok(start) if end <= u64::from(block.get_size()) => {
            result.partitions.push(FoundPartition {
                number,
                partition_type: entry.partition_type,
                start,
                size: entry.size,
            });
        }
        _ => result.problems.push(PartitionProblem::PartitionOutOfRange {
            start,
            size: entry.size,
        }),
    }
}

/// The driver of a partition, which starts at sector `start` of `disk`.
pub struct Partition {
    disk: Arc<Block>,
    start: BlockSector,
}

impl Partition {
    pub fn new(disk: Arc<Block>, start: BlockSector) -> Self {
        Self { disk, start }
    }

    fn disk_sector(&self, sector: BlockSector) -> Result<BlockSector, BlockError> {
        self.start
            .checked_add(sector)
            .ok_or(BlockError::SectorOutOfBounds)
    }
}

impl BlockDevice for Partition {
    fn read(
        &self,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.disk.read(self.disk_sector(sector)?, buf)
    }

    fn write(&self, sector: BlockSector, buf: &[u8; BLOCK_SECTOR_SIZE]) -> Result<(), BlockError> {
        self.disk.write(self.disk_sector(sector)?, buf)
    }

    fn flush(&self) -> Result<(), BlockError> {
        self.disk.flush()
    }
}

pub fn partition_type_name(ty: u8) -> &'static str {
    match ty {
        0x00 => "Empty",
        0x01 => "FAT12",
        0x02 => "XENIX root",
        0x03 => "XENIX usr",
        0x04 => "FAT16 <32M",
        0x05 => "Extended",
        0x06 => "FAT16",
        0x07 => "HPFS/NTFS",
        0x08 => "AIX",
        0x09 => "AIX bootable",
        0x0a => "OS/2 Boot Manager",
        0x0b => "W95 FAT32",
        0x0c => "W95 FAT32 (LBA)",
        0x0e => "W95 FAT16 (LBA)",
        0x0f => "W95 Ext'd (LBA)",
        0x10 => "OPUS",
        0x11 => "Hidden FAT12",
        0x12 => "Compaq diagnostics",
        0x14 => "Hidden FAT16 <32M",
        0x16 => "Hidden FAT16",
        0x17 => "Hidden HPFS/NTFS",
        0x18 => "AST SmartSleep",
        0x1b => "Hidden W95 FAT32",
        0x1c => "Hidden W95 FAT32 (LBA)",
        0x1e => "Hidden W95 FAT16 (LBA)",
        0x20 => "Pintos OS kernel",
        0x21 => "Pintos file system",
        0x22 => "Pintos scratch",
        0x23 => "Pintos swap",
        0x24 => "NEC DOS",
        0x39 => "Plan 9",
        0x3c => "PartitionMagic recovery",
        0x40 => "Venix 80286",
        0x41 => "PPC PReP Boot",
        0x42 => "SFS",
        0x4d => "QNX4.x",
        0x4e => "QNX4.x 2nd part",
        0x4f => "QNX4.x 3rd part",
        0x50 => "OnTrack DM",
        0x51 => "OnTrack DM6 Aux1",
        0x52 => "CP/M",
        0x53 => "OnTrack DM6 Aux3",
        0x54 => "OnTrackDM6",
        0x55 => "EZ-Drive",
        0x56 => "Golden Bow",
        0x5c => "Priam Edisk",
        0x61 | 0xe4 | 0xf1 | 0xf4 => "SpeedStor",
        0x63 => "GNU HURD or SysV",
        0x64 => "Novell Netware 286",
        0x65 => "Novell Netware 386",
        0x70 => "DiskSecure Multi-Boot",
        0x75 => "PC/IX",
        0x80 => "Old Minix",
        0x81 => "Minix / old Linux",
        0x82 => "Linux swap / Solaris",
        0x83 => "Linux",
        0x84 => "OS/2 hidden C: drive",
        0x85 => "Linux extended",
        0x86 | 0x87 => "NTFS volume set",
        0x88 => "Linux plaintext",
        0x8e => "Linux LVM",
        0x93 => "Amoeba",
        0x94 => "Amoeba BBT",
        0x9f => "BSD/OS",
        0xa0 => "IBM Thinkpad hibernation",
        0xa5 => "FreeBSD",
        0xa6 => "OpenBSD",
        0xa7 => "NeXTSTEP",
        0xa8 => "Darwin UFS",
        0xa9 => "NetBSD",
        0xab => "Darwin boot",
        0xb7 => "BSDI fs",
        0xb8 => "BSDI swap",
        0xbb => "Boot Wizard hidden",
        0xbe => "Solaris boot",
        0xbf => "Solaris",
        0xc1 => "DRDOS/sec (FAT-12)",
        0xc4 => "DRDOS/sec (FAT-16 < 32M)",
        0xc6 => "DRDOS/sec (FAT-16)",
        0xc7 => "Syrinx",
        0xda => "Non-FS data",
        0xdb => "CP/M / CTOS / ...",
        0xde => "Dell Utility",
        0xdf => "BootIt",
        0xe1 => "DOS access",
        0xe3 => "DOS R/O",
        0xeb => "BeOS fs",
        0xee => "EFI GPT",
        0xef => "EFI (FAT-12/16/32)",
        0xf0 => "Linux/PA-RISC boot",
        0xf2 => "DOS secondary",
        0xfd => "Linux raid autodetect",
        0xfe => "LANstep",
        0xff => "BBT",
        _ => "Unknown",
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::block::block_core::test::{block_from_driver, block_from_file};
    use alloc::boxed::Box;
    use std::io::Cursor;

    /// A disk image.
    pub(crate) struct Image(pub Vec<u8>);

    impl Image {
        pub(crate) fn new(sectors: usize) -> Self {
            Self(vec![0; sectors * BLOCK_SECTOR_SIZE])
        }

        /// Writes a partition table with `entries` (type, offset, size).
        pub(crate) fn table(mut self, sector: usize, entries: &[(u8, u32, u32)]) -> Self {
            let base = sector * BLOCK_SECTOR_SIZE;
            for (i, &(partition_type, offset, size)) in entries.iter().enumerate() {
                let entry = PartitionTableEntry {
                    partition_type,
                    offset,
                    size,
                    ..PartitionTableEntry::default()
                };
                let start = base + ENTRIES_OFFSET + i * ENTRY_SIZE;
                self.0[start..start + ENTRY_SIZE].copy_from_slice(&entry.serialize());
            }
            self.0[base + 510..base + 512].copy_from_slice(&SIGNATURE.to_le_bytes());
            self
        }

        pub(crate) fn block(self) -> Block {
            block_from_file(Cursor::new(self.0))
        }
    }

    fn found(number: u32, partition_type: u8, start: u32, size: u32) -> FoundPartition {
        FoundPartition {
            number,
            partition_type,
            start,
            size,
        }
    }

    #[test]
    fn primary_partitions() {
        let block = Image::new(100)
            .table(0, &[(0x21, 1, 49), (0, 0, 0), (0x83, 50, 50)])
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(
            scan.partitions,
            [found(1, 0x21, 1, 49), found(3, 0x83, 50, 50)]
        );
        assert!(scan.problems.is_empty());
        assert_eq!(scan.partitions[0].block_type(), BlockType::FileSystem);
    }

    #[test]
    fn logical_partitions_in_an_extended_partition() {
        // The record at 10 has a partition at 10 + 1 and a link to the record at
        // 10 + 40, which has a partition at 50 + 2.
        let block = Image::new(100)
            .table(0, &[(0x83, 1, 9), (0x05, 10, 90)])
            .table(10, &[(0x83, 1, 20), (0x05, 40, 50)])
            .table(50, &[(0x82, 2, 30)])
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(
            scan.partitions,
            [
                found(1, 0x83, 1, 9),
                found(5, 0x83, 11, 20),
                found(6, 0x82, 52, 30)
            ]
        );
        assert!(scan.problems.is_empty());
    }

    #[test]
    fn a_disk_without_a_partition_table() {
        let block = Image::new(10).block();
        assert_eq!(scan(&block), Err(ScanError::NoPartitionTable));
    }

    #[test]
    fn a_boot_sector_is_not_a_partition_table() {
        for (boot_byte, valid) in [(0, true), (0x80, true), (b'k', false)] {
            let mut image = Image::new(10).table(0, &[(0x83, 1, 9)]);
            image.0[ENTRIES_OFFSET + ENTRY_SIZE] = boot_byte;
            assert_eq!(scan(&image.block()).is_ok(), valid);
        }
    }

    #[test]
    fn the_protective_entry_of_a_gpt_is_skipped() {
        let block = Image::new(100)
            .table(0, &[(GPT_PROTECTIVE, 1, 99), (0x83, 40, 10)])
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(scan.partitions, [found(2, 0x83, 40, 10)]);
        assert_eq!(scan.problems, [PartitionProblem::Gpt]);
    }

    #[test]
    fn an_empty_disk_cannot_be_scanned() {
        let block = Image::new(0).block();
        assert_eq!(
            scan(&block),
            Err(ScanError::Read(BlockError::SectorOutOfBounds))
        );
    }

    #[test]
    fn partitions_past_the_end_are_skipped() {
        let block = Image::new(100)
            .table(
                0,
                &[
                    (0x83, 50, 51),
                    (0x83, 100, 1),
                    (0x83, u32::MAX, u32::MAX),
                    (0x83, 1, 9),
                ],
            )
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(scan.partitions, [found(4, 0x83, 1, 9)]);
        assert_eq!(
            scan.problems,
            [
                PartitionProblem::PartitionOutOfRange {
                    start: 50,
                    size: 51
                },
                PartitionProblem::PartitionOutOfRange {
                    start: 100,
                    size: 1
                },
                PartitionProblem::PartitionOutOfRange {
                    start: u64::from(u32::MAX),
                    size: u32::MAX
                },
            ]
        );
    }

    #[test]
    fn logical_partition_offsets_do_not_overflow() {
        // The partition starts at 10 + `u32::MAX`.
        let block = Image::new(20)
            .table(0, &[(0x05, 10, 10)])
            .table(10, &[(0x83, u32::MAX, 1)])
            .block();
        let scan = scan(&block).unwrap();
        assert!(scan.partitions.is_empty());
        assert_eq!(
            scan.problems,
            [PartitionProblem::PartitionOutOfRange {
                start: 10 + u64::from(u32::MAX),
                size: 1
            }]
        );
    }

    #[test]
    fn an_extended_partition_past_the_end() {
        let block = Image::new(20).table(0, &[(0x0F, 30, 10)]).block();
        let scan = scan(&block).unwrap();
        assert_eq!(
            scan.problems,
            [PartitionProblem::TableOutOfRange { sector: 30 }]
        );
    }

    #[test]
    fn an_extended_record_without_a_signature() {
        let block = Image::new(20)
            .table(0, &[(0x83, 1, 4), (0x05, 10, 10)])
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(scan.partitions, [found(1, 0x83, 1, 4)]);
        assert_eq!(
            scan.problems,
            [PartitionProblem::BadSignature { sector: 10 }]
        );
    }

    #[test]
    fn an_extended_record_that_links_to_itself() {
        let block = Image::new(20)
            .table(0, &[(0x05, 10, 10)])
            .table(10, &[(0x83, 1, 1), (0x05, 0, 10)])
            .block();
        let scan = scan(&block).unwrap();
        assert_eq!(scan.problems, [PartitionProblem::TooManyTables]);
        assert_eq!(scan.partitions.len(), MAX_TABLES - 1);
    }

    #[test]
    fn entries_round_trip() {
        let entry = PartitionTableEntry::new(0x82, 2048, 4096).unwrap();
        assert_eq!(PartitionTableEntry::parse(&entry.serialize()), entry);
        assert_eq!(PartitionTableEntry::new(0x82, u32::MAX, 2), None);
        assert_eq!(PartitionTableEntry::new(0x82, 1, 0), None);
    }

    #[test]
    fn a_table_keeps_the_rest_of_its_sector() {
        let mut image = Image::new(1).table(0, &[(0x83, 1, 1)]);
        image.0[0] = 0xEB; // Boot code.
        let sector: &[u8; BLOCK_SECTOR_SIZE] = image.0[..].try_into().unwrap();
        let table = PartitionTable::parse(sector).unwrap();
        assert_eq!(&table.serialize(), sector);
    }

    #[test]
    fn a_partition_flushes_its_disk() {
        struct NoFlush;
        impl BlockDevice for NoFlush {
            fn read(&self, _: BlockSector, _: &mut [u8; 512]) -> Result<(), BlockError> {
                unreachable!()
            }
            fn write(&self, _: BlockSector, _: &[u8; 512]) -> Result<(), BlockError> {
                unreachable!()
            }
            fn flush(&self) -> Result<(), BlockError> {
                Err(BlockError::WriteError)
            }
        }
        let disk = Arc::new(block_from_driver(Box::new(NoFlush), 4));
        assert_eq!(Partition::new(disk, 2).flush(), Err(BlockError::WriteError));
    }

    #[test]
    fn a_partition_reads_the_disk_from_its_start() {
        let mut image = Image::new(4);
        image.0[3 * BLOCK_SECTOR_SIZE] = 42;
        let partition = Partition::new(Arc::new(image.block()), 2);
        let mut buf = [0; BLOCK_SECTOR_SIZE];
        partition.read(1, &mut buf).unwrap();
        assert_eq!(buf[0], 42);
        assert_eq!(
            partition.read(2, &mut buf),
            Err(BlockError::SectorOutOfBounds)
        );
    }
}
