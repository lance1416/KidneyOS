//! VSFS, the "very simple file system" of the CSC369 course, read only.
//!
//! Layout, in blocks of [`VSFS_BLOCK_SIZE`] bytes:
//!
//! - block 0: the superblock
//! - block 1: the inode bitmap
//! - block 2: the data bitmap
//! - blocks 3 to `data_start - 1`: the inode table
//! - blocks `data_start` to `num_blocks - 1`: data
//!
//! A corrupt image gives [`Error::BadFileSystem`] in [`VSFS::new`], and
//! [`Error::Corrupt`] later, not a panic.

use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
use crate::vfs::{
    DirEntries, Error, FileInfo, INodeNum, INodeType, Path, Result, SimpleFileSystem,
};
use alloc::{string::String, sync::Arc, vec, vec::Vec};
use core::cmp::min;
use zerocopy::little_endian::{U32, U64};
use zerocopy::{FromBytes, Immutable, KnownLayout, Unaligned};

/// The size of a VSFS block, in bytes.
pub const VSFS_BLOCK_SIZE: usize = 4096;
/// Disk sectors in one VSFS block.
const SECTORS_PER_BLOCK: u32 = 8;
const _: () = assert!(SECTORS_PER_BLOCK as usize * BLOCK_SECTOR_SIZE == VSFS_BLOCK_SIZE);
pub const VSFS_MAGIC: u64 = 0xC5C369A4C5C369A4;
pub const VSFS_DIRECT_BLOCKS: usize = 5;
pub const VSFS_INODE_BITMAP_BLOCK: u32 = 1;
pub const VSFS_INODE_TABLE_BLOCK: u32 = 3;
pub const VSFS_INODE_SIZE: usize = 64;
const INODES_PER_BLOCK: u32 = 64;
const _: () = assert!(INODES_PER_BLOCK as usize * VSFS_INODE_SIZE == VSFS_BLOCK_SIZE);
/// The number of block numbers in the indirect block.
const INDIRECT_ENTRIES: usize = VSFS_BLOCK_SIZE / size_of::<u32>();
/// The size of a directory entry: an inode number and a NUL-terminated name.
const DENTRY_SIZE: usize = 256;
/// Inode numbers from here on mark a free directory entry.
const VSFS_INO_MAX: u32 = 0x8000;
const ROOT_INODE: INodeNum = 0;

const S_IFMT: u32 = 0o170000;
const S_IFDIR: u32 = 0o040000;
const S_IFREG: u32 = 0o100000;

#[repr(C)]
#[derive(FromBytes, KnownLayout, Immutable, Unaligned)]
struct RawSuperBlock {
    magic: U64,
    fs_size: U64,
    num_inodes: U32,
    free_inodes: U32,
    num_blocks: U32,
    free_blocks: U32,
    data_start: U32,
}

/// The superblock, with valid values.
#[derive(Debug, Clone, Copy)]
pub struct SuperBlock {
    pub num_inodes: u32,
    pub free_inodes: u32,
    /// The size of the file system in blocks.
    pub num_blocks: u32,
    pub free_blocks: u32,
    /// The first data block, after the inode table.
    pub data_start: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, FromBytes, KnownLayout, Immutable, Unaligned)]
struct Inode {
    /// The file type and the permissions.
    mode: U32,
    /// The number of hard links.
    n_links: U32,
    /// The number of blocks in the file.
    block_count: U32,
    _padding: U32,
    /// The file size in bytes.
    size: U64,
    /// The last modification time (seconds, nanoseconds).
    _mtime: [U64; 2],
    direct_blocks: [U32; VSFS_DIRECT_BLOCKS],
    indirect_block: U32,
}

const _: () = assert!(size_of::<Inode>() == VSFS_INODE_SIZE);

impl Inode {
    fn r#type(&self) -> Result<INodeType> {
        match self.mode.get() & S_IFMT {
            S_IFDIR => Ok(INodeType::Directory),
            S_IFREG => Ok(INodeType::File),
            _ => Err(Error::Corrupt("unknown inode type")),
        }
    }
}

