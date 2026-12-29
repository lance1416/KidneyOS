#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks the process model with `process_child` as the child:
//!
//! - `waitpid` works only on children.
//! - A process that exits closes its files.
//! - `execve` keeps the pid, and resets the floating-point state.
//! - The status of a killed process has the signal.
//! - Processes that are started and reaped leak no frames.
//!
//! Exits with 0 on success, and otherwise with the number of the check that
//! failed.

use core::ffi::c_char;
use kidneyos_syscalls::{Errno, O_CLOEXEC, O_CREAT, O_WRONLY, WNOHANG};

// `programs.mk` builds it first.
const CHILD_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/process_child");

const CHILD_PATH: *const c_char = c"/process_child".as_ptr();
const MODE_PATH: *const c_char = c"/child_mode".as_ptr();

/// The signal for an invalid instruction.
const SIGILL: i32 = 4;

/// The number of processes in each half of the leak check.
const ROUNDS: usize = 200;

kidneyos_syscalls::entry_point!(main);

/// Starts the program at `path` as a child, and returns its pid.
fn spawn_program(path: *const c_char) -> i32 {
    let argv = [path, core::ptr::null()];
    let envp = [core::ptr::null()];
    kidneyos_syscalls::spawn(path, argv.as_ptr(), envp.as_ptr())
}

fn print(text: &[u8]) {
    kidneyos_syscalls::write(1, text.as_ptr(), text.len());
}

fn print_number(mut n: u64) {
    // Indexing can panic, and the programs don't link the unwind support that
    // a panic needs.
    let mut digits = [0; 20];
    let mut start = digits.len();
    while let Some(digit) = start.checked_sub(1).and_then(|i| digits.get_mut(i)) {
        *digit = b'0' + u8::try_from(n % 10).unwrap_or(0);
        start -= 1;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    print(digits.get(start..).unwrap_or_default());
}

/// Exits with `number` unless `ok`.
fn check(number: i32, ok: bool) {
    if !ok {
        print(b"process_model: check ");
        print_number(u64::try_from(number).unwrap_or(0));
        print(b" failed\n");
        kidneyos_syscalls::exit(number);
    }
}

/// Writes `data` to the new file `path`.
fn create(path: *const c_char, data: &[u8]) -> bool {
    let fd = kidneyos_syscalls::open(path, O_CREAT | O_WRONLY, 0o666);
    let written = kidneyos_syscalls::write(fd, data.as_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(written) == Ok(data.len())
}

/// Sets the mode of the next child (see `process_child`).
fn set_mode(mode: u8) {
    let fd = kidneyos_syscalls::open(MODE_PATH, O_WRONLY, 0);
    let written = kidneyos_syscalls::write(fd, &raw const mode, 1);
    check(
        90,
        fd >= 0 && written == 1 && kidneyos_syscalls::close(fd) == 0,
    );
}

/// Starts a child in `mode`.
fn spawn(mode: u8) -> i32 {
    set_mode(mode);
    let child = spawn_program(CHILD_PATH);
    check(91, child > 0);
    child
}

/// Waits for `pid`, and returns the result of `waitpid` and the exit code.
fn wait(pid: i32) -> (i32, i32) {
    let mut status = 0;
    let waited = kidneyos_syscalls::waitpid(pid, &raw mut status, 0);
    (waited, (status >> 8) & 0xff)
}

extern "C" fn main() -> ! {
    let echild = -Errno::ECHILD.as_i32();
    check(1, create(CHILD_PATH, CHILD_PROGRAM));
    check(2, create(MODE_PATH, b"q"));

    // `waitpid` works only on children, and reaps each one once.
    let me = i32::from(kidneyos_syscalls::getpid());
    let parent = i32::from(kidneyos_syscalls::getppid());
    check(3, wait(-1).0 == echild);
    check(4, wait(parent).0 == echild);
    check(5, wait(me).0 == echild);
    check(6, wait(30000).0 == echild);
    let child = spawn(b'w');
    check(7, wait(child) == (child, 0));
    check(8, wait(child).0 == echild);

    // A process that exits closes its files: the reader of its pipe gets the
    // end of the file.
    let mut fds = [0; 2];
    check(10, kidneyos_syscalls::pipe(fds.as_mut_ptr()) == 0);
    check(11, kidneyos_syscalls::dup2(fds[1], 9) == 9);
    check(29, kidneyos_syscalls::dup3(fds[1], 10, O_CLOEXEC) == 10);
    check(12, kidneyos_syscalls::close(fds[1]) == 0);
    let child = spawn(b'p');
    check(13, kidneyos_syscalls::close(9) == 0);
    check(30, kidneyos_syscalls::close(10) == 0);
    let mut data = [0; 8];
    let mut got = 0;
    loop {
        let n = kidneyos_syscalls::read(
            fds[0],
            data.as_mut_ptr().wrapping_add(got),
            data.len() - got,
        );
        check(
            14,
            n >= 0 && got + usize::try_from(n).unwrap_or(0) <= data.len(),
        );
        if n == 0 {
            break;
        }
        got += usize::try_from(n).unwrap_or(0);
    }
    check(15, data.get(..got) == Some(b"hi".as_slice()));
    check(16, wait(child) == (child, 7));
    check(17, kidneyos_syscalls::close(fds[0]) == 0);

    // `execve` keeps the pid.
    let child = spawn(b'e');
    check(20, wait(child) == (child, 0));

    // ... and resets the floating-point state.
    let child = spawn(b'f');
    check(21, wait(child) == (child, 0));

    // `WNOHANG` doesn't wait for a child that runs.
    check(22, kidneyos_syscalls::pipe(fds.as_mut_ptr()) == 0);
    check(23, kidneyos_syscalls::dup2(fds[0], 9) == 9);
    let child = spawn(b'r');
    let mut status = 0;
    let waited = kidneyos_syscalls::waitpid(child, &raw mut status, WNOHANG);
    check(24, waited == 0);
    check(25, kidneyos_syscalls::write(fds[1], b"x".as_ptr(), 1) == 1);
    check(26, wait(child) == (child, 0));
    for fd in [fds[0], fds[1], 9] {
        check(27, kidneyos_syscalls::close(fd) == 0);
    }

    // The status of a killed process is the number of the signal.
    let child = spawn(b'i');
    let waited = kidneyos_syscalls::waitpid(child, &raw mut status, 0);
    check(28, waited == child && status == SIGILL);

    // Processes that are started and reaped leak no frames. The first rounds
    // are not counted: the kernel's tables still grow, and its boot-time work
    // (the IDE set-up) still holds frames.
    for _ in 0..ROUNDS {
        let child = spawn(b'q');
        check(30, wait(child) == (child, 0));
    }
    let before = kidneyos_syscalls::frames_in_use();
    for _ in 0..ROUNDS {
        let child = spawn(b'q');
        check(31, wait(child) == (child, 0));
    }
    let after = kidneyos_syscalls::frames_in_use();
    check(32, before > 0 && before == after);

    print(b"process_model: passed\n");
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
