//! [`WaitQueue`]: the one way for a thread to block until something happens.
//!
//! The sleep locks ([`SleepMutex`](super::mutex::sleep::SleepMutex),
//! [`RwLock`](super::rwlock::sleep::RwLock) and
//! [`Semaphore`](super::semaphore::Semaphore)) are built on it. It is in turn
//! built on [`thread_sleep`] and [`thread_wakeup`], which don't lose a wakeup
//! that comes between a thread joining the queue and going to sleep.

use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::interrupts::timer;
use crate::interrupts::{IntrLevel, intr_get_level};
use crate::sync::held_spinlocks;
use crate::threading::current_tid;
use crate::threading::process::Tid;
use crate::threading::thread_sleep::{thread_sleep, wake_thread};
use alloc::collections::VecDeque;
use core::time::Duration;

/// Threads waiting for a condition, woken in the order they started waiting.
///
/// Thread context only (waiting blocks); [`wake_one`](Self::wake_one) and
/// [`wake_all`](Self::wake_all) may also be called from interrupt handlers.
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
    /// `condition` is checked first, and again each time the thread is woken
    /// (or wakes for another reason). It is called with this queue's lock held
    /// and interrupts masked, so it must be short and must not block; it is
    /// where the waiter takes what it waited for (for example, a lock),
    /// atomically with the check. Whoever makes `condition` true must call
    /// [`wake_one`](Self::wake_one) or [`wake_all`](Self::wake_all) afterwards.
    pub fn wait_until(&self, mut condition: impl FnMut() -> bool) {
        held_spinlocks::debug_assert_none_held();
        let me = current_tid();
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
            // A wakeup that comes after the lock is released, but before this
            // thread sleeps, makes `thread_sleep` return at once.
            thread_sleep();
        }
    }

    /// Like [`wait_until`](Self::wait_until), but gives up when `timeout`
    /// has passed (in whole timer ticks, rounded up). Returns whether
    /// `condition` returned true.
    ///
    /// On return, by either path, the thread is neither in this queue nor in
    /// the timer's sleep queue. Thread context only, with interrupts enabled.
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
        let me = current_tid();
        let deadline = timer::deadline_after(timeout);
        // Lock rule: never hold the waiters lock and the timer's `SLEEPERS`
        // together. The timer's wakeup is armed here, before this thread
        // joins the queue, and the guard cancels it after the loop, when the
        // waiters lock is released. Any wakeup makes the loop check again.
        let _wakeup = timer::TimedWakeup::arm(deadline, me);
        loop {
            {
                let mut waiters = self.waiters.lock();
                // The condition is checked before the deadline, so a wakeup
                // that comes at the same time as the timeout is not lost.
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
            thread_sleep();
        }
    }

    /// Wakes the thread that has waited longest, if any. Returns whether
    /// there was one.
    pub fn wake_one(&self) -> bool {
        self.waiters.lock().wake_one(wake_thread).is_some()
    }

    /// Wakes every waiting thread, and returns how many there were.
    pub fn wake_all(&self) -> usize {
        self.waiters.lock().wake_all(wake_thread)
    }
}

impl Default for WaitQueue {
    fn default() -> Self {
        Self::new()
    }
}

/// The bookkeeping of a [`WaitQueue`]: the waiting threads in arrival order.
/// It doesn't block or wake anything itself, so that it can be tested on the
/// host.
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

    /// Adds `tid` at the end, unless it is waiting already (it keeps its
    /// place then).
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

    /// Takes waiters from the front and passes them to `wake` until it
    /// returns true (it returns false for a thread that no longer exists,
    /// which is dropped). Returns the thread woken.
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

/// How long the kernel tests below let `wait_until_timeout` wait, in timer
/// ticks.
#[cfg(target_os = "none")]
const KTEST_TIMEOUT_TICKS: u32 = 20;

kernel_test! {
    /// A thread that `wait_until_timeout` queued is woken before the timeout
    /// (here by the timer interrupt, through a wakeup armed for an earlier
    /// tick) and finds the condition true. It returns true at once, not at
    /// the timeout, and the thread is in neither queue afterwards.
    fn wait_until_timeout_wakes_before_the_timeout() {
        const WAKE_AFTER_TICKS: u64 = 2;
        let queue = WaitQueue::new();
        let me = current_tid();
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
    /// When nothing makes the condition true, `wait_until_timeout` returns
    /// false after the timeout, and the thread is in neither queue
    /// afterwards.
    fn wait_until_timeout_times_out() {
        const TIMEOUT_TICKS: u32 = 3;
        let queue = WaitQueue::new();
        let me = current_tid();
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
        // A thread that was killed while waiting mustn't take the wakeup.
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
        // `wait_until_timeout` removes a waiter that timed out, so a later
        // wakeup goes to the next waiter, and nothing wakes it twice.
        let mut waiters = list(&[1, 2]);
        assert!(waiters.remove(1));
        assert_eq!(waiters.wake_one(|_| true), Some(2));
        assert_eq!(waiters.wake_all(|tid| panic!("{tid} was removed")), 0);
        assert!(waiters.tids().is_empty());
    }
}
