//! FAT directories.

use crate::block::block_core::BLOCK_SECTOR_SIZE;
use crate::fs::fat::{FatFS, FatType, error};
use crate::vfs::{FileInfo, INodeNum, INodeType, Result, check_name};
use alloc::{string::String, vec, vec::Vec};
use core::ops::ControlFlow;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

/// A directory entry on the disk.
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct FatDirEntry {
    name: [u8; 11],
    attr: u8,
    /// Which parts of the name are in lower case (`CASE_LOWER_*`).
    case: u8,
    creation_time_tenth: u8,
    creation_time: U16,
    creation_date: U16,
    access_date: U16,
    first_cluster_hi: U16,
    write_time: U16,
    write_date: U16,
    first_cluster_lo: U16,
    file_size: U32,
}

/// A directory entry that holds 13 UTF-16 units of a long name. These entries
/// come before the [`FatDirEntry`] of the file, with the last part first.
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct FatDirEntryLongName {
    /// The number of the part, from 1. The last part also has `LAST_LONG_NAME`.
    ord: u8,
    name1: [u8; 10],
    attr: u8,
    _unused1: u8,
    checksum: u8,
    name2: [u8; 12],
    _unused2: [u8; 2],
    name3: [u8; 4],
}

const ATTR_READ_ONLY: u8 = 0x01;
const ATTR_HIDDEN: u8 = 0x02;
const ATTR_SYSTEM: u8 = 0x04;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const _ATTR_ARCHIVE: u8 = 0x20;
const ATTR_LONG_NAME: u8 = ATTR_READ_ONLY | ATTR_HIDDEN | ATTR_SYSTEM | ATTR_VOLUME_ID;

/// The base name or the extension of a short name is in lower case.
const CASE_LOWER_BASE: u8 = 0x08;
const CASE_LOWER_EXTENSION: u8 = 0x10;

/// Marks the last part of a long name, which comes first on the disk.
const LAST_LONG_NAME: u8 = 0x40;
/// The most parts of a long name.
const LONG_NAME_PARTS: u8 = 20;

/// The parts of a long name that were read so far.
#[derive(Default)]
struct LongName {
    /// The UTF-16 units, in reverse.
    units: Vec<u16>,
    /// The number of parts that must still come. 0 without a long name.
    missing: u8,
    /// The checksum of the short name, which each part holds.
    checksum: u8,
}

impl LongName {
    /// Adds a part. One that doesn't continue the name drops it.
    fn add(&mut self, entry: &FatDirEntryLongName) {
        let number = entry.ord & !LAST_LONG_NAME;
        if entry.ord & LAST_LONG_NAME != 0 && (1..=LONG_NAME_PARTS).contains(&number) {
            self.units.clear();
            self.checksum = entry.checksum;
        } else if number == 0 || number != self.missing || entry.checksum != self.checksum {
            *self = Self::default();
            return;
        }
        self.missing = number - 1;
        for part in [&entry.name3[..], &entry.name2, &entry.name1] {
            let units = part.as_chunks::<2>().0.iter().rev();
            self.units
                .extend(units.map(|&unit| u16::from_le_bytes(unit)));
        }
    }

    /// Takes the name for the entry with the short name `short_name`. `None` if
    /// the entry has no valid long name.
    fn take(&mut self, short_name: &[u8; 11]) -> Option<String> {
        let Self {
            mut units,
            missing,
            checksum,
        } = core::mem::take(self);
        if units.is_empty() || missing != 0 || checksum != short_name_checksum(short_name) {
            return None;
        }
        units.reverse();
        // A NUL ends a name that doesn't fill its last part.
        let end = units.iter().position(|&unit| unit == 0);
        let name = String::from_utf16(&units[..end.unwrap_or(units.len())]).ok()?;
        check_name(&name).is_ok().then_some(name)
    }
}

/// The checksum of a short name in the parts of its long name.
fn short_name_checksum(name: &[u8; 11]) -> u8 {
    name.iter()
        .fold(0u8, |sum, &c| sum.rotate_right(1).wrapping_add(c))
}

/// Appends the base name or the extension `part` of a short name to `name`.
fn read_short_name_part(name: &mut String, part: &[u8], lowercase: bool) -> Result<()> {
    // The parts are padded with spaces.
    for &c in part.trim_ascii_end() {
        let c = match c {
            // 5 stands for 0xE5, which marks a free entry.
            5 => char::from(0xE5u8),
            b'a'..=b'z'
            | 0..=4
            | 6..=0x20
            | 0x22
            | 0x2A
            | 0x2B
            | 0x2C
            | 0x2E
            | 0x2F
            | 0x3A
            | 0x3B
            | 0x3C
            | 0x3D
            | 0x3E
            | 0x3F
            | 0x5B
            | 0x5C
            | 0x5D
            | 0x7C => {
                return error!("invalid character in FAT short name");
            }
            // TODO: Use the OEM character set for x >= 128.
            x => char::from(x),
        };
        name.push(if lowercase { c.to_ascii_lowercase() } else { c });
    }
    Ok(())
}

