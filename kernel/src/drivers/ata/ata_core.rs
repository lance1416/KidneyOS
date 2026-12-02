//! The ATA (IDE) disk driver: finds the disks on the two channels and
//! registers them, and their partitions, as block devices. It attempts to
//! comply with ATA-3, in PIO mode with 28-bit LBA.
//!
//! References: <https://wiki.osdev.org/ATA_PIO_Mode>, Pintos'
//! `src/devices/ide.c`.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::ata_channel::AtaChannel;
use super::ata_device::{AtaDevice, Identity};
use crate::block::block_core::BlockType;
use crate::block::partitions::partition_register::register_partitions;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::rush::rush_core::IS_SYSTEM_FULLY_INITIALIZED;
use crate::sync::mutex::sleep::SleepMutex;
use crate::system::unwrap_system;
use alloc::boxed::Box;
use core::sync::atomic::Ordering;
use core::time::Duration;
use kidneyos_shared::{eprintln, println};

/// The two channels. A thread holds a channel's lock for a whole command,
/// including while it sleeps until the interrupt.
pub static CHANNELS: [SleepMutex<AtaChannel>; 2] = [
    SleepMutex::new(AtaChannel::new(0)),
    SleepMutex::new(AtaChannel::new(1)),
];

/// How long an IDENTIFY DEVICE may take. A device that looked present but
/// doesn't answer in this time is not used.
const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(2);

/// Finds the disks, and registers them and their partitions with the block
/// layer. It is the IDE driver's kernel thread; it runs with interrupts
/// enabled.
pub extern "C" fn ide_init() -> i32 {
    assert_eq!(
        intr_get_level(),
        IntrLevel::IntrOn,
        "ide_init must be called with interrupts enabled"
    );

    println!("Initializing IDE subsystem");
    for (channel_num, channel) in (0..).zip(&CHANNELS) {
        let disks = find_disks(&mut channel.lock());
        for device in (0..)
            .zip(disks)
            .filter_map(|(device, is_ata)| is_ata.then_some(device))
        {
            register_disk(AtaDevice {
                channel: channel_num,
                device,
            });
        }
    }
    println!("IDE subsystem initialized");

    #[cfg(not(test))]
    if option_env!("KIDNEYOS_TEST") == Some("ata") {
        ata_test::run();
    }

    // The shell waits for this, so that its prompt comes after the disk
    // messages. It is set even if there are no disks.
    IS_SYSTEM_FULLY_INITIALIZED.store(true, Ordering::SeqCst);
    0
}

/// Resets `channel`, and returns which of its devices are ATA disks.
fn find_disks(channel: &mut AtaChannel) -> [bool; 2] {
    let present = channel.reset();
    let mut is_ata = [false; 2];
    if present[0] {
        let master = channel.check_device_type(0);
        is_ata[0] = master.is_ata;
        // Pintos looks for a slave only if the master allows one.
        if present[1] && master.slave_possible {
            is_ata[1] = channel.check_device_type(1).is_ata;
        }
    }
    is_ata
}

/// Identifies the disk `device` and registers it and its partitions.
fn register_disk(device: AtaDevice) {
    let name = device.name();
    let id = CHANNELS[usize::from(device.channel)]
        .lock()
        .identify(device.device, IDENTIFY_TIMEOUT);
    let identity = match id {
        Ok(id) => Identity::parse(&id),
        Err(error) => {
            eprintln!("{name}: IDENTIFY DEVICE failed: {error}");
            return;
        }
    };
    println!(
        "{name}: channel {} device {}: \"{}\", {} sectors ({} MiB)",
        device.channel,
        device.device,
        identity.model,
        identity.capacity,
        identity.capacity >> 11
    );

    // The block manager's lock is a sleep lock, so it may be held while the
    // partition table is read.
    let mut manager = unwrap_system().block_manager.write();
    let disk = manager.register_block(BlockType::Raw, name, identity.capacity, Box::new(device));
    register_partitions(&mut manager, &disk);
}

/// `KIDNEYOS_TEST=ata`: QEMU attaches a test disk as the slave of the
/// secondary channel (`hdd`, see the Makefile). Each of its sectors starts
/// with a known text, and it has one partition, from sector 8. The test reads
/// sectors of the disk and of the partition, writes and reads back a sector,
/// and checks that a sector past the end fails. It also checks that IDENTIFY
/// DEVICE to the absent slave of the primary channel times out.
#[cfg(not(test))]
mod ata_test {
    use super::CHANNELS;
    use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
    use crate::block::block_error::BlockError;
    use crate::system::unwrap_system;
    use alloc::format;
    use alloc::string::String;
    use alloc::sync::Arc;
    use core::time::Duration;
    use kidneyos_shared::println;

    /// The text at the start of sector `sector` of the test disk.
    fn marker(sector: u32) -> String {
        format!("KidneyOS ATA test disk, sector {sector}.")
    }

    fn find(name: &str) -> Result<Arc<Block>, String> {
        unwrap_system()
            .block_manager
            .read()
            .by_name(name)
            .ok_or_else(|| format!("no block device {name}"))
    }

    fn check_sector(block: &Block, sector: u32, disk_sector: u32) -> Result<(), String> {
        let mut buf = [0; BLOCK_SECTOR_SIZE];
        block
            .read(sector, &mut buf)
            .map_err(|error| format!("{} sector {sector}: {error}", block.get_name()))?;
        let expected = marker(disk_sector);
        if !buf.starts_with(expected.as_bytes()) {
            return Err(format!(
                "{} sector {sector} doesn't start with {expected:?}",
                block.get_name()
            ));
        }
        Ok(())
    }

    fn test() -> Result<(), String> {
        let disk = find("hdd")?;
        let partition = find("hdd1")?;
        check_sector(&disk, 5, 5)?;
        check_sector(&disk, disk.get_size() - 1, disk.get_size() - 1)?;
        // The partition starts at sector 8.
        check_sector(&partition, 2, 10)?;

        let mut buf = [0; BLOCK_SECTOR_SIZE];
        let written = marker(6);
        buf[..written.len()].copy_from_slice(written.as_bytes());
        buf[BLOCK_SECTOR_SIZE - 1] = 0xA5;
        disk.write(6, &buf)
            .map_err(|error| format!("write: {error}"))?;
        check_sector(&disk, 6, 6)?;

        let end = disk.get_size();
        match disk.read(end, &mut buf) {
            Err(BlockError::SectorOutOfBounds) => {}
            other => return Err(format!("reading sector {end} gave {other:?}")),
        }

        let absent = CHANNELS[0].lock().identify(1, Duration::from_millis(500));
        match absent {
            Err(BlockError::Timeout) => Ok(()),
            other => Err(format!("IDENTIFY of hdb gave {other:?}")),
        }
    }

    pub fn run() {
        match test() {
            Ok(()) => println!("KIDNEYOS_TEST=ata: passed"),
            Err(error) => println!("KIDNEYOS_TEST=ata: failed: {error}"),
        }
    }
}
