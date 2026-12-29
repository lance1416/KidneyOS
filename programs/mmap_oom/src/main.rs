#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Runs out of memory, and checks that each step fails without harm to the
//! kernel: a system call that maps pages gives `ENOMEM`, a tmpfs file can't
//! grow, `spawn` gives `ENOMEM`, a child that writes to too many pages is
//! killed, and the number of mappings has a limit.
//! Run it with `-m 64M`.
//!
//! Exits with 0 on success, and otherwise with the number of the check that
//! failed.

use core::ffi::{c_char, c_void};
use core::ptr::{null, null_mut, read_volatile, write_volatile};
use kidneyos_syscalls::defs::{
    Errno, MAP_ANONYMOUS, MAP_PRIVATE, O_CREAT, O_WRONLY, PROT_READ, PROT_WRITE,
};
use kidneyos_syscalls::{
    close, exit, getrandom, mmap, munmap, open, spawn, unlink, waitpid, write,
};

// `programs.mk` builds it first.
const CHILD_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/mmap_oom_child");
const CHILD_PATH: *const c_char = c"/mmap_oom_child".as_ptr();
const FILL_PATH: *const c_char = c"/mmap_oom_fill".as_ptr();

const PAGE_SIZE: usize = 4096;
/// More than the memory of the test machine.
const SIZE: usize = 256 << 20;
/// The most mappings of a process.
const MAX_MAP_COUNT: usize = 65530;
/// The start of a free range for `MAX_MAP_COUNT` separate pages.
const MAPPINGS: usize = 0x10_0000_0000;
/// What each write to the tmpfs file adds.
static CHUNK: [u8; PAGE_SIZE] = [1; PAGE_SIZE];

fn check(number: i32, passed: bool) {
    if !passed {
        exit(number);
    }
}

fn is_error(result: impl TryInto<isize>, error: Errno) -> bool {
    result
        .try_into()
        .is_ok_and(|result| result == error.to_result())
}

fn map_anonymous(size: usize) -> *mut u8 {
    let prot = PROT_READ | PROT_WRITE;
    let flags = MAP_PRIVATE | MAP_ANONYMOUS;
    mmap(null_mut(), size, prot, flags, -1, 0).cast::<u8>()
}

/// Fills pages of a large mapping through a system call, until it fails, and
/// returns the mapping.
fn fill_with_syscall() -> *mut u8 {
    let base = map_anonymous(SIZE);
    check(1, !base.is_null());
    let mut result = 0;
    let mut offset = 0;
    while offset < SIZE {
        let page = base.wrapping_add(offset).cast::<c_void>();
        result = getrandom(page, PAGE_SIZE, 0);
        if result < 0 {
            break;
        }
        offset += PAGE_SIZE;
    }
    check(2, offset > 0 && is_error(result, Errno::ENOMEM));
    base
}

/// Grows the tmpfs file `fd` until it fails, and closes it.
fn fill_tmpfs(fd: i32) {
    let mut result;
    loop {
        result = write(fd, CHUNK.as_ptr(), CHUNK.len());
        if result < 0 {
            break;
        }
    }
    check(4, is_error(result, Errno::ENOSPC));
    check(5, close(fd) == 0);
}

/// Adds mappings of one page, with a free page after each, until it fails.
/// Then removes them.
fn fill_mappings() {
    let prot = PROT_READ | PROT_WRITE;
    let flags = MAP_PRIVATE | MAP_ANONYMOUS;
    let mut end = MAPPINGS;
    let mut count = 0;
    let failed = loop {
        let addr = mmap(end as *mut c_void, PAGE_SIZE, prot, flags, -1, 0);
        if addr as usize != end {
            break addr;
        }
        count += 1;
        end += 2 * PAGE_SIZE;
    };
    check(16, failed as isize == Errno::ENOMEM.to_result());
    check(17, count > 1000 && count < MAX_MAP_COUNT);
    check(18, munmap(MAPPINGS as *mut c_void, end - MAPPINGS) == 0);
}

fn spawn_child() -> i32 {
    let argv = [CHILD_PATH, null()];
    let envp = [null()];
    spawn(CHILD_PATH, argv.as_ptr(), envp.as_ptr())
}

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let fd = open(CHILD_PATH, O_CREAT | O_WRONLY, 0o666);
    check(6, fd >= 0);
    let written = write(fd, CHILD_PROGRAM.as_ptr(), CHILD_PROGRAM.len());
    check(
        7,
        usize::try_from(written).ok() == Some(CHILD_PROGRAM.len()),
    );
    check(8, close(fd) == 0);

    // A new file needs memory too.
    let fill = open(FILL_PATH, O_CREAT | O_WRONLY, 0o666);
    check(3, fill >= 0);

    // User memory and then file data stop at the reserve, so the kernel can
    // still allocate for the system calls, and fail a spawn cleanly.
    let base = fill_with_syscall();
    fill_tmpfs(fill);
    check(9, is_error(spawn_child(), Errno::ENOMEM));
    check(10, munmap(base.cast::<c_void>(), SIZE) == 0);
    check(11, unlink(FILL_PATH) == 0);

    // A child that writes to too many pages is killed.
    let child = spawn_child();
    check(12, child > 0);
    let mut status = 0;
    check(13, waitpid(child, &raw mut status, 0) == child);
    check(14, status != 0);

    fill_mappings();

    // The memory is free again.
    let pages = 16;
    let base = map_anonymous(pages * PAGE_SIZE);
    for page in 0..pages {
        let addr = base.wrapping_add(page * PAGE_SIZE);
        // SAFETY: The page is in the mapping.
        let value = unsafe {
            write_volatile(addr, 7);
            read_volatile(addr)
        };
        check(15, value == 7);
    }
    exit(0);
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
