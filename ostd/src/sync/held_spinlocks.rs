//! Counts the spinlocks that the running thread holds. While it holds one, it
//! isn't preempted, and must not sleep (see `docs/kernel-locking.md`).
//!
//! Every guard of a [`Mutex`](super::mutex::Mutex), and so of every
//! [`SpinLockIrq`](crate::interrupts::mutex_irq::SpinLockIrq), counts while it
//! lives.

use crate::interrupts::{IntrLevel, intr_get_level};
use crate::kernel::kernel;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// The number of spinlock guards that the running thread holds.
static HELD: AtomicUsize = AtomicUsize::new(0);

/// Whether an interrupt came while the running thread held a spinlock. The
/// thread is preempted when it releases the last one.
static PREEMPTION_PENDING: AtomicBool = AtomicBool::new(false);

/// The number of spinlocks that the running thread holds.
pub fn count() -> usize {
    HELD.load(Ordering::Relaxed)
}

/// Counts a spinlock that the running thread took.
#[inline(always)]
pub(super) fn acquired() {
    HELD.fetch_add(1, Ordering::Relaxed);
}

/// Counts a spinlock that the running thread released. Call it after the
/// release: another thread can run before it returns.
#[inline(always)]
pub(super) fn released() {
    let before = HELD.fetch_sub(1, Ordering::Relaxed);
    debug_assert_ne!(before, 0, "released more spinlocks than were taken");
    if before == 1
        && PREEMPTION_PENDING.load(Ordering::Relaxed)
        && intr_get_level() == IntrLevel::IntrOn
    {
        preempt();
    }
}

/// Lets the kernel preempt the running thread, at once or when the thread
/// releases its last spinlock. Interrupt handlers call it, before they return.
pub(crate) fn preempt() {
    let held = count() != 0;
    PREEMPTION_PENDING.store(held, Ordering::Relaxed);
    if !held {
        kernel().preempt();
    }
}

/// Panics if the running thread holds a spinlock. Every path that can make the
/// thread sleep calls it first.
#[inline(always)]
#[track_caller]
pub fn assert_none_held() {
    let held = count();
    assert!(held == 0, "sleeping while holding a spinlock ({held} held)");
}

#[cfg(target_os = "none")]
pub use ktests::sleep_under_lock_test;

#[cfg(target_os = "none")]
mod ktests {
    use super::{PREEMPTION_PENDING, count};
    use crate::interrupts::mutex_irq::SpinLockIrq;
    use crate::interrupts::timer;
    use crate::println;
    use crate::sync::mutex::Mutex;
    use core::sync::atomic::Ordering;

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
        /// The timer doesn't preempt a thread that holds a spinlock until the
        /// thread releases it.
        fn a_held_spinlock_defers_preemption() {
            let mutex = Mutex::new(());
            let held = mutex.lock();
            let start = timer::ticks();
            while timer::ticks() < start + 3 {
                core::hint::spin_loop();
            }
            assert!(PREEMPTION_PENDING.load(Ordering::Relaxed));
            assert_eq!(count(), 1);
            drop(held);
            assert!(!PREEMPTION_PENDING.load(Ordering::Relaxed));
            assert_eq!(count(), 0);
        }
    }

    /// `KIDNEYOS_TEST=sleeplock`: sleeps while it holds a `Mutex`. The kernel
    /// must panic.
    pub fn sleep_under_lock_test() -> i32 {
        let mutex = Mutex::new(());
        let _held = mutex.lock();
        println!("KIDNEYOS_TEST=sleeplock: sleeping with a spinlock held");
        timer::sleep(timer::TIMER_INTERRUPT_INTERVAL);
        println!("KIDNEYOS_TEST=sleeplock: failed: the sleep didn't panic");
        crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure)
    }
}
