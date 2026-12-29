//! The 8259 programmable interrupt controllers (PICs) and the 8253/8254
//! programmable interval timer (PIT).

use crate::serial::{inb, outb};

pub const PIC1_OFFSET: u8 = 0x20;
pub const PIC2_OFFSET: u8 = PIC1_OFFSET + 8;

const PIC1_CMD: u16 = 0x20;
const PIC1_DATA: u16 = 0x21;
const PIC2_CMD: u16 = 0xa0;
const PIC2_DATA: u16 = 0xa1;

const ICW1_ICW4: u8 = 0x01; /* Indicates that ICW4 will be present */
const ICW1_INIT: u8 = 0x10; /* Initialization - required! */
const ICW4_8086: u8 = 0x01; /* 8086/88 (MCS-80/85) mode */

const PIC_EOI: u8 = 0x20; /* End-of-interrupt command code */

/// Sends `byte` to the I/O port `port` of the PICs or the PIT.
///
/// # Safety
///
/// `byte` must be valid for the port at this point.
unsafe fn out(port: u16, byte: u8) {
    // SAFETY: The ports belong to the PICs and the PIT. Per the caller.
    unsafe { outb(port, byte) };
}

/// OCW3: the next read of the command port returns the IRQs in service.
const OCW3_READ_IN_SERVICE: u8 = 0x0B;

/// Initializes the PICs, with their IRQs at vectors `offset1..offset1 + 8`
/// and `offset2..offset2 + 8`.
///
/// # Safety
///
/// Interrupts must be disabled, and the IDT must handle the new vectors
/// before they are enabled.
pub(crate) unsafe fn pic_remap(offset1: u8, offset2: u8) {
    // SAFETY: Per the caller. The bytes are the PICs' initialization sequence.
    unsafe {
        // ICW1: start the initialization.
        out(PIC1_CMD, ICW1_INIT + ICW1_ICW4);
        io_wait();
        out(PIC2_CMD, ICW1_INIT + ICW1_ICW4);
        io_wait();

        // ICW2: the vector offset.
        out(PIC1_DATA, offset1);
        io_wait();
        out(PIC2_DATA, offset2);
        io_wait();

        // ICW3: PIC2 is at IRQ 2 of PIC1.
        out(PIC1_DATA, 4);
        io_wait();
        out(PIC2_DATA, 2);
        io_wait();

        // ICW4: the mode.
        out(PIC1_DATA, ICW4_8086);
        io_wait();
        out(PIC2_DATA, ICW4_8086);
        io_wait();
    }
}

/// How many cycles the PIT counts down between two interrupts: 10 ms.
pub const PIT_RELOAD: u16 = 11932;

/// The IRQs that have a driver: the timer, the keyboard, PIC2 and the two IDE
/// channels.
const USED_IRQS: u16 = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 14 | 1 << 15;

/// Programs the PIT to interrupt at 100 Hz (see
/// `timer::TIMER_INTERRUPT_INTERVAL`), and unmasks the IRQs in use.
///
/// # Safety
///
/// Interrupts must be disabled, and the PICs remapped (see [`pic_remap`]).
pub(crate) unsafe fn init_pit() {
    // SAFETY: Per the caller.
    unsafe {
        // Channel 0, low byte then high byte, mode 2 (rate generator).
        out(0x43, 0b00110100);

        // The reload value, low byte first.
        let [low, high] = PIT_RELOAD.to_le_bytes();
        out(0x40, low);
        out(0x40, high);

        // A set bit masks an IRQ.
        let [mask1, mask2] = (!USED_IRQS).to_le_bytes();
        out(PIC1_DATA, mask1);
        out(PIC2_DATA, mask2);
    }
}

/// The cycles that the PIT has left until its next interrupt.
///
/// Call it with interrupts masked, so that no other read comes in between.
pub fn pit_count() -> u16 {
    // SAFETY: Latches the count of channel 0, and reads it, low byte first.
    unsafe {
        out(0x43, 0);
        u16::from_le_bytes([inb(0x40), inb(0x40)])
    }
}

/// Whether the interrupt of IRQ `irq` is spurious: its PIC had no IRQ for the
/// CPU any more, and sent its last one (7 or 15).
///
/// Call it in the interrupt handler, before [`send_eoi`].
pub(crate) fn is_spurious(irq: u8) -> bool {
    let port = match irq {
        7 => PIC1_CMD,
        15 => PIC2_CMD,
        _ => return false,
    };
    // SAFETY: Only reads the IRQs in service.
    unsafe {
        out(port, OCW3_READ_IN_SERVICE);
        inb(port) & (1 << 7) == 0
    }
}