pub struct DirEntry {
    /// The offset of the name in the names that [`read_directory`] returns.
    pub name: usize,
    /// `info.inode` is the first cluster, or 0 for an empty file.
    pub info: FileInfo,
    /// The sector of the entry times 16, plus its index in the sector.
    pub position: u64,
}

struct Directory {
    fat_type: FatType,
    entries: Vec<DirEntry>,
    /// The names, each with a NUL byte.
    names: String,
    long_name: LongName,
}

impl Directory {
    /// Adds the entry in `bytes`. Breaks at the end of the directory.
    fn read_one_entry(&mut self, bytes: &[u8], position: u64) -> Result<ControlFlow<()>> {
        let entry: &FatDirEntry =
            FatDirEntry::ref_from_bytes(bytes).expect("directory entry is 32 bytes");
        let attr = entry.attr;
        if bytes[0] == 0 {
            // This entry and all entries after it are free.
            return Ok(ControlFlow::Break(()));
        } else if bytes[0] == 0xE5 {
            // Only this entry is free.
            self.long_name = LongName::default();
        } else if attr == ATTR_LONG_NAME {
            self.long_name.add(
                FatDirEntryLongName::ref_from_bytes(bytes).expect("directory entry is 32 bytes"),
            );
        } else if (attr & ATTR_VOLUME_ID) != 0 {
            // The volume label is not a file.
            self.long_name = LongName::default();
        } else {
            let long_name = self.long_name.take(&entry.name);
            // The kernel resolves `.` and `..` itself.
            if &entry.name == b".          " || &entry.name == b"..         " {
                return Ok(ControlFlow::Continue(()));
            }
            let name = self.names.len();
            if let Some(long_name) = long_name {
                self.names.push_str(&long_name);
            } else {
                let (base, extension) = entry.name.split_at(8);
                if &entry.name == b"           " {
                    return error!("empty file name");
                }
                read_short_name_part(&mut self.names, base, entry.case & CASE_LOWER_BASE != 0)?;
                if extension != b"   " {
                    self.names.push('.');
                    let lowercase = entry.case & CASE_LOWER_EXTENSION != 0;
                    read_short_name_part(&mut self.names, extension, lowercase)?;
                }
            }
            let r#type = if (attr & ATTR_DIRECTORY) != 0 {
                INodeType::Directory
            } else {
                INodeType::File
            };
            let size: u64 = entry.file_size.into();
            let cluster_hi = match self.fat_type {
                FatType::Fat32 => u32::from(entry.first_cluster_hi),
                // Other systems keep other data in the field.
                FatType::Fat16 => 0,
            };
            let cluster = u32::from(entry.first_cluster_lo) | cluster_hi << 16;
            let info = FileInfo {
                r#type,
                inode: cluster,
                size,
                nlink: 1,
            };
            self.names.push('\0');
            self.entries.push(DirEntry {
                name,
                info,
                position,
            })
        }
        Ok(ControlFlow::Continue(()))
    }
    /// Adds the entries in a disk sector. Breaks at the end of the directory.
    fn read_from_disk_sector(&mut self, fs: &mut FatFS, sector: u32) -> Result<ControlFlow<()>> {
        let mut data = [0; BLOCK_SECTOR_SIZE];
        fs.block.read(sector, &mut data)?;
        for i in 0..BLOCK_SECTOR_SIZE / 32 {
            let position = u64::from(sector) * 16 + i as u64;
            if self
                .read_one_entry(&data[32 * i..32 * (i + 1)], position)?
                .is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
        }
        Ok(ControlFlow::Continue(()))
    }
    fn read(fs: &mut FatFS, inode: INodeNum) -> Result<Self> {
        let mut dir = Directory {
            fat_type: fs.fat.r#type(),
            entries: vec![],
            names: String::new(),
            long_name: LongName::default(),
        };
        if inode == 0 {
            // The FAT-16 root directory has its own disk region.
            for disk_sector in fs.fat16_root_disk_sectors() {
                if dir.read_from_disk_sector(fs, disk_sector)?.is_break() {
                    break;
                }
            }
        } else {
            let clusters = fs.info(inode)?.clusters.clone();
            'clusters: for cluster in clusters {
                for disk_sector in fs.disk_sectors_in_cluster(cluster) {
                    if dir.read_from_disk_sector(fs, disk_sector)?.is_break() {
                        break 'clusters;
                    }
                }
            }
        }
        Ok(dir)
    }
}

