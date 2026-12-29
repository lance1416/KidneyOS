//! Port I/O for drivers.

use crate::serial::{inb, insw, outb, outsw};

/// The I/O ports that drivers can use. A write to another port can break memory
/// safety: for example, a device could start to use DMA.
const DRIVER_PORTS: [(u16, u16); 7] = [
    (0x60, 0x60), // the keyboard's data
    (COMMAND, COMMAND),
    (0x70, 0x71),   // the RTC
    (0x170, 0x177), // the secondary ATA channel
    (0x1F0, 0x1F7), // the primary ATA channel
    (0x376, 0x376), // the control registers of the ATA channels
    (0x3F6, 0x3F6),
];

/// The status and command port of the keyboard controller. A command can turn
/// off address line 20, which changes what is at an address, so drivers can only
/// read it.
const COMMAND: u16 = 0x64;

const fn is_driver_port(port: u16) -> bool {
    let mut index = 0;
    while index < DRIVER_PORTS.len() {
        let (first, last) = DRIVER_PORTS[index];
        if first <= port && port <= last {
            return true;
        }
        index += 1;
    }
    false
}

/// An I/O port that a driver can use without a risk for memory safety.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoPort(u16);

impl IoPort {
    /// The port `port`.
    ///
    /// # Panics
    ///
    /// If the port isn't in `DRIVER_PORTS`.
    pub const fn new(port: u16) -> Self {
        assert!(is_driver_port(port), "not an I/O port for drivers");
        Self(port)
    }

    fn assert_writable(self) {
        assert_ne!(self.0, COMMAND, "drivers can't write to this port");
    }

    /// Reads a byte. This can change the state of the device.
    pub fn read(self) -> u8 {
        // SAFETY: The port is in `DRIVER_PORTS`, so its device can't break
        // memory safety.
        unsafe { inb(self.0) }
    }

    /// Writes a byte.
    ///
    /// # Panics
    ///
    /// If the port is the command port of the keyboard controller.
    pub fn write(self, value: u8) {
        self.assert_writable();
        // SAFETY: As in `read`.
        unsafe { outb(self.0, value) };
    }

    /// Fills `words` with 16-bit reads.
    pub fn read_words(self, words: &mut [[u8; 2]]) {
        // SAFETY: As in `read`, and `words` has room for the words.
        unsafe { insw(self.0, words.as_mut_ptr().cast(), words.len()) };
    }

    /// Writes `words` with 16-bit writes.
    ///
    /// # Panics
    ///
    /// As for [`write`](Self::write).
    pub fn write_words(self, words: &[[u8; 2]]) {
        self.assert_writable();
        // SAFETY: As in `read`, and `words` has the words.
        unsafe { outsw(self.0, words.as_ptr().cast(), words.len()) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[should_panic = "not an I/O port for drivers"]
    fn drivers_cannot_configure_pci() {
        IoPort::new(0xCF8);
    }

    #[test]
    #[should_panic = "can't write"]
    fn drivers_cannot_send_controller_commands() {
        IoPort::new(COMMAND).write(0xD1);
    }
}
