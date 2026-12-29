//! Block devices and their registration.

use crate::block::block_error::BlockError;
use crate::interrupts::{IntrLevel, intr_get_level};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::{string::String, vec::Vec};
use core::fmt;
use core::sync::atomic::{self, AtomicU32};
use kidneyos_shared::println;

/// The size of a sector in bytes.
pub const BLOCK_SECTOR_SIZE: usize = 512;

/// The number of a sector, for devices up to 2 TiB.
pub type BlockSector = u32;

/// What a block device contains.
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum BlockType {
    Kernel,
    FileSystem,
    Scratch,
    Swap,
    /// Unknown contents.
    Raw,
    /// The data of another operating system, which is read only.
    Foreign,
}

impl fmt::Display for BlockType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            BlockType::Kernel => write!(f, "Kernel"),
            BlockType::FileSystem => write!(f, "File System"),
            BlockType::Scratch => write!(f, "Scratch"),
            BlockType::Swap => write!(f, "Swap"),
            BlockType::Raw => write!(f, "Raw"),
            BlockType::Foreign => write!(f, "Foreign"),
        }
    }
}

/// A byte slice that [`Block`] passes to a driver as one sector.
trait SectorBuffer {
    type Sector;
    fn into_sector(self) -> Option<Self::Sector>;
}

impl<'a> SectorBuffer for &'a [u8] {
    type Sector = &'a [u8; BLOCK_SECTOR_SIZE];
    fn into_sector(self) -> Option<Self::Sector> {
        self.try_into().ok()
    }
}

impl<'a> SectorBuffer for &'a mut [u8] {
    type Sector = &'a mut [u8; BLOCK_SECTOR_SIZE];
    fn into_sector(self) -> Option<Self::Sector> {
        self.try_into().ok()
    }
}

/// A block device driver.
///
/// A driver does its own locking. Its methods can block, so call them in thread
/// context with interrupts enabled. [`Block`] checks the sector number first.
pub trait BlockDevice: Send + Sync {
    /// Reads sector `sector` into `buf`.
    fn read(
        &self,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError>;

    /// Writes `buf` to sector `sector`, and waits until the device acknowledges
    /// it.
    fn write(&self, sector: BlockSector, buf: &[u8; BLOCK_SECTOR_SIZE]) -> Result<(), BlockError>;

    /// Waits until all acknowledged writes are on the medium. A device with a
    /// write cache must implement this.
    fn flush(&self) -> Result<(), BlockError> {
        Ok(())
    }
}

/// A registered block device: a whole disk or a partition.
pub struct Block {
    /// The index in [`BlockManager`].
    index: usize,
    /// The name of the block device, for example `hda` or `hda1`.
    block_name: String,
    block_type: BlockType,
    driver: Box<dyn BlockDevice>,
    /// The size of the device in sectors.
    block_size: BlockSector,
    read_count: AtomicU32,
    write_count: AtomicU32,
}

impl Block {
    /// Checks `sector` and the length of `buf`, and returns `buf` as a sector.
    fn check<B>(&self, sector: BlockSector, buf: B) -> Result<B::Sector, BlockError>
    where
        B: SectorBuffer,
    {
        if sector >= self.block_size {
            return Err(BlockError::SectorOutOfBounds);
        }
        buf.into_sector().ok_or(BlockError::BufferInvalid)
    }

    /// Reads sector `sector` into `buf`, which must be [`BLOCK_SECTOR_SIZE`]
    /// bytes long.
    ///
    /// This can block: call it in thread context with interrupts enabled.
    pub fn read(&self, sector: BlockSector, buf: &mut [u8]) -> Result<(), BlockError> {
        debug_assert_eq!(
            intr_get_level(),
            IntrLevel::IntrOn,
            "Block::read with interrupts disabled"
        );
        let buf = self.check(sector, buf)?;
        self.read_count.fetch_add(1, atomic::Ordering::Relaxed);
        self.driver.read(sector, buf)
    }

    /// Writes `buf`, which must be [`BLOCK_SECTOR_SIZE`] bytes long, to sector
    /// `sector`, and waits until the device acknowledges it.
    ///
    /// This can block: call it in thread context with interrupts enabled.
    pub fn write(&self, sector: BlockSector, buf: &[u8]) -> Result<(), BlockError> {
        debug_assert_eq!(
            intr_get_level(),
            IntrLevel::IntrOn,
            "Block::write with interrupts disabled"
        );
        let buf = self.check(sector, buf)?;
        if self.block_type == BlockType::Foreign {
            return Err(BlockError::ReadOnly);
        }
        self.write_count.fetch_add(1, atomic::Ordering::Relaxed);
        self.driver.write(sector, buf)
    }

    /// Waits until all acknowledged writes are on the medium. Until then, a power
    /// failure can lose them.
    ///
    /// This can block: call it in thread context with interrupts enabled.
    pub fn flush(&self) -> Result<(), BlockError> {
        debug_assert_eq!(
            intr_get_level(),
            IntrLevel::IntrOn,
            "Block::flush with interrupts disabled"
        );
        self.driver.flush()
    }

