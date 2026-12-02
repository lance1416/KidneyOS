//! An ATA disk as a block device, and what its IDENTIFY DEVICE answer says.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::ata_channel::LBA28_LIMIT;
use super::ata_core::CHANNELS;
use crate::block::block_core::{BLOCK_SECTOR_SIZE, BlockDevice, BlockSector};
use crate::block::block_error::BlockError;
use alloc::string::String;

/// An ATA disk: device `device` (0 for the master, 1 for the slave) on
/// channel `channel` (0 for the primary, 1 for the secondary).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaDevice {
    pub channel: u8,
    pub device: u8,
}

impl AtaDevice {
    /// The name of the disk, as Pintos and Linux name them: `hda` and `hdb`
    /// on the primary channel, `hdc` and `hdd` on the secondary.
    pub fn name(&self) -> &'static str {
        match (self.channel, self.device) {
            (0, 0) => "hda",
            (0, _) => "hdb",
            (_, 0) => "hdc",
            (_, _) => "hdd",
        }
    }
}

impl BlockDevice for AtaDevice {
    fn read(
        &self,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        let channel = CHANNELS[usize::from(self.channel)].lock();
        channel.read_sector(self.device, sector, buf)
    }

    fn write(&self, sector: BlockSector, buf: &[u8; BLOCK_SECTOR_SIZE]) -> Result<(), BlockError> {
        let channel = CHANNELS[usize::from(self.channel)].lock();
        channel.write_sector(self.device, sector, buf)
    }
}

/// What the IDENTIFY DEVICE answer of a disk says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The model name, without its padding.
    pub model: String,
    /// The number of sectors that 28-bit LBA can address.
    pub capacity: BlockSector,
}

impl Identity {
    /// Parses the answer `id` (256 little-endian words).
    pub fn parse(id: &[u8; BLOCK_SECTOR_SIZE]) -> Self {
        // Words 27-46: the model, two ASCII characters per word with the
        // first in the high byte, padded with spaces.
        let model = id[54..94]
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|&[first, second]| [second, first])
            .map(char::from)
            .collect::<String>()
            .trim_matches(|c: char| c == ' ' || c == '\0')
            .into();
        // Words 60-61: the number of 28-bit LBA sectors.
        let capacity = u32::from_le_bytes([id[120], id[121], id[122], id[123]]);
        Self {
            model,
            capacity: capacity.min(LBA28_LIMIT),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let name = |channel, device| AtaDevice { channel, device }.name();
        assert_eq!(
            [name(0, 0), name(0, 1), name(1, 0), name(1, 1)],
            ["hda", "hdb", "hdc", "hdd"]
        );
    }

    #[test]
    fn identity() {
        let mut id = [0; BLOCK_SECTOR_SIZE];
        // "QEMU HARDDISK" byte-swapped, padded with spaces.
        let mut model = *b"QEMU HARDDISK                           ";
        for word in model.chunks_exact_mut(2) {
            word.swap(0, 1);
        }
        id[54..94].copy_from_slice(&model);
        id[120..124].copy_from_slice(&2048u32.to_le_bytes());
        assert_eq!(
            Identity::parse(&id),
            Identity {
                model: "QEMU HARDDISK".into(),
                capacity: 2048
            }
        );
    }

    #[test]
    fn capacity_is_limited_to_lba28() {
        let mut id = [0; BLOCK_SECTOR_SIZE];
        id[120..124].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Identity::parse(&id).capacity, LBA28_LIMIT);
        assert_eq!(Identity::parse(&id).model, "");
    }
}
