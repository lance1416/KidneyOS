#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks that the timer preempts a long system call. Makes `CALLS` long
//! `getrandom` calls, while its child `syscall_preempt_child` sends the times
//! at which it got the CPU back.
//!
//! If the timer could not preempt a call, the child would run only after the
//! end of the call. So a time in the first half of a call shows a preemption.
//!
//! Exits with 0 if a call was preempted, with 1 if none was, and with the
//! number of the check (10 and up) if a step failed.

use core::ffi::c_char;
use core::ptr::addr_of_mut;
use kidneyos_syscalls::{CLOCK_MONOTONIC, O_CREATE, SEEK_SET, Timespec};

// `programs.mk` builds it first.
const CHILD_PROGRAM: &[u8] = include_bytes!(
    "../../../build/programs/x86_64-unknown-linux-gnu/release/syscall_preempt_child"
);

const CHILD_PATH: *const c_char = c"/syscall_preempt_child".as_ptr();
const STOP_PATH: *const c_char = c"/syscall_preempt_stop".as_ptr();

/// The write end of the pipe, in the child.
const TIMES_FD: i32 = 9;
/// The file whose offset tells the child to stop.
const STOP_FD: i32 = 8;

const CALLS: usize = 200;

/// The most values that the child sends: 32 times and a final 0.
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

/// The `CLOCK_MONOTONIC` time in nanoseconds, which can wrap.
fn now() -> i64 {
    let mut time = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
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
    check(13, kidneyos_syscalls::dup2(fds[1], TIMES_FD) == TIMES_FD);
    let stop = kidneyos_syscalls::open(STOP_PATH, O_CREATE);
    check(
        13,
        stop >= 0 && kidneyos_syscalls::dup2(stop, STOP_FD) == STOP_FD,
    );

    // Map the pages of the buffer. A page fault in the measured calls could
    // also let the child run.
    fill();
    // The time of a call while no other process runs.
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

    // The start time of each call.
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
