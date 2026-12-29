//! Parts of the kernel that do not depend on the rest of it.

#![no_std]

pub mod bit_array;
pub mod console;

// `bitfield!` uses it in other crates.
#[doc(hidden)]
pub use pastey as __pastey;

pub mod io;
pub mod macros;
pub mod mem;
pub mod multiboot2;
pub mod paging;
pub mod serial;
pub mod sizes;
pub mod video_memory;
