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
