#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! The child that `process_model` starts. What it does depends on the mode
//! byte in `/child_mode`, which the parent writes before it starts the child
//! (there are no program arguments):
//!
//! - `w`: exits with 0 if `waitpid` on its parent, and on any child (it has
//!   none), fail with ECHILD.
//! - `p`: writes "hi" to fd 9 (a pipe's write end, from its parent) and opens
//!   a file, then exits with 7 without closing either.
//! - `e`: writes its pid to `/exec_pid`, sets the mode to `c` and runs itself
//!   again with execve.
//! - `c`: exits with 0 if its pid is the one in `/exec_pid` (so execve kept
//!   the pid).
//! - `q`: exits with 0 at once.
//!
//! An unknown mode, or a failed step, exits with 100 or more.

use core::ffi::c_char;
use kidneyos_syscalls::{Errno, O_CREATE};

const MODE_PATH: *const c_char = c"/child_mode".as_ptr();
const EXEC_PID_PATH: *const c_char = c"/exec_pid".as_ptr();
const SELF_PATH: *const c_char = c"/process_child".as_ptr();
const FILE_PATH: *const c_char = c"/child_file".as_ptr();

kidneyos_syscalls::entry_point!(main);

/// Opens `path`, creating it if it doesn't exist.
fn open_or_create(path: *const c_char) -> i32 {
    let fd = kidneyos_syscalls::open(path, 0);
    if fd >= 0 {
        fd
    } else {
        kidneyos_syscalls::open(path, O_CREATE)
    }
}

/// Writes `data` at the start of the file `path`.
fn put(path: *const c_char, data: &[u8]) -> bool {
    let fd = open_or_create(path);
    let written = kidneyos_syscalls::write(fd, data.as_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(written) == Ok(data.len())
}

/// Reads the start of the file `path` into `data`.
fn get(path: *const c_char, data: &mut [u8]) -> bool {
    let fd = kidneyos_syscalls::open(path, 0);
    let read = kidneyos_syscalls::read(fd, data.as_mut_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(read) == Ok(data.len())
}

fn exit_if(failed: bool, code: i32) {
    if failed {
        kidneyos_syscalls::exit(code);
    }
}

extern "C" fn main() -> ! {
    let mut mode = [0];
    exit_if(!get(MODE_PATH, &mut mode), 100);
    let echild = -Errno::ECHILD.as_i32();
    match mode[0] {
        b'w' => {
            let parent = i32::from(kidneyos_syscalls::getppid());
            let status = core::ptr::null_mut();
            exit_if(kidneyos_syscalls::waitpid(parent, status, 0) != echild, 101);
            exit_if(kidneyos_syscalls::waitpid(-1, status, 0) != echild, 102);
            kidneyos_syscalls::exit(0);
        }
        b'p' => {
            exit_if(kidneyos_syscalls::write(9, b"hi".as_ptr(), 2) != 2, 103);
            exit_if(open_or_create(FILE_PATH) < 0, 104);
            kidneyos_syscalls::exit(7);
        }
        b'e' => {
            let pid = kidneyos_syscalls::getpid().to_le_bytes();
            exit_if(!put(EXEC_PID_PATH, &pid), 105);
            exit_if(!put(MODE_PATH, b"c"), 106);
            let argv = [SELF_PATH, core::ptr::null()];
            let envp = [core::ptr::null()];
            kidneyos_syscalls::execve(SELF_PATH, argv.as_ptr(), envp.as_ptr());
            kidneyos_syscalls::exit(107);
        }
        b'c' => {
            let mut pid = [0; 2];
            exit_if(!get(EXEC_PID_PATH, &mut pid), 108);
            exit_if(u16::from_le_bytes(pid) != kidneyos_syscalls::getpid(), 109);
            kidneyos_syscalls::exit(0);
        }
        b'q' => kidneyos_syscalls::exit(0),
        _ => kidneyos_syscalls::exit(110),
    }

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
