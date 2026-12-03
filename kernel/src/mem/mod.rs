//! The kernel allocator, user memory access and virtual memory areas.

mod dummy_allocator;
mod frame_allocator;
mod kernel_allocator;
mod subblock_allocator;
pub mod user;
pub mod vma;

use kernel_allocator::FrameAllocator;
pub use kernel_allocator::KernelAllocator;
