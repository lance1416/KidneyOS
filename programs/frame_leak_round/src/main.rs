#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! One round of the `frame_leak` test: touches `PAGES` pages of the stack
//! (each faulted in from the stack VMA), counts the round in `COUNTER_PATH`
//! (one byte per round), and runs itself again until `ROUNDS` rounds have
//! run; the last one exits with 0. Each round is a new process, and the
//! rounds together touch several times the memory the smoke test gives QEMU.

use core::ffi::c_char;
use core::ptr::{read_volatile, write_volatile};
use kidneyos_syscalls::O_CREATE;

/// 8MiB per round, within the 16MiB stack.
const PAGES: usize = 2048;
const ROUNDS: usize = 24;
const PAGE_SIZE: usize = 4096;

const SELF_PATH: *const c_char = c"/frame_leak_round".as_ptr();
const COUNTER_PATH: *const c_char = c"/frame_leak_rounds".as_ptr();

kidneyos_syscalls::entry_point!(main);

/// Writes to and reads back one byte in each of `PAGES` pages below the
/// stack pointer. Returns whether they all read back.
#[inline(never)]
fn touch_stack_pages() -> bool {
    let marker = 0_u8;
    // Below this function's frame, with room for the calls it makes.
    let top = (&raw const marker as usize - 2 * PAGE_SIZE) & !(PAGE_SIZE - 1);
    let page = |i: usize| (top - i * PAGE_SIZE) as *mut u8;
    for i in 0..PAGES {
        // SAFETY: The page is in the stack VMA, below anything in use.
        unsafe { write_volatile(page(i), pattern(i)) };
    }
    // SAFETY: As above.
    (0..PAGES).all(|i| unsafe { read_volatile(page(i)) } == pattern(i))
}

/// What page `i` holds: the low byte of `i`.
fn pattern(i: usize) -> u8 {
    i.to_le_bytes()[0]
}

/// Counts this round, and returns how many rounds have run (this one too),
/// or `None` on an error.
fn count_round() -> Option<usize> {
    let fd = kidneyos_syscalls::open(COUNTER_PATH, O_CREATE);
    if fd < 0 {
        return None;
    }
    let mut buffer = [0_u8; ROUNDS + 1];
    let read = kidneyos_syscalls::read(fd, buffer.as_mut_ptr(), buffer.len());
    // Reading moved the offset to the end of the file.
    let wrote = kidneyos_syscalls::write(fd, b"r".as_ptr(), 1);
    kidneyos_syscalls::close(fd);
    let rounds_before = usize::try_from(read).ok()?;
    (wrote == 1).then_some(rounds_before + 1)
}

extern "C" fn main() -> ! {
    if !touch_stack_pages() {
        kidneyos_syscalls::exit(0x100);
    }
    match count_round() {
        None => kidneyos_syscalls::exit(0x200),
        Some(rounds) if rounds >= ROUNDS => kidneyos_syscalls::exit(0),
        Some(_) => {}
    }

    let argv = [SELF_PATH, core::ptr::null()];
    let envp = [core::ptr::null()];
    kidneyos_syscalls::execve(SELF_PATH, argv.as_ptr(), envp.as_ptr());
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
