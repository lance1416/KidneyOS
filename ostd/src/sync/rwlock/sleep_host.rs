//! [`RwLock`] for host tests, which run in the threads of the host.

use std::sync::{self, PoisonError};

pub use std::sync::{RwLockReadGuard, RwLockWriteGuard};

/// A readers-writer lock whose waiters sleep.
#[derive(Debug, Default)]
pub struct RwLock<T>(sync::RwLock<T>);

impl<T> RwLock<T> {
    pub const fn new(data: T) -> Self {
        Self(sync::RwLock::new(data))
    }

    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        self.0.read().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn write(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write().unwrap_or_else(PoisonError::into_inner)
    }
}
