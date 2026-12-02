pub mod sleep;
pub mod ticket;
pub use self::ticket::{TicketMutex, TicketMutexGuard};
use crate::sync::held_spinlocks;
use core::{
    fmt,
    mem::ManuallyDrop,
    ops::{Deref, DerefMut},
    ptr,
};

type InnerMutex<T> = TicketMutex<T>;
type InnerMutexGuard<'a, T> = TicketMutexGuard<'a, T>;

/// A plain spinlock (a ticket lock) that does **not** mask interrupts.
///
/// Use it only for data that no interrupt handler ever touches, and only if a
/// sleep lock doesn't fit (see `docs/kernel-locking.md`). An interrupt handler
/// that took it while the interrupted thread held it would spin forever.
pub struct Mutex<T: ?Sized> {
    inner: InnerMutex<T>,
}

// SAFETY: Same as `std::sync::Mutex`, which `TicketMutex` implements.
unsafe impl<T: ?Sized + Send> Sync for Mutex<T> {}
// SAFETY: See above.
unsafe impl<T: ?Sized + Send> Send for Mutex<T> {}

/// A guard that provides mutable data access. While it lives, it counts as a
/// spinlock that the running thread holds (see `sync::held_spinlocks`).
pub struct MutexGuard<'a, T: 'a + ?Sized> {
    inner: InnerMutexGuard<'a, T>,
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
    #[inline(always)]
    pub fn lock(&self) -> MutexGuard<'_, T> {
        let inner = self.inner.lock();
        held_spinlocks::acquired();
        MutexGuard { inner }
    }

    #[inline(always)]
    pub fn is_locked(&self) -> bool {
        self.inner.is_locked()
    }

    #[inline(always)]
    pub fn try_lock(&self) -> Option<MutexGuard<'_, T>> {
        self.inner.try_lock().map(|inner| {
            held_spinlocks::acquired();
            MutexGuard { inner }
        })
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
    #[inline(always)]
    /// Keeps the lock taken forever. It no longer counts as held by the
    /// running thread.
    pub fn leak(this: Self) -> &'a mut T {
        held_spinlocks::released();
        let this = ManuallyDrop::new(this);
        // SAFETY: `this` is never dropped or used again, so the inner guard
        // is moved out exactly once.
        let inner = unsafe { ptr::read(&raw const this.inner) };
        InnerMutexGuard::leak(inner)
    }
}

impl<T: ?Sized> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        // The inner guard (a field) releases the lock after this.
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
