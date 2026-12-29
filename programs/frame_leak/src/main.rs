#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that `execve` frees the frames of the old address space. Writes
//! `frame_leak_round` to a file and runs it.

use core::ffi::c_char;
use kidneyos_syscalls::{O_CREAT, O_WRONLY};

// `programs.mk` builds it first.
const ROUND_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/frame_leak_round");

const ROUND_PATH: *const c_char = c"/frame_leak_round".as_ptr();

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let fd = kidneyos_syscalls::open(ROUND_PATH, O_CREAT | O_WRONLY, 0o666);
    if fd < 0 {
        kidneyos_syscalls::exit(0x100);
    }
    let written = kidneyos_syscalls::write(fd, ROUND_PROGRAM.as_ptr(), ROUND_PROGRAM.len());
    if usize::try_from(written).ok() != Some(ROUND_PROGRAM.len()) {
        kidneyos_syscalls::exit(0x200);
    }
    kidneyos_syscalls::close(fd);

    let argv = [ROUND_PATH, core::ptr::null()];
    let envp = [core::ptr::null()];
    kidneyos_syscalls::execve(ROUND_PATH, argv.as_ptr(), envp.as_ptr());
    kidneyos_syscalls::exit(0x300);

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
