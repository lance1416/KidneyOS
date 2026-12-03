//! Waits for a disk, with a timeout.

use crate::block::block_error::BlockError;
use crate::interrupts::timer::{TIMER_INTERRUPT_INTERVAL, deadline_after, sleep, ticks};
use core::time::Duration;

/// The number of checks before [`poll`] sleeps. A disk is usually ready in a few
/// microseconds, and a sleep takes a timer tick.
const QUICK_POLLS: u32 = 64;

/// Waits until `ready` returns true. Returns [`BlockError::Timeout`] after
/// `timeout`.
///
/// This sleeps: call it in thread context with interrupts enabled.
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
