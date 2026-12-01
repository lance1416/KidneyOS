#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that the frames of an address space are freed when its process
//! ends. Writes `frame_leak_round` to a file and runs it, which touches many
//! stack pages and runs itself again, for more rounds than there is memory
//! for unless each round's frames come back (the smoke test gives QEMU little
//! memory). The last round exits with 0.

use core::ffi::c_char;
use kidneyos_syscalls::O_CREATE;

// Built first by programs.mk (see the frame_leak rule there).
const ROUND_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/frame_leak_round");

const ROUND_PATH: *const c_char = c"/frame_leak_round".as_ptr();

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let fd = kidneyos_syscalls::open(ROUND_PATH, O_CREATE);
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
