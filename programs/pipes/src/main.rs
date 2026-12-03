#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that data goes through a pipe in order, and that a write fails with
//! `EPIPE` only when no read end is open. Exits with 0 on success.

use kidneyos_syscalls::Errno;

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let mut pipes = [0, 0];

    kidneyos_syscalls::pipe(pipes.as_mut_ptr());

    let read = pipes[0];
    let write = pipes[1];

    let other_read = kidneyos_syscalls::dup(read);

    let data: [u8; 5] = [1, 2, 3, 4, 5];

    let error = kidneyos_syscalls::write(write, data.as_ptr(), data.len());

    if error < 0 {
        kidneyos_syscalls::exit(error);
    }

    let mut buf: [u8; 3] = [0, 0, 0];

    let bytes = kidneyos_syscalls::read(read, buf.as_mut_ptr(), buf.len());

    if bytes != 3 {
        kidneyos_syscalls::exit(bytes);
    }

    if buf != [1, 2, 3] {
        kidneyos_syscalls::exit(0x100);
    }

    let bytes = kidneyos_syscalls::read(other_read, buf.as_mut_ptr(), buf.len());

    if bytes != 2 {
        kidneyos_syscalls::exit(bytes);
    }

    if buf[0] != 4 || buf[1] != 5 {
        kidneyos_syscalls::exit(0x200);
    }

    kidneyos_syscalls::close(read);

    // A read end is open.
    if kidneyos_syscalls::write(write, data.as_ptr(), data.len()) == -i32::from(Errno::EPIPE) {
        kidneyos_syscalls::exit(0x300);
    }

    kidneyos_syscalls::close(other_read);

    // No read end is open.
    if kidneyos_syscalls::write(write, data.as_ptr(), data.len()) != -i32::from(Errno::EPIPE) {
        kidneyos_syscalls::exit(0x400);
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
