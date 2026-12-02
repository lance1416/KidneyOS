//! A mutex whose waiters sleep, built on [`WaitQueue`].

use crate::interrupts::mutex_irq::NotSend;
use crate::sync::held_spinlocks;
use crate::sync::wait_queue::WaitQueue;
use crate::threading::current_tid;
use crate::threading::process::{AtomicTid, Tid};
use core::marker::PhantomData;
use core::sync::atomic::Ordering::{Acquire, Relaxed, Release};
use core::{
    cell::UnsafeCell,
    fmt,
    ops::{Deref, DerefMut},
};

/// The `holding_thread` of a free [`SleepMutex`] (no thread has tid 0).
const NO_THREAD: Tid = 0;

/// A mutex whose waiters sleep rather than spin. Thread context only; it may
/// be held for long sections, and across blocking operations.
pub struct SleepMutex<T: ?Sized> {
    holding_thread: AtomicTid,
    waiters: WaitQueue,
    data: UnsafeCell<T>,
}

/// Access to the data of a [`SleepMutex`]; dropping it unlocks the mutex. It
/// is `!Send`: the thread that locked the mutex must unlock it.
pub struct SleepMutexGuard<'a, T: ?Sized + 'a> {
    mutex: Option<&'a SleepMutex<T>>,
    _not_send: NotSend,
}

// SAFETY: Same as `std::sync::Mutex`: it hands out `&mut T` to one thread at
// a time.
unsafe impl<T: ?Sized + Send> Sync for SleepMutex<T> {}
// SAFETY: See above.
unsafe impl<T: ?Sized + Send> Send for SleepMutex<T> {}
// SAFETY: A shared guard only gives out `&T`.
unsafe impl<T: ?Sized + Sync> Sync for SleepMutexGuard<'_, T> {}

impl<T> SleepMutexGuard<'_, T> {
    /// Unlocks the mutex before the guard is dropped (the guard gives no
    /// access to the data afterwards).
    pub fn unlock(&mut self) {
        if let Some(mutex) = self.mutex.take() {
            mutex.unlock();
        }
    }
}

impl<T: ?Sized> Drop for SleepMutexGuard<'_, T> {
    fn drop(&mut self) {
        if let Some(mutex) = self.mutex.take() {
            mutex.unlock();
        }
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for SleepMutexGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<T: ?Sized> Deref for SleepMutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        let mutex = self.mutex.expect("the guard was unlocked");
        // SAFETY: The guard holds the mutex.
        unsafe { &*mutex.data.get() }
    }
}

impl<T: ?Sized> DerefMut for SleepMutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        let mutex = self.mutex.expect("the guard was unlocked");
        // SAFETY: The guard holds the mutex, and is borrowed mutably.
        unsafe { &mut *mutex.data.get() }
    }
}

impl<T: Default> Default for SleepMutex<T> {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl<T> From<T> for SleepMutex<T> {
    fn from(data: T) -> Self {
        Self::new(data)
    }
}

impl<T> SleepMutex<T> {
    pub const fn new(data: T) -> Self {
        Self {
            holding_thread: AtomicTid::new(NO_THREAD),
            waiters: WaitQueue::new(),
            data: UnsafeCell::new(data),
        }
    }

    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }

    pub fn as_mut_ptr(&self) -> *mut T {
        self.data.get()
    }
}

impl<T: ?Sized> SleepMutex<T> {
    /// Locks the mutex, sleeping until it is free.
    #[must_use = "Mutex is released when guard falls out of scope."]
    pub fn lock(&self) -> SleepMutexGuard<'_, T> {
        held_spinlocks::debug_assert_none_held();
        let me = current_tid();
        if !self.try_take(me) {
            self.waiters.wait_until(|| self.try_take(me));
        }
        SleepMutexGuard {
            mutex: Some(self),
            _not_send: PhantomData,
        }
    }

    fn try_take(&self, me: Tid) -> bool {
        self.holding_thread
            .compare_exchange(NO_THREAD, me, Acquire, Relaxed)
            .is_ok()
    }

    fn unlock(&self) {
        debug_assert_eq!(
            self.holding_thread.load(Relaxed),
            current_tid(),
            "a SleepMutex was unlocked by a thread that doesn't hold it"
        );
        self.holding_thread.store(NO_THREAD, Release);
        self.waiters.wake_one();
    }

    pub fn is_locked(&self) -> bool {
        self.holding_thread.load(Acquire) != NO_THREAD
    }

    /// Locks the mutex if it is free, without a guard: the running thread
    /// holds it from now on, and nothing unlocks it.
    pub fn try_lock(&self) -> bool {
        self.try_take(current_tid())
    }

    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }
}
