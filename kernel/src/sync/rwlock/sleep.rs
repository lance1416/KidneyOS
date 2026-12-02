//! A readers-writer lock that blocks, built on [`WaitQueue`].

use crate::interrupts::mutex_irq::NotSend;
use crate::sync::held_spinlocks;
use crate::sync::wait_queue::WaitQueue;
use core::cell::UnsafeCell;
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicUsize, Ordering};

/// The bit of [`RwLock::state`] that is set while a writer holds the lock.
/// The other bits count the readers.
const WRITER: usize = 1 << (usize::BITS - 1);

/// A read-write lock, like `std::sync::RwLock`: any number of readers at a
/// time, or one writer. Waiting threads sleep. Thread context only.
pub struct RwLock<T> {
    state: AtomicUsize,
    waiters: WaitQueue,
    data: UnsafeCell<T>,
}

/// Shared access to the data of an [`RwLock`]. It is `!Send`.
pub struct RwLockReadGuard<'a, T> {
    lock: &'a RwLock<T>,
    _not_send: NotSend,
}

/// Exclusive access to the data of an [`RwLock`]. It is `!Send`.
pub struct RwLockWriteGuard<'a, T> {
    lock: &'a RwLock<T>,
    _not_send: NotSend,
}

// SAFETY: Like `std::sync::RwLock`: the lock hands out `&T` to several threads
// at once (so `T: Sync`) and `&mut T` to one thread at a time (so `T: Send`).
unsafe impl<T: Send> Send for RwLock<T> {}
// SAFETY: See above.
unsafe impl<T: Send + Sync> Sync for RwLock<T> {}
// SAFETY: A read guard only gives out `&T`.
unsafe impl<T: Sync> Sync for RwLockReadGuard<'_, T> {}
// SAFETY: A shared write guard only gives out `&T`.
unsafe impl<T: Sync> Sync for RwLockWriteGuard<'_, T> {}

impl<T> RwLock<T> {
    pub const fn new(data: T) -> Self {
        Self {
            state: AtomicUsize::new(0),
            waiters: WaitQueue::new(),
            data: UnsafeCell::new(data),
        }
    }

    /// Takes the lock for reading, sleeping while a writer holds it.
    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        held_spinlocks::debug_assert_none_held();
        if !self.try_read() {
            self.waiters.wait_until(|| self.try_read());
        }
        RwLockReadGuard {
            lock: self,
            _not_send: PhantomData,
        }
    }

    /// Takes the lock for writing, sleeping while anyone else holds it.
    pub fn write(&self) -> RwLockWriteGuard<'_, T> {
        held_spinlocks::debug_assert_none_held();
        if !self.try_write() {
            self.waiters.wait_until(|| self.try_write());
        }
        RwLockWriteGuard {
            lock: self,
            _not_send: PhantomData,
        }
    }

    fn try_read(&self) -> bool {
        self.state
            .try_update(Ordering::Acquire, Ordering::Relaxed, |state| {
                // The reader count must not reach the writer bit.
                (state & WRITER == 0 && state + 1 < WRITER).then_some(state + 1)
            })
            .is_ok()
    }

    fn try_write(&self) -> bool {
        self.state
            .compare_exchange(0, WRITER, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
    }
}

impl<T> Deref for RwLockReadGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: While a read guard exists, no writer holds the lock.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> Deref for RwLockWriteGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: While the write guard exists, nobody else holds the lock.
        unsafe { &*self.lock.data.get() }
    }
}

impl<T> DerefMut for RwLockWriteGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: While the write guard exists, nobody else holds the lock.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<T> Drop for RwLockReadGuard<'_, T> {
    fn drop(&mut self) {
        let before = self.lock.state.fetch_sub(1, Ordering::Release);
        debug_assert!(before & WRITER == 0 && before > 0);
        if before == 1 {
            // The last reader: a writer may be waiting.
            self.lock.waiters.wake_all();
        }
    }
}

impl<T> Drop for RwLockWriteGuard<'_, T> {
    fn drop(&mut self) {
        debug_assert_eq!(self.lock.state.load(Ordering::Relaxed), WRITER);
        self.lock.state.store(0, Ordering::Release);
        self.lock.waiters.wake_all();
    }
}

impl<T> From<T> for RwLock<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: Default> Default for RwLock<T> {
    fn default() -> Self {
        T::default().into()
    }
}
