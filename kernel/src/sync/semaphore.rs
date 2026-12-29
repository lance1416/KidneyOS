//! A counting semaphore that blocks, built on [`WaitQueue`].

use crate::sync::held_spinlocks;
use crate::sync::wait_queue::WaitQueue;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicI32, Ordering};

/// A counting semaphore: [`acquire`](Self::acquire) takes one of `value`
/// permits, sleeping until one is free, and [`post`](Self::post) adds one.
///
/// Interrupt handlers may [`post`](Self::post). Only threads may acquire.
pub struct Semaphore {
    inner: Arc<SemaphoreInner>,
}

/// A permit of a [`Semaphore`]. Dropping it gives the permit back.
pub struct SemaphorePermit {
    forgotten: bool,
    inner: Arc<SemaphoreInner>,
}

struct SemaphoreInner {
    value: AtomicI32,
    waiters: WaitQueue,
}

impl SemaphoreInner {
    /// Takes a permit if one is free.
    fn try_take(&self) -> bool {
        self.value
            .try_update(Ordering::AcqRel, Ordering::Acquire, |value| {
                (value > 0).then(|| value - 1)
            })
            .is_ok()
    }

    fn post(&self) {
        self.value.fetch_add(1, Ordering::AcqRel);
        self.waiters.wake_one();
    }
}

impl Semaphore {
    pub fn new(value: i32) -> Self {
        Self {
            inner: Arc::new(SemaphoreInner {
                value: AtomicI32::new(value),
                waiters: WaitQueue::new(),
            }),
        }
    }

    /// Adds a permit, waking a thread that waits for one.
    pub fn post(&self) {
        self.inner.post();
    }

    /// Takes a permit, sleeping until one is free.
    #[must_use]
    pub fn acquire(&self) -> SemaphorePermit {
        held_spinlocks::debug_assert_none_held();
        if !self.inner.try_take() {
            self.inner.waiters.wait_until(|| self.inner.try_take());
        }
        SemaphorePermit::new(self.inner.clone())
    }

    /// Takes a permit if one is free, without sleeping.
    #[must_use]
    pub fn try_acquire(&self) -> Option<SemaphorePermit> {
        self.inner
            .try_take()
            .then(|| SemaphorePermit::new(self.inner.clone()))
    }
}

impl SemaphorePermit {
    fn new(inner: Arc<SemaphoreInner>) -> Self {
        Self {
            forgotten: false,
            inner,
        }
    }

    /// Consumes the permit without giving it back to the semaphore.
    pub fn forget(mut self) {
        self.forgotten = true;
    }
}

impl Drop for SemaphorePermit {
    fn drop(&mut self) {
        if !self.forgotten {
            self.inner.post();
        }
    }
}

/// The semaphores of `acquire_sleeps_until_a_post` and its partner thread.
#[cfg(target_os = "none")]
mod ktest_state {
    use super::Semaphore;
    use spin::LazyLock;

    /// Posted when the partner can start.
    pub static START: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(0));
    /// Has one permit, which the test and the partner both take.
    pub static SHARED: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(1));
    /// Posted when the partner has the permit of `SHARED`.
    pub static TAKEN: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(0));
}

/// The partner thread of `acquire_sleeps_until_a_post`, which kmain.rs starts.
#[cfg(target_os = "none")]
pub fn ktest_partner() -> i32 {
    ktest_state::START.acquire().forget();
    let permit = ktest_state::SHARED.acquire();
    ktest_state::TAKEN.post();
    drop(permit);
    0
}

kernel_test! {
    /// A thread sleeps in `acquire` until another thread posts, or drops a
    /// permit.
    fn acquire_sleeps_until_a_post() {
        use crate::interrupts::timer;
        use ktest_state::{SHARED, START, TAKEN};

        let permit = SHARED.acquire();
        START.post();
        // The partner runs now, and sleeps until the permit is dropped.
        timer::sleep(timer::TIMER_INTERRUPT_INTERVAL * 3);
        assert!(START.try_acquire().is_none(), "the partner took the permit");
        assert!(TAKEN.try_acquire().is_none(), "the partner still waits");
        drop(permit);
        // This thread sleeps until the partner posts.
        TAKEN.acquire().forget();
        assert!(TAKEN.try_acquire().is_none(), "there was one post");
        drop(SHARED.acquire());
    }
}

kernel_test! {
    fn a_dropped_permit_goes_back() {
        let semaphore = Semaphore::new(2);
        let first = semaphore.try_acquire().expect("two permits are free");
        let second = semaphore.acquire();
        assert!(semaphore.try_acquire().is_none());
        drop(first);
        let third = semaphore.try_acquire().expect("one permit is free");
        assert!(semaphore.try_acquire().is_none());
        drop((second, third));
    }
}

kernel_test! {
    fn a_forgotten_permit_does_not_go_back() {
        let semaphore = Semaphore::new(1);
        semaphore.acquire().forget();
        assert!(semaphore.try_acquire().is_none());
        semaphore.post();
        assert!(semaphore.try_acquire().is_some());
    }
}

kernel_test! {
    fn posts_add_up() {
        let semaphore = Semaphore::new(0);
        assert!(semaphore.try_acquire().is_none());
        semaphore.post();
        semaphore.post();
        semaphore.acquire().forget();
        semaphore.acquire().forget();
        assert!(semaphore.try_acquire().is_none());
    }
}
