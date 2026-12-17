//! A ticket spinlock, based on the one in the `spin` crate.

use crate::interrupts::{IntrLevel, intr_get_level};
use core::{
    cell::UnsafeCell,
    fmt,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicUsize, Ordering},
};

/// A fair spinlock: threads get it in the order in which they started to wait.
pub struct TicketMutex<T: ?Sized> {
    next_ticket: AtomicUsize,
    next_serving: AtomicUsize,
    data: UnsafeCell<T>,
}

/// Access to the data of a [`TicketMutex`].
pub struct TicketMutexGuard<'a, T: ?Sized + 'a> {
    next_serving: &'a AtomicUsize,
    ticket: usize,
    data: &'a mut T,
}

// SAFETY: Same as `std::sync::Mutex`: the lock hands out `&mut T` to one
// thread at a time.
unsafe impl<T: ?Sized + Send> Sync for TicketMutex<T> {}
// SAFETY: See above.
unsafe impl<T: ?Sized + Send> Send for TicketMutex<T> {}

// SAFETY: A shared guard only gives out `&T`.
unsafe impl<T: ?Sized + Sync> Sync for TicketMutexGuard<'_, T> {}
// SAFETY: The lock isn't tied to a thread (it is released by storing the
// next ticket), so the guard may be dropped on another one.
unsafe impl<T: ?Sized + Send> Send for TicketMutexGuard<'_, T> {}

impl<T> TicketMutex<T> {
    #[inline(always)]
    pub const fn new(data: T) -> Self {
        Self {
            next_ticket: AtomicUsize::new(0),
            next_serving: AtomicUsize::new(0),
            data: UnsafeCell::new(data),
        }
    }

    #[inline(always)]
    pub fn into_inner(self) -> T {
        self.data.into_inner()
    }

    #[inline(always)]
    pub fn as_mut_ptr(&self) -> *mut T {
        self.data.get()
    }
}

impl<T: ?Sized> TicketMutex<T> {
    /// Takes the lock, and spins until it is free.
    ///
    /// # Panics
    ///
    /// If it has to wait with interrupts masked.
    #[inline(always)]
    pub fn lock(&self) -> TicketMutexGuard<'_, T> {
        let ticket = self.next_ticket.fetch_add(1, Ordering::Relaxed);

        while self.next_serving.load(Ordering::Acquire) != ticket {
            // Only the timer can switch to the holder.
            assert_eq!(
                intr_get_level(),
                IntrLevel::IntrOn,
                "waiting for a spinlock with interrupts masked"
            );
            core::hint::spin_loop();
        }

        TicketMutexGuard {
            next_serving: &self.next_serving,
            ticket,
            // SAFETY: It is this ticket's turn, so nobody else has the data
            // until the guard is dropped.
            data: unsafe { &mut *self.data.get() },
        }
    }

    /// The next ticket, and whether the lock is held.
    ///
    /// An interrupt or another thread can take and release the lock between
    /// two loads, which makes a free lock look held. So the loads are repeated
    /// until the next ticket stays the same.
    #[inline(always)]
    fn state(&self) -> (usize, bool) {
        loop {
            let ticket = self.next_ticket.load(Ordering::Acquire);
            let serving = self.next_serving.load(Ordering::Acquire);
            if self.next_ticket.load(Ordering::Acquire) == ticket {
                return (ticket, serving != ticket);
            }
        }
    }

    #[inline(always)]
    pub fn is_locked(&self) -> bool {
        self.state().1
    }

    #[inline(always)]
    pub fn try_lock(&self) -> Option<TicketMutexGuard<'_, T>> {
        loop {
            let (ticket, locked) = self.state();
            if locked {
                return None;
            }
            if self
                .next_ticket
                .compare_exchange(
                    ticket,
                    ticket.wrapping_add(1),
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                )
                .is_ok()
            {
                return Some(TicketMutexGuard {
                    next_serving: &self.next_serving,
                    ticket,
                    // SAFETY: The ticket taken is the one being served, so
                    // nobody else has the data until the guard is dropped.
                    data: unsafe { &mut *self.data.get() },
                });
            }
        }
    }

    #[inline(always)]
    pub fn get_mut(&mut self) -> &mut T {
        self.data.get_mut()
    }
}

impl<T: ?Sized + fmt::Debug> fmt::Debug for TicketMutex<T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self.try_lock() {
            Some(guard) => write!(f, "Mutex {{ data: ")
                .and_then(|()| (*guard).fmt(f))
                .and_then(|()| write!(f, "}}")),
            None => write!(f, "Mutex {{ <locked> }}"),
        }
    }
}

impl<T: Default> Default for TicketMutex<T> {
    fn default() -> Self {
        Self::new(Default::default())
    }
}

impl<T> From<T> for TicketMutex<T> {
    fn from(data: T) -> Self {
        Self::new(data)
    }
}

impl<'a, T: ?Sized> TicketMutexGuard<'a, T> {
    /// Keeps the lock taken forever, and returns the data.
    #[inline(always)]
    pub fn leak(this: Self) -> &'a mut T {
        let data = this.data as *mut _; // Keep it in pointer form temporarily to avoid double-aliasing
        core::mem::forget(this);
        // SAFETY: The guard had exclusive access for 'a, and is forgotten, so
        // the lock is never released.
        unsafe { &mut *data }
    }
}

impl<'a, T: ?Sized + fmt::Debug> fmt::Debug for TicketMutexGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized + fmt::Display> fmt::Display for TicketMutexGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        fmt::Display::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized> Deref for TicketMutexGuard<'a, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.data
    }
}

impl<'a, T: ?Sized> DerefMut for TicketMutexGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.data
    }
}

impl<'a, T: ?Sized> Drop for TicketMutexGuard<'a, T> {
    fn drop(&mut self) {
        let new_ticket = self.ticket + 1;
        self.next_serving.store(new_ticket, Ordering::Release);
    }
}

#[cfg(target_os = "none")]
pub use ktests::masked_wait_test;

#[cfg(target_os = "none")]
mod ktests {
    use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
    use crate::sync::mutex::Mutex;
    use kidneyos_shared::println;

    /// `KIDNEYOS_TEST=masklock`: waits for a held ticket lock with interrupts
    /// masked. The kernel must panic.
    pub extern "C" fn masked_wait_test() -> i32 {
        let mutex = Mutex::new(());
        let _held = mutex.lock();
        let _interrupts = hold_interrupts(IntrLevel::IntrOff);
        println!("KIDNEYOS_TEST=masklock: waiting for a held lock");
        let _again = mutex.lock();
        println!("KIDNEYOS_TEST=masklock: failed: took a held lock");
        crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure)
    }
}
