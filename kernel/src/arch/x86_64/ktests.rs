//! Kernel tests (see `crate::ktest`) of the x86_64 hardware paths.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::interrupts_enabled;

kernel_test! {
    /// The runner calls tests in thread context with interrupts enabled.
    fn interrupts_are_enabled() {
        assert!(interrupts_enabled());
    }
}
