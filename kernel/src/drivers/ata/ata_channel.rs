//! An ATA channel (controller): its registers, the commands the driver sends
//! in PIO mode, and the state it shares with its interrupt handler.
//!
//! Reference: <https://wiki.osdev.org/ATA_PIO_Mode>

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::ata_timer::poll;
use crate::block::block_core::{BLOCK_SECTOR_SIZE, BlockSector};
use crate::block::block_error::BlockError;
use crate::interrupts::timer::sleep;
use crate::sync::wait_queue::WaitQueue;
use core::sync::atomic::{AtomicU8, Ordering};
use core::time::Duration;
use kidneyos_shared::serial::{inb, insw, outb, outsw};

// Status register bits ----------------------------------------------------------------------------

/// Error: the last command failed (see the error register).
const STA_ERR: u8 = 0x01;
/// Data request: the drive has PIO data to transfer, or is ready to accept it.
const STA_DRQ: u8 = 0x08;
/// Drive fault (does not set ERR).
const STA_DF: u8 = 0x20;
/// Drive ready: clear when the drive is spun down or after an error.
const STA_RDY: u8 = 0x40;
/// Busy: the drive is preparing to send or receive data.
const STA_BSY: u8 = 0x80;

// Device register bits ----------------------------------------------------------------------------

/// Selects device 1 (the slave).
const DEV_DRV: u8 = 0x10;
/// LBA addressing.
const DEV_LBA: u8 = 0x40;
/// Bits 5 and 7 must be set.
const DEV_MBS: u8 = 0xA0;

// Device control register bits --------------------------------------------------------------------

/// The devices don't raise interrupts.
const CTL_NIEN: u8 = 0x02;
/// Software reset of both devices on the channel.
const CTL_SRST: u8 = 0x04;

/// The control block registers are this far above the command block ones
/// (0x3F6 - 0x1F0).
const CTL_OFFSET: u16 = 0x206;

/// The first sector number that 28-bit LBA can't address.
pub const LBA28_LIMIT: BlockSector = 1 << 28;

// Timeouts ----------------------------------------------------------------------------------------

/// How long a device may stay busy. The ATA standards allow 30 s for a reset
/// (a disk spinning up).
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a command may take to raise its interrupt.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

// Commands ----------------------------------------------------------------------------------------
// Reference: https://wiki.osdev.org/ATA_Command_Matrix

/// READ SECTOR(S) (with retries), PIO.
const ATA_READ_SECTOR: u8 = 0x20;
/// WRITE SECTOR(S) (with retries), PIO.
const ATA_WRITE_SECTOR: u8 = 0x30;
/// IDENTIFY DEVICE, PIO.
const ATA_IDENTIFY_DEVICE: u8 = 0xEC;

// -------------------------------------------------------------------------------------------------

/// No command is waiting for an interrupt.
const IRQ_IDLE: u8 = 0;
/// A command was issued, and its interrupt hasn't come yet.
const IRQ_EXPECTED: u8 = 1;
/// The interrupt came, and the thread hasn't seen it yet.
const IRQ_DONE: u8 = 2;

/// The part of a channel that its interrupt handler uses. It isn't behind
/// the channel's `SleepMutex` (see `CHANNELS`), which the thread driving the
/// channel holds while it waits for the interrupt: an interrupt handler can't
/// wait for a sleep lock.
pub struct ChannelInterrupt {
    /// The status register, read to acknowledge the interrupt.
    reg_status: u16,
    /// `IRQ_IDLE`, `IRQ_EXPECTED` or `IRQ_DONE`. Each command sets it to
    /// expected, so an interrupt of an earlier command (one that timed out)
    /// can't complete a later one early.
    state: AtomicU8,
    /// The thread waiting for the interrupt.
    waiters: WaitQueue,
}

/// The interrupt state of each channel, by channel number.
pub static CHANNEL_INTERRUPTS: [ChannelInterrupt; 2] =
    [ChannelInterrupt::new(0), ChannelInterrupt::new(1)];

