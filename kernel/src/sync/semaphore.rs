//! A counting semaphore that blocks, built on [`WaitQueue`].

use crate::sync::held_spinlocks;
use crate::sync::wait_queue::WaitQueue;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicI32, Ordering};

/// A counting semaphore: [`acquire`](Self::acquire) takes one of `value`
/// permits, sleeping until one is free, and [`post`](Self::post) adds one.
///
/// Interrupt handlers may [`post`](Self::post) to it (it only wakes a thread);
/// acquiring blocks, so only threads may do it.
pub struct Semaphore {
    inner: Arc<SemaphoreInner>,
}

/// A permit taken from a [`Semaphore`], given back when it is dropped (or
/// never, if it is [`forget`](Self::forget)-ed).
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
