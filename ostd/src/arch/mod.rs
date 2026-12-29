//! Architecture-specific code.
//!
//! The rest of the kernel reaches the architecture only through the items
//! re-exported here. KidneyOS supports x86_64 only.

#[cfg(target_arch = "x86_64")]
mod x86_64;

#[cfg(target_arch = "x86_64")]
pub use x86_64::*;
