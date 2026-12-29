//! Registers partitions as block devices, and adds partitions to a partition
//! table.

use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block, BlockManager, BlockSector, BlockType};
use crate::block::block_error::BlockError;
use crate::block::partitions::partition_core::{
    Partition, PartitionTable, PartitionTableEntry, ScanError, partition_type_name, scan,
};
use alloc::boxed::Box;
use alloc::format;
use alloc::sync::Arc;
use kidneyos_shared::{eprintln, println};

/// Registers the valid partitions of `disk`, with names such as `hda1`, and
/// returns their number. Prints the problems in the partition table.
pub fn register_partitions(manager: &mut BlockManager, disk: &Arc<Block>) -> usize {
    let name = disk.get_name();
    let scan = match scan(disk) {
        Ok(scan) => scan,
        Err(ScanError::NoPartitionTable) => {
            println!("{name}: no partition table");
            return 0;
        }
        Err(error) => {
            eprintln!("{name}: {error}");
            return 0;
        }
    };
    for problem in &scan.problems {
        eprintln!("{name}: {problem}");
    }
    for partition in &scan.partitions {
        println!(
            "{name}: found partition {} ({}), sectors {}..{}",
            partition.number,
            partition_type_name(partition.partition_type),
            partition.start,
            u64::from(partition.start) + u64::from(partition.size),
        );
        manager.register_block(
            partition.block_type(),
            &format!("{name}{}", partition.number),
            partition.size,
            Box::new(Partition::new(Arc::clone(disk), partition.start)),
        );
    }
    scan.partitions.len()
}

/// Adds a partition of `size` sectors from `start` to the MBR of `disk`.
/// Supports only [`BlockType::Swap`], with the partition type of Linux swap.
/// Does not check for overlaps.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "for the swap assignment; only tests call it now")
)]
pub fn add_partition(
    disk: &Block,
    block_type: BlockType,
    start: BlockSector,
    size: BlockSector,
) -> Result<(), BlockError> {
    if block_type != BlockType::Swap {
        return Err(BlockError::Unsupported);
    }
    let end = start
        .checked_add(size)
        .ok_or(BlockError::SectorOutOfBounds)?;
    if end > disk.get_size() {
        return Err(BlockError::SectorOutOfBounds);
    }
    let new_entry = PartitionTableEntry::new(0x82, start, size).ok_or(BlockError::Unsupported)?;

    let mut buf = [0; BLOCK_SECTOR_SIZE];
    disk.read(0, &mut buf)?;
    // A disk without a partition table gets an empty one.
    let mut table = PartitionTable::parse(&buf).unwrap_or_else(|| {
        PartitionTable::parse(&{
            let mut empty = [0; BLOCK_SECTOR_SIZE];
            empty[510..].copy_from_slice(&[0x55, 0xAA]);
            empty
        })
        .expect("an empty table with a signature parses")
    });
    if !table.has_valid_boot_bytes() {
        // The sector has other data, such as the superblock of a file system.
        return Err(BlockError::Unsupported);
    }
    let free = table
        .entries
        .iter_mut()
        .find(|entry| entry.is_empty())
        .ok_or(BlockError::PartitionTableFull)?;
    *free = new_entry;
    disk.write(0, &table.serialize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::partitions::partition_core::FoundPartition;
    use crate::block::partitions::partition_core::tests::Image;

    #[test]
    fn adds_a_swap_partition() {
        let disk = Image::new(100).table(0, &[(0x83, 1, 9)]).block();
        add_partition(&disk, BlockType::Swap, 10, 90).unwrap();
        let scan = scan(&disk).unwrap();
        assert_eq!(
            scan.partitions[1],
            FoundPartition {
                number: 2,
                partition_type: 0x82,
                start: 10,
                size: 90
            }
        );
    }

    #[test]
    fn adds_a_table_to_a_disk_without_one() {
        let disk = Image::new(10).block();
        add_partition(&disk, BlockType::Swap, 1, 9).unwrap();
        assert_eq!(scan(&disk).unwrap().partitions.len(), 1);
    }

    #[test]
    fn keeps_a_boot_sector_without_a_table() {
        let mut image = Image::new(10).table(0, &[]);
        image.0[446] = 1;
        assert_eq!(
            add_partition(&image.block(), BlockType::Swap, 1, 1),
            Err(BlockError::Unsupported)
        );
    }

    #[test]
    fn rejects_bad_partitions() {
        let disk = Image::new(10).table(0, &[]).block();
        assert_eq!(
            add_partition(&disk, BlockType::FileSystem, 1, 1),
            Err(BlockError::Unsupported)
        );
        assert_eq!(
            add_partition(&disk, BlockType::Swap, 5, 6),
            Err(BlockError::SectorOutOfBounds)
        );
        assert_eq!(
            add_partition(&disk, BlockType::Swap, u32::MAX, 2),
            Err(BlockError::SectorOutOfBounds)
        );
    }

    #[test]
    fn fails_when_the_table_is_full() {
        let full = [(0x83, 1, 1), (0x83, 2, 1), (0x83, 3, 1), (0x83, 4, 1)];
        let disk = Image::new(10).table(0, &full).block();
        assert_eq!(
            add_partition(&disk, BlockType::Swap, 5, 1),
            Err(BlockError::PartitionTableFull)
        );
    }
}
