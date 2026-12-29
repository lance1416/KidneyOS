//! Switching from one thread to another.

use super::thread_control_block::{ThreadControlBlock, ThreadStatus};
use super::thread_functions::clean_up_thread;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::system::threads;
use crate::task;
use alloc::boxed::Box;

/// Switches from the running thread to `next`, a ready thread from the
/// scheduler. Returns when the running thread runs again (never, if it is
/// dying). Interrupts must be disabled.
///
/// The thread switched from gets `status` (`Ready`, `Blocked` or `Dying`). It
/// goes back to the scheduler, or is freed if it is dying.
pub fn switch_threads(status: ThreadStatus, mut next: Box<ThreadControlBlock>) {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);
    let threads = threads();

    next.start_running();
    next.address_space().load();
    let task = next.task().clone();
    let mut previous = threads
        .running_thread
        .lock()
        .replace(next)
        .expect("a thread runs");
    previous.stop_running(status);
    *threads.switched_out.lock() = Some(previous);

    // A dying thread's stack must own nothing now.
    task::switch_to(task);
    finish_switch();
}

/// Ends a switch, in the thread switched to: puts the thread switched from back
/// in the scheduler, or frees it if it is dying. Interrupts must be disabled.
pub fn finish_switch() {
    let threads = threads();
    let previous = threads.switched_out.lock().take();
    let previous = previous.expect("a switch from a thread");
    if previous.status() == ThreadStatus::Dying {
        clean_up_thread(previous);
    } else {
        threads.scheduler.lock().push(previous);
    }
}
