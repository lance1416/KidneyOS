//! The layout of physical and virtual memory, the kernel allocator, and the
//! page tables of user address spaces.

mod dummy_allocator;
pub mod frame;
pub mod frame_allocator;
pub mod frames;
mod kernel_allocator;
pub mod regions;
mod subblock_allocator;
pub mod vm_space;

pub use kernel_allocator::{KernelAllocator, kernel_allocator};

use crate::sizes::{KB, MB};

pub const PAGE_FRAME_SIZE: usize = 4 * KB;
pub const HUGE_PAGE_SIZE: usize = 2 * MB;

/// The start of the kernel stacks (`task/kernel_stack.rs`).
pub const KERNEL_STACKS_START: usize = 0xFFFF_FF00_0000_0000;

/// Where the kernel image is linked: physical address `p` of the image is at
/// `p + KERNEL_BASE`. The kernel code model requires the top 2GiB. It must match
/// `KERNEL_BASE` in `build-support/x86_64.ld`.
pub const KERNEL_BASE: usize = 0xFFFF_FFFF_8000_0000;

/// The start of the direct map: physical address `p` is at `p + PHYS_MAP_OFFSET`.
///
/// It covers all memory in the multiboot2 memory map. Before the kernel loads its
/// own page tables, it covers the first 1GiB.
pub const PHYS_MAP_OFFSET: usize = 0xFFFF_8000_0000_0000;

/// The exclusive upper bound of user addresses: the lower canonical half without
/// its last page. Compare a user pointer with it before you use the page tables,
/// which say nothing about non-canonical addresses.
///
/// Code in the last page could end with a system call. Its return address would
/// be non-canonical, and `iretq` to it raises #GP in the kernel.
pub const USER_TOP: usize = 0x0000_7FFF_FFFF_F000;
const _: () = assert!(USER_TOP as u64 == crate::paging::USER_TOP);
