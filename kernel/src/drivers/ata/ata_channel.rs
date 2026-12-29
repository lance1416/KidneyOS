//! ATA channels: the registers, the PIO commands and the interrupt state.
//!
//! Reference: <https://wiki.osdev.org/ATA_PIO_Mode>

use super::ata_timer::poll;
use crate::block::block_core::{BLOCK_SECTOR_SIZE, BlockSector};
use crate::block::block_error::BlockError;
use crate::interrupts::timer::sleep;
use crate::sync::wait_queue::WaitQueue;
use core::sync::atomic::{AtomicU8, Ordering};
use core::time::Duration;
use kidneyos_shared::serial::{inb, insw, outb, outsw};

// Status register bits.

/// The last command failed.
const STA_ERR: u8 = 0x01;
/// The device is ready to transfer PIO data.
const STA_DRQ: u8 = 0x08;
/// Device fault (does not set ERR).
const STA_DF: u8 = 0x20;
/// The device is ready.
const STA_RDY: u8 = 0x40;
/// The device is busy.
const STA_BSY: u8 = 0x80;

// Device register bits.

/// Selects device 1 (the slave).
const DEV_DRV: u8 = 0x10;
/// LBA addressing.
const DEV_LBA: u8 = 0x40;
/// Bits 5 and 7 must be set.
const DEV_MBS: u8 = 0xA0;

// Device control register bits.

/// Disables the interrupts of the devices.
const CTL_NIEN: u8 = 0x02;
/// Resets both devices.
const CTL_SRST: u8 = 0x04;

/// The offset of the control register from the base port (0x3F6 - 0x1F0).
const CTL_OFFSET: u16 = 0x206;

/// The number of sectors that 28-bit LBA can address.
pub const LBA28_LIMIT: BlockSector = 1 << 28;

/// The longest time that a device stays busy. The ATA standards allow 30 s for a
/// reset.
const BUSY_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest time that the channel is not idle before a command. Each command
/// waits until the device is ready, so a longer time needs a reset.
const IDLE_TIMEOUT: Duration = Duration::from_secs(1);
/// The longest time from a command to its interrupt.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// The longest time of FLUSH CACHE, as on Linux. The ATA standards allow more.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(30);

// Commands. Reference: https://wiki.osdev.org/ATA_Command_Matrix

const ATA_READ_SECTOR: u8 = 0x20;
const ATA_WRITE_SECTOR: u8 = 0x30;
const ATA_FLUSH_CACHE: u8 = 0xE7;
const ATA_IDENTIFY_DEVICE: u8 = 0xEC;

// Values of `ChannelInterrupt::state`.

/// No command waits for an interrupt.
const IRQ_IDLE: u8 = 0;
/// A command waits for its interrupt.
const IRQ_EXPECTED: u8 = 1;
/// The interrupt came, but the thread has not seen it.
const IRQ_DONE: u8 = 2;

/// The part of a channel that its interrupt handler uses. It is outside the
/// sleep lock of the channel, which an interrupt handler can't take.
pub struct ChannelInterrupt {
    /// The port of the status register.
    reg_status: u16,
    /// `IRQ_IDLE`, `IRQ_EXPECTED` or `IRQ_DONE`.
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

