//! The FAT-16 and FAT-32 file systems, read only.

mod dirent;
#[expect(
    clippy::module_inception,
    reason = "fat::fat holds the file allocation table"
)]
mod fat;
use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
use crate::vfs::{
    DirEntries, Error, FileInfo, INodeNum, INodeType, Path, RawDirEntry, Result, SimpleFileSystem,
};
use alloc::sync::Arc;
use alloc::{collections::BTreeMap, string::String, vec, vec::Vec};
use core::cmp::min;
use core::ops::Range;
use fat::Fat;
use zerocopy::little_endian::{U16, U32};
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

/// `BLOCK_SECTOR_SIZE` (512) as a `u32`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "512 fits in a u32, and try_from is not const"
)]
const BLOCK_SECTOR_SIZE_U32: u32 = BLOCK_SECTOR_SIZE as u32;

/// The most clusters of a FAT-32 volume. The cluster numbers from 0xFFF_FFF7 on
/// have a special meaning.
const FAT32_MAX_CLUSTERS: u64 = 0xFFF_FFF5;

#[derive(Debug)]
struct FatFileInfo {
    vfs: FileInfo,
    clusters: Vec<u32>,
}

/// An `Err` with [`Error::Corrupt`].
macro_rules! error {
    ($what:literal) => {
        Err(crate::vfs::Error::Corrupt($what))
    };
}
pub(super) use error;

/// An `Err` with [`Error::BadFileSystem`].
macro_rules! bad_file_system {
    ($what:literal) => {
        Err(Error::BadFileSystem($what))
    };
}

/// A FAT-16 or FAT-32 file system.
///
/// The inode of a file or directory is its first cluster. The FAT-16 root
/// directory has inode 0.
pub struct FatFS {
    block: Arc<Block>,
    root_inode: INodeNum,
    /// The disk sectors of the root directory (FAT-16 only).
    fat16_root_disk_sectors: Range<u32>,
    /// Disk sectors have [`BLOCK_SECTOR_SIZE`] bytes; FAT sectors can be larger.
    disk_sectors_per_cluster: u32,
    /// The first disk sector of cluster 2, the first one.
    first_cluster_disk_sector: u32,
    fat: Fat,
    /// The end of the clusters, which start at 2.
    cluster_end: u32,
    /// The files whose directory entries were read.
    file_info: BTreeMap<INodeNum, FatFileInfo>,
    /// The inodes of the empty files, by the position of their directory entry.
    /// An empty file has no cluster, so its inode is above all clusters.
    empty_file_inodes: BTreeMap<u64, INodeNum>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FatType {
    Fat16,
    Fat32,
}

/// The start of the first sector, which FAT-16 and FAT-32 share (the BIOS
/// parameter block).
#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct FatBaseHeader {
    jmp_boot: [u8; 3],
    oem_name: [u8; 8],
    bytes_per_sector: U16,
    sectors_per_cluster: u8,
    reserved_sector_count: U16,
    num_fats: u8,
    fat16_root_ent_count: U16,
    total_sectors16: U16,
    media: u8,
    fat16_fat_size: U16,
    sectors_per_track: U16,
    num_heads: U16,
    hidden_sectors: U32,
    total_sectors32: U32,
}

impl FatBaseHeader {
    fn bytes_per_sector(&self) -> u32 {
        self.bytes_per_sector.into()
    }
    fn reserved_sector_count(&self) -> u32 {
        self.reserved_sector_count.into()
    }
    fn total_sectors(&self) -> u32 {
        let total_sectors16: u16 = self.total_sectors16.into();
        if total_sectors16 == 0 {
            self.total_sectors32.into()
        } else {
            total_sectors16.into()
        }
    }
    fn fat16_root_ent_count(&self) -> u32 {
        self.fat16_root_ent_count.into()
    }
    fn check_integrity(&self) -> Result<()> {
        if !matches!(self.bytes_per_sector(), 512 | 1024 | 2048 | 4096) {
            return bad_file_system!("invalid number of bytes per sector");
        }
        if !self.sectors_per_cluster.is_power_of_two() {
            return bad_file_system!("number of sectors per cluster is not a power of two");
        }
        if self.num_fats == 0 {
            return bad_file_system!("must have at least one FAT");
        }
        if self.reserved_sector_count() == 0 {
            return bad_file_system!("reserved sector count must be nonzero");
        }
        if !(self.fat16_root_ent_count() * 32).is_multiple_of(self.bytes_per_sector()) {
            return bad_file_system!("root entry count * 32B must be an integer number of sectors");
        }
        Ok(())
    }
}

