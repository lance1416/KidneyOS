//! The kernel allocator, page tables, address spaces, user memory access and
//! virtual memory areas.

pub mod address_space;
mod dummy_allocator;
pub mod frame;
pub mod frame_allocator;
mod kernel_allocator;
mod subblock_allocator;
pub mod user;
pub mod vm_space;
pub mod vma;

use kernel_allocator::FrameAllocator;
pub use kernel_allocator::KernelAllocator;