impl ChannelInterrupt {
    const fn new(channel_num: u8) -> Self {
        Self {
            reg_status: reg_base(channel_num) + 7,
            state: AtomicU8::new(IRQ_IDLE),
            waiters: WaitQueue::new(),
        }
    }

    /// Handles an interrupt from this channel: acknowledges it and wakes up
    /// the thread waiting for it. Returns false if no interrupt was expected.
    ///
    /// # Safety
    ///
    /// Must be called for this channel's interrupt.
    pub unsafe fn handle(&self) -> bool {
        // A command raises one interrupt, so any further one is spurious.
        if self
            .state
            .compare_exchange(IRQ_EXPECTED, IRQ_DONE, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        // SAFETY: Reading the status register of this channel, which the
        // caller says raised the interrupt, only acknowledges it.
        unsafe { inb(self.reg_status) };
        self.waiters.wake_all();
        true
    }
}

/// The base I/O port of channel `channel_num`.
const fn reg_base(channel_num: u8) -> u16 {
    // https://wiki.osdev.org/ATA_PIO_Mode#Primary.2FSecondary_Bus
    match channel_num {
        0 => 0x1F0,
        1 => 0x170,
        _ => panic!("there are two ATA channels"),
    }
}

/// What [`AtaChannel::check_device_type`] found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCheck {
    /// The device is an ATA disk (not absent, and not ATAPI).
    pub is_ata: bool,
    /// For device 0: a device 1 may exist on the channel.
    pub slave_possible: bool,
}

impl DeviceCheck {
    /// Decides from the registers after a reset (as Pintos does): the error
    /// register holds the diagnostic code (1: passed; 0x81: device 0 passed
    /// and device 1 failed), and the LBA mid and high registers hold the
    /// device signature (0, 0 for PATA; 0x3C, 0xC3 for SATA; ATAPI devices
    /// have other values).
    pub fn from_registers(dev_num: u8, error: u8, lbam: u8, lbah: u8, status: u8) -> Self {
        let diagnostic_passed = error == 0x01 || (error == 0x81 && dev_num == 0);
        let ready = status & STA_RDY != 0 && status & STA_BSY == 0;
        if !diagnostic_passed || !ready {
            return Self {
                is_ata: false,
                slave_possible: error != 0x81,
            };
        }
        Self {
            is_ata: matches!((lbam, lbah), (0, 0) | (0x3C, 0xC3)),
            slave_possible: true,
        }
    }
}

/// An ATA channel (aka controller). Each channel can control up to two
/// disks.
pub struct AtaChannel {
    /// 0 for the primary channel, 1 for the secondary.
    channel_num: u8,
    /// Base I/O port.
    reg_base: u16,
}

// Register ports. Reference: https://wiki.osdev.org/ATA_PIO_Mode#Registers
impl AtaChannel {
    /// Data (read/write PIO data).
    const fn reg_data(&self) -> u16 {
        self.reg_base
    }
    /// Error (read).
    const fn reg_error(&self) -> u16 {
        self.reg_base + 1
    }
    /// Sector count.
    const fn reg_nsect(&self) -> u16 {
        self.reg_base + 2
    }
    /// LBA bits 0-7.
    const fn reg_lbal(&self) -> u16 {
        self.reg_base + 3
    }
    /// LBA bits 8-15.
    const fn reg_lbam(&self) -> u16 {
        self.reg_base + 4
    }
    /// LBA bits 16-23.
    const fn reg_lbah(&self) -> u16 {
        self.reg_base + 5
    }
    /// Device select, and LBA bits 24-27.
    const fn reg_device(&self) -> u16 {
        self.reg_base + 6
    }
    /// Status (read; reading it acknowledges an interrupt).
    const fn reg_status(&self) -> u16 {
        self.reg_base + 7
    }
    /// Command (write).
    const fn reg_command(&self) -> u16 {
        self.reg_base + 7
    }
    /// Alternate status (read; doesn't acknowledge an interrupt).
    const fn reg_alt_status(&self) -> u16 {
        self.reg_base + CTL_OFFSET
    }
    /// Device control (write).
    const fn reg_ctl(&self) -> u16 {
        self.reg_base + CTL_OFFSET
    }
}