    /// Acknowledges the interrupt and wakes the thread that waits for it.
    /// Returns false if no command waits.
    ///
    /// # Safety
    ///
    /// The caller must be the handler of this channel's interrupt.
    pub unsafe fn handle(&self) -> bool {
        if self
            .state
            .compare_exchange(IRQ_EXPECTED, IRQ_DONE, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        // SAFETY: This channel raised the interrupt, and the read only
        // acknowledges it.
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

/// The result of [`AtaChannel::check_device_type`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceCheck {
    /// Whether the device is an ATA disk.
    pub is_ata: bool,
    /// For device 0: whether the channel can have a device 1.
    pub slave_possible: bool,
}

impl DeviceCheck {
    /// Reads the register values after a reset:
    ///
    /// - `error` is the diagnostic code: 1 if the device passed, and 0x81 if
    ///   device 0 passed and device 1 failed.
    /// - `lbam` and `lbah` are the signature: 0, 0 for PATA, 0x3C, 0xC3 for SATA,
    ///   and other values for ATAPI.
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

/// An ATA channel, which has up to two devices.
pub struct AtaChannel {
    /// 0 for the primary channel, 1 for the secondary one.
    channel_num: u8,
    /// The base I/O port.
    reg_base: u16,
    /// Which of devices 0 and 1 [`Self::reset`] found.
    present: [bool; 2],
}

// The register ports. Reference: https://wiki.osdev.org/ATA_PIO_Mode#Registers
impl AtaChannel {
    const fn reg_data(&self) -> u16 {
        self.reg_base
    }
    const fn reg_error(&self) -> u16 {
        self.reg_base + 1
    }
    /// The sector count.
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
    /// The device, and LBA bits 24-27.
    const fn reg_device(&self) -> u16 {
        self.reg_base + 6
    }
    /// The status. A read acknowledges an interrupt.
    const fn reg_status(&self) -> u16 {
        self.reg_base + 7
    }
    const fn reg_command(&self) -> u16 {
        self.reg_base + 7
    }
    /// The status. A read does not acknowledge an interrupt.
    const fn reg_alt_status(&self) -> u16 {
        self.reg_base + CTL_OFFSET
    }
    /// The device control.
    const fn reg_ctl(&self) -> u16 {
        self.reg_base + CTL_OFFSET
    }
}

impl AtaChannel {
    pub const fn new(channel_num: u8) -> Self {
        Self {
            channel_num,
            reg_base: reg_base(channel_num),
            present: [false; 2],
        }
    }

    fn interrupt(&self) -> &'static ChannelInterrupt {
        &CHANNEL_INTERRUPTS[usize::from(self.channel_num)]
    }

    fn read_reg(&self, port: u16) -> u8 {
        // SAFETY: `port` is a register of this channel. The read does not change
        // memory.
        unsafe { inb(port) }
    }

    fn write_reg(&self, port: u16, value: u8) {
        // SAFETY: `port` is a register of this channel, and the caller holds the
        // lock of the channel. In PIO mode, the device does not access memory.
        unsafe { outb(port, value) }
    }

    fn alt_status(&self) -> u8 {
        self.read_reg(self.reg_alt_status())
    }

    /// Finds the devices of the channel, and resets them. Returns which of devices
    /// 0 and 1 are present.
    ///
    /// This sleeps: call it in thread context with interrupts enabled.
    pub fn reset(&mut self) -> [bool; 2] {
        // A device is present if its registers keep their values.
        self.present = [0, 1].map(|dev_num| {
            self.select_device(dev_num);
            for (nsect, lbal) in [(0x55, 0xAA), (0xAA, 0x55), (0x55, 0xAA)] {
                self.write_reg(self.reg_nsect(), nsect);
                self.write_reg(self.reg_lbal(), lbal);
            }
            self.read_reg(self.reg_nsect()) == 0x55 && self.read_reg(self.reg_lbal()) == 0xAA
        });
        // The driver does not use a device that is not ready after this.
        let _ = self.reset_devices();
        self.present
    }

    /// Resets the devices that [`Self::reset`] found, and waits for them. The
    /// channel is usable again after a [`BlockError::Timeout`] if this gives `Ok`.
    ///
    /// This sleeps: call it in thread context with interrupts enabled.
    pub fn reset_devices(&mut self) -> Result<(), BlockError> {
        // SRST must stay set for 5 us, and the devices can take 2 ms to set BSY.
        // Interrupts are off, because the reset raises one.
        self.write_reg(self.reg_ctl(), CTL_NIEN | CTL_SRST);
        sleep(Duration::from_micros(10));
        self.write_reg(self.reg_ctl(), CTL_NIEN);
        sleep(Duration::from_millis(150));

        let mut result = Ok(());
        if self.present[0] {
            self.select_device(0);
            result = self.wait_while_busy().map(drop);
        }
        if self.present[1] {
            self.select_device(1);
            // Device 1 shows its signature after the reset.
            let ready = poll(BUSY_TIMEOUT, || {
                self.read_reg(self.reg_nsect()) == 1 && self.read_reg(self.reg_lbal()) == 1
            })
            .and_then(|()| self.wait_while_busy().map(drop));
            result = result.and(ready);
        }

        // Acknowledge pending interrupts.
        for dev_num in [0, 1] {
            if self.present[usize::from(dev_num)] {
                self.select_device(dev_num);
                self.read_reg(self.reg_status());
            }
        }
        self.write_reg(self.reg_ctl(), 0);
        result
    }

    /// Checks whether device `dev_num` is an ATA disk. Call it after a reset.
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

    /// Selects device `dev_num`. The four reads, of at least 100 ns each, give it
    /// the 400 ns that it needs to show its status.
    fn select_device(&self, dev_num: u8) {
        let dev = DEV_MBS | if dev_num == 1 { DEV_DRV } else { 0 };
        self.write_reg(self.reg_device(), dev);
        for _ in 0..4 {
            self.alt_status();
        }
    }

    /// Selects device `dev_num`, and waits for an idle channel before and after.
    fn select_device_wait(&self, dev_num: u8) -> Result<(), BlockError> {
        self.wait_until_idle()?;
        self.select_device(dev_num);
        self.wait_until_idle()
    }

    /// Sets up the transfer of one sector.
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

    fn issue_command(&self, command: u8) {
        self.interrupt()
            .state
            .store(IRQ_EXPECTED, Ordering::Release);
        self.write_reg(self.reg_command(), command);
    }

    /// Waits for the interrupt of the last command.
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
            // A late interrupt must not complete the next command.
            interrupt.state.store(IRQ_IDLE, Ordering::Release);
            Err(BlockError::Timeout)
        }
    }

