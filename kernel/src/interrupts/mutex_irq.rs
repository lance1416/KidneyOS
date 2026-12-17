//! [`SpinLockIrq`], the spinlock that masks interrupts, and
//! [`hold_interrupts`], which masks (or unmasks) them for a scope.
//!
//! See `docs/kernel-locking.md` for when to use which lock.

use crate::interrupts::{IntrLevel, intr_disable, intr_enable, intr_get_level};
use crate::sync::mutex::{Mutex, MutexGuard};
use core::{
    fmt,
    marker::PhantomData,
    ops::{Deref, DerefMut},
};

/// Makes a type `!Send` and `!Sync`, for guards that the thread that took
/// them must release.
pub(crate) type NotSend = PhantomData<*const ()>;

/// Restores the previous interrupt state when it is dropped.
pub struct InterruptsGuard {
    were_enabled: bool,
    _not_send: NotSend,
}

/// Enables or disables interrupts until the guard is dropped.
pub fn hold_interrupts(level: IntrLevel) -> InterruptsGuard {
    let guard = InterruptsGuard {
        were_enabled: intr_get_level() == IntrLevel::IntrOn,
        _not_send: PhantomData,
    };
    match level {
        IntrLevel::IntrOn => intr_enable(),
        IntrLevel::IntrOff => intr_disable(),
    }
    guard
}

impl Drop for InterruptsGuard {
    fn drop(&mut self) {
        if self.were_enabled {
            intr_enable();
        } else {
            intr_disable();
        }
    }
}

/// A spinlock that masks interrupts while it is held.
///
/// It is the only lock that an interrupt handler may take. Hold it only for
/// short sections that don't block.
pub struct SpinLockIrq<T: ?Sized> {
    lock: Mutex<T>,
}

/// Access to the data of a [`SpinLockIrq`], with interrupts masked. It is
/// `!Send`.
pub struct SpinLockIrqGuard<'a, T: ?Sized + 'a> {
    guard: MutexGuard<'a, T>,
    // Dropped after `guard`, so the lock is free when interrupts are restored.
    _interrupts: InterruptsGuard,
}

impl<T> SpinLockIrq<T> {
    pub const fn new(data: T) -> Self {
        Self {
            lock: Mutex::new(data),
        }
    }
}

impl<T: ?Sized> SpinLockIrq<T> {
    /// Takes the lock, and masks interrupts while it is held.
    ///
    /// # Panics
    ///
    /// If the lock is held. On one CPU, the holder has interrupts masked, so
    /// it can't release the lock while another thread waits.
    #[inline(always)]
    #[track_caller]
    pub fn lock(&self) -> SpinLockIrqGuard<'_, T> {
        self.try_lock()
            .expect("taking a SpinLockIrq that is already held")
    }

    /// Takes the lock if it is free, and masks interrupts while it is held.
    #[inline(always)]
    pub fn try_lock(&self) -> Option<SpinLockIrqGuard<'_, T>> {
        if self.lock.is_locked() {
            return None;
        }
        let interrupts = hold_interrupts(IntrLevel::IntrOff);
        self.lock.try_lock().map(|guard| SpinLockIrqGuard {
            guard,
            _interrupts: interrupts,
        })
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for SpinLockIrq<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.try_lock() {
            Some(guard) => write!(f, "SpinLockIrq {{ data: {:?} }}", &*guard),
            None => write!(f, "SpinLockIrq {{ <locked> }}"),
        }
    }
}

impl<T: Default> Default for SpinLockIrq<T> {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl<T: ?Sized> Deref for SpinLockIrqGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T: ?Sized> DerefMut for SpinLockIrqGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[cfg(test)]
mod tests {
    use super::SpinLockIrq;

    #[test]
    #[should_panic(expected = "already held")]
    fn second_lock_panics() {
        let lock = SpinLockIrq::new(());
        // The inner lock, which leaves interrupts alone: the host tests can't
        // mask them.
        let _held = lock.lock.lock();
        // Returns before it masks interrupts.
        let _again = lock.lock();
    }
}

kernel_test! {
    /// `try_lock` finds a free lock free, also when the timer interrupt takes
    /// and releases it during the call. The timer takes the scheduler lock at
    /// each tick.
    fn try_lock_during_interrupts() {
        use crate::interrupts::timer;

        let scheduler = &crate::system::threads().scheduler;
        let end = timer::ticks() + 100;
        while timer::ticks() < end {
            assert!(scheduler.try_lock().is_some(), "a free lock looked held");
        }
    }
}
