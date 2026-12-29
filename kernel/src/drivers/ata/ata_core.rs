//! The ATA (IDE) disk driver, in PIO mode with 28-bit LBA.
//!
//! References: <https://wiki.osdev.org/ATA_PIO_Mode>, `src/devices/ide.c` of
//! Pintos.

use super::ata_channel::AtaChannel;
use super::ata_device::{AtaDevice, Identity};
use crate::block::block_core::BlockType;
use crate::block::partitions::partition_register::register_partitions;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::rush::rush_core::IS_SYSTEM_FULLY_INITIALIZED;
use crate::sync::mutex::sleep::SleepMutex;
use crate::system::block_manager;
use alloc::boxed::Box;
use core::sync::atomic::Ordering;
use core::time::Duration;
use kidneyos_shared::{eprintln, println};

/// The two channels. A thread holds the lock of a channel for a whole command,
/// also while it waits for the interrupt.
pub static CHANNELS: [SleepMutex<AtaChannel>; 2] = [
    SleepMutex::new(AtaChannel::new(0)),
    SleepMutex::new(AtaChannel::new(1)),
];

/// The longest time that IDENTIFY DEVICE takes. The driver does not use a device
/// that gives no answer.
const IDENTIFY_TIMEOUT: Duration = Duration::from_secs(2);

/// The kernel thread that finds the disks and registers them and their
/// partitions as block devices.
pub fn ide_init() -> i32 {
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
                has_flush_cache: false,
            });
        }
    }
    println!("IDE subsystem initialized");

    #[cfg(not(test))]
    if option_env!("KIDNEYOS_TEST") == Some("ata") {
        ata_test::run();
    }

    // The shell waits for this.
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
        if present[1] && master.slave_possible {
            is_ata[1] = channel.check_device_type(1).is_ata;
        }
    }
    is_ata
}

/// Identifies the disk `device`, and registers it and its partitions.
fn register_disk(mut device: AtaDevice) {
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
    device.has_flush_cache = identity.has_flush_cache;
    println!(
        "{name}: channel {} device {}: \"{}\", {} sectors ({} MiB)",
        device.channel,
        device.device,
        identity.model,
        identity.capacity,
        identity.capacity >> 11
    );

    // This is a sleep lock, so the thread can hold it during disk reads.
    let mut manager = block_manager().write();
    let disk = manager.register_block(BlockType::Raw, name, identity.capacity, Box::new(device));
    register_partitions(&mut manager, &disk);
}

/// `KIDNEYOS_TEST=ata`: checks reads, writes, flushes, errors and the reset after
/// a timeout on the test disk `hdd` (see
/// `build-support/make-ata-test-disk.bash`), and that IDENTIFY DEVICE times out
/// for the absent `hdb`.
#[cfg(not(test))]
mod ata_test {
    use super::CHANNELS;
    use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
    use crate::block::block_error::BlockError;
    use crate::system::block_manager;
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
        block_manager()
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
        partition
            .flush()
            .map_err(|error| format!("flush: {error}"))?;
        check_sector(&disk, 6, 6)?;

        // The disk takes no command until it is reset, because nothing reads the
        // data of this one.
        CHANNELS[1]
            .lock()
            .start_read(1, 5)
            .map_err(|error| format!("start of a read: {error}"))?;
        check_sector(&disk, 7, 7)?;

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
