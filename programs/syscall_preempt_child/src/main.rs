#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! The child that `syscall_preempt` starts. It reads the clock in a loop. A
//! gap between two reads that is much longer than a loop step means that
//! another process ran in between, so it writes the time when it ran again
//! (8 bytes) to fd 9, its parent's pipe. It stops when its parent sets the
//! offset of fd 8 (a file that they share) to 1, or after `RESUMES` such
//! writes. Then it writes 0 and exits with 0. Exits with 1 if a call fails.

use kidneyos_syscalls::{CLOCK_MONOTONIC, SEEK_CUR, Timespec};

/// The write end of the parent's pipe.
const TIMES_FD: i32 = 9;
/// A file that the parent shares with the child: an offset of 1 says stop.
const STOP_FD: i32 = 8;

const RESUMES: usize = 32;

/// A gap is longer than this many of the shortest loop steps.
const GAP_STEPS: i64 = 50;

kidneyos_syscalls::entry_point!(main);

/// The time (`CLOCK_MONOTONIC`), or `None` if the call fails. Only
/// differences of two times are used, so the value may wrap.
fn now() -> Option<i64> {
    let mut time = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_MONOTONIC is a usize, the stub's clock_id an int.
    let monotonic = i32::try_from(CLOCK_MONOTONIC).unwrap_or(-1);
    (kidneyos_syscalls::clock_gettime(monotonic, &raw mut time) == 0).then(|| {
        time.tv_sec
            .wrapping_mul(1_000_000_000)
            .wrapping_add(time.tv_nsec)
    })
}

fn send(time: i64) -> bool {
    let bytes = time.to_ne_bytes();
    kidneyos_syscalls::write(TIMES_FD, bytes.as_ptr(), bytes.len()) == 8
}

fn run() -> Option<()> {
    let mut last = now()?;
    // The shortest loop step of the first ones.
    let mut step = i64::MAX;
    for _ in 0..100 {
        let time = now()?;
        step = step.min(time.wrapping_sub(last));
        last = time;
    }
    let gap = step.max(1).saturating_mul(GAP_STEPS);

    let mut resumes = 0;
    while resumes < RESUMES && kidneyos_syscalls::lseek(STOP_FD, 0, SEEK_CUR) == 0 {
        let time = now()?;
        if time.wrapping_sub(last) > gap {
            send(time).then_some(())?;
            resumes += 1;
        }
        last = time;
    }
    send(0).then_some(())
}

extern "C" fn main() -> ! {
    kidneyos_syscalls::exit(if run().is_some() { 0 } else { 1 });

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