/// A VSFS file system (read only).
pub struct VSFS {
    superblock: SuperBlock,
    /// One bit for each inode.
    inode_bitmap: Vec<u8>,
    inodes: Vec<Inode>,
    block: Arc<Block>,
}

impl VSFS {
    /// Reads the superblock, the inode bitmap and the inode table of `block`.
    pub fn new(block: Arc<Block>) -> Result<Self> {
        let mut sector = [0; BLOCK_SECTOR_SIZE];
        block.read(0, &mut sector)?;
        let (raw, _) = RawSuperBlock::ref_from_prefix(&sector).map_err(|_| Error::Io)?;
        if raw.magic.get() != VSFS_MAGIC {
            return Err(Error::BadFileSystem(
                "not a VSFS file system (bad magic number)",
            ));
        }
        let superblock = SuperBlock {
            num_inodes: raw.num_inodes.get(),
            free_inodes: raw.free_inodes.get(),
            num_blocks: raw.num_blocks.get(),
            free_blocks: raw.free_blocks.get(),
            data_start: raw.data_start.get(),
        };
        let bitmap_bits = u32::try_from(VSFS_BLOCK_SIZE * 8).expect("small constant");
        if superblock.data_start <= VSFS_INODE_TABLE_BLOCK
            || superblock.data_start > superblock.num_blocks
            || superblock.num_blocks > bitmap_bits
        {
            return Err(Error::BadFileSystem("bad block counts in the superblock"));
        }
        let table_inodes = (superblock.data_start - VSFS_INODE_TABLE_BLOCK) * INODES_PER_BLOCK;
        if superblock.num_inodes == 0
            || superblock.num_inodes > table_inodes
            || superblock.num_inodes > bitmap_bits
        {
            return Err(Error::BadFileSystem("bad inode count in the superblock"));
        }
        if superblock.num_blocks > block.get_size() / SECTORS_PER_BLOCK {
            return Err(Error::BadFileSystem("file system larger than its device"));
        }

        let mut fs = Self {
            superblock,
            inode_bitmap: vec![0; VSFS_BLOCK_SIZE],
            inodes: Vec::new(),
            block,
        };
        let mut bitmap = vec![0; VSFS_BLOCK_SIZE];
        fs.read_block(VSFS_INODE_BITMAP_BLOCK, &mut bitmap)?;
        fs.inode_bitmap = bitmap;

        let inode_blocks = superblock.num_inodes.div_ceil(INODES_PER_BLOCK);
        let mut table = vec![0; VSFS_BLOCK_SIZE * inode_blocks as usize];
        for (i, chunk) in (0..inode_blocks).zip(table.as_chunks_mut::<VSFS_BLOCK_SIZE>().0) {
            fs.read_block(VSFS_INODE_TABLE_BLOCK + i, &mut chunk[..])?;
        }
        fs.inodes = <[Inode]>::ref_from_bytes(&table)
            .map_err(|_| Error::Io)?
            .iter()
            .take(superblock.num_inodes as usize)
            .copied()
            .collect();

        let root = fs.inode(ROOT_INODE)?;
        if root.r#type()? != INodeType::Directory {
            return Err(Error::BadFileSystem("the root is not a directory"));
        }
        Ok(fs)
    }

    pub fn superblock(&self) -> &SuperBlock {
        &self.superblock
    }

    /// Reads from the block `number` into `buf`, from sector `first_sector` of
    /// the block on. `buf` must be a whole number of sectors.
    fn read_sectors(&self, number: u32, first_sector: u32, buf: &mut [u8]) -> Result<()> {
        for (sector, chunk) in
            (first_sector..SECTORS_PER_BLOCK).zip(buf.chunks_mut(BLOCK_SECTOR_SIZE))
        {
            self.block
                .read(number * SECTORS_PER_BLOCK + sector, chunk)?;
        }
        Ok(())
    }

    /// Reads the whole block `number` into `buf`.
    fn read_block(&self, number: u32, buf: &mut [u8]) -> Result<()> {
        self.read_sectors(number, 0, buf)
    }

    /// Checks that `number` is a data block.
    fn data_block(&self, number: u32) -> Result<u32> {
        if (self.superblock.data_start..self.superblock.num_blocks).contains(&number) {
            Ok(number)
        } else {
            Err(Error::Corrupt("block number outside the data blocks"))
        }
    }

    /// The inode `inode`, if it is in use.
    fn inode(&self, inode: INodeNum) -> Result<&Inode> {
        let index = inode as usize;
        let allocated = self
            .inode_bitmap
            .get(index / 8)
            .is_some_and(|byte| byte & (1 << (index % 8)) != 0);
        match self.inodes.get(index) {
            Some(found) if allocated => Ok(found),
            _ => Err(Error::NotFound),
        }
    }

    /// The disk block that holds block `index` of the file `inode`.
    fn block_of(&self, inode: &Inode, index: u32) -> Result<u32> {
        if index >= inode.block_count.get() {
            return Err(Error::Corrupt("file size larger than its blocks"));
        }
        if let Some(direct) = inode.direct_blocks.get(index as usize) {
            return self.data_block(direct.get());
        }
        let entry = index as usize - VSFS_DIRECT_BLOCKS;
        if entry >= INDIRECT_ENTRIES {
            return Err(Error::Corrupt("file larger than its indirect block"));
        }
        let indirect = self.data_block(inode.indirect_block.get())?;
        // The sector of the indirect block that holds the entry.
        let entry_offset = entry * size_of::<u32>();
        let mut sector = [0; BLOCK_SECTOR_SIZE];
        let sector_in_block = u32::try_from(entry_offset / BLOCK_SECTOR_SIZE).expect("< 8");
        self.read_sectors(indirect, sector_in_block, &mut sector)?;
        let at = entry_offset % BLOCK_SECTOR_SIZE;
        let number =
            U32::read_from_bytes(&sector[at..at + size_of::<u32>()]).map_err(|_| Error::Io)?;
        self.data_block(number.get())
    }

    /// Reads from `inode` (a file or a directory) at `offset`, until `buf` is
    /// full or the data ends.
    fn read_data(&self, inode: &Inode, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let size = inode.size.get();
        let mut done = 0;
        let mut position = offset;
        let mut sector = [0; BLOCK_SECTOR_SIZE];
        while done < buf.len() && position < size {
            let block_index = u32::try_from(position / VSFS_BLOCK_SIZE as u64)
                .map_err(|_| Error::Corrupt("file too large"))?;
            let within = usize::try_from(position % VSFS_BLOCK_SIZE as u64).expect("< 4096");
            let number = self.block_of(inode, block_index)?;
            let sector_in_block = u32::try_from(within / BLOCK_SECTOR_SIZE).expect("< 8");
            self.read_sectors(number, sector_in_block, &mut sector)?;
            let start = within % BLOCK_SECTOR_SIZE;
            let left_in_file = usize::try_from(size - position).unwrap_or(usize::MAX);
            let n = min(
                buf.len() - done,
                min(left_in_file, BLOCK_SECTOR_SIZE - start),
            );
            buf[done..done + n].copy_from_slice(&sector[start..start + n]);
            done += n;
            position += n as u64;
        }
        Ok(done)
    }
}

