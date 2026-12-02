//! Waiting for the disk with a timeout: a few quick polls of a status
//! register, and then timer sleeps (the thread blocks, and others run) until
//! the condition holds or the time is up. Nothing here spins for long, and
//! nothing waits with interrupts masked.

use crate::block::block_error::BlockError;
use crate::interrupts::timer::{TIMER_INTERRUPT_INTERVAL, deadline_after, sleep, ticks};
use core::time::Duration;

/// How many times [`poll`] checks before it sleeps. A disk is usually ready
/// at once, or within a few microseconds (each check is a port read), so
/// this avoids a sleep of a whole timer tick in the common case.
const QUICK_POLLS: u32 = 64;

/// Waits until `ready` returns true, for at most `timeout`. Returns
/// [`BlockError::Timeout`] if it doesn't.
///
/// Thread context only, with interrupts enabled.
pub fn poll(timeout: Duration, mut ready: impl FnMut() -> bool) -> Result<(), BlockError> {
    for _ in 0..QUICK_POLLS {
        if ready() {
            return Ok(());
        }
        core::hint::spin_loop();
    }
    let deadline = deadline_after(timeout);
    loop {
        if ready() {
            return Ok(());
        }
        if ticks() >= deadline {
            return Err(BlockError::Timeout);
        }
        sleep(TIMER_INTERRUPT_INTERVAL);
    }
}
