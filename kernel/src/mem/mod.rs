//! Memory management: the kernel's allocator (on top of the frame allocator
//! and its placement algorithms, which the assignments replace) and the
//! virtual memory areas of user processes.

mod dummy_allocator;
mod frame_allocator;
mod kernel_allocator;
mod subblock_allocator;
pub mod user;
pub mod util;
pub mod vma;

use kernel_allocator::FrameAllocator;
pub use kernel_allocator::KernelAllocator;
