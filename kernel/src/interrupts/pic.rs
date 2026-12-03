//! The 8259 programmable interrupt controllers (PICs) and the 8253/8254
//! programmable interval timer (PIT).

use kidneyos_shared::serial::{inb, outb};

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

/// Initializes the PICs, with their IRQs at vectors `offset1..offset1 + 8`
/// and `offset2..offset2 + 8`.
///
/// # Safety
///
/// Interrupts must be disabled, and the IDT must handle the new vectors
/// before they are enabled.
pub unsafe fn pic_remap(offset1: u8, offset2: u8) {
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

/// How many cycles the PIT counts down between two interrupts.
pub const PIT_RELOAD: u16 = 0xffff;

/// Programs the PIT to interrupt at its slowest rate, about 18.2Hz (see
/// `timer::TIMER_INTERRUPT_INTERVAL`), and unmasks all IRQs.
///
/// # Safety
///
/// Interrupts must be disabled, and the PICs remapped (see [`pic_remap`]).
pub unsafe fn init_pit() {
    // SAFETY: Per the caller.
    unsafe {
        // Channel 0, low byte then high byte, mode 2 (rate generator).
        out(0x43, 0b00110100);

        // The reload value, low byte first.
        let [low, high] = PIT_RELOAD.to_le_bytes();
        out(0x40, low);
        out(0x40, high);

        // Unmask all IRQs.
        out(PIC1_DATA, 0x0);
        out(PIC2_DATA, 0x0);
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

/// Tells the PICs that IRQ `irq` has been handled.
///
/// # Safety
///
/// IRQ `irq` must be being handled (and not be spurious).
pub unsafe fn send_eoi(irq: u8) {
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
