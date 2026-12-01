//! The kernel's locks and its wait queue. See `docs/kernel-locking.md` for
//! which lock to use where, and the order to take them in.

#[allow(dead_code)]
pub mod mutex;
pub mod rwlock;
pub mod semaphore;
pub mod wait_queue;
