//! Blocking and waking threads.

use super::scheduling::{scheduler_yield_and_block, thread_queues};
use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
use crate::system::threads;
use crate::threading::process::Tid;

/// Blocks the running thread until [`thread_wakeup`] is called for it. Returns at
/// once if it was called since the thread last slept, so no wakeup is lost.
///
/// It may return early: check the condition again afterwards.
pub fn thread_sleep() {
    scheduler_yield_and_block();
}

/// Makes the thread `tid` runnable if it is blocked, and otherwise makes its
/// next [`thread_sleep`] return at once. Does nothing if it doesn't exist.
pub fn thread_wakeup(tid: Tid) {
    wake_thread(tid);
}

/// Like [`thread_wakeup`], but returns whether the thread exists.
pub fn wake_thread(tid: Tid) -> bool {
    let _guard = hold_interrupts(IntrLevel::IntrOff);
    let threads = threads();

    // Lock order: the running thread, then the scheduler. An interrupt handler
    // may wake the thread that it interrupted.
    let mut running = threads.running_thread.lock();
    let mut scheduler = threads.scheduler.lock();
    thread_queues::wake(running.as_deref_mut(), &mut **scheduler, tid)
}

/// Returns whether a wakeup is pending for the running thread, and clears it.
pub fn take_wakeup() -> bool {
    let mut running_thread = threads().running_thread.lock();
    let tcb = running_thread.as_mut().expect("no running thread");
    thread_queues::take_pending_wakeup(tcb)
}
