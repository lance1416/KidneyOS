//! ATA disks as block devices.

use super::ata_channel::{AtaChannel, LBA28_LIMIT};
use super::ata_core::CHANNELS;
use crate::block::block_core::{BLOCK_SECTOR_SIZE, BlockDevice, BlockSector};
use crate::block::block_error::BlockError;
use alloc::string::String;
use kidneyos_shared::eprintln;

/// An ATA disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AtaDevice {
    /// 0 for the primary channel, 1 for the secondary one.
    pub channel: u8,
    /// 0 for the master, 1 for the slave.
    pub device: u8,
    /// Whether the disk has the FLUSH CACHE command.
    pub has_flush_cache: bool,
}

impl AtaDevice {
    /// The name of the disk.
    pub fn name(&self) -> &'static str {
        match (self.channel, self.device) {
            (0, 0) => "hda",
            (0, _) => "hdb",
            (_, 0) => "hdc",
            (_, _) => "hdd",
        }
    }

    /// Runs `command` on the channel. After a timeout, resets the channel and
    /// tries once more.
    fn run(
        &self,
        mut command: impl FnMut(&AtaChannel) -> Result<(), BlockError>,
    ) -> Result<(), BlockError> {
        let mut channel = CHANNELS[usize::from(self.channel)].lock();
        let result = command(&channel);
        if result != Err(BlockError::Timeout) {
            return result;
        }
        eprintln!("{}: no answer, resetting the channel", self.name());
        channel.reset_devices()?;
        command(&channel)
    }
}

impl BlockDevice for AtaDevice {
    fn read(
        &self,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.run(|channel| channel.read_sector(self.device, sector, buf))
    }

    fn write(&self, sector: BlockSector, buf: &[u8; BLOCK_SECTOR_SIZE]) -> Result<(), BlockError> {
        self.run(|channel| channel.write_sector(self.device, sector, buf))
    }

    fn flush(&self) -> Result<(), BlockError> {
        if !self.has_flush_cache {
            return Ok(());
        }
        self.run(|channel| channel.flush_cache(self.device))
    }
}

/// The data from the IDENTIFY DEVICE answer of a disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The model name, without its padding.
    pub model: String,
    /// The number of sectors that 28-bit LBA can address.
    pub capacity: BlockSector,
    /// Whether the disk has the FLUSH CACHE command.
    pub has_flush_cache: bool,
}

impl Identity {
    /// Parses the answer `id` (256 little-endian words).
    pub fn parse(id: &[u8; BLOCK_SECTOR_SIZE]) -> Self {
        // Words 27-46: the model in ASCII, padded with spaces. The first
        // character of each word is in the high byte.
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
        // Word 83: the supported commands. Bits 15 and 14 are 0 and 1 in a valid
        // word, and bit 12 is FLUSH CACHE.
        let commands = u16::from_le_bytes([id[166], id[167]]);
        Self {
            model,
            capacity: capacity.min(LBA28_LIMIT),
            has_flush_cache: commands & 0xD000 == 0x5000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let name = |channel, device| {
            let disk = AtaDevice {
                channel,
                device,
                has_flush_cache: false,
            };
            disk.name()
        };
        assert_eq!(
            [name(0, 0), name(0, 1), name(1, 0), name(1, 1)],
            ["hda", "hdb", "hdc", "hdd"]
        );
    }

    #[test]
    fn identity() {
        let mut id = [0; BLOCK_SECTOR_SIZE];
        let mut model = *b"QEMU HARDDISK                           ";
        for word in model.as_chunks_mut::<2>().0 {
            word.swap(0, 1);
        }
        id[54..94].copy_from_slice(&model);
        id[120..124].copy_from_slice(&2048u32.to_le_bytes());
        id[166..168].copy_from_slice(&0x5000u16.to_le_bytes());
        assert_eq!(
            Identity::parse(&id),
            Identity {
                model: "QEMU HARDDISK".into(),
                capacity: 2048,
                has_flush_cache: true
            }
        );
    }

    #[test]
    fn flush_cache_needs_a_valid_word() {
        for word in [0u16, 0x1000, 0x4000, 0xFFFF] {
            let mut id = [0; BLOCK_SECTOR_SIZE];
            id[166..168].copy_from_slice(&word.to_le_bytes());
            assert!(!Identity::parse(&id).has_flush_cache);
        }
    }

    #[test]
    fn capacity_is_limited_to_lba28() {
        let mut id = [0; BLOCK_SECTOR_SIZE];
        id[120..124].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(Identity::parse(&id).capacity, LBA28_LIMIT);
        assert_eq!(Identity::parse(&id).model, "");
    }
}
