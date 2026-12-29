#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Writes `example_rust` to a file and runs it with `execve`. Exits with the
//! error if a call fails, and otherwise with the exit code of `example_rust`.

use core::ffi::c_char;
use kidneyos_syscalls::{O_CREAT, O_WRONLY};

// `programs.mk` builds it first.
const TARGET_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/example_rust");

const TARGET_PATH: *const c_char = c"/example_rust".as_ptr();

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let fd = kidneyos_syscalls::open(TARGET_PATH, O_CREAT | O_WRONLY, 0o666);

    if fd < 0 {
        kidneyos_syscalls::exit(fd);
    }

    let result = kidneyos_syscalls::write(fd, TARGET_PROGRAM.as_ptr(), TARGET_PROGRAM.len());

    if result < 0 {
        kidneyos_syscalls::exit(0x100);
    }

    kidneyos_syscalls::close(fd);

    let argv = [TARGET_PATH, core::ptr::null()];

    let envp = [core::ptr::null()];

    let result = kidneyos_syscalls::execve(TARGET_PATH, argv.as_ptr(), envp.as_ptr());

    kidneyos_syscalls::exit(result);

    // exit() doesn't return.
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
