//! The spinlock [`Mutex`], and the sleep lock [`sleep::SleepMutex`].

#[cfg_attr(not(target_os = "none"), path = "mutex/sleep_host.rs")]
pub mod sleep;
pub mod ticket;
pub use self::ticket::{TicketMutex, TicketMutexGuard};
use crate::sync::held_spinlocks;
use core::{
    fmt,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
};

type InnerMutex<T> = TicketMutex<T>;
type InnerMutexGuard<'a, T> = TicketMutexGuard<'a, T>;

/// A spinlock that stops preemption but does **not** mask interrupts.
///
/// The thread that holds it must not sleep, so on one CPU no other thread ever
/// waits for it.
///
/// Interrupt handlers must not take it: if the interrupted thread holds it,
/// the kernel panics. See `docs/kernel-locking.md`.
pub struct Mutex<T: ?Sized> {
    inner: InnerMutex<T>,
}

// SAFETY: Like `std::sync::Mutex`, it hands out `&mut T` to one thread at a
// time.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}
// SAFETY: See above.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}

/// Access to the data of a [`Mutex`]. It counts as a held spinlock while it
/// lives (see `sync::held_spinlocks`).
pub struct MutexGuard<'a, T: 'a + ?Sized> {
    /// Dropped once, by `drop`.
    inner: ManuallyDrop<InnerMutexGuard<'a, T>>,
}

impl<T> Mutex<T> {
    #[inline(always)]
    pub const fn new(value: T) -> Self {
        Self {
            inner: InnerMutex::new(value),
        }
    }

    #[inline(always)]
    pub fn into_inner(self) -> T {
        self.inner.into_inner()
    }
}

impl<T: ?Sized> Mutex<T> {
    /// Takes the lock.
    ///
    /// # Panics
    ///
    /// If it is held: by the running thread, or by the thread that an interrupt
    /// handler interrupted. In host tests it waits.
    #[inline(always)]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        // Counted first, so that the holder isn't preempted.
        held_spinlocks::acquired();
        MutexGuard {
            inner: ManuallyDrop::new(self.inner.lock()),
        }
    }

    #[inline(always)]
    pub fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }

    #[inline(always)]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        held_spinlocks::acquired();
        let guard = self.inner.try_lock().map(|inner| MutexGuard {
            inner: ManuallyDrop::new(inner),
        });
        if guard.is_none() {
            held_spinlocks::released();
        }
        guard
    }

    #[inline(always)]
    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for Mutex<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(&self.inner, f)
    }
}

impl<T: Default> Default for Mutex<T> {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl<T> From<T> for Mutex<T> {
    fn from(data: T) -> Self {
        Self::new(data)
    }
}

impl<'a, T: ?Sized> MutexGuard<'a, T> {
    /// Keeps the lock taken forever. It no longer counts as held.
    #[inline(always)]
    pub fn leak(this: Self) -> &'a mut T {
        let mut this = ManuallyDrop::new(this);
        // SAFETY: `this` is never dropped or used again, so the inner guard
        // is moved out exactly once.
        let inner = unsafe { ManuallyDrop::take(&mut this.inner) };
        held_spinlocks::released();
        InnerMutexGuard::leak(inner)
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        // SAFETY: The guard is being dropped, so nothing uses the inner guard
        // again.
        unsafe { ManuallyDrop::drop(&mut self.inner) };
        held_spinlocks::released();
    }
}

impl<'a, T: ?Sized + fmt::Debug> fmt::Debug for MutexGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized + fmt::Display> fmt::Display for MutexGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized> Deref for MutexGuard<'a, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.inner
    }
}

impl<'a, T: ?Sized> DerefMut for MutexGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}
