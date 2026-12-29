//! [`WaitQueue`], which blocks threads until a condition is true. The sleep
//! locks are built on it.

use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::interrupts::timer;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::kernel::kernel;
use crate::sync::held_spinlocks;
use crate::task::Tid;
use alloc::collections::VecDeque;
use core::time::Duration;

/// Threads that wait for a condition, in arrival order.
///
/// Only threads may wait. Interrupt handlers may call
/// [`wake_one`](Self::wake_one) and [`wake_all`](Self::wake_all).
pub struct WaitQueue {
    waiters: SpinLockIrq<WaitList>,
}

impl WaitQueue {
    pub const fn new() -> Self {
        Self {
            waiters: SpinLockIrq::new(WaitList::new()),
        }
    }

    /// Blocks the running thread until `condition` returns true.
    ///
    /// `condition` is checked first, and again after each wakeup. It runs with
    /// this queue's lock held and interrupts masked, so it must be short and
    /// must not block. It also takes what the thread waits for (for example, a
    /// lock). The code that makes it true must then call
    /// [`wake_one`](Self::wake_one) or [`wake_all`](Self::wake_all).
    pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
        held_spinlocks::debug_assert_none_held();
        let me = kernel().current_tid();
        loop {
            {
                let mut waiters = self.waiters.lock();
                if condition() {
                    // Still queued if this thread woke for another reason.
                    waiters.remove(me);
                    return;
                }
                waiters.push(me);
            }
            // Returns at once if a wakeup came after the lock was released.
            kernel().sleep();
        }
    }

    /// Like [`wait_until`](Self::wait_until), but gives up after `timeout` (in
    /// whole timer ticks, rounded up). Returns whether `condition` returned
    /// true. Call it in thread context with interrupts enabled.
    pub fn wait_until_timeout(
        &self,
        timeout: Duration,
        mut condition: impl FnMut() -> bool,
    ) -> bool {
        debug_assert_eq!(
            intr_get_level(),
            IntrLevel::IntrOn,
            "sleeping with interrupts masked (or in an interrupt handler)"
        );
        held_spinlocks::debug_assert_none_held();
        let me = kernel().current_tid();
        let deadline = timer::deadline_after(timeout);
        // Arm the wakeup before taking the waiters lock: that lock and the
        // timer's `SLEEPERS` must never be held together.
        let _wakeup = timer::TimedWakeup::arm(deadline, me);
        loop {
            {
                let mut waiters = self.waiters.lock();
                // Check the condition first, so that a wakeup at the deadline counts.
                if condition() {
                    waiters.remove(me);
                    return true;
                }
                if timer::ticks() >= deadline {
                    waiters.remove(me);
                    return false;
                }
                waiters.push(me);
            }
            kernel().sleep();
        }
    }

    /// Wakes the thread that has waited longest, if any. Returns whether
    /// there was one.
    pub fn wake_one(&self) -> bool {
        self.waiters
            .lock()
            .wake_one(|tid| kernel().wake(tid))
            .is_some()
    }

    /// Wakes every waiting thread, and returns how many there were.
    pub fn wake_all(&self) -> usize {
        self.waiters.lock().wake_all(|tid| kernel().wake(tid))
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// The waiting threads of a [`WaitQueue`], in arrival order. It doesn't block
/// or wake threads, so host tests can use it.
#[derive(Debug, Default)]
pub struct WaitList {
    waiters: VecDeque<Tid>,
}

impl WaitList {
    pub const fn new() -> Self {
        Self {
            waiters: VecDeque::new(),
        }
    }

    /// Adds `tid` at the end, unless it is waiting already.
    pub fn push(&mut self, tid: Tid) {
        if !self.waiters.contains(&tid) {
            self.waiters.push_back(tid);
        }
    }

    /// Removes `tid` if it is waiting, and returns whether it was.
    pub fn remove(&mut self, tid: Tid) -> bool {
        let position = self.waiters.iter().position(|&waiter| waiter == tid);
        position.map(|index| self.waiters.remove(index)).is_some()
    }

    /// Removes waiters from the front and passes them to `wake` until it
    /// returns true. Returns the thread woken.
    pub fn wake_one(&mut self, mut wake: impl FnMut(Tid) -> bool) -> Option<Tid> {
        while let Some(tid) = self.waiters.pop_front() {
            if wake(tid) {
                return Some(tid);
            }
        }
        None
    }

    /// Passes every waiter to `wake`, in order, and empties the list.
    /// Returns how many `wake` accepted.
    pub fn wake_all(&mut self, mut wake: impl FnMut(Tid) -> bool) -> usize {
        self.waiters.drain(..).filter(|&tid| wake(tid)).count()
    }

    #[cfg(test)]
    fn tids(&self) -> alloc::vec::Vec<Tid> {
        self.waiters.iter().copied().collect()
    }
}

/// The longest wait in the kernel tests below, in timer ticks.
#[cfg(target_os = "none")]
const KTEST_TIMEOUT_TICKS: u32 = 100;

kernel_test! {
    /// A wakeup before the timeout makes `wait_until_timeout` check the
    /// condition, and the thread leaves both queues.
    fn wait_until_timeout_wakes_before_the_timeout() {
        const WAKE_AFTER_TICKS: u64 = 2;
        let queue = WaitQueue::new();
        let me = kernel().current_tid();
        let start = timer::ticks();
        let woken_at = start + WAKE_AFTER_TICKS;
        let early_wakeup = timer::TimedWakeup::arm(woken_at, me);
        let mut checks = 0_u32;
        let became_true = queue.wait_until_timeout(
            timer::TIMER_INTERRUPT_INTERVAL * KTEST_TIMEOUT_TICKS,
            || {
                checks += 1;
                timer::ticks() >= woken_at
            },
        );
        drop(early_wakeup);
        let waited = timer::ticks() - start;
        assert!(became_true, "the condition was true when the thread woke");
        assert!(checks >= 2, "the thread slept, and checked again when woken");
        assert!(
            waited < u64::from(KTEST_TIMEOUT_TICKS),
            "returned after {waited} ticks, at the timeout, not when woken"
        );
        assert!(!queue.wake_one(), "the thread left the wait queue");
        assert!(!timer::is_sleeping(me), "the timeout's wakeup was cancelled");
    }
}

kernel_test! {
    /// `wait_until_timeout` returns false after the timeout, and the thread
    /// leaves both queues.
    fn wait_until_timeout_times_out() {
        const TIMEOUT_TICKS: u32 = 3;
        let queue = WaitQueue::new();
        let me = kernel().current_tid();
        let start = timer::ticks();
        let became_true =
            queue.wait_until_timeout(timer::TIMER_INTERRUPT_INTERVAL * TIMEOUT_TICKS, || false);
        let waited = timer::ticks() - start;
        assert!(!became_true, "the condition was never true");
        assert!(
            waited >= u64::from(TIMEOUT_TICKS),
            "gave up after {waited} ticks, before the {TIMEOUT_TICKS}-tick timeout"
        );
        assert!(
            waited < u64::from(KTEST_TIMEOUT_TICKS),
            "gave up after {waited} ticks, long after the {TIMEOUT_TICKS}-tick timeout"
        );
        assert!(!queue.wake_one(), "the thread left the wait queue");
        assert!(!timer::is_sleeping(me), "the thread left the timer's queue");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn list(tids: &[Tid]) -> WaitList {
        let mut list = WaitList::new();
        for &tid in tids {
            list.push(tid);
        }
        list
    }

    #[test]
    fn push_keeps_arrival_order_and_ignores_duplicates() {
        let mut waiters = list(&[3, 1, 2]);
        waiters.push(1);
        assert_eq!(waiters.tids(), [3, 1, 2]);
    }

    #[test]
    fn wake_one_wakes_the_oldest_waiter() {
        let mut waiters = list(&[3, 1, 2]);
        let mut woken = Vec::new();
        let mut wake = |tid| {
            woken.push(tid);
            true
        };
        assert_eq!(waiters.wake_one(&mut wake), Some(3));
        assert_eq!(waiters.wake_one(&mut wake), Some(1));
        assert_eq!(woken, [3, 1]);
        assert_eq!(waiters.tids(), [2]);
    }

    #[test]
    fn wake_one_on_an_empty_list_wakes_nothing() {
        let mut waiters = WaitList::new();
        assert_eq!(waiters.wake_one(|_| panic!("nothing to wake")), None);
    }

    #[test]
    fn wake_one_skips_threads_that_are_gone() {
        // A thread that no longer exists must not take the wakeup.
        let mut waiters = list(&[5, 6, 7]);
        assert_eq!(waiters.wake_one(|tid| tid != 5), Some(6));
        assert_eq!(waiters.tids(), [7]);
        assert_eq!(waiters.wake_one(|_| false), None);
        assert!(waiters.tids().is_empty());
    }

    #[test]
    fn wake_all_wakes_everyone_in_order() {
        let mut waiters = list(&[4, 2, 9]);
        let mut woken = Vec::new();
        let count = waiters.wake_all(|tid| {
            woken.push(tid);
            tid != 2
        });
        assert_eq!(woken, [4, 2, 9]);
        assert_eq!(count, 2);
        assert!(waiters.tids().is_empty());
    }

    #[test]
    fn remove_takes_a_waiter_out() {
        let mut waiters = list(&[1, 2, 3]);
        assert!(waiters.remove(2));
        assert!(!waiters.remove(2));
        assert_eq!(waiters.tids(), [1, 3]);
    }

    #[test]
    fn a_timed_out_waiter_is_not_woken() {
        // `wait_until_timeout` removes a waiter that timed out.
        let mut waiters = list(&[1, 2]);
        assert!(waiters.remove(1));
        assert_eq!(waiters.wake_one(|_| true), Some(2));
        assert_eq!(waiters.wake_all(|tid| panic!("{tid} was removed")), 0);
        assert!(waiters.tids().is_empty());
    }
}
