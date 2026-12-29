//! Port I/O and the first serial port (COM1).
//!
//! The kernel writes to the port through the console ([`crate::console`]).

use core::sync::atomic::{AtomicU8, Ordering};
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

/// LSR: the transmitter can take a byte.
const LSR_THR_EMPTY: u8 = 1 << 5;

/// The number of LSR reads until the port counts as stuck. A read takes about
/// 1 us, and the slowest byte 260 us (at 38400 baud).
const MAX_LSR_READS: usize = 100_000;

/// The state of COM1: `WORKS`, `STUCK` or `ABSENT`. All writers use it.
static STATE: AtomicU8 = AtomicU8::new(WORKS);
const WORKS: u8 = 0;
/// The last byte was dropped, because the transmitter did not get empty.
const STUCK: u8 = 1;
/// The computer has no working COM1.
const ABSENT: u8 = 2;

/// Writes `byte` to I/O port `port`.
///
/// # Safety
///
/// The write must not make the device break memory safety or a driver's state.
pub(crate) unsafe fn outb(port: u16, byte: u8) {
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
pub(crate) unsafe fn inb(port: u16) -> u8 {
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
pub(crate) unsafe fn insw(port: u16, buffer: *mut u8, count: usize) {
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
pub(crate) unsafe fn outsw(port: u16, buffer: *const u8, count: usize) {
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

    /// Initializes the port now, not at the first write. Returns whether it works.
    /// If not, all writes to it do nothing.
    pub fn init(&mut self) -> bool {
        self.ensure_initialized();
        STATE.load(Ordering::Relaxed) != ABSENT
    }

    fn ensure_initialized(&mut self) {
        if self.initialized {
            return;
        }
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
        if actual != LOOPBACK_TEST {
            STATE.store(ABSENT, Ordering::Relaxed);
        }
    }
}

impl Default for SerialWriter {
    fn default() -> Self {
        Self::new()
    }
}

const LOOPBACK_TEST: u8 = 0xAE;

/// Writes one byte to COM1, once the transmitter can take it. Drops the byte if
/// the port is absent or stuck.
fn write_byte(b: u8) {
    // SAFETY: Reads only the line status, which nothing else uses.
    if wait_until_empty(&STATE, || unsafe { inb(LSR) }) {
        // SAFETY: The transmitter can take a byte.
        unsafe { outb(THR, b) };
    }
}

/// Waits until the transmitter can take a byte. Returns `false` if the port is
/// absent or stuck. Doesn't wait again for a stuck port, but uses it again when
/// it works.
fn wait_until_empty(state: &AtomicU8, mut read_lsr: impl FnMut() -> u8) -> bool {
    let reads = match state.load(Ordering::Relaxed) {
        ABSENT => return false,
        STUCK => 1,
        _ => MAX_LSR_READS,
    };
    let empty = (0..reads).any(|_| read_lsr() & LSR_THR_EMPTY != 0);
    state.store(if empty { WORKS } else { STUCK }, Ordering::Relaxed);
    empty
}

impl SerialWriter {
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        self.ensure_initialized();
        bytes.iter().copied().for_each(write_byte);
    }
}

impl fmt::Write for SerialWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_bytes(s.as_bytes());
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stuck_port_does_not_block() {
        let state = AtomicU8::new(WORKS);
        let mut reads = 0;
        let mut wait = |lsr: u8| {
            reads = 0;
            let empty = wait_until_empty(&state, || {
                reads += 1;
                lsr
            });
            (empty, reads)
        };
        assert_eq!(wait(LSR_THR_EMPTY), (true, 1));
        assert_eq!(wait(0), (false, MAX_LSR_READS));
        assert_eq!(wait(0), (false, 1), "waits only for the first byte");
        assert_eq!(wait(LSR_THR_EMPTY), (true, 1), "works again");
        assert_eq!(wait(0), (false, MAX_LSR_READS));
    }

    #[test]
    fn an_absent_port_is_not_used() {
        let state = AtomicU8::new(ABSENT);
        assert!(!wait_until_empty(&state, || unreachable!()));
    }
}
