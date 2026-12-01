#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

pub mod input_core;
pub mod keyboard;

use crate::sync::wait_queue::WaitQueue;

/// Threads that wait for bytes in `SystemState::input_buffer`. The keyboard
/// interrupt handler wakes one after it adds a byte.
pub static INPUT_WAITERS: WaitQueue = WaitQueue::new();
