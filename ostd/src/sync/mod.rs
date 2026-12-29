//! The locks and the wait queue. See `docs/kernel-locking.md` for which lock to
//! use where, and the order to take them in.

pub mod held_spinlocks;
pub mod mutex;
pub mod rwlock;
pub mod wait_queue;