impl SimpleFileSystem for VSFS {
    fn root(&self) -> INodeNum {
        ROOT_INODE
    }

    fn open(&mut self, inode: INodeNum) -> Result<()> {
        self.inode(inode)?.r#type()?;
        Ok(())
    }

    fn readdir(&mut self, dir: INodeNum) -> Result<DirEntries> {
        let inode = *self.inode(dir)?;
        if inode.r#type()? != INodeType::Directory {
            return Err(Error::NotDirectory);
        }
        let mut entries = DirEntries::new();
        let mut dentry = [0; DENTRY_SIZE];
        let mut offset = 0;
        while self.read_data(&inode, offset, &mut dentry)? == DENTRY_SIZE {
            offset += DENTRY_SIZE as u64;
            let (number, name) = dentry.split_at(size_of::<u32>());
            let number = u32::from_le_bytes(number.try_into().expect("4 bytes"));
            if number >= VSFS_INO_MAX {
                continue;
            }
            let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
            let name = core::str::from_utf8(name)
                .map_err(|_| Error::Corrupt("bad UTF-8 in a file name"))?;
            if name.is_empty() || name.contains('/') {
                return Err(Error::Corrupt("bad file name"));
            }
            if name == "." || name == ".." {
                // The kernel resolves these itself.
                continue;
            }
            let r#type = self
                .inode(number)
                .map_err(|_| Error::Corrupt("directory entry of a free inode"))?
                .r#type()?;
            entries.add(number, r#type, name);
        }
        Ok(entries)
    }