impl AtaChannel {
    pub const fn new(channel_num: u8) -> Self {
        Self {
            channel_num,
            reg_base: reg_base(channel_num),
        }
    }

    fn interrupt(&self) -> &'static ChannelInterrupt {
        &CHANNEL_INTERRUPTS[usize::from(self.channel_num)]
    }

    fn read_reg(&self, port: u16) -> u8 {
        // SAFETY: `port` is a register of this ATA channel; reading it has no
        // effect on memory.
        unsafe { inb(port) }
    }

    fn write_reg(&self, port: u16, value: u8) {
        // SAFETY: `port` is a register of this ATA channel, which this
        // driver owns (the caller holds the channel's lock); the device
        // doesn't access memory (PIO mode).
        unsafe { outb(port, value) }
    }

    fn alt_status(&self) -> u8 {
        self.read_reg(self.reg_alt_status())
    }

    /// Resets the channel, and waits for the devices on it to finish the
    /// reset. Returns which devices (0 and 1) are present.
    ///
    /// Thread context only, with interrupts enabled (it sleeps).
    pub fn reset(&mut self) -> [bool; 2] {
        // The reset sequence depends on which devices are present, so find
        // out first: a present device keeps what is written to its
        // registers.
        let present = [0, 1].map(|dev_num| {
            self.select_device(dev_num);
            for (nsect, lbal) in [(0x55, 0xAA), (0xAA, 0x55), (0x55, 0xAA)] {
                self.write_reg(self.reg_nsect(), nsect);
                self.write_reg(self.reg_lbal(), lbal);
            }
            self.read_reg(self.reg_nsect()) == 0x55 && self.read_reg(self.reg_lbal()) == 0xAA
        });

        // Soft reset (which selects device 0). SRST must stay set for at
        // least 5 us, and the devices may take 2 ms to set BSY; one timer
        // tick is plenty for both. The devices' interrupts stay off until
        // the reset is over, since the reset raises one that no command
        // expects.
        self.write_reg(self.reg_ctl(), CTL_NIEN | CTL_SRST);
        sleep(Duration::from_micros(10));
        self.write_reg(self.reg_ctl(), CTL_NIEN);
        sleep(Duration::from_millis(150));

        if present[0] {
            self.select_device(0);
            let _ = self.wait_while_busy();
        }
        if present[1] {
            self.select_device(1);
            // Device 1 has finished its reset when it shows its signature.
            let _ = poll(BUSY_TIMEOUT, || {
                self.read_reg(self.reg_nsect()) == 1 && self.read_reg(self.reg_lbal()) == 1
            });
            let _ = self.wait_while_busy();
        }

        // Reading the status register clears an interrupt that is pending.
        for dev_num in [0, 1] {
            if present[usize::from(dev_num)] {
                self.select_device(dev_num);
                self.read_reg(self.reg_status());
            }
        }
        self.write_reg(self.reg_ctl(), 0);
        present
    }

    /// Checks whether device `dev_num` is an ATA disk, from its registers
    /// after a reset.
    pub fn check_device_type(&self, dev_num: u8) -> DeviceCheck {
        self.select_device(dev_num);
        DeviceCheck::from_registers(
            dev_num,
            self.read_reg(self.reg_error()),
            self.read_reg(self.reg_lbam()),
            self.read_reg(self.reg_lbah()),
            self.read_reg(self.reg_status()),
        )
    }

    /// Selects device `dev_num`, and waits the 400 ns that the device needs
    /// to show its status: four reads of the alternate status register take
    /// at least 100 ns each.
    fn select_device(&self, dev_num: u8) {
        let dev = DEV_MBS | if dev_num == 1 { DEV_DRV } else { 0 };
        self.write_reg(self.reg_device(), dev);
        for _ in 0..4 {
            self.alt_status();
        }
    }

    /// Selects device `dev_num` once the channel is idle, and waits for the
    /// channel to be idle again.
    fn select_device_wait(&self, dev_num: u8) -> Result<(), BlockError> {
        self.wait_until_idle()?;
        self.select_device(dev_num);
        self.wait_until_idle()
    }

    /// Selects device `dev_num` and sector `sector` (28-bit LBA), to transfer
    /// one sector.
    // The LBA is split into 8-bit register writes.
    #[expect(
        clippy::cast_possible_truncation,
        reason = "each register takes 8 bits of the LBA"
    )]
    fn select_sector(&self, dev_num: u8, sector: BlockSector) -> Result<(), BlockError> {
        if sector >= LBA28_LIMIT {
            return Err(BlockError::SectorOutOfBounds);
        }
        self.select_device_wait(dev_num)?;
        let device = DEV_MBS | DEV_LBA | if dev_num == 1 { DEV_DRV } else { 0 };
        self.write_reg(self.reg_device(), device | (sector >> 24) as u8);
        self.write_reg(self.reg_nsect(), 1);
        self.write_reg(self.reg_lbal(), sector as u8);
        self.write_reg(self.reg_lbam(), (sector >> 8) as u8);
        self.write_reg(self.reg_lbah(), (sector >> 16) as u8);
        Ok(())
    }

    /// Writes `command`, and expects its interrupt.
    fn issue_command(&self, command: u8) {
        self.interrupt()
            .state
            .store(IRQ_EXPECTED, Ordering::Release);
        self.write_reg(self.reg_command(), command);
    }

    /// Waits for the interrupt of the last command, for at most `timeout`.
    fn wait_for_interrupt(&self, timeout: Duration) -> Result<(), BlockError> {
        let interrupt = self.interrupt();
        let done = interrupt.waiters.wait_until_timeout(timeout, || {
            interrupt
                .state
                .compare_exchange(IRQ_DONE, IRQ_IDLE, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        });
        if done {
            Ok(())
        } else {
            // A late interrupt is then spurious.
            interrupt.state.store(IRQ_IDLE, Ordering::Release);
            Err(BlockError::Timeout)
        }
    }

    /// Waits until the channel is idle: BSY and DRQ clear.
    fn wait_until_idle(&self) -> Result<(), BlockError> {
        poll(BUSY_TIMEOUT, || {
            self.read_reg(self.reg_status()) & (STA_BSY | STA_DRQ) == 0
        })
    }

    /// Waits until BSY is clear, and returns the status then.
    fn wait_while_busy(&self) -> Result<u8, BlockError> {
        let mut status = 0;
        poll(BUSY_TIMEOUT, || {
            status = self.alt_status();
            status & STA_BSY == 0
        })?;
        Ok(status)
    }

    /// Waits until the device is ready to transfer data (DRQ set), or fails
    /// with `error` if the command failed.
    fn wait_for_data(&self, error: BlockError) -> Result<(), BlockError> {
        let status = self.wait_while_busy()?;
        if status & (STA_ERR | STA_DF) != 0 || status & STA_DRQ == 0 {
            return Err(error);
        }
        Ok(())
    }

    /// Reads a sector of data from the data register.
    fn read_data(&self, buf: &mut [u8; BLOCK_SECTOR_SIZE]) {
        // SAFETY: `buf` has room for BLOCK_SECTOR_SIZE bytes, which is
        // BLOCK_SECTOR_SIZE / 2 words; the port is this channel's data
        // register.
        unsafe { insw(self.reg_data(), buf.as_mut_ptr(), BLOCK_SECTOR_SIZE / 2) };
    }

    /// Writes a sector of data to the data register.
    fn write_data(&self, buf: &[u8; BLOCK_SECTOR_SIZE]) {
        // SAFETY: `buf` holds BLOCK_SECTOR_SIZE bytes, which is
        // BLOCK_SECTOR_SIZE / 2 words; the port is this channel's data
        // register.
        unsafe { outsw(self.reg_data(), buf.as_ptr(), BLOCK_SECTOR_SIZE / 2) };
    }

    /// Sends IDENTIFY DEVICE to device `dev_num`, and returns its answer.
    /// Fails with [`BlockError::Timeout`] if the device doesn't answer in
    /// `timeout`.
    pub fn identify(
        &self,
        dev_num: u8,
        timeout: Duration,
    ) -> Result<[u8; BLOCK_SECTOR_SIZE], BlockError> {
        self.select_device_wait(dev_num)?;
        self.issue_command(ATA_IDENTIFY_DEVICE);
        self.wait_for_interrupt(timeout)?;
        self.wait_for_data(BlockError::ReadError)?;
        let mut id = [0; BLOCK_SECTOR_SIZE];
        self.read_data(&mut id);
        Ok(id)
    }

    /// Reads sector `sector` of device `dev_num` into `buf`.
    pub fn read_sector(
        &self,
        dev_num: u8,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.select_sector(dev_num, sector)?;
        self.issue_command(ATA_READ_SECTOR);
        self.wait_for_interrupt(COMMAND_TIMEOUT)?;
        self.wait_for_data(BlockError::ReadError)?;
        self.read_data(buf);
        Ok(())
    }

    /// Writes `buf` to sector `sector` of device `dev_num`, and returns once
    /// the device has acknowledged it.
    pub fn write_sector(
        &self,
        dev_num: u8,
        sector: BlockSector,
        buf: &[u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.select_sector(dev_num, sector)?;
        self.issue_command(ATA_WRITE_SECTOR);
        // The interrupt comes after the data, so a failure here must not
        // leave it expected.
        if let Err(error) = self.wait_for_data(BlockError::WriteError) {
            self.interrupt().state.store(IRQ_IDLE, Ordering::Release);
            return Err(error);
        }
        self.write_data(buf);
        self.wait_for_interrupt(COMMAND_TIMEOUT)?;
        if self.alt_status() & (STA_ERR | STA_DF) != 0 {
            return Err(BlockError::WriteError);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pata_disk_is_ata() {
        let check = DeviceCheck::from_registers(0, 0x01, 0, 0, STA_RDY);
        assert_eq!(
            check,
            DeviceCheck {
                is_ata: true,
                slave_possible: true
            }
        );
        assert!(DeviceCheck::from_registers(1, 0x01, 0x3C, 0xC3, STA_RDY).is_ata);
    }

    #[test]
    fn an_atapi_master_still_allows_a_slave() {
        // A CD-ROM: its signature is 0x14, 0xEB, and it isn't ready.
        let check = DeviceCheck::from_registers(0, 0x01, 0x14, 0xEB, 0);
        assert_eq!(
            check,
            DeviceCheck {
                is_ata: false,
                slave_possible: true
            }
        );
    }

    #[test]
    fn a_failed_slave_is_reported_by_the_master() {
        let master = DeviceCheck::from_registers(0, 0x81, 0, 0, STA_RDY);
        assert!(master.is_ata);
        let slave = DeviceCheck::from_registers(1, 0x81, 0, 0, STA_RDY);
        assert!(!slave.is_ata);
        // A master that isn't usable and reports 0x81 rules out the slave.
        let master = DeviceCheck::from_registers(0, 0x81, 0, 0, STA_BSY);
        assert!(!master.slave_possible);
    }

    #[test]
    fn a_busy_or_absent_device_is_not_ata() {
        assert!(!DeviceCheck::from_registers(0, 0x01, 0, 0, STA_RDY | STA_BSY).is_ata);
        // Nothing on the bus reads as all ones.
        assert!(!DeviceCheck::from_registers(0, 0xFF, 0xFF, 0xFF, 0xFF).is_ata);
    }
}