/// Tells the PICs that IRQ `irq` has been handled.
///
/// # Safety
///
/// IRQ `irq` must be being handled (and not be spurious).
pub(crate) unsafe fn send_eoi(irq: u8) {
    // SAFETY: Per the caller.
    unsafe {
        if irq >= 8 {
            out(PIC2_CMD, PIC_EOI);
        }

        out(PIC1_CMD, PIC_EOI);
    }
}

/// Waits one I/O cycle, so that the PICs can process a command.
fn io_wait() {
    // SAFETY: Nothing uses port 0x80 (the POST code port).
    unsafe { outb(0x80, 0) };
}

#[cfg(target_os = "none")]
mod ktests {
    use super::{
        OCW3_READ_IN_SERVICE, PIC_EOI, PIC1_CMD, PIC2_CMD, PIC2_DATA, inb, out, outb, send_eoi,
    };
    use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
    use core::arch::asm;

    /// The next read returns the pending IRQs.
    const OCW3_READ_PENDING: u8 = 0x0A;
    /// The next read puts the first pending IRQ in service, as the CPU does
    /// when it takes an interrupt.
    const OCW3_POLL: u8 = 0x0C;

    fn read(port: u16, command: u8) -> u8 {
        // SAFETY: The tests mask interrupts, and end the IRQs that a poll puts
        // in service.
        unsafe {
            out(port, command);
            inb(port)
        }
    }

    fn wait_until_pending(port: u16, irqs: u8) {
        while read(port, OCW3_READ_PENDING) & irqs == 0 {}
    }

    fn rtc_register(register: u8) -> u8 {
        // SAFETY: The tests mask interrupts. Only the test uses the RTC's
        // interrupt, whose flags a read can clear.
        unsafe {
            outb(0x70, register);
            inb(0x71)
        }
    }

    kernel_test! {
        /// A spurious IRQ 7 doesn't end the IRQ that is in service.
        fn spurious_irq_7_is_not_acknowledged() {
            let _interrupts = hold_interrupts(IntrLevel::IntrOff);
            wait_until_pending(PIC1_CMD, 1 << 0);
            read(PIC1_CMD, OCW3_POLL);
            assert_eq!(read(PIC1_CMD, OCW3_READ_IN_SERVICE), 1 << 0);
            // SAFETY: The handler of IRQ 7, which no device has raised.
            unsafe { asm!("int 0x27") };
            let in_service = read(PIC1_CMD, OCW3_READ_IN_SERVICE);
            // SAFETY: The poll put IRQ 0 in service.
            unsafe { send_eoi(0) };
            assert_eq!(in_service, 1 << 0);
        }
    }

    kernel_test! {
        /// A spurious IRQ 15 ends the IRQ of PIC1 that PIC2 raised, but not the
        /// IRQ of PIC2 that is in service.
        fn spurious_irq_15_is_acknowledged_on_pic1_only() {
            const STATUS_B: u8 = 0x0B;
            const STATUS_C: u8 = 0x0C;
            const PERIODIC_INTERRUPT: u8 = 1 << 6;

            let _interrupts = hold_interrupts(IntrLevel::IntrOff);
            // SAFETY: Interrupts are masked, and the mask is restored below.
            let mask = unsafe {
                let mask = inb(PIC2_DATA);
                out(PIC2_DATA, mask & !(1 << 0));
                mask
            };
            // Make the RTC raise IRQ 8, the first of PIC2.
            rtc_register(STATUS_C);
            let status_b = rtc_register(STATUS_B);
            // SAFETY: `rtc_register` selected status register B.
            unsafe { outb(0x71, status_b | PERIODIC_INTERRUPT) };
            wait_until_pending(PIC2_CMD, 1 << 0);
            rtc_register(STATUS_B);
            // SAFETY: As above.
            unsafe { outb(0x71, status_b) };

            read(PIC1_CMD, OCW3_POLL);
            read(PIC2_CMD, OCW3_POLL);
            assert_ne!(read(PIC1_CMD, OCW3_READ_IN_SERVICE), 0);
            assert_eq!(read(PIC2_CMD, OCW3_READ_IN_SERVICE), 1 << 0);
            // SAFETY: The handler of IRQ 15, which no device has raised.
            unsafe { asm!("int 0x2F") };
            let in_service = [PIC1_CMD, PIC2_CMD].map(|port| read(port, OCW3_READ_IN_SERVICE));
            // SAFETY: The poll put IRQ 8 in service, and the handler must have
            // ended the IRQ of PIC1. The mask is the earlier one.
            unsafe {
                out(PIC2_CMD, PIC_EOI);
                out(PIC2_DATA, mask);
            }
            rtc_register(STATUS_C);
            assert_eq!(in_service, [0, 1 << 0]);
        }
    }
}
