#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Starts `example_rust` as a child, and exits with 0 if `waitpid` returns its
//! pid and its exit code.

use core::ffi::c_char;
use kidneyos_syscalls::{O_CREAT, O_WRONLY};

/// The exit code in a `waitpid` status, like POSIX `WEXITSTATUS`.
fn wexitstatus(status: i32) -> i32 {
    (status >> 8) & 0xff
}

// `programs.mk` builds it first.
const CHILD_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/example_rust");

const CHILD_PATH: *const c_char = c"/example_rust".as_ptr();

/// The exit code of `example_rust`.
const EXPECTED_EXIT_CODE: i32 = 1;

kidneyos_syscalls::entry_point!(main);

/// Starts the program at `path` as a child, and returns its pid.
fn spawn_program(path: *const c_char) -> i32 {
    let argv = [path, core::ptr::null()];
    let envp = [core::ptr::null()];
    kidneyos_syscalls::spawn(path, argv.as_ptr(), envp.as_ptr())
}

extern "C" fn main() -> ! {
    let fd = kidneyos_syscalls::open(CHILD_PATH, O_CREAT | O_WRONLY, 0o666);
    if fd < 0 {
        kidneyos_syscalls::exit(0x300);
    }
    let written = kidneyos_syscalls::write(fd, CHILD_PROGRAM.as_ptr(), CHILD_PROGRAM.len());
    if usize::try_from(written).ok() != Some(CHILD_PROGRAM.len()) {
        kidneyos_syscalls::exit(0x400);
    }
    kidneyos_syscalls::close(fd);

    let child = spawn_program(CHILD_PATH);
    if child <= 0 {
        kidneyos_syscalls::exit(0x500);
    }
    let mut status: i32 = 0;
    let waited = kidneyos_syscalls::waitpid(child, &raw mut status, 0);

    if waited != child {
        kidneyos_syscalls::exit(0x100);
    }
    if wexitstatus(status) != EXPECTED_EXIT_CODE {
        kidneyos_syscalls::exit(0x200 | wexitstatus(status));
    }
    kidneyos_syscalls::exit(0);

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
