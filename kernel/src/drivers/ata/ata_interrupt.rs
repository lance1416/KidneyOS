use crate::drivers::ata::ata_channel::CHANNEL_INTERRUPTS;
use kidneyos_shared::eprintln;

/// Handles IRQ 14 (primary channel) or 15 (secondary channel).
pub fn on_ide_interrupt(irq: u8) {
    let channel_num = match irq {
        14 => 0,
        15 => 1,
        _ => return,
    };
    // SAFETY: `irq` is the interrupt of this channel.
    if !unsafe { CHANNEL_INTERRUPTS[channel_num].handle() } {
        eprintln!("IDE: Spurious interrupt on channel {channel_num} (ide{channel_num})");
    }
}
