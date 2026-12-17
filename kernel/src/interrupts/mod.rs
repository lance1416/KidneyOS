//! Interrupt state, exception handlers, the interrupt controllers and the timer.

pub mod handlers;
pub mod mutex_irq;
pub mod pic;
pub mod timer;

use crate::arch;

#[derive(Debug, PartialEq)]
pub enum IntrLevel {
    IntrOn,
    IntrOff,
}

pub fn intr_get_level() -> IntrLevel {
    if arch::interrupts_enabled() {
        IntrLevel::IntrOn
    } else {
        IntrLevel::IntrOff
    }
}

/// Enables interrupts.
///
/// # Panics
///
/// In a debug build, if a `hold_interrupts(IntrLevel::IntrOff)` guard or a
/// `SpinLockIrq` is held.
#[inline(always)]
#[track_caller]
pub fn intr_enable() {
    debug_assert!(
        !mutex_irq::interrupts_held_off(),
        "enabling interrupts while they are held off"
    );
    arch::enable_interrupts();
}

#[inline(always)]
pub fn intr_disable() {
    arch::disable_interrupts();
}
