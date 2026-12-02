#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that the timer preempts a long system call. It makes `CALLS` long
//! system calls (`getrandom` of 128 KiB) in a row, while its child
//! `syscall_preempt_child` (see there) runs and sends the times when it ran
//! again after another process ran.
//!
//! Where system calls run with interrupts masked, a tick during a call is
//! taken when the call returns to user mode. Then the child can run only
//! after the call's work, at least one call's time after the call started.
//! So if the child ran in the first half of a call, a tick preempted this
//! process in the kernel.
//!
//! Exits with 0 if it did, with 1 if it didn't, and with the number of the
//! check that failed (10 and up) if a step failed. (User programs have no
//! console, so it can't print.)

use core::ffi::c_char;
use core::ptr::addr_of_mut;
use kidneyos_syscalls::{CLOCK_MONOTONIC, O_CREATE, SEEK_SET, Timespec};

// Built first by programs.mk (see the syscall_preempt rule there).
const CHILD_PROGRAM: &[u8] = include_bytes!(
    "../../../build/programs/x86_64-unknown-linux-gnu/release/syscall_preempt_child"
);

const CHILD_PATH: *const c_char = c"/syscall_preempt_child".as_ptr();
const STOP_PATH: *const c_char = c"/syscall_preempt_stop".as_ptr();

/// The pipe's write end in the child.
const TIMES_FD: i32 = 9;
/// The file whose offset tells the child to stop.
const STOP_FD: i32 = 8;

const CALLS: usize = 200;

/// The most times that the child sends, and the 0 after them.
const MAX_TIMES: usize = 33;

/// The most that one `getrandom` call fills.
const RANDOM_SIZE: usize = 128 << 10;

static mut RANDOM: [u8; RANDOM_SIZE] = [0; RANDOM_SIZE];

kidneyos_syscalls::entry_point!(main);

/// Exits with `number` unless `ok`.
fn check(number: i32, ok: bool) {
    if !ok {
        kidneyos_syscalls::exit(number);
    }
}

/// The time (`CLOCK_MONOTONIC`). Only differences of two times are used, so
/// the value may wrap.
fn now() -> i64 {
    let mut time = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_MONOTONIC is a usize, the stub's clock_id an int.
    let monotonic = i32::try_from(CLOCK_MONOTONIC).unwrap_or(-1);
    let result = kidneyos_syscalls::clock_gettime(monotonic, &raw mut time);
    check(10, result == 0);
    time.tv_sec
        .wrapping_mul(1_000_000_000)
        .wrapping_add(time.tv_nsec)
}

/// Fills `RANDOM` with one `getrandom` call.
fn fill() {
    let random = addr_of_mut!(RANDOM).cast::<i8>();
    let filled = kidneyos_syscalls::getrandom(random, RANDOM_SIZE, 0);
    check(15, usize::try_from(filled) == Ok(RANDOM_SIZE));
}

/// Writes `data` to the new file `path`.
fn create(path: *const c_char, data: &[u8]) -> bool {
    let fd = kidneyos_syscalls::open(path, O_CREATE);
    let written = kidneyos_syscalls::write(fd, data.as_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(written) == Ok(data.len())
}

extern "C" fn main() -> ! {
    check(11, create(CHILD_PATH, CHILD_PROGRAM));
    let mut fds = [0; 2];
    check(12, kidneyos_syscalls::pipe(fds.as_mut_ptr()) == 0);
    // KidneyOS's dup2 returns 0, not the new descriptor.
    check(13, kidneyos_syscalls::dup2(fds[1], TIMES_FD) >= 0);
    let stop = kidneyos_syscalls::open(STOP_PATH, O_CREATE);
    check(13, stop >= 0 && kidneyos_syscalls::dup2(stop, STOP_FD) >= 0);

    // The first call maps each page of the buffer. The page fault handler
    // enables interrupts, so the first write to a page could let the child
    // run even where system calls don't.
    fill();
    // How long a call takes when no other process runs.
    let mut alone = i64::MAX;
    for _ in 0..5 {
        let start = now();
        fill();
        alone = alone.min(now().wrapping_sub(start));
    }

    let argv = [CHILD_PATH, core::ptr::null()];
    let envp = [core::ptr::null()];
    let child = kidneyos_syscalls::spawn(CHILD_PATH, argv.as_ptr(), envp.as_ptr());
    check(14, child > 0);

    // The time when each call started.
    let starts: [i64; CALLS] = core::array::from_fn(|_| {
        let start = now();
        fill();
        start
    });

    check(16, kidneyos_syscalls::lseek(STOP_FD, 1, SEEK_SET) == 1);
    let mut status = 0;
    check(
        17,
        kidneyos_syscalls::waitpid(child, &raw mut status, 0) == child,
    );
    check(18, (status >> 8) & 0xff == 0);

    let mut preempted = false;
    for _ in 0..MAX_TIMES {
        let mut ran = [0; 8];
        check(
            19,
            kidneyos_syscalls::read(fds[0], ran.as_mut_ptr(), 8) == 8,
        );
        let ran = i64::from_ne_bytes(ran);
        if ran == 0 {
            break;
        }
        preempted |= starts.iter().any(|&start| {
            let after = ran.wrapping_sub(start);
            0 < after && after < alone / 2
        });
    }
    kidneyos_syscalls::exit(if preempted { 0 } else { 1 });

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