    fn release(&mut self, _inode: INodeNum) {}

    fn read(&mut self, file: INodeNum, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let inode = *self.inode(file)?;
        if inode.r#type()? != INodeType::File {
            return Err(Error::IsDirectory);
        }
        self.read_data(&inode, offset, buf)
    }

    fn stat(&mut self, file: INodeNum) -> Result<FileInfo> {
        let inode = self.inode(file)?;
        Ok(FileInfo {
            r#type: inode.r#type()?,
            inode: file,
            size: inode.size.get(),
            nlink: inode.n_links.get(),
        })
    }

    fn readlink(&mut self, _link: INodeNum) -> Result<String> {
        // VSFS has no symbolic links.
        Err(Error::NotLink)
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

    fn write(&mut self, _file: INodeNum, _offset: u64, _buf: &[u8]) -> Result<usize> {
        Err(Error::ReadOnlyFS)
    }

    fn link(&mut self, _source: INodeNum, _parent: INodeNum, _name: &Path) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }

    fn symlink(&mut self, _link: &Path, _parent: INodeNum, _name: &Path) -> Result<INodeNum> {
        Err(Error::ReadOnlyFS)
    }

    fn truncate(&mut self, _file: INodeNum, _size: u64) -> Result<()> {
        Err(Error::ReadOnlyFS)
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::block::block_core::test::block_from_file;
    use crate::vfs::OwnedDirEntry;
    use std::io::{Cursor, Read};

    /// The bytes of a test image in `tests/vsfs`.
    fn image_bytes(name: &str) -> Vec<u8> {
        let file = std::fs::File::open(format!("tests/vsfs/{name}.disk.gz")).unwrap();
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(file)
            .read_to_end(&mut bytes)
            .unwrap();
        bytes
    }

    fn open_bytes(bytes: Vec<u8>) -> Result<VSFS> {
        VSFS::new(Arc::new(block_from_file(Cursor::new(bytes))))
    }

    fn open_image(name: &str) -> VSFS {
        open_bytes(image_bytes(name)).unwrap()
    }

    fn root_entries(vsfs: &mut VSFS) -> Vec<OwnedDirEntry> {
        let root = SimpleFileSystem::root(vsfs);
        vsfs.open(root).unwrap();
        vsfs.readdir(root).unwrap().to_sorted_vec()
    }

    fn inode_of(vsfs: &mut VSFS, name: &str) -> INodeNum {
        root_entries(vsfs)
            .iter()
            .find(|e| e.name == name)
            .unwrap_or_else(|| panic!("no {name}"))
            .inode
    }

    /// Reads all of `file`, `chunk` bytes per call.
    fn read_all(vsfs: &mut VSFS, file: INodeNum, chunk: usize) -> Vec<u8> {
        let mut data = Vec::new();
        let mut buf = vec![0; chunk];
        loop {
            let n = vsfs.read(file, data.len() as u64, &mut buf).unwrap();
            if n == 0 {
                return data;
            }
            data.extend_from_slice(&buf[..n]);
        }
    }

    /// 64-bit FNV-1a, to compare contents with values from another reader.
    fn fnv1a(data: &[u8]) -> u64 {
        data.iter().fold(0xcbf29ce484222325, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        })
    }

    // The expected values come from another VSFS reader.
    #[test]
    fn one_file() {
        let mut vsfs = open_image("vsfs-1file");
        let entries = root_entries(&mut vsfs);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "onefile.txt");
        assert_eq!(entries[0].r#type, INodeType::File);
        let file = entries[0].inode;
        vsfs.open(file).unwrap();
        let stat = vsfs.stat(file).unwrap();
        assert_eq!(
            (stat.r#type, stat.size, stat.nlink),
            (INodeType::File, 35, 1)
        );
        assert_eq!(
            read_all(&mut vsfs, file, 512),
            b"Congratulations - you read a file!\n"
        );
        // Reads at and past the end.
        let mut buf = [0; 8];
        assert_eq!(vsfs.read(file, 35, &mut buf).unwrap(), 0);
        assert_eq!(vsfs.read(file, u64::MAX, &mut buf).unwrap(), 0);
        assert_eq!(vsfs.read(file, 29, &mut buf).unwrap(), 6);
        assert_eq!(&buf[..6], b"file!\n");
        let root_stat = vsfs.stat(SimpleFileSystem::root(&vsfs)).unwrap();
        assert_eq!(root_stat.r#type, INodeType::Directory);
    }

    #[test]
    fn indirect_blocks() {
        // `shake-long.txt` has 5 direct blocks and a full indirect block.
        for image in ["vsfs-3file", "vsfs-4file"] {
            let mut vsfs = open_image(image);
            for (name, size, hash) in [
                ("shake-short.txt", 20480, 0xa45c743d12e23f83),
                ("shake-med.txt", 36864, 0x3ee14d5e19caa58a),
                ("shake-long.txt", 4214784, 0xa4c58995048b4326),
            ] {
                let file = inode_of(&mut vsfs, name);
                assert_eq!(vsfs.stat(file).unwrap().size, size);
                let data = read_all(&mut vsfs, file, 64 * 1024);
                assert_eq!(data.len() as u64, size, "{name}");
                assert_eq!(fnv1a(&data), hash, "{name}");
                // Reads that cross the ends of sectors and blocks.
                if size < 100_000 {
                    for chunk in [1, 37, 511, 513, 4097] {
                        assert_eq!(read_all(&mut vsfs, file, chunk), data, "{name}/{chunk}");
                    }
                }
            }
        }
    }

    #[test]
    fn many_files() {
        let mut vsfs = open_image("vsfs-42file");
        let entries = root_entries(&mut vsfs);
        assert_eq!(entries.len(), 42);
        assert_eq!(entries[0].name, "directfile.00.00");
        assert_eq!(entries[41].name, "directfile.02.13");
        let last = entries[41].inode;
        assert_eq!(read_all(&mut vsfs, last, 100), vec![0; 2068]);

        // Here the root directory has an indirect block.
        let mut vsfs = open_image("vsfs-many");
        let entries = root_entries(&mut vsfs);
        assert_eq!(entries.len(), 100);
        assert_eq!(entries[99].name, "smallfile.99");

        let mut vsfs = open_image("vsfs-manysizes");
        let entries = root_entries(&mut vsfs);
        assert_eq!(entries.len(), 128);
        let file = inode_of(&mut vsfs, "smallfile.07.15");
        assert_eq!(fnv1a(&read_all(&mut vsfs, file, 1000)), 0xe4d76c4058a840ff);
    }

    #[test]
    fn deleted_and_empty() {
        let mut vsfs = open_image("vsfs-deleted");
        let names: Vec<_> = root_entries(&mut vsfs)
            .into_iter()
            .map(|e| e.name)
            .collect();
        let expected: Vec<_> = (0..13)
            .step_by(2)
            .map(|i| format!("keepfile-{i:02}"))
            .collect();
        assert_eq!(names, expected);
        let file = inode_of(&mut vsfs, "keepfile-04");
        assert_eq!(read_all(&mut vsfs, file, 4096), vec![b'E'; 4096]);
        // The inode of a removed file.
        assert_eq!(vsfs.open(2), Err(Error::NotFound));

        for image in ["vsfs-empty", "vsfs-empty2"] {
            assert!(root_entries(&mut open_image(image)).is_empty());
        }
        let mut vsfs = open_image("vsfs-4file");
        let empty = inode_of(&mut vsfs, "truncate_me");
        assert!(read_all(&mut vsfs, empty, 16).is_empty());
    }

    #[test]
    fn wrong_types_and_missing_inodes() {
        let mut vsfs = open_image("vsfs-1file");
        let root = SimpleFileSystem::root(&vsfs);
        let file = inode_of(&mut vsfs, "onefile.txt");
        let mut buf = [0; 4];
        assert_eq!(vsfs.read(root, 0, &mut buf), Err(Error::IsDirectory));
        assert_eq!(vsfs.readdir(file).unwrap_err(), Error::NotDirectory);
        assert_eq!(vsfs.readlink(file), Err(Error::NotLink));
        for missing in [5, 63, 64, 1000, u32::MAX] {
            assert_eq!(vsfs.open(missing), Err(Error::NotFound));
            assert_eq!(vsfs.read(missing, 0, &mut buf), Err(Error::NotFound));
            assert!(vsfs.stat(missing).is_err());
        }
        vsfs.release(file);
    }

    #[test]
    fn changes_fail() {
        let mut vsfs = open_image("vsfs-1file");
        let root = SimpleFileSystem::root(&vsfs);
        let file = inode_of(&mut vsfs, "onefile.txt");
        assert_eq!(vsfs.create(root, "x"), Err(Error::ReadOnlyFS));
        assert_eq!(vsfs.write(file, 0, b"x"), Err(Error::ReadOnlyFS));
    }

    fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// The byte offset of the inode `n` in an image.
    fn inode_at(n: usize) -> usize {
        VSFS_INODE_TABLE_BLOCK as usize * VSFS_BLOCK_SIZE + n * VSFS_INODE_SIZE
    }

    #[test]
    fn corrupt_images() {
        let good = image_bytes("vsfs-3file");
        let corrupt = |change: &dyn Fn(&mut Vec<u8>)| {
            let mut bytes = good.clone();
            change(&mut bytes);
            open_bytes(bytes)
        };
        let is_bad = |result: Result<VSFS>| matches!(result, Err(Error::BadFileSystem(_)));
        assert!(is_bad(open_bytes(vec![0; 64 * 1024])));
        // The superblock has `num_inodes` at 16, `num_blocks` at 24 and
        // `data_start` at 32.
        assert!(is_bad(corrupt(&|b| put_u32(b, 16, 0))));
        assert!(is_bad(corrupt(&|b| put_u32(b, 16, 1_000_000))));
        assert!(is_bad(corrupt(&|b| put_u32(b, 24, 1_000_000))));
        assert!(is_bad(corrupt(&|b| put_u32(b, 32, 0))));
        assert!(is_bad(corrupt(&|b| put_u32(b, 32, 5000))));
        // The device is smaller than the file system.
        assert!(is_bad(corrupt(&|b| b.truncate(1024 * 1024))));
        // The root is not a directory.
        assert!(is_bad(corrupt(&|b| put_u32(b, inode_at(0), 0o100600))));

        // `shake-short.txt` (inode 1) has a direct block outside the data blocks.
        let mut vsfs = corrupt(&|b| put_u32(b, inode_at(1) + 40, 1)).unwrap();
        let mut buf = [0; 16];
        assert!(matches!(vsfs.read(1, 0, &mut buf), Err(Error::Corrupt(_))));
        // Its size is larger than its blocks.
        let mut vsfs = corrupt(&|b| put_u32(b, inode_at(1) + 16, 1 << 30)).unwrap();
        assert!(matches!(
            vsfs.read(1, 50_000, &mut buf),
            Err(Error::Corrupt(_))
        ));
        // `shake-long.txt` (inode 3) has a bad indirect block number.
        let mut vsfs = corrupt(&|b| put_u32(b, inode_at(3) + 60, u32::MAX)).unwrap();
        assert!(matches!(
            vsfs.read(3, 6 * 4096, &mut buf),
            Err(Error::Corrupt(_))
        ));
        // An unknown inode type.
        let mut vsfs = corrupt(&|b| put_u32(b, inode_at(2), 0o120777)).unwrap();
        assert!(matches!(vsfs.readdir(0), Err(Error::Corrupt(_))));
        // A directory entry of a free inode.
        let mut vsfs = corrupt(&|b| {
            let root_block = u32::from_le_bytes(b[inode_at(0) + 40..][..4].try_into().unwrap());
            put_u32(
                b,
                root_block as usize * VSFS_BLOCK_SIZE + 2 * DENTRY_SIZE,
                100,
            );
        })
        .unwrap();
        assert!(matches!(vsfs.readdir(0), Err(Error::Corrupt(_))));
    }
}