    /// Waits until BSY and DRQ are clear.
    fn wait_until_idle(&self) -> Result<(), BlockError> {
        poll(IDLE_TIMEOUT, || {
            self.read_reg(self.reg_status()) & (STA_BSY | STA_DRQ) == 0
        })
    }

    /// Waits until BSY is clear, and returns the status.
    fn wait_while_busy(&self) -> Result<u8, BlockError> {
        let mut status = 0;
        poll(BUSY_TIMEOUT, || {
            status = self.alt_status();
            status & STA_BSY == 0
        })?;
        Ok(status)
    }

    /// Waits until the device is ready to transfer data. Returns `error` if the
    /// command failed.
    fn wait_for_data(&self, error: BlockError) -> Result<(), BlockError> {
        let status = self.wait_while_busy()?;
        if status & (STA_ERR | STA_DF) != 0 || status & STA_DRQ == 0 {
            return Err(error);
        }
        Ok(())
    }

    fn read_data(&self, buf: &mut [u8; BLOCK_SECTOR_SIZE]) {
        // SAFETY: `buf` has room for `BLOCK_SECTOR_SIZE / 2` words, and the port
        // is the data register of this channel.
        unsafe { insw(self.reg_data(), buf.as_mut_ptr(), BLOCK_SECTOR_SIZE / 2) };
    }

    fn write_data(&self, buf: &[u8; BLOCK_SECTOR_SIZE]) {
        // SAFETY: `buf` has `BLOCK_SECTOR_SIZE / 2` words, and the port is the
        // data register of this channel.
        unsafe { outsw(self.reg_data(), buf.as_ptr(), BLOCK_SECTOR_SIZE / 2) };
    }

    /// Sends IDENTIFY DEVICE to device `dev_num`, and returns the answer. Returns
    /// [`BlockError::Timeout`] if there is none in `timeout`.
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

    /// Makes device `dev_num` ready to transfer the data of sector `sector`.
    pub(super) fn start_read(&self, dev_num: u8, sector: BlockSector) -> Result<(), BlockError> {
        self.select_sector(dev_num, sector)?;
        self.issue_command(ATA_READ_SECTOR);
        self.wait_for_interrupt(COMMAND_TIMEOUT)?;
        self.wait_for_data(BlockError::ReadError)
    }

    /// Reads sector `sector` of device `dev_num` into `buf`.
    pub fn read_sector(
        &self,
        dev_num: u8,
        sector: BlockSector,
        buf: &mut [u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.start_read(dev_num, sector)?;
        self.read_data(buf);
        Ok(())
    }

    /// Writes `buf` to sector `sector` of device `dev_num`, and waits until the
    /// device acknowledges it.
    pub fn write_sector(
        &self,
        dev_num: u8,
        sector: BlockSector,
        buf: &[u8; BLOCK_SECTOR_SIZE],
    ) -> Result<(), BlockError> {
        self.select_sector(dev_num, sector)?;
        self.issue_command(ATA_WRITE_SECTOR);
        // The interrupt comes only after the data.
        if let Err(error) = self.wait_for_data(BlockError::WriteError) {
            self.interrupt().state.store(IRQ_IDLE, Ordering::Release);
            return Err(error);
        }
        self.write_data(buf);
        self.wait_for_write(COMMAND_TIMEOUT)
    }

    /// Writes the cache of device `dev_num` to the disk.
    pub fn flush_cache(&self, dev_num: u8) -> Result<(), BlockError> {
        self.select_device_wait(dev_num)?;
        self.issue_command(ATA_FLUSH_CACHE);
        self.wait_for_write(FLUSH_TIMEOUT)
    }

    /// Waits for the end of a command that writes to the disk.
    fn wait_for_write(&self, timeout: Duration) -> Result<(), BlockError> {
        self.wait_for_interrupt(timeout)?;
        if self.wait_while_busy()? & (STA_ERR | STA_DF) != 0 {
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
        // A CD-ROM has the signature 0x14, 0xEB, and is not ready.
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
        // A busy master with 0x81 rules out the slave.
        let master = DeviceCheck::from_registers(0, 0x81, 0, 0, STA_BSY);
        assert!(!master.slave_possible);
    }

    #[test]
    fn a_busy_or_absent_device_is_not_ata() {
        assert!(!DeviceCheck::from_registers(0, 0x01, 0, 0, STA_RDY | STA_BSY).is_ata);
        // An empty bus reads as all ones.
        assert!(!DeviceCheck::from_registers(0, 0xFF, 0xFF, 0xFF, 0xFF).is_ata);
    }
}