    pub fn get_type(&self) -> BlockType {
        self.block_type
    }
    pub fn get_size(&self) -> BlockSector {
        self.block_size
    }
    pub fn get_name(&self) -> &str {
        &self.block_name
    }
    pub fn get_index(&self) -> usize {
        self.index
    }
}

impl fmt::Display for Block {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "    {:04} | \"{}\" ({}): {:04} sectors, {:04} read, {:04} write",
            self.index,
            self.block_name,
            self.block_type,
            self.block_size,
            self.read_count.load(atomic::Ordering::Relaxed),
            self.write_count.load(atomic::Ordering::Relaxed)
        )
    }
}

/// The registered block devices.
#[derive(Default)]
pub struct BlockManager {
    all_blocks: Vec<Arc<Block>>,
}

impl BlockManager {
    /// Registers a block device with `block_size` sectors, and returns it.
    pub fn register_block(
        &mut self,
        block_type: BlockType,
        block_name: &str,
        block_size: BlockSector,
        driver: Box<dyn BlockDevice>,
    ) -> Arc<Block> {
        let block = Arc::new(Block {
            block_name: String::from(block_name),
            block_type,
            driver,
            index: self.all_blocks.len(),
            block_size,
            read_count: AtomicU32::new(0),
            write_count: AtomicU32::new(0),
        });
        println!(
            "Registered block device \"{block_name}\" ({block_type} type) with {block_size} sectors"
        );
        self.all_blocks.push(Arc::clone(&block));
        block
    }

    /// The block device `name`.
    pub fn by_name(&self, name: &str) -> Option<Arc<Block>> {
        self.all_blocks
            .iter()
            .find(|b| b.block_name == name)
            .cloned()
    }
}

impl fmt::Display for BlockManager {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        writeln!(f, "Block Devices:")?;
        for block in &self.all_blocks {
            writeln!(f, "{}", block)?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod test {
    use super::*;
    use std::io::{Read, Seek, SeekFrom, Write};
    use std::sync::Mutex;

    /// A driver that keeps the sectors in a file.
    struct FileBlockDevice<T>(Mutex<T>);

    fn seek_offset(sector: BlockSector) -> SeekFrom {
        SeekFrom::Start(u64::from(sector) * BLOCK_SECTOR_SIZE as u64)
    }

    impl<T: Seek + Read + Write + Send> BlockDevice for FileBlockDevice<T> {
        fn read(
            &self,
            sector: BlockSector,
            buf: &mut [u8; BLOCK_SECTOR_SIZE],
        ) -> Result<(), BlockError> {
            let mut file = self.0.lock().unwrap();
            file.seek(seek_offset(sector)).unwrap();
            file.read_exact(buf).map_err(|_| BlockError::ReadError)
        }

        fn write(
            &self,
            sector: BlockSector,
            buf: &[u8; BLOCK_SECTOR_SIZE],
        ) -> Result<(), BlockError> {
            let mut file = self.0.lock().unwrap();
            file.seek(seek_offset(sector)).unwrap();
            file.write_all(buf).map_err(|_| BlockError::WriteError)
        }
    }

    /// A block device that keeps its sectors in `file`.
    pub fn block_from_file<T: Seek + Read + Write + Send + 'static>(mut file: T) -> Block {
        let size = file.seek(SeekFrom::End(0)).unwrap();
        let sectors = size / BLOCK_SECTOR_SIZE as u64;
        block_from_driver(
            Box::new(FileBlockDevice(Mutex::new(file))),
            sectors.try_into().expect("file too large"),
        )
    }

    /// A block device of `block_size` sectors.
    pub fn block_from_driver(driver: Box<dyn BlockDevice>, block_size: BlockSector) -> Block {
        Block {
            index: 0,
            block_name: "<test device>".into(),
            block_type: BlockType::FileSystem,
            driver,
            block_size,
            read_count: 0.into(),
            write_count: 0.into(),
        }
    }

    #[test]
    fn reads_and_writes_check_the_sector_and_the_buffer() {
        let block = block_from_file(std::io::Cursor::new(vec![0u8; 4 * BLOCK_SECTOR_SIZE]));
        let mut sector = [7u8; BLOCK_SECTOR_SIZE];
        assert_eq!(block.write(3, &sector), Ok(()));
        assert_eq!(block.write(4, &sector), Err(BlockError::SectorOutOfBounds));
        assert_eq!(
            block.read(0, &mut sector[..10]),
            Err(BlockError::BufferInvalid)
        );
        sector = [0; BLOCK_SECTOR_SIZE];
        assert_eq!(block.read(3, &mut sector), Ok(()));
        assert_eq!(sector, [7; BLOCK_SECTOR_SIZE]);
    }

    #[test]
    fn foreign_blocks_are_read_only() {
        let mut block = block_from_file(std::io::Cursor::new(vec![0u8; BLOCK_SECTOR_SIZE]));
        block.block_type = BlockType::Foreign;
        assert_eq!(
            block.write(0, &[0; BLOCK_SECTOR_SIZE]),
            Err(BlockError::ReadOnly)
        );
    }
}
