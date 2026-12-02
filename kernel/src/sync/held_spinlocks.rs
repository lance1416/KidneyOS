//! A count of the spinlocks that the running thread holds, so that a debug
//! build can catch a thread that sleeps while it holds one.
//!
//! Every guard of a [`Mutex`](super::mutex::Mutex), and so of every
//! [`SpinLockIrq`](crate::interrupts::mutex_irq::SpinLockIrq), adds one while
//! it lives. The sleep paths (the sleep locks, [`WaitQueue`] waits and the
//! timer's sleeps) call [`debug_assert_none_held`]. A thread that sleeps with
//! a spinlock held makes every other thread that wants the lock spin until it
//! wakes, or forever if the waker needs the lock.
//!
//! KidneyOS runs on one CPU, so one counter is the per-CPU counter. A thread
//! that holds a [`Mutex`](super::mutex::Mutex) can be preempted (the ticket
//! lock doesn't mask interrupts), so the timer's preemption path keeps the
//! preempted thread's count with [`PreemptedCount`] while other threads run.
//!
//! [`WaitQueue`]: super::wait_queue::WaitQueue

use core::sync::atomic::{AtomicUsize, Ordering};

/// The number of spinlock guards that the running thread holds.
static HELD: AtomicUsize = AtomicUsize::new(0);

/// The number of spinlocks that the running thread holds.
pub fn count() -> usize {
    HELD.load(Ordering::Relaxed)
}

/// Counts a spinlock that the running thread took.
#[inline(always)]
pub(super) fn acquired() {
    HELD.fetch_add(1, Ordering::Relaxed);
}

/// Counts a spinlock that the running thread released.
#[inline(always)]
pub(super) fn released() {
    let before = HELD.fetch_sub(1, Ordering::Relaxed);
    debug_assert_ne!(before, 0, "released more spinlocks than were taken");
}

/// Panics in a debug build if the running thread holds a spinlock. Every path
/// that can make the thread sleep calls it first.
#[inline(always)]
#[track_caller]
pub fn debug_assert_none_held() {
    if cfg!(debug_assertions) {
        let held = count();
        assert!(held == 0, "sleeping while holding a spinlock ({held} held)");
    }
}

/// The count of a thread that the timer preempts, kept on its own stack
/// while other threads run. Dropping it (when the thread runs again) puts the
/// count back.
#[must_use = "dropping it at once restores the count before the switch"]
pub struct PreemptedCount {
    held: usize,
}

impl PreemptedCount {
    /// Takes the running thread's count, and sets the counter to 0 for the
    /// thread that runs next. Call it with interrupts masked, right before
    /// the thread is preempted.
    pub fn save() -> Self {
        Self {
            held: HELD.swap(0, Ordering::Relaxed),
        }
    }
}

impl Drop for PreemptedCount {
    fn drop(&mut self) {
        // Whoever ran in between released everything that it took, or it
        // was preempted in turn and keeps its own count.
        let between = HELD.swap(self.held, Ordering::Relaxed);
        debug_assert_eq!(
            between, 0,
            "a thread switched to this one with spinlocks held"
        );
    }
}

#[cfg(target_os = "none")]
pub use ktests::sleep_under_lock_test;

#[cfg(target_os = "none")]
mod ktests {
    use super::{PreemptedCount, count};
    use crate::interrupts::mutex_irq::SpinLockIrq;
    use crate::interrupts::timer;
    use crate::sync::mutex::Mutex;
    use kidneyos_shared::println;

    kernel_test! {
        /// Spinlock guards count while they live, nested, and the counter
        /// goes back to 0 when they are dropped.
        fn spinlock_guards_are_counted() {
            assert_eq!(count(), 0, "the ktest runner holds no spinlock");
            let mutex = Mutex::new(1);
            let irq_lock = SpinLockIrq::new(2);
            {
                let _outer = mutex.lock();
                assert_eq!(count(), 1);
                {
                    let _inner = irq_lock.lock();
                    assert_eq!(count(), 2);
                }
                assert_eq!(count(), 1);
                assert!(irq_lock.try_lock().is_some());
                assert_eq!(count(), 1, "a try_lock guard counts while it lives");
            }
            assert_eq!(count(), 0);
            // A failed try_lock counts nothing.
            let _held = mutex.lock();
            assert!(mutex.try_lock().is_none());
            assert_eq!(count(), 1);
        }
    }

    kernel_test! {
        /// A thread that is preempted while it holds a ticket lock keeps its
        /// count, and the threads that run in between start from 0.
        fn preemption_keeps_the_count() {
            let mutex = Mutex::new(());
            let _held = mutex.lock();
            let start = timer::ticks();
            // The timer preempts this thread at least once while it waits.
            while timer::ticks() < start + 3 {
                core::hint::spin_loop();
            }
            assert_eq!(count(), 1, "the count survived the preemption");
            let saved = PreemptedCount::save();
            assert_eq!(count(), 0);
            drop(saved);
            assert_eq!(count(), 1);
        }
    }

    /// `KIDNEYOS_TEST=sleeplock`: a kernel thread sleeps while it holds a
    /// ticket lock. A debug kernel must panic with "sleeping while holding
    /// a spinlock".
    pub extern "C" fn sleep_under_lock_test() -> i32 {
        let mutex = Mutex::new(());
        let _held = mutex.lock();
        println!("KIDNEYOS_TEST=sleeplock: sleeping with a spinlock held");
        timer::sleep(timer::TIMER_INTERRUPT_INTERVAL);
        println!("KIDNEYOS_TEST=sleeplock: failed: the sleep didn't panic");
        crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure)
    }
}
