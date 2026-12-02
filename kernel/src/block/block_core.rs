use crate::block::block_error::BlockError;
use crate::interrupts::{IntrLevel, intr_get_level};
use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::{string::String, vec::Vec};
use core::fmt;
use core::sync::atomic::{self, AtomicU32};
use kidneyos_shared::println;

/// Size of a block device in bytes.
///
/// All IDE disks use this sector size, as do most USB and SCSI disks.
pub const BLOCK_SECTOR_SIZE: usize = 512;

/// Index of a block device sector.
///
/// Good enough for devices up to 2 TB.
pub type BlockSector = u32;

/// Types of blocks
#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub enum BlockType {
    /// OS Kernel
    Kernel,
    /// File system
    FileSystem,
    /// Scratch
    Scratch,
    /// Swap
    Swap,
    /// "Raw" device with unidentified contents
    Raw,
    /// Owned by non-KidneyOS operating system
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

/// A block device driver: reads and writes whole sectors.
///
/// A driver serializes its own access to the hardware (the ATA driver locks
/// the channel), so its methods take `&self` and callers need no lock. They
/// may block, so they must be called in thread context with interrupts
/// enabled. The block layer checks the sector number before it calls them.
pub trait BlockDevice: Send + Sync {
    /// Reads sector `sector` into `buf`.
    fn read(
        &self,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError>;

    /// Writes `buf` to sector `sector`, and returns after the device has
    /// acknowledged it.
    fn write(&self, sector: BlockSector, buf: &[u8; BLOCK_SECTOR_SIZE]) -> Result<(), BlockError>;
}

/// A registered block device: a whole disk or a partition.
pub struct Block {
    /// Unique and immutable index of the block
    index: usize,
    /// The name of the block device, for example `hda` or `hda1`.
    block_name: String,

    /// The type of block
    block_type: BlockType,
    /// The block driver
    driver: Box<dyn BlockDevice>,

    /// The size of the block device in sectors
    block_size: BlockSector,

    /// The read count
    read_count: AtomicU32,
    /// The write count
    write_count: AtomicU32,
}

impl Block {
    /// Checks that `sector` is on the device and that `buf` is one sector
    /// long, and returns `buf` as a sector.
    fn check<B>(&self, sector: BlockSector, buf: B) -> Result<B::Sector, BlockError>
    where
        B: SectorBuffer,
    {
        if sector >= self.block_size {
            return Err(BlockError::SectorOutOfBounds);
        }
        buf.into_sector().ok_or(BlockError::BufferInvalid)
    }

    /// Reads sector `sector` from the block device into `buf`, which must be
    /// `BLOCK_SECTOR_SIZE` bytes long.
    ///
    /// Thread context only, with interrupts enabled: the device may block.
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

    /// Writes sector `sector` from `buf`, which must be `BLOCK_SECTOR_SIZE`
    /// bytes long. Returns after the block device has acknowledged receiving
    /// the data.
    ///
    /// Thread context only, with interrupts enabled: the device may block.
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

    // Block getters -----------------------------------------------------------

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

/// Maintain a list of blocks
#[derive(Default)]
pub struct BlockManager {
    /// All the block devices
    all_blocks: Vec<Arc<Block>>,
}

impl BlockManager {
    /// Registers a block device named `block_name` (for example `hda`), of
    /// type `block_type`, with `block_size` sectors, that `driver` reads and
    /// writes. Returns it.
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

    /// Get the block device with the given `name`.
    ///
    /// If the name is not found, returns `None`.
    ///
    /// **Note:** This function is very inefficient and should be avoided.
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

    /// A block device backed by a file (or anything that reads, writes and
    /// seeks), for host tests.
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

    /// A block device backed by `file`, for host tests. Its size is the
    /// file's, in whole sectors.
    pub fn block_from_file<T: Seek + Read + Write + Send + 'static>(mut file: T) -> Block {
        let size = file.seek(SeekFrom::End(0)).unwrap();
        Block {
            index: 0,
            block_name: "<test file>".into(),
            block_type: BlockType::FileSystem,
            driver: Box::new(FileBlockDevice(Mutex::new(file))),
            block_size: (size / BLOCK_SECTOR_SIZE as u64)
                .try_into()
                .expect("file too large"),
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
