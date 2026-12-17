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
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

/// Makes a type `!Send` and `!Sync`, for guards that the thread that took
/// them must release.
pub(crate) type NotSend = PhantomData<*const ()>;

/// The `hold_interrupts(IntrLevel::IntrOff)` guards of the running thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Nesting {
    /// The number of guards.
    depth: usize,
    /// Whether interrupts were enabled before the first guard.
    enable_at_zero: bool,
}

impl Nesting {
    /// Counts a new guard. `were_enabled` is the state before it.
    fn enter(&mut self, were_enabled: bool) {
        if self.depth == 0 {
            self.enable_at_zero = were_enabled;
        }
        self.depth += 1;
    }

    /// Counts a dropped guard. Returns whether to enable interrupts.
    fn exit(&mut self) -> bool {
        self.depth = self
            .depth
            .checked_sub(1)
            .expect("dropped more interrupt guards than were taken");
        self.depth == 0 && self.enable_at_zero
    }
}

/// The [`Nesting`] of the running thread. It changes only with interrupts
/// disabled, on one CPU.
static DEPTH: AtomicUsize = AtomicUsize::new(0);
static ENABLE_AT_ZERO: AtomicBool = AtomicBool::new(false);

fn load() -> Nesting {
    Nesting {
        depth: DEPTH.load(Ordering::Relaxed),
        enable_at_zero: ENABLE_AT_ZERO.load(Ordering::Relaxed),
    }
}

fn store(nesting: Nesting) {
    DEPTH.store(nesting.depth, Ordering::Relaxed);
    ENABLE_AT_ZERO.store(nesting.enable_at_zero, Ordering::Relaxed);
}

/// Whether the running thread holds a `hold_interrupts(IntrLevel::IntrOff)`
/// guard.
pub fn interrupts_held_off() -> bool {
    DEPTH.load(Ordering::Relaxed) != 0
}

/// The interrupt guards of a thread that switches away, kept on its stack
/// while other threads run. Dropping it, when the thread runs again, restores
/// them.
#[must_use = "dropping it at once restores the state before the switch"]
pub struct SwitchedNesting {
    nesting: Nesting,
}

impl SwitchedNesting {
    /// Takes the running thread's guards, and lets the next thread start with
    /// none. Call it with interrupts disabled, right before a switch.
    pub fn save() -> Self {
        let nesting = load();
        store(Nesting::default());
        Self { nesting }
    }
}

impl Drop for SwitchedNesting {
    fn drop(&mut self) {
        store(self.nesting);
    }
}

/// Restores the interrupt state when it is dropped. Guards may be dropped in
/// any order.
pub struct InterruptsGuard {
    kind: GuardKind,
    _not_send: NotSend,
}

enum GuardKind {
    /// Interrupts stay disabled until the last guard of this kind is dropped.
    Off,
    /// This guard enabled interrupts.
    On { were_enabled: bool },
}

/// Enables or disables interrupts until the guard is dropped.
///
/// # Panics
///
/// `IntrLevel::IntrOn` panics while an `IntrLevel::IntrOff` guard (or a
/// [`SpinLockIrq`]) is held.
#[track_caller]
pub fn hold_interrupts(level: IntrLevel) -> InterruptsGuard {
    let were_enabled = intr_get_level() == IntrLevel::IntrOn;
    let kind = match level {
        IntrLevel::IntrOff => {
            intr_disable();
            let mut nesting = load();
            nesting.enter(were_enabled);
            store(nesting);
            GuardKind::Off
        }
        IntrLevel::IntrOn => {
            assert!(
                !interrupts_held_off(),
                "enabling interrupts while they are held off"
            );
            intr_enable();
            GuardKind::On { were_enabled }
        }
    };
    InterruptsGuard {
        kind,
        _not_send: PhantomData,
    }
}

impl Drop for InterruptsGuard {
    fn drop(&mut self) {
        match self.kind {
            GuardKind::Off => {
                let mut nesting = load();
                let enable = nesting.exit();
                store(nesting);
                if enable {
                    intr_enable();
                }
            }
            GuardKind::On { were_enabled: true } => {}
            GuardKind::On {
                were_enabled: false,
            } => {
                let mut nesting = load();
                if nesting.depth == 0 {
                    intr_disable();
                } else {
                    // An `Off` guard from this guard's scope is still alive.
                    // It keeps interrupts disabled when it is dropped.
                    nesting.enable_at_zero = false;
                    store(nesting);
                }
            }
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
    use super::{Nesting, SpinLockIrq};

    #[test]
    fn nesting_enables_after_the_last_guard() {
        let mut nesting = Nesting::default();
        nesting.enter(true);
        nesting.enter(false);
        // Either guard may go first.
        assert!(!nesting.exit());
        assert!(nesting.exit());
        assert_eq!(nesting.depth, 0);
    }

    #[test]
    fn nesting_keeps_interrupts_disabled_if_they_were() {
        let mut nesting = Nesting::default();
        nesting.enter(false);
        assert!(!nesting.exit());
    }

    #[test]
    #[should_panic(expected = "dropped more interrupt guards")]
    fn nesting_underflow_panics() {
        Nesting::default().exit();
    }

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
    /// Interrupts stay masked until the last guard is dropped, in any order.
    fn spinlock_irq_guards_out_of_order() {
        use crate::interrupts::{IntrLevel, intr_get_level};

        let first = SpinLockIrq::new(());
        let second = SpinLockIrq::new(());
        assert_eq!(intr_get_level(), IntrLevel::IntrOn);
        let a = first.lock();
        let b = second.lock();
        drop(a);
        let level = intr_get_level();
        drop(b);
        assert_eq!(level, IntrLevel::IntrOff, "enabled while a lock is held");
        assert_eq!(intr_get_level(), IntrLevel::IntrOn);
    }
}

kernel_test! {
    /// A `hold_interrupts(IntrOn)` guard dropped before an `IntrOff` guard from
    /// its scope leaves interrupts as they were before both.
    fn hold_interrupts_on_out_of_order() {
        use crate::interrupts::{IntrLevel, intr_disable, intr_enable, intr_get_level};

        intr_disable();
        let on = hold_interrupts(IntrLevel::IntrOn);
        let off = hold_interrupts(IntrLevel::IntrOff);
        drop(on);
        assert_eq!(intr_get_level(), IntrLevel::IntrOff);
        drop(off);
        let level = intr_get_level();
        intr_enable();
        assert_eq!(level, IntrLevel::IntrOff, "enabled after both guards");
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