#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct Fat16Header {
    base: FatBaseHeader,
    drive_num: u8,
    _reserved: u8,
    boot_signature: u8,
    volume_id: U32,
    volume_label: [u8; 11],
    fs_type: [u8; 8],
    _unused: [u8; 448],
    signature_word: [u8; 2],
}

#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct Fat32Header {
    base: FatBaseHeader,
    fat_size: U32,
    ext_flags: U16,
    fs_version: U16,
    root_cluster: U32,
    fs_info: U16,
    bk_boot_sector: U16,
    _reserved: [u8; 12],
    drive_num: u8,
    _reserved1: u8,
    boot_signature: u8,
    volume_id: U32,
    volume_label: [u8; 11],
    fs_type: [u8; 8],
    _unused: [u8; 420],
    signature_word: [u8; 2],
}

impl Fat32Header {
    fn fat_size(&self) -> u32 {
        self.fat_size.into()
    }
    /// The index of a FAT that is up to date.
    fn active_fat_index(&self) -> u32 {
        let ext_flags = u32::from(self.ext_flags);
        if ext_flags & (1 << 7) != 0 {
            // Only this FAT is active.
            ext_flags & 0xf
        } else {
            // All FATs are the same.
            0
        }
    }
    fn verify_integrity(&self) -> Result<()> {
        let bk_boot_sector: u16 = self.bk_boot_sector.into();
        if bk_boot_sector != 0 && bk_boot_sector != 6 {
            return bad_file_system!("invalid value of BkBootSec");
        }
        Ok(())
    }
}

/// Where the parts of the file system are, in disk sectors. All of it is inside
/// the volume, which has fewer than 2^32 sectors.
#[derive(Debug, PartialEq, Eq)]
struct Geometry {
    fat_type: FatType,
    /// The end of the clusters, which start at 2.
    cluster_end: u32,
    /// The part of the active FAT that has the entries of the clusters.
    fat: Range<u32>,
    /// The FAT-16 root directory. Empty for FAT-32.
    fat16_root: Range<u32>,
    /// The first sector of cluster 2.
    first_cluster: u32,
    sectors_per_cluster: u32,
}

