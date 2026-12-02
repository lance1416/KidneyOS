//! The kernel's locks and its wait queue. See `docs/kernel-locking.md` for
//! which lock to use where, and the order to take them in.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

pub mod held_spinlocks;
pub mod mutex;
pub mod rwlock;
pub mod semaphore;
pub mod wait_queue;
