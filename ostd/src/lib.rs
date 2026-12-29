//! The part of KidneyOS that may use unsafe code. It drives the CPU and owns
//! the memory, behind safe interfaces. The kernel crate supplies the policies
//! and the services (see [`kernel::Kernel`]).

#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(
    not(target_os = "none"),
    allow(dead_code, reason = "host builds have no hardware to drive")
)]

// First, so that the other modules can use `kernel_test!`.
#[macro_use]
pub mod ktest;

extern crate alloc;

pub mod arch;
pub mod bit_array;
pub mod console;

// `bitfield!` uses it in other crates.
#[doc(hidden)]
pub use pastey as __pastey;

pub mod interrupts;
pub mod io;
pub mod kernel;
pub mod macros;
pub mod mem;
pub mod multiboot2;
pub mod paging;
pub mod serial;
pub mod sizes;
pub mod sync;
pub mod task;
pub mod video_memory;

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    arch::disable_interrupts();
    // SAFETY: Interrupts are disabled and the CPU halts below, so code that
    // held the console never uses it again.
    unsafe { crate::console::emergency_print(format_args!("KidneyOS panic: {info}\n")) };
    // A test kernel ends QEMU with a failure exit code.
    if ktest::TEST.is_some() {
        ktest::exit_qemu(ktest::QemuExitCode::Failure);
    }
    arch::halt_forever()
}
