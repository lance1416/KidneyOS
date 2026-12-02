#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that a read from a pipe returns 0 (end of file) when no write end is
//! open and the pipe is empty, and that it first returns the data that is in
//! the pipe. Before, such a read blocked forever. Exits with 0 on success and
//! with a different code for each failure.

kidneyos_syscalls::entry_point!(main);

fn check(ok: bool, code: i32) {
    if !ok {
        kidneyos_syscalls::exit(code);
    }
}

fn read(fd: i32, buf: &mut [u8]) -> i32 {
    kidneyos_syscalls::read(fd, buf.as_mut_ptr(), buf.len())
}

extern "C" fn main() -> ! {
    let mut buf = [0u8; 10];

    // An empty pipe with its only write end closed.
    let mut fds = [0, 0];
    check(kidneyos_syscalls::pipe(fds.as_mut_ptr()) == 0, 0x100);
    let [read_end, write_end] = fds;
    check(kidneyos_syscalls::close(write_end) == 0, 0x101);
    check(read(read_end, &mut buf) == 0, 0x102);
    check(kidneyos_syscalls::close(read_end) == 0, 0x103);

    // Data in the pipe, two write ends that close one after the other.
    check(kidneyos_syscalls::pipe(fds.as_mut_ptr()) == 0, 0x200);
    let [read_end, write_end] = fds;
    check(
        kidneyos_syscalls::write(write_end, b"abc".as_ptr(), 3) == 3,
        0x201,
    );
    let other_write_end = kidneyos_syscalls::dup(write_end);
    check(other_write_end >= 0, 0x202);
    check(kidneyos_syscalls::close(write_end) == 0, 0x203);
    check(read(read_end, &mut buf[..2]) == 2, 0x204);
    check(&buf[..2] == b"ab", 0x205);
    check(read(read_end, &mut buf) == 1, 0x206);
    check(buf[0] == b'c', 0x207);
    check(kidneyos_syscalls::close(other_write_end) == 0, 0x208);
    check(read(read_end, &mut buf) == 0, 0x209);
    check(read(read_end, &mut buf) == 0, 0x20a);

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
