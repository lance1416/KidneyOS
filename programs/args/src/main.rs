#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks the arguments and environment of an init program, and those that
//! `spawn` and `execve` pass to `args_child`, which also checks the auxiliary
//! vector. Exits with 0 on success, and
//! otherwise with the number of the check that failed.

use core::ffi::c_char;
use core::ptr::null;
use kidneyos_syscalls::{
    Errno, O_CREAT, O_WRONLY, close, execve, exit, open, spawn, waitpid, write,
};

// `programs.mk` builds it first.
const CHILD_PROGRAM: &[u8] = include_bytes!("../../../build/programs/bin/args_child");
const CHILD_PATH: *const c_char = c"/args_child".as_ptr();

/// The most bytes of arguments that the kernel takes.
const ARG_MAX: usize = 128 << 10;

/// A string of `ARG_MAX` characters.
static LONG: [u8; ARG_MAX + 1] = {
    let mut string = [b'a'; ARG_MAX + 1];
    string[ARG_MAX] = 0;
    string
};

kidneyos_syscalls::entry_point!(main);

fn check(number: i32, passed: bool) {
    if !passed {
        exit(number);
    }
}

fn is_error(result: i32, error: Errno) -> bool {
    result == -error.as_i32()
}

/// Runs the child, and returns its exit code, or `None` if it can't start.
fn run(argv: *const *const c_char, envp: *const *const c_char) -> Option<i32> {
    let child = spawn(CHILD_PATH, argv, envp);
    let mut status = 0;
    (child > 0 && waitpid(child, &raw mut status, 0) == child).then_some(status >> 8)
}

/// The last `len` characters of `LONG`.
fn long_string(len: usize) -> *const c_char {
    LONG[ARG_MAX - len..].as_ptr().cast()
}

extern "C" fn main(argc: usize, argv: *const *const c_char, envp: *const *const c_char) -> ! {
    // An init program gets its name.
    check(1, argc == 1);
    // SAFETY: The kernel gives `argc` strings and a null, and then `envp`, which
    // also ends with a null.
    unsafe {
        check(2, (*argv).cast::<[u8; 5]>().read() == *b"args\0");
        check(3, (*argv.add(1)).is_null() && (*envp).is_null());
    }

    let fd = open(CHILD_PATH, O_CREAT | O_WRONLY, 0o666);
    let size = isize::try_from(CHILD_PROGRAM.len());
    check(
        4,
        size == Ok(write(fd, CHILD_PROGRAM.as_ptr(), CHILD_PROGRAM.len())),
    );
    check(5, close(fd) == 0);

    let environment = [c"KEY=value".as_ptr(), c"EMPTY=".as_ptr(), null()];
    let envp = environment.as_ptr();
    let args = [
        CHILD_PATH,
        c"one".as_ptr(),
        c"two words".as_ptr(),
        c"".as_ptr(),
        null(),
    ];
    check(6, run(args.as_ptr(), envp) == Some(0));
    // The child runs itself again with `execve`.
    let args = [CHILD_PATH, c"exec".as_ptr(), null()];
    check(7, run(args.as_ptr(), envp) == Some(0));
    let args = [CHILD_PATH, c"long".as_ptr(), long_string(100_000), null()];
    check(8, run(args.as_ptr(), envp) == Some(0));
    // A null pointer is an empty array.
    check(9, run(null(), null()) == Some(100));

    let args = [long_string(ARG_MAX), null()];
    check(
        10,
        is_error(spawn(CHILD_PATH, args.as_ptr(), envp), Errno::E2BIG),
    );
    check(
        11,
        is_error(execve(CHILD_PATH, args.as_ptr(), envp), Errno::E2BIG),
    );
    // Each string fits, but not all of them.
    let args = [long_string(ARG_MAX / 2), long_string(ARG_MAX / 2), null()];
    check(
        12,
        is_error(spawn(CHILD_PATH, args.as_ptr(), envp), Errno::E2BIG),
    );
    // A bad string, and a bad array.
    let args = [16 as *const c_char, null()];
    check(
        13,
        is_error(spawn(CHILD_PATH, args.as_ptr(), envp), Errno::EFAULT),
    );
    check(
        14,
        is_error(
            spawn(CHILD_PATH, args.as_ptr(), 16 as *const _),
            Errno::EFAULT,
        ),
    );
    check(
        15,
        is_error(execve(CHILD_PATH, 16 as *const _, envp), Errno::EFAULT),
    );

    exit(0);
    // exit() doesn't return.
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    exit(99);
    loop {
        core::hint::spin_loop();
    }
}
