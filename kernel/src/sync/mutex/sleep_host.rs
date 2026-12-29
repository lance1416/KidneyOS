//! [`SleepMutex`] for host tests, which run in the threads of the host.

use std::sync::{Mutex, PoisonError};

pub use std::sync::MutexGuard as SleepMutexGuard;

/// A mutex whose waiters sleep.
#[derive(Debug, Default)]
pub struct SleepMutex<T: ?Sized>(Mutex<T>);

impl<T> SleepMutex<T> {
    pub const fn new(data: T) -> Self {
        Self(Mutex::new(data))
    }
}

impl<T: ?Sized> SleepMutex<T> {
    pub fn lock(&self) -> SleepMutexGuard<'_, T> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
