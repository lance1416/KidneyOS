//! The scheduler, and the ways to give up the CPU.

mod fifo_scheduler;
#[cfg(test)]
mod policy_test;
mod scheduler;
pub mod thread_queues;

pub use scheduler::Scheduler;
pub use thread_queues::ThreadQueues;

use alloc::boxed::Box;

use super::{
    context_switch::switch_threads, thread_control_block::ThreadStatus, thread_sleep::take_wakeup,
};
use crate::arch;
use crate::interrupts::{
    IntrLevel, intr_get_level,
    mutex_irq::{SwitchedNesting, hold_interrupts},
};
use crate::system::threads;

/// The scheduling policy of the kernel.
type KernelPolicy = fifo_scheduler::FIFOScheduler;

/// Creates the kernel's scheduler.
pub fn create_scheduler() -> Box<dyn Scheduler + Send> {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);

    Box::new(ThreadQueues::<KernelPolicy>::new())
}

/// Gives up the CPU to another thread.
///
/// A `Ready` thread continues if no other thread is ready, or if the policy
/// prefers it ([`Scheduler::should_switch`]). A blocking or dying
/// one waits, with interrupts enabled, until an interrupt makes a thread ready.
/// Such an interrupt can preempt it, since it is still the running thread.
fn scheduler_yield(status_for_current_thread: ThreadStatus) {
    // Restores this thread's interrupt state when it runs again.
    let _guard = hold_interrupts(IntrLevel::IntrOff);

    if status_for_current_thread == ThreadStatus::Ready
        && let Some(running) = threads().running_thread.lock().as_deref()
        && !threads().scheduler.lock().should_switch(running)
    {
        return;
    }

    loop {
        // Interrupts are disabled, so no wakeup comes between this check and the
        // switch, which marks the thread as blocked.
        if status_for_current_thread == ThreadStatus::Blocked && take_wakeup() {
            return;
        }

        let switch_to = threads().scheduler.lock().pop();
        if let Some(switch_to) = switch_to {
            // The next thread has its own interrupt guards.
            let _nesting = SwitchedNesting::save();
            // SAFETY: Interrupts are disabled, and `switch_to` comes from the
            // scheduler.
            unsafe { switch_threads(status_for_current_thread, switch_to) };
            return;
        }

        if status_for_current_thread == ThreadStatus::Ready {
            return;
        }
        arch::wait_for_interrupt();
    }
}

/// Gives up the CPU. The running thread stays ready.
pub fn scheduler_yield_and_continue() {
    crate::sync::held_spinlocks::debug_assert_none_held();
    scheduler_yield(ThreadStatus::Ready);
}

/// Gives up the CPU. The running thread dies.
pub fn scheduler_yield_and_die() -> ! {
    crate::sync::held_spinlocks::debug_assert_none_held();
    scheduler_yield(ThreadStatus::Dying);

    panic!("A thread was rescheduled after dying.");
}

/// Gives up the CPU and blocks the running thread, unless it has a pending
/// wakeup. Call it through [`thread_sleep`](super::thread_sleep::thread_sleep).
pub fn scheduler_yield_and_block() {
    crate::sync::held_spinlocks::debug_assert_none_held();
    scheduler_yield(ThreadStatus::Blocked);
}
