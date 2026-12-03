//! Port I/O and the first serial port (COM1).
//!
//! The kernel writes to the port through the console ([`crate::console`]).

use core::{arch::asm, fmt};

/// Writes to COM1. Only the console has one.
pub struct SerialWriter {
    initialized: bool,
}

const IO_BASE: u16 = 0x3f8;
const RBR: u16 = IO_BASE; // Receiver Buffer Reg (read-only)
const THR: u16 = IO_BASE; // Transmitter Holding Reg (write-only)
const IER: u16 = IO_BASE + 1; // Interrupt Enable Reg
const FCR: u16 = IO_BASE + 2; // FIFO Control Reg (write-only)
const LCR: u16 = IO_BASE + 3; // Line Control Register
const MCR: u16 = IO_BASE + 4; // MODEM Control Register
const LSR: u16 = IO_BASE + 5; // Line Status Register (read-only)

/// Writes `byte` to I/O port `port`.
///
/// # Safety
///
/// The write must not make the device break memory safety or a driver's state.
pub unsafe fn outb(port: u16, byte: u8) {
    // SAFETY: Per the caller. Not `nomem`: a port write must stay ordered with
    // memory accesses. For example, a driver sets a flag for its interrupt
    // handler before it starts the device.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") byte, options(nostack, preserves_flags));
    }
}

/// Reads a byte from I/O port `port`.
///
/// # Safety
///
/// As for [`outb`]: a read can also change the state of a device (for example,
/// it removes a byte from a FIFO).
pub unsafe fn inb(port: u16) -> u8 {
    let res: u8;
    // SAFETY: Per the caller. Not `nomem`, as in `outb`.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") res, options(nostack, preserves_flags));
    }
    res
}

/// Reads `count` words (of 2 bytes) from I/O port `port` into `buffer`.
///
/// # Safety
///
/// As for [`inb`]. `buffer` must be valid for writes of `count` words.
pub unsafe fn insw(port: u16, buffer: *mut u8, count: usize) {
    // SAFETY: Per the caller. The direction flag is clear, as the ABI requires.
    unsafe {
        asm!(
            "rep insw",
            in("dx") port,
            inout("rdi") buffer => _,
            inout("rcx") count => _,
            options(nostack, preserves_flags),
        );
    }
}

/// Writes `count` words (of 2 bytes) from `buffer` to I/O port `port`.
///
/// # Safety
///
/// As for [`outb`]. `buffer` must be valid for reads of `count` words.
pub unsafe fn outsw(port: u16, buffer: *const u8, count: usize) {
    // SAFETY: Per the caller. The direction flag is clear, as the ABI requires.
    unsafe {
        asm!(
            "rep outsw",
            in("dx") port,
            inout("rsi") buffer => _,
            inout("rcx") count => _,
            options(nostack, preserves_flags, readonly),
        );
    }
}

impl SerialWriter {
    /// A writer for a port that isn't initialized.
    pub const fn new() -> Self {
        Self { initialized: false }
    }

    /// Initializes the port now, not at the first write.
    pub fn init(&mut self) {
        self.ensure_initialized();
    }

    fn ensure_initialized(&mut self) {
        if self.initialized {
            return;
        }
        // Set it first: the panic below also prints.
        self.initialized = true;

        // SAFETY: The initialization sequence of a 16550 UART
        // (https://wiki.osdev.org/Serial_Ports#Initialization), on the ports of
        // COM1, which nothing else uses.
        let actual = unsafe {
            outb(IER, 0x00); // No interrupts.
            outb(LCR, 0x80); // Set the baud rate divisor:
            outb(THR, 0x03); // 3 (38400 baud), low byte,
            outb(IER, 0x00); // high byte.
            outb(LCR, 0x03); // 8 bits, no parity, one stop bit.
            outb(FCR, 0xC7); // FIFOs on and cleared, 14-byte threshold.
            outb(MCR, 0x0B); // IRQs enabled, RTS/DSR set.
            outb(MCR, 0x1E); // Loopback.
            // Check that the port works: write a byte and read it back.
            outb(THR, LOOPBACK_TEST);
            let actual = inb(RBR);
            outb(MCR, 0x0F); // Normal operation.
            actual
        };
        assert_eq!(
            actual, LOOPBACK_TEST,
            "faulty serial, expected {LOOPBACK_TEST:#X}, got {actual:#X}"
        );
    }
}

impl Default for SerialWriter {
    fn default() -> Self {
        Self::new()
    }
}

const LOOPBACK_TEST: u8 = 0xAE;

/// Writes one byte to COM1, once the transmitter can take it.
fn write_byte(b: u8) {
    // SAFETY: Waits until the transmitter is empty (LSR bit 5), and gives it the
    // byte.
    unsafe {
        while inb(LSR) & 0x20 == 0 {}
        outb(THR, b);
    }
}

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.ensure_initialized();
        s.bytes().for_each(write_byte);
        Ok(())
    }
}

/// Writes to COM1 without a lock, for when the console is held (see
/// [`crate::console`]). The output can mix with the interrupted message.
pub struct RawSerial;

impl fmt::Write for RawSerial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        s.bytes().for_each(write_byte);
        Ok(())
    }
}
