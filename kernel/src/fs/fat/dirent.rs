//! FAT directories.

use crate::block::block_core::BLOCK_SECTOR_SIZE;
use crate::fs::fat::{FatFS, error};
use crate::vfs::{FileInfo, INodeNum, INodeType, Result};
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
    _reserved: u8,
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
    ord: u8,
    name1: [u8; 10],
    attr: u8,
    _unused1: u8,
    _chksum: u8,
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

pub struct DirEntry {
    /// The offset of the name in the names that [`read_directory`] returns.
    pub name: usize,
    /// `info.inode` is the first cluster, or 0 for an empty file.
    pub info: FileInfo,
    /// The sector of the entry times 16, plus its index in the sector.
    pub position: u64,
}

struct Directory {
    entries: Vec<DirEntry>,
    /// The names in UTF-8, each with a NUL byte.
    names: Vec<u8>,
    /// The long name read so far, in reverse.
    long_name: Vec<u16>,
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
        } else if attr == ATTR_LONG_NAME {
            let entry: &FatDirEntryLongName =
                FatDirEntryLongName::ref_from_bytes(bytes).expect("directory entry is 32 bytes");
            for c in entry.name3.chunks(2).rev() {
                self.long_name.push(u16::from_le_bytes([c[0], c[1]]));
            }
            for c in entry.name2.chunks(2).rev() {
                self.long_name.push(u16::from_le_bytes([c[0], c[1]]));
            }
            for c in entry.name1.chunks(2).rev() {
                self.long_name.push(u16::from_le_bytes([c[0], c[1]]));
            }
        } else if (attr & ATTR_VOLUME_ID) != 0 {
            // The volume label is not a file.
        } else {
            let name = self.names.len();
            if !self.long_name.is_empty() {
                self.long_name.reverse();
                // A UTF-16 unit takes at most 3 bytes in UTF-8.
                self.names.resize(name + self.long_name.len() * 3, 0);
                let mut name_len = 0;
                for c in char::decode_utf16(self.long_name.iter().copied()) {
                    let Ok(c) = c else {
                        return error!("file name contains bad UTF-16.");
                    };
                    name_len += c.encode_utf8(&mut self.names[name + name_len..]).len();
                }
                self.names.truncate(name + name_len);
                self.long_name.clear();
            } else {
                fn read_short_name_part(name: &mut Vec<u8>, mut part: &[u8]) -> Result<()> {
                    // The parts are padded with spaces.
                    while part.last().is_some_and(|&c| c == b' ') {
                        part = &part[..part.len() - 1];
                    }
                    for c in part.iter().copied() {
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
                        let mut utf8 = [0; 4];
                        let n = c.encode_utf8(&mut utf8[..]).len();
                        name.extend_from_slice(&utf8[..n]);
                    }
                    Ok(())
                }
                // The kernel resolves `.` and `..` itself.
                if &entry.name == b".          " || &entry.name == b"..         " {
                    return Ok(ControlFlow::Continue(()));
                }
                if &entry.name == b"           " {
                    return error!("empty file name");
                }
                read_short_name_part(&mut self.names, &entry.name[..8])?;
                if &entry.name[8..] != b"   " {
                    self.names.push(b'.');
                    read_short_name_part(&mut self.names, &entry.name[8..])?;
                }
            }
            let r#type = if (attr & ATTR_DIRECTORY) != 0 {
                INodeType::Directory
            } else {
                INodeType::File
            };
            let size: u64 = entry.file_size.into();
            let cluster =
                u32::from(entry.first_cluster_lo) | u32::from(entry.first_cluster_hi) << 16;
            let info = FileInfo {
                r#type,
                inode: cluster,
                size,
                nlink: 1,
            };
            self.names.push(0);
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
            entries: vec![],
            names: vec![],
            long_name: vec![],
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
    let Directory { names, entries, .. } = dir;
    let Ok(names) = String::from_utf8(names) else {
        return error!("bad Unicode in file name");
    };
    Ok((entries, names))
}
