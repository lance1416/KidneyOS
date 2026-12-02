// The code in the file is an interface to an ATA (IDE) controller. It attempts to comply to [ATA-3]
// Reference: https://wiki.osdev.org/ATA_PIO_Mode
// Reference: pintos/src/devices/ide.c

#![allow(dead_code)]

use crate::block::block_core::{BLOCK_SECTOR_SIZE, BlockSector, BlockType};
use crate::block::partitions::partition_register::register_partitions;
use crate::drivers::ata::ata_channel::{AtaChannel, CHANNEL_INTERRUPTS};
use crate::drivers::ata::ata_device::AtaDevice;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::rush::rush_core::IS_SYSTEM_FULLY_INITIALIZED;
use crate::sync::mutex::sleep::SleepMutex;
use crate::system::unwrap_system;
use alloc::boxed::Box;
use alloc::string::String;
use kidneyos_shared::println;
use spin::LazyLock;

// Commands ----------------------------------------------------------------------------------------
// Reference: https://wiki.osdev.org/ATA_Command_Matrix

/// READ SECTOR (with retries)  PIO     8-bit
pub const ATA_READ_SECTOR_RETRY: u8 = 0x20;
/// WRITE SECTOR (with retries) PIO     8-bit
pub const ATA_WRITE_SECTOR_RETRY: u8 = 0x30;
/// IDENTIFY DEVICE             PIO     8-bit
pub const ATA_IDENTIFY_DEVICE: u8 = 0xEC;

// Constants ---------------------------------------------------------------------------------------

/// Number of ATA channels
const CHANNEL_CNT: usize = 2;

pub static CHANNELS: LazyLock<[SleepMutex<AtaChannel>; CHANNEL_CNT]> = LazyLock::new(|| {
    [
        SleepMutex::new(AtaChannel::new(0)),
        SleepMutex::new(AtaChannel::new(1)),
    ]
});

// -------------------------------------------------------------------------------------------------

/// Initialize the disk subsystem and detect disks.
///
/// # Safety
///
/// This function must be called with interrupts enabled.
pub extern "C" fn ide_init() -> i32 {
    assert_eq!(
        intr_get_level(),
        IntrLevel::IntrOn,
        "ide_init must be called with interrupts enabled"
    );

    println!("Initializing IDE subsystem");

    // Not on the first interrupt, in its handler.
    LazyLock::force(&CHANNEL_INTERRUPTS);

    let mut present: [[bool; 2]; 2] = [[false; 2]; 2];

    for (i, c) in CHANNELS.iter().enumerate() {
        let channel = &mut c.lock();

        // Initialize the channel
        channel.set_names();
        unsafe { channel.reset(true) };

        // Initialize the devices
        if unsafe { channel.check_device_type(0, true) } {
            present[i][0] = true;
            present[i][1] = unsafe { channel.check_device_type(1, true) };
        } else {
            // println!("IDE: Channel {} device {} not ata", i, 0);
        }
    }

    for (c, channel_present) in CHANNELS.iter().zip(present) {
        for (j, device_present) in channel_present.into_iter().enumerate() {
            if device_present {
                let dev_no = u8::try_from(j).expect("at most two devices per channel");
                unsafe { identify_ata_device(c, dev_no, true) };
            } else {
                // println!("IDE: Channel {:?} device {} not present", c.name, j);
            }
        }
    }

    println!("IDE subsystem initialized");

    // The shell waits for this, so that its prompt comes after the disk
    // messages. It is set even if there are no disks.
    IS_SYSTEM_FULLY_INITIALIZED.store(true, core::sync::atomic::Ordering::SeqCst);
    0
}

/// Sends an IDENTIFY DEVICE command to disk `dev_no` and reads the response. Registers the disk
/// with the block device layer.
///
/// # Safety
///
/// This function must be called with interrupts enabled
unsafe fn identify_ata_device(c: &SleepMutex<AtaChannel>, dev_no: u8, block: bool) {
    unsafe {
        // The channel is unlocked again before the partitions are read below,
        // which locks it for each sector.
        let (channel_num, capacity, name) = {
            let channel: &mut AtaChannel = &mut c.lock();
            let mut id: [u8; BLOCK_SECTOR_SIZE] = [0; BLOCK_SECTOR_SIZE];

            // Send the IDENTIFY DEVICE command, wait for an interrupt indicating the device's response
            // is ready, and read the data into our buffer.
            channel.select_device_wait(dev_no, block);
            channel.issue_pio_command(ATA_IDENTIFY_DEVICE);
            channel.sem_down();

            if !channel.wait_while_busy(block) {
                channel.set_is_ata(dev_no, false);
                // println!("channel {} device {} is not ata", c.channel_num, dev_no);
                return;
            }
            channel.read_sector(&mut id);

            // Calculate capacity: the number of 28-bit LBA sectors, a 32-bit
            // value (words 60 and 61).
            let capacity: BlockSector = u32::from_le_bytes(
                id[120..124]
                    .try_into()
                    .expect("IDENTIFY capacity field is 4 bytes"),
            );
            let name = if dev_no == 0 {
                channel.get_d0_name()
            } else {
                channel.get_d1_name()
            };
            let name: String = name.iter().collect();
            (channel.get_channel_num(), capacity, name)
        };
        println!(
            "channel: {} device: {} name: {} capacity: {}M",
            channel_num,
            dev_no,
            &name,
            capacity >> 11
        );

        let mut manager = unwrap_system().block_manager.write();
        // The channel is bit 1 of the device's number (see `AtaDevice`).
        let device = Box::new(AtaDevice((channel_num << 1) | dev_no));
        let disk = manager.register_block(BlockType::Raw, &name, capacity, device);
        register_partitions(&mut manager, &disk);
    }
}
