//! The policy of the frame allocator (`ostd/src/mem/frame_allocator.rs`).

pub mod placement_algorithms;
#[cfg(test)]
mod placement_test;

pub use placement_algorithms::KernelPlacement;
