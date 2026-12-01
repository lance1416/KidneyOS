//! Port I/O and the first serial port (COM1).
//!
//! The kernel reaches the serial writer through the console
//! ([`crate::console`]), never directly.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::{arch::asm, fmt};

/// Writes to COM1. It only has state for initialization; the console owns
/// the one instance.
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
/// Writing to a port can change the state of any device, so the caller must
/// know what the device does with it.
pub unsafe fn outb(port: u16, byte: u8) {
    // SAFETY: Per the caller. `out` touches no flags and no stack.
    //
    // No `nomem`: a port write must stay ordered with memory accesses. For
    // example, a driver sets "an interrupt is expected" in memory and then
    // starts the device with `out`; if the compiler moved the store after the
    // `out`, the interrupt handler could miss it.
    unsafe {
        asm!("out dx, al", in("dx") port, in("al") byte, options(nostack, preserves_flags));
    }
}

/// Reads a byte from I/O port `port`.
///
/// # Safety
///
/// Reading from a port can change the state of a device (for example, it
/// takes a byte out of a FIFO), so the caller must know what the device does.
pub unsafe fn inb(port: u16) -> u8 {
    let res: u8;
    // SAFETY: Per the caller. `in` touches no flags and no stack. No `nomem`,
    // for the reason in `outb`: device state read here can depend on memory
    // written before.
    unsafe {
        asm!("in al, dx", in("dx") port, out("al") res, options(nostack, preserves_flags));
    }
    res
}

/// Wrapper for assembly function insw - input from port to string.
///
/// Reads `count` words from I/O port `port` into `buffer`.
///
/// # Safety
///
/// * The caller must ensure that the port is a valid port to read from.
/// * They also need to ensure the buffer is valid and has enough space to store the data.
pub unsafe fn insw(port: u16, buffer: *mut u8, count: usize) {
    // SAFETY: Per the caller. `rep insw` writes to [rdi], counting down
    // rcx; the direction flag is clear, as the ABI requires.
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

/// Wrapper for assembly function outsw - output string to port.
///
/// Writes `count` words from `buffer` to I/O port `port`.
///
/// # Safety
///
/// The caller must ensure that the port is a valid port to write to.
/// They also need to ensure the buffer is valid and has appropriate size to write to the port.
pub unsafe fn outsw(port: u16, buffer: *const u8, count: usize) {
    // SAFETY: Per the caller. `rep outsw` reads from [rsi], counting down
    // rcx.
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
    /// A writer for a port that is not initialized yet.
    pub const fn new() -> Self {
        Self { initialized: false }
    }

    /// Initializes the serial port (COM1) now rather than on the first write.
    pub fn init(&mut self) {
        self.ensure_initialized();
    }

    fn ensure_initialized(&mut self) {
        if self.initialized {
            return;
        }
        // Set first: if the check below panics, the panic message must not
        // start the initialization again.
        self.initialized = true;

        // https://wiki.osdev.org/Serial_Ports#Initialization
        // SAFETY: The standard initialization sequence of a 16550 UART, on
        // the ports of COM1, which nothing else uses.
        let actual = unsafe {
            outb(IER, 0x00); // No interrupts.
            outb(LCR, 0x80); // Set the baud rate divisor:
            outb(THR, 0x03); // 3 (38400 baud), low byte,
            outb(IER, 0x00); // high byte.
            outb(LCR, 0x03); // 8 bits, no parity, one stop bit.
            outb(FCR, 0xC7); // FIFOs on and cleared, 14-byte threshold.
            outb(MCR, 0x0B); // IRQs enabled, RTS/DSR set.
            outb(MCR, 0x1E); // Loopback.
            // Confirm that serial is working by writing a byte and reading
            // it back.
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
    // SAFETY: Waits until the transmitter holding register is empty (LSR bit
    // 5), then writes the byte to it. Neither changes any other state.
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

/// Writes to COM1 without any state or lock, for when the console is held by
/// the code that was interrupted (see [`crate::console`]). Output can mix
/// with the interrupted message, but nothing is lost or corrupted in memory.
pub struct RawSerial;

impl fmt::Write for RawSerial {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        s.bytes().for_each(write_byte);
        Ok(())
    }
}