impl Geometry {
    /// Computes the geometry from the first sector of a device with
    /// `device_sectors` sectors. Returns [`Error::BadFileSystem`] for values that
    /// can't be right.
    fn new(first_sector: &[u8; BLOCK_SECTOR_SIZE], device_sectors: u32) -> Result<Self> {
        let fat16_header: &Fat16Header = Fat16Header::ref_from_bytes(first_sector)
            .expect("Fat16Header type should be 512 bytes");
        // The signature is at the same place in FAT-16 and FAT-32.
        if fat16_header.signature_word != [0x55, 0xAA] {
            return bad_file_system!("missing FAT signature in first sector");
        }
        let fat32_header: &Fat32Header = Fat32Header::ref_from_bytes(first_sector)
            .expect("Fat32Header type should be 512 bytes");
        let base = &fat16_header.base;
        base.check_integrity()?;

        // These are in FAT sectors. With `u64`, nothing below can overflow.
        let bytes_per_sector = u64::from(base.bytes_per_sector());
        let reserved = u64::from(base.reserved_sector_count());
        let total = u64::from(base.total_sectors());
        let root_dir = u64::from(base.fat16_root_ent_count()) * 32 / bytes_per_sector;
        let fat_count = u64::from(base.num_fats);
        let fat_size = match base.fat16_fat_size.get() {
            0 => u64::from(fat32_header.fat_size()),
            size => u64::from(size),
        };
        let first_root = reserved + fat_count * fat_size;
        let first_cluster = first_root + root_dir;
        let Some(data) = total.checked_sub(first_cluster) else {
            return bad_file_system!("the FATs are larger than the volume");
        };
        let cluster_count = data / u64::from(base.sectors_per_cluster);

        // The FAT specification defines the type by the number of clusters.
        let (fat_type, entry_size, active_fat) = if cluster_count < 4085 {
            return bad_file_system!("FAT-12 is not supported. Try creating a larger volume.");
        } else if cluster_count < 65525 {
            (FatType::Fat16, 2, 0)
        } else if cluster_count <= FAT32_MAX_CLUSTERS {
            fat32_header.verify_integrity()?;
            (
                FatType::Fat32,
                4,
                u64::from(fat32_header.active_fat_index()),
            )
        } else {
            return bad_file_system!("too many clusters");
        };
        if active_fat >= fat_count {
            return bad_file_system!("the active FAT does not exist");
        }
        let cluster_end = cluster_count + 2;
        let fat_bytes = cluster_end * entry_size;
        if fat_bytes > fat_size * bytes_per_sector {
            return bad_file_system!("FAT size is too small");
        }

        let scale = bytes_per_sector / BLOCK_SECTOR_SIZE as u64;
        if first_cluster * scale > u64::from(device_sectors) {
            return bad_file_system!("the FATs are past the end of the device");
        }
        if total * scale > u64::from(u32::MAX) {
            return bad_file_system!("too many sectors");
        }
        let sector =
            |number: u64| u32::try_from(number).expect("the volume has fewer than 2^32 sectors");
        let fat_start = (reserved + active_fat * fat_size) * scale;
        Ok(Self {
            fat_type,
            cluster_end: sector(cluster_end),
            fat: sector(fat_start)
                ..sector(fat_start + fat_bytes.div_ceil(BLOCK_SECTOR_SIZE as u64)),
            fat16_root: sector(first_root * scale)..sector(first_cluster * scale),
            first_cluster: sector(first_cluster * scale),
            sectors_per_cluster: sector(u64::from(base.sectors_per_cluster) * scale),
        })
    }
}

impl FatFS {
    /// Opens the FAT file system on `block`.
    pub fn new(block: Arc<Block>) -> Result<Self> {
        let mut first_sector = [0; BLOCK_SECTOR_SIZE];
        block.read(0, &mut first_sector)?;
        let geometry = Geometry::new(&first_sector, block.get_size())?;
        let fat = Fat::new(
            &block,
            geometry.cluster_end,
            geometry.fat_type,
            geometry.fat,
        )?;
        let (root_inode, root_clusters) = match geometry.fat_type {
            FatType::Fat32 => {
                let header: &Fat32Header = Fat32Header::ref_from_bytes(&first_sector)
                    .expect("Fat32Header type should be 512 bytes");
                let root = header.root_cluster.get();
                if !(2..geometry.cluster_end).contains(&root) {
                    return bad_file_system!("the root directory has an invalid cluster");
                }
                (root, fat.clusters_for_file(root)?)
            }
            // The disk sectors of the root directory, which has no clusters.
            FatType::Fat16 => (0, geometry.fat16_root.clone().collect()),
        };
        let root_info = FatFileInfo {
            vfs: FileInfo {
                inode: root_inode,
                size: 0,
                r#type: INodeType::Directory,
                nlink: 1,
            },
            clusters: root_clusters,
        };
        let mut file_info = BTreeMap::new();
        file_info.insert(root_inode, root_info);
        Ok(Self {
            block,
            fat,
            root_inode,
            file_info,
            empty_file_inodes: BTreeMap::new(),
            disk_sectors_per_cluster: geometry.sectors_per_cluster,
            first_cluster_disk_sector: geometry.first_cluster,
            fat16_root_disk_sectors: geometry.fat16_root,
            cluster_end: geometry.cluster_end,
        })
    }
    fn first_disk_sector_in_cluster(&self, cluster: u32) -> u32 {
        assert!(cluster >= 2);
        self.first_cluster_disk_sector + (cluster - 2) * self.disk_sectors_per_cluster
    }
    pub(super) fn disk_sectors_in_cluster(&self, cluster: u32) -> Range<u32> {
        let first = self.first_disk_sector_in_cluster(cluster);
        first..first + self.disk_sectors_per_cluster
    }
    /// The disk sectors of the FAT-16 root directory.
    pub(super) fn fat16_root_disk_sectors(&self) -> Range<u32> {
        self.fat16_root_disk_sectors.clone()
    }
    /// The information of `inode`, which is known once
    /// [`SimpleFileSystem::readdir`] has read its directory entry.
    fn info(&self, inode: INodeNum) -> Result<&FatFileInfo> {
        self.file_info.get(&inode).ok_or(Error::NotFound)
    }
    /// The inode of the empty file whose directory entry is at `position`.
    fn empty_file_inode(&mut self, position: u64) -> Result<INodeNum> {
        if let Some(&inode) = self.empty_file_inodes.get(&position) {
            return Ok(inode);
        }
        let count = u32::try_from(self.empty_file_inodes.len()).map_err(|_| Error::NoSpace)?;
        let inode = self.cluster_end.checked_add(count).ok_or(Error::NoSpace)?;
        self.empty_file_inodes.insert(position, inode);
        Ok(inode)
    }
    fn cluster_size(&self) -> u32 {
        self.disk_sectors_per_cluster * BLOCK_SECTOR_SIZE_U32
    }
}

