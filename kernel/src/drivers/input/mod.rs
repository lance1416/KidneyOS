pub mod input_core;
pub mod keyboard;
pub mod terminal;

use ostd::sync::wait_queue::WaitQueue;

/// The threads that wait for bytes in `SystemState::input_buffer`.
pub static INPUT_WAITERS: WaitQueue = WaitQueue::new();
