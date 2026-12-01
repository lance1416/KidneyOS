//! [`SpinLockIrq`], the spinlock that masks interrupts, and
//! [`hold_interrupts`], which masks (or unmasks) them for a scope.
//!
//! See `docs/kernel-locking.md` for when to use which lock.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::interrupts::{IntrLevel, intr_disable, intr_enable, intr_get_level};
use crate::sync::mutex::{Mutex, MutexGuard};
use core::{
    fmt,
    marker::PhantomData,
    ops::{Deref, DerefMut},
};

/// Makes a type `!Send` (and `!Sync`) without the `negative_impls` feature: a
/// raw pointer is neither. A guard of a lock that masks interrupts or that
/// records its holder must be released by the thread that took it.
pub(crate) type NotSend = PhantomData<*const ()>;

/// A guard for withholding interrupts, with whether they were enabled before.
pub struct InterruptsGuard {
    were_enabled: bool,
    _not_send: NotSend,
}

/// Sets whether interrupts can occur until the `InterruptsGuard` is dropped.
/// After it is dropped, the interrupts are returned to the previous state.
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
/// short sections that don't block (don't sleep, don't take a sleep lock).
/// On one CPU, masking interrupts already makes the holder the only thing
/// running, so the spinning only happens if a lock is taken twice (a bug).
pub struct SpinLockIrq<T: ?Sized> {
    lock: Mutex<T>,
}

/// The old name of [`SpinLockIrq`]; the callers move to the new name in a
/// later sweep.
pub type MutexIrq<T> = SpinLockIrq<T>;

/// A guard of a [`SpinLockIrq`]: the data, with interrupts masked. It is
/// `!Send` (through its [`InterruptsGuard`]).
pub struct SpinLockIrqGuard<'a, T: ?Sized + 'a> {
    guard: MutexGuard<'a, T>,
    // Dropped after `guard`, so interrupts are only unmasked once the lock is
    // free.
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
    /// Masks interrupts and takes the lock.
    #[inline(always)]
    pub fn lock(&self) -> SpinLockIrqGuard<'_, T> {
        loop {
            if let Some(guard) = self.try_lock() {
                return guard;
            }
            core::hint::spin_loop();
        }
    }

    /// Masks interrupts and takes the lock if it is free; otherwise restores
    /// the interrupt level and returns `None`.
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