impl SimpleFileSystem for FatFS {
    fn root(&self) -> INodeNum {
        self.root_inode
    }
    fn open(&mut self, inode: INodeNum) -> Result<()> {
        self.info(inode).map(|_| ())
    }
    fn create(&mut self, _parent: INodeNum, _name: &Path) -> Result<INodeNum> {
        Err(Error::ReadOnlyFS)
    }
    fn mkdir(&mut self, _parent: INodeNum, _name: &Path) -> Result<INodeNum> {
        Err(Error::ReadOnlyFS)
    }
    fn unlink(&mut self, _parent: INodeNum, _name: &Path) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }
    fn rmdir(&mut self, _parent: INodeNum, _name: &Path) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }
    fn readdir(&mut self, dir: INodeNum) -> Result<DirEntries> {
        if self.info(dir)?.vfs.r#type != INodeType::Directory {
            return Err(Error::NotDirectory);
        }
        let (fat_entries, names) = dirent::read_directory(self, dir)?;
        let mut entries = vec![];
        for entry in &fat_entries {
            let cluster = entry.info.inode;
            if cluster >= self.cluster_end {
                return error!("file starts at invalid cluster");
            }
            let inode = if cluster == 0 {
                self.empty_file_inode(entry.position)?
            } else {
                cluster
            };
            self.file_info.insert(
                inode,
                FatFileInfo {
                    vfs: FileInfo {
                        inode,
                        ..entry.info.clone()
                    },
                    clusters: self.fat.clusters_for_file(cluster)?,
                },
            );
            entries.push(RawDirEntry {
                inode,
                r#type: entry.info.r#type,
                name: entry.name,
            });
        }
        Ok(DirEntries {
            filenames: names,
            entries,
        })
    }
    fn release(&mut self, _inode: INodeNum) {}
    fn read(&mut self, file: INodeNum, offset: u64, mut buf: &mut [u8]) -> Result<usize> {
        let Ok(mut offset) = u32::try_from(offset) else {
            // A FAT file is smaller than 4 GiB, so this is past its end.
            return Ok(0);
        };
        let info = self.info(file)?;
        if info.vfs.r#type != INodeType::File {
            return Err(Error::IsDirectory);
        }
        let file_size =
            u32::try_from(info.vfs.size).map_err(|_| Error::Corrupt("file too large"))?;
        let mut read_count = 0;
        let mut sector_data = [0; BLOCK_SECTOR_SIZE];
        // Each round reads from one sector.
        while !buf.is_empty() && offset < file_size {
            let cluster_index = offset / self.cluster_size();
            let cluster_offset = offset % self.cluster_size();
            let cluster = *info
                .clusters
                .get(cluster_index as usize)
                .ok_or(Error::Corrupt("file size larger than its cluster chain"))?;
            let sector =
                self.first_disk_sector_in_cluster(cluster) + cluster_offset / BLOCK_SECTOR_SIZE_U32;
            let sector_offset = cluster_offset % BLOCK_SECTOR_SIZE_U32;
            self.block.read(sector, &mut sector_data)?;
            let read_size = min(
                u32::try_from(buf.len()).unwrap_or(u32::MAX),
                min(file_size - offset, BLOCK_SECTOR_SIZE_U32 - sector_offset),
            );
            buf[..read_size as usize].copy_from_slice(
                &sector_data[sector_offset as usize..(sector_offset + read_size) as usize],
            );
            buf = &mut buf[read_size as usize..];
            offset += read_size;
            read_count += read_size;
        }
        Ok(read_count as usize)
    }
    fn write(&mut self, _file: INodeNum, _offset: u64, _buf: &[u8]) -> Result<usize> {
        Err(Error::ReadOnlyFS)
    }
    fn stat(&mut self, file: INodeNum) -> Result<FileInfo> {
        Ok(self.info(file)?.vfs.clone())
    }
    fn link(&mut self, _source: INodeNum, _parent: INodeNum, _name: &Path) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }
    fn symlink(&mut self, _link: &Path, _parent: INodeNum, _name: &Path) -> Result<INodeNum> {
        Err(Error::ReadOnlyFS)
    }
    fn readlink(&mut self, _link: INodeNum) -> Result<String> {
        // A FAT file system has no symbolic links.
        Err(Error::NotLink)
    }
    fn truncate(&mut self, _file: INodeNum, _size: u64) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::block::block_core::test::block_from_file;
    use crate::vfs::OwnedDirEntry;
    use std::fs::File;
    use std::io::{Cursor, prelude::*};
    /// Opens a gzipped disk image. Writes to it stay in memory.
    fn open_img_gz(path: &str) -> FatFS {
        let file = File::open(path).unwrap();
        let mut gz_decoder = flate2::read::GzDecoder::new(file);
        let mut buf = vec![];
        gz_decoder.read_to_end(&mut buf).unwrap();
        FatFS::new(Arc::new(block_from_file(Cursor::new(buf)))).unwrap()
    }
    fn test_simple(mut fat: FatFS) {
        let root = fat.root();
        fat.open(root).unwrap();
        let entries: Vec<OwnedDirEntry> = fat.readdir(root).unwrap().to_sorted_vec();
        fn check_entry(entry: &OwnedDirEntry, name: &str, r#type: INodeType) {
            assert_eq!(&entry.name, name);
            assert_eq!(entry.r#type, r#type);
        }
        assert_eq!(entries.len(), 4);
        check_entry(&entries[0], "a", INodeType::File);
        check_entry(&entries[1], "b", INodeType::File);
        check_entry(&entries[2], "c", INodeType::File);
        check_entry(&entries[3], "d", INodeType::Directory);
        let dir_d = entries[3].inode;
        fat.open(dir_d).unwrap();
        let file_a = entries[0].inode;
        fat.open(file_a).unwrap();
        let mut buf = [0; 512];
        let n = fat.read(file_a, 0, &mut buf[..]).unwrap();
        assert_eq!(&buf[..n], b"file a\n");
        fat.release(file_a);
        let dir_d_entries = fat.readdir(dir_d).unwrap().to_sorted_vec();
        assert_eq!(dir_d_entries.len(), 1);
        check_entry(&dir_d_entries[0], "f", INodeType::File);
        let file_f = dir_d_entries[0].inode;
        fat.open(file_f).unwrap();
        let n = fat.read(file_f, 0, &mut buf[..]).unwrap();
        assert_eq!(&buf[..n], b"inner file\n");
        fat.release(file_f);
        fat.release(dir_d);
        fat.release(root);
    }
    #[test]
    fn simple_fat16() {
        let fat = open_img_gz("tests/fat/simple_fat16.img.gz");
        test_simple(fat);
    }
    #[test]
    fn simple_fat32() {
        let fat = open_img_gz("tests/fat/simple_fat32.img.gz");
        test_simple(fat);
    }
    fn read_only_test_vs_host(name: &str, r#type: FatType) {
        let type_string = match r#type {
            FatType::Fat16 => "fat16",
            FatType::Fat32 => "fat32",
        };
        let mut fat = open_img_gz(&format!("tests/fat/{name}_{type_string}.img.gz"));
        crate::vfs::read_only_test::read_only_test(&mut fat, format!("tests/fat/{name}"));
    }
    #[test]
    fn long_names_fat16() {
        read_only_test_vs_host("long_names", FatType::Fat16);
    }
    /// Makes every file in the root directory empty (first cluster 0).
    fn empty_root_files(fat: &mut FatFS, r#type: FatType) {
        let root = fat.root();
        let root_clusters = fat.info(root).unwrap().clusters.clone();
        let sectors: Vec<u32> = match r#type {
            // The "clusters" of the FAT-16 root are its sectors.
            FatType::Fat16 => root_clusters,
            FatType::Fat32 => root_clusters
                .into_iter()
                .flat_map(|c| fat.disk_sectors_in_cluster(c))
                .collect(),
        };
        for sector in sectors {
            let mut data = [0; BLOCK_SECTOR_SIZE];
            fat.block.read(sector, &mut data).unwrap();
            for entry in data.as_chunks_mut::<32>().0 {
                let attr = entry[11];
                // Only the entries of files, not long names, volume labels or
                // directories.
                if entry[0] != 0 && entry[0] != 0xE5 && attr & 0x18 == 0 && attr != 0x0F {
                    entry[20..22].fill(0);
                    entry[26..32].fill(0);
                }
            }
            fat.block.write(sector, &data).unwrap();
        }
    }

    fn empty_files(r#type: FatType) {
        let type_string = match r#type {
            FatType::Fat16 => "fat16",
            FatType::Fat32 => "fat32",
        };
        let mut fat = open_img_gz(&format!("tests/fat/long_names_{type_string}.img.gz"));
        empty_root_files(&mut fat, r#type);
        let root = fat.root();
        fat.open(root).unwrap();
        let entries = fat.readdir(root).unwrap().to_sorted_vec();
        let files: Vec<INodeNum> = entries
            .iter()
            .filter(|e| e.r#type == INodeType::File)
            .map(|e| e.inode)
            .collect();
        assert_eq!(files.len(), 3);
        // Every empty file has its own inode, and none has the root's.
        let mut distinct = files.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 3);
        assert!(!files.contains(&root));
        // The root is unchanged, and a second `readdir` gives the same inodes.
        let root_stat = fat.stat(root).unwrap();
        assert_eq!(
            (root_stat.inode, root_stat.r#type),
            (root, INodeType::Directory)
        );
        let again = fat.readdir(root).unwrap().to_sorted_vec();
        let inodes = |v: &[OwnedDirEntry]| v.iter().map(|e| e.inode).collect::<Vec<_>>();
        assert_eq!(inodes(&again), inodes(&entries));
        for file in files {
            fat.open(file).unwrap();
            let stat = fat.stat(file).unwrap();
            assert_eq!(
                (stat.inode, stat.size, stat.r#type),
                (file, 0, INodeType::File)
            );
            assert_eq!(fat.read(file, 0, &mut [0; 16]).unwrap(), 0);
        }
        // The directory is still readable.
        let dir = entries
            .iter()
            .find(|e| e.r#type == INodeType::Directory)
            .unwrap();
        assert_eq!(fat.readdir(dir.inode).unwrap().to_sorted_vec().len(), 1);
    }
    #[test]
    fn empty_files_fat16() {
        empty_files(FatType::Fat16);
    }
    #[test]
    fn empty_files_fat32() {
        empty_files(FatType::Fat32);
    }
    #[test]
    fn long_names_fat32() {
        read_only_test_vs_host("long_names", FatType::Fat32);
    }

    fn large_file(r#type: FatType) {
        let type_string = match r#type {
            FatType::Fat16 => "fat16",
            FatType::Fat32 => "fat32",
        };
        let mut fat = open_img_gz(&format!("tests/fat/large_file_{type_string}.img.gz"));

        let root = fat.root();
        fat.open(root).unwrap();

        let entries: Vec<OwnedDirEntry> = fat.readdir(root).unwrap().to_sorted_vec();
        let file_large = entries.iter().find(|e| e.name == "large_file.txt").unwrap();

        fat.open(file_large.inode).unwrap();

        let mut buf = vec![0; 128 * 1024];
        let n = fat.read(file_large.inode, 0, &mut buf).unwrap();

        assert!(
            n > 64 * 1024,
            "Expected to read more than 64KB, but read {} bytes",
            n
        );

        fat.release(file_large.inode);
        fat.release(root);
    }
    #[test]
    fn large_file_fat16() {
        large_file(FatType::Fat16);
        read_only_test_vs_host("large_file", FatType::Fat16);
    }
    #[test]
    fn large_file_fat32() {
        large_file(FatType::Fat32);
        read_only_test_vs_host("large_file", FatType::Fat32);
    }

    /// The byte at `offset` in the file that `unaligned_reads` writes.
    fn pattern(offset: usize) -> u8 {
        (offset * 7 + offset / 512 * 3).to_le_bytes()[0]
    }

    /// Checks reads that start and end inside sectors and clusters. The file in
    /// the image holds only zeros, so this writes a pattern to it first.
    fn unaligned_reads(r#type: FatType) {
        let type_string = match r#type {
            FatType::Fat16 => "fat16",
            FatType::Fat32 => "fat32",
        };
        let mut fat = open_img_gz(&format!("tests/fat/large_file_{type_string}.img.gz"));
        let root = fat.root();
        fat.open(root).unwrap();
        let entries = fat.readdir(root).unwrap().to_sorted_vec();
        let file = entries
            .iter()
            .find(|e| e.name == "large_file.txt")
            .unwrap()
            .inode;
        fat.open(file).unwrap();
        assert_eq!(fat.open(file + 1_000_000), Err(Error::NotFound));
        let clusters = fat.info(file).unwrap().clusters.clone();
        let size = usize::try_from(fat.stat(file).unwrap().size).unwrap();
        let mut offset = 0;
        for cluster in clusters {
            for sector in fat.disk_sectors_in_cluster(cluster) {
                let data: Vec<u8> = (offset..offset + BLOCK_SECTOR_SIZE).map(pattern).collect();
                fat.block.write(sector, &data).unwrap();
                offset += BLOCK_SECTOR_SIZE;
            }
        }
        let cluster_size = fat.cluster_size() as usize;
        for (start, len) in [
            (0, 37),
            (37, 1000),
            (500, 30),
            (511, 2),
            (1000, 3000),
            (cluster_size - 1, 2),
            (cluster_size + 100, 3 * cluster_size),
            (size - 10, 100),
            (size, 10),
        ] {
            let mut buf = vec![0; len];
            let n = fat.read(file, start as u64, &mut buf).unwrap();
            assert_eq!(n, len.min(size - start), "read of {len} at {start}");
            let expected: Vec<u8> = (start..start + n).map(pattern).collect();
            assert_eq!(buf[..n], expected[..], "read of {len} at {start}");
        }
    }
    #[test]
    fn unaligned_reads_fat16() {
        unaligned_reads(FatType::Fat16);
    }
    #[test]
    fn unaligned_reads_fat32() {
        unaligned_reads(FatType::Fat32);
    }

    /// The clusters in a [`fat32_image`]: the fewest that FAT-32 allows.
    const CLUSTER_COUNT: u32 = 65525;
    /// The FAT entry of the last cluster of a file.
    const END: u32 = 0xFFF_FFFF;

    /// The start of a FAT-32 volume with two FATs and 1024-byte sectors, up to
    /// its first cluster, the empty root directory. Only the FAT `fat` has the
    /// `entries`; the other one is empty.
    fn fat32_image(ext_flags: u16, fat: usize, entries: &[(u32, u32)]) -> Vec<u8> {
        const FAT_SECTORS: u32 = 256;
        let mut image = vec![0; (1 + 2 * FAT_SECTORS as usize + 1) * 1024];
        let mut set = |offset: usize, bytes: &[u8]| {
            image[offset..offset + bytes.len()].copy_from_slice(bytes);
        };
        set(11, &1024u16.to_le_bytes()); // bytes per sector
        set(13, &[1]); // sectors per cluster
        set(14, &1u16.to_le_bytes()); // reserved sectors
        set(16, &[2]); // FATs
        set(32, &(1 + 2 * FAT_SECTORS + CLUSTER_COUNT).to_le_bytes()); // total sectors
        set(36, &FAT_SECTORS.to_le_bytes());
        set(40, &ext_flags.to_le_bytes());
        set(44, &2u32.to_le_bytes()); // root cluster
        set(510, &[0x55, 0xAA]);
        for &(cluster, entry) in entries {
            let fat_start = (1 + fat * FAT_SECTORS as usize) * 1024;
            set(fat_start + 4 * cluster as usize, &entry.to_le_bytes());
        }
        image
    }

    #[test]
    fn fat32_reads_the_active_fat() {
        // Bits 0 to 3 give the active FAT only if bit 7 is set.
        for (ext_flags, fat) in [(0, 0), (0x01, 0), (0x80, 0), (0x81, 1)] {
            let image = fat32_image(ext_flags, fat, &[(2, END)]);
            let result = FatFS::new(Arc::new(block_from_file(Cursor::new(image))));
            assert_eq!(result.map(drop), Ok(()), "flags {ext_flags:#x}");
        }
    }

    /// A bad first sector makes the mount fail, and causes no panic.
    #[test]
    fn bad_geometry() {
        let good = fat32_image(0, 0, &[(2, END)]);
        let open = |changes: &[(usize, &[u8])]| {
            let mut image = good.clone();
            for &(offset, bytes) in changes {
                image[offset..offset + bytes.len()].copy_from_slice(bytes);
            }
            FatFS::new(Arc::new(block_from_file(Cursor::new(image)))).map(drop)
        };
        assert_eq!(open(&[]), Ok(()));
        const MAX: &[u8] = &[0xFF; 4];
        let cases: &[&[(usize, &[u8])]] = &[
            &[(510, &[0, 0])],       // no signature
            &[(11, &[0, 0])],        // bytes per sector
            &[(13, &[0])],           // sectors per cluster
            &[(16, &[0])],           // FATs
            &[(32, &[0; 4])],        // total sectors
            &[(32, MAX)],            // total sectors, with a small FAT
            &[(36, MAX)],            // FAT size
            &[(32, MAX), (36, MAX)], // both
            // A FAT as large as the total sectors need, past the end of the device.
            &[(32, MAX), (13, &[128]), (36, &[0, 0, 2, 0])],
            &[(40, &[0x82])], // the active FAT
            &[(44, &[0; 4])], // the root cluster
            &[(44, MAX)],     // the root cluster
        ];
        for changes in cases {
            let error = open(changes).unwrap_err();
            assert!(
                matches!(error, Error::BadFileSystem(_)),
                "{changes:?}: {error}"
            );
        }
        // The root directory has no last cluster: the FAT is corrupt.
        let image = fat32_image(0, 0, &[]);
        let result = FatFS::new(Arc::new(block_from_file(Cursor::new(image))));
        assert!(matches!(result.map(drop), Err(Error::Corrupt(_))));
    }

    #[test]
    fn the_last_clusters_are_valid() {
        let last = CLUSTER_COUNT + 1;
        let mut image = fat32_image(0, 0, &[(2, END), (last - 1, last), (last, END)]);
        // A file with the last two clusters, and an empty file.
        let root = image.len() - 1024;
        for (index, name, cluster) in [(0, b'A', last - 1), (1, b'B', 0)] {
            let entry = &mut image[root + 32 * index..][..32];
            entry[..11].copy_from_slice(b"           ");
            entry[0] = name;
            let cluster = cluster.to_le_bytes();
            entry[20..22].copy_from_slice(&cluster[2..]);
            entry[26..28].copy_from_slice(&cluster[..2]);
        }
        let mut fat = FatFS::new(Arc::new(block_from_file(Cursor::new(image)))).unwrap();
        let entries = fat.readdir(fat.root()).unwrap().to_sorted_vec();
        assert_eq!(entries[0].inode, last - 1);
        assert_eq!(fat.info(last - 1).unwrap().clusters, [last - 1, last]);
        assert!(entries[1].inode > last);
    }

    fn large_dir(r#type: FatType) {
        let type_string = match r#type {
            FatType::Fat16 => "fat16",
            FatType::Fat32 => "fat32",
        };
        let mut fat = open_img_gz(&format!("tests/fat/large_dir_{type_string}.img.gz"));

        let root = fat.root();
        fat.open(root).unwrap();

        let entries: Vec<OwnedDirEntry> = fat.readdir(root).unwrap().to_sorted_vec();

        assert!(
            entries.len() > 299,
            "Expected more than 299 entries, found {}",
            entries.len()
        );

        fat.release(root);
    }

    #[test]
    fn large_dir_fat16() {
        large_dir(FatType::Fat16);
    }

    #[test]
    fn large_dir_fat32() {
        large_dir(FatType::Fat32);
    }
}
