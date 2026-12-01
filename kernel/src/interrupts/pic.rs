//! The 8259 programmable interrupt controllers (PICs) and the 8253/8254
//! programmable interval timer (PIT).

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use kidneyos_shared::serial::outb;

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
/// Same as [`pic_remap`]: it changes which interrupts come, and as which
/// vectors.
unsafe fn out(port: u16, byte: u8) {
    // SAFETY: The ports used here belong to the PICs and the PIT, which only
    // affect interrupt delivery (per the caller).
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
    // SAFETY: Per the caller. Each step is a byte of the PICs' initialization
    // sequence, in order.
    unsafe {
        // Send command: Begin 3-byte initialization sequence.
        out(PIC1_CMD, ICW1_INIT + ICW1_ICW4);
        io_wait();
        out(PIC2_CMD, ICW1_INIT + ICW1_ICW4);
        io_wait();

        // Send data 1: Set interrupt offset.
        out(PIC1_DATA, offset1);
        io_wait();
        out(PIC2_DATA, offset2);
        io_wait();

        // Byte 2: Configure chaining between PIC1 and PIC2.
        out(PIC1_DATA, 4);
        io_wait();
        out(PIC2_DATA, 2);
        io_wait();

        // Send data 3: Set mode.
        out(PIC1_DATA, ICW4_8086);
        io_wait();
        out(PIC2_DATA, ICW4_8086);
        io_wait();
    }
}

/// Programs the PIT to interrupt at its slowest rate, about 18.2Hz (see
/// `timer::TIMER_INTERRUPT_INTERVAL`), and unmasks all IRQs.
///
/// # Safety
///
/// Interrupts must be disabled, and the PICs remapped (see [`pic_remap`]).
pub unsafe fn init_pit() {
    // SAFETY: Per the caller.
    unsafe {
        // program the PIT
        // channel 0 (bit 6-7), lo/hi-byte (bit 4-5), rate generator (bit 1-3)
        out(0x43, 0b00110100);

        // Reload value 0xffff, low byte first.
        out(0x40, 0xff);
        out(0x40, 0xff);

        // unmask and activate all IRQs
        out(PIC1_DATA, 0x0);
        out(PIC2_DATA, 0x0);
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

/// Waits a little (an I/O cycle) for the PICs to take a command.
fn io_wait() {
    // http://wiki.osdev.org/Inline_Assembly/Examples#IO_WAIT
    // SAFETY: Nothing uses port 0x80 (the POST code port).
    unsafe { outb(0x80, 0) };
}