/// Reads the directory `inode`, and returns its entries and their names.
pub fn read_directory(fs: &mut FatFS, inode: INodeNum) -> Result<(Vec<DirEntry>, String)> {
    let dir = Directory::read(fs, inode)?;
    Ok((dir.entries, dir.names))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHORT: &[u8; 11] = b"LONGNA~1TXT";

    fn directory(fat_type: FatType) -> Directory {
        Directory {
            fat_type,
            entries: vec![],
            names: String::new(),
            long_name: LongName::default(),
        }
    }

    /// An entry of a file that starts at cluster 0x5_0003.
    fn file(name: &[u8; 11], case: u8) -> [u8; 32] {
        let mut entry = [0; 32];
        entry[..11].copy_from_slice(name);
        entry[12] = case;
        entry[20] = 5;
        entry[26] = 3;
        entry
    }

    /// The entries of the long name `name` for the short name `short_name`.
    fn long_name(name: &str, short_name: &[u8; 11]) -> Vec<[u8; 32]> {
        let mut units: Vec<u16> = name.encode_utf16().collect();
        if !units.len().is_multiple_of(13) {
            units.push(0);
            units.resize(units.len().next_multiple_of(13), 0xFFFF);
        }
        let count = units.len() / 13;
        let mut entries = vec![];
        for (part, number) in units.chunks(13).zip(1u8..) {
            let bytes: Vec<u8> = part.iter().flat_map(|unit| unit.to_le_bytes()).collect();
            let mut entry = [0; 32];
            entry[0] = number;
            if usize::from(number) == count {
                entry[0] |= LAST_LONG_NAME;
            }
            entry[1..11].copy_from_slice(&bytes[..10]);
            entry[11] = ATTR_LONG_NAME;
            entry[13] = short_name_checksum(short_name);
            entry[14..26].copy_from_slice(&bytes[10..22]);
            entry[28..].copy_from_slice(&bytes[22..]);
            entries.insert(0, entry);
        }
        entries
    }

    fn names(entries: &[[u8; 32]]) -> Vec<String> {
        let mut dir = directory(FatType::Fat32);
        for entry in entries {
            assert!(dir.read_one_entry(entry, 0).unwrap().is_continue());
        }
        dir.names.split_terminator('\0').map(String::from).collect()
    }

    #[test]
    fn long_names() {
        let two_parts = "a long name.txt";
        let full_part = "thirteen.char";
        for name in [two_parts, full_part, "\u{1F980} crab"] {
            let mut entries = long_name(name, SHORT);
            entries.push(file(SHORT, 0));
            assert_eq!(names(&entries), [name]);
        }
    }

    #[test]
    fn a_bad_long_name_gives_the_short_name() {
        let good = long_name("a long name.txt", SHORT);
        let [last, first] = good[..] else {
            panic!("the name has two parts");
        };
        let mut bad_utf16 = first;
        bad_utf16[1..3].copy_from_slice(&0xD800u16.to_le_bytes());
        let mut deleted = last;
        deleted[0] = 0xE5;
        for entries in [
            vec![last],
            vec![first],
            vec![first, last],
            vec![last, first, first],
            vec![last, deleted, first],
            vec![last, bad_utf16],
            long_name("a/b", SHORT),
            long_name("..", SHORT),
            // The name of another file.
            long_name("a long name.txt", b"OTHER   TXT"),
        ] {
            let mut entries = entries;
            entries.push(file(SHORT, 0));
            assert_eq!(names(&entries), ["LONGNA~1.TXT"]);
        }
        // The long name of a deleted file doesn't go to the next file.
        let mut free = file(SHORT, 0);
        free[0] = 0xE5;
        assert_eq!(
            names(&[last, first, free, file(SHORT, 0)]),
            ["LONGNA~1.TXT"]
        );
    }

    #[test]
    fn short_names_in_lower_case() {
        for (case, name) in [
            (0, "README.TXT"),
            (CASE_LOWER_BASE, "readme.TXT"),
            (CASE_LOWER_EXTENSION, "README.txt"),
            (CASE_LOWER_BASE | CASE_LOWER_EXTENSION, "readme.txt"),
        ] {
            assert_eq!(names(&[file(b"README  TXT", case)]), [name]);
        }
    }

    #[test]
    fn fat16_has_no_high_cluster_word() {
        for (fat_type, cluster) in [(FatType::Fat16, 3), (FatType::Fat32, 0x5_0003)] {
            let mut dir = directory(fat_type);
            assert!(
                dir.read_one_entry(&file(SHORT, 0), 0)
                    .unwrap()
                    .is_continue()
            );
            assert_eq!(dir.entries[0].info.inode, cluster);
        }
    }
}
