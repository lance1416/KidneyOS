#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! The child of `process_model`. Its parent writes a mode byte to
//! `/child_mode`:
//!
//! - `w`: exits with 0 if `waitpid` on its parent and on any child fails with
//!   `ECHILD`.
//! - `p`: writes "hi" to fd 9 (the write end of a pipe) and opens a file, then
//!   exits with 7 and closes neither.
//! - `e`: writes its pid to `/exec_pid`, sets the mode to `c` and runs itself
//!   again with `execve`.
//! - `c`: exits with 0 if its pid is the one in `/exec_pid`.
//! - `r`: reads a byte from fd 9 (the read end of a pipe), and exits with 0.
//! - `i`: runs an invalid instruction.
//! - `f`: changes the x87 and SSE control registers, sets the mode to `g` and
//!   runs itself again with `execve`.
//! - `g`: exits with 0 if the control registers have their initial values.
//! - `q`: exits with 0.
//!
//! Exits with 100 or more if the mode is unknown or a step fails.

use core::arch::asm;
use core::ffi::c_char;
use kidneyos_syscalls::{Errno, O_CREAT, O_RDONLY, O_RDWR};

const MODE_PATH: *const c_char = c"/child_mode".as_ptr();
const EXEC_PID_PATH: *const c_char = c"/exec_pid".as_ptr();
const SELF_PATH: *const c_char = c"/process_child".as_ptr();
const FILE_PATH: *const c_char = c"/child_file".as_ptr();

kidneyos_syscalls::entry_point!(main);

/// Opens the file `path`, and creates it if it doesn't exist.
fn open_or_create(path: *const c_char) -> i32 {
    kidneyos_syscalls::open(path, O_CREAT | O_RDWR, 0o666)
}

/// Writes `data` at the start of the file `path`.
fn put(path: *const c_char, data: &[u8]) -> bool {
    let fd = open_or_create(path);
    let written = kidneyos_syscalls::write(fd, data.as_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(written) == Ok(data.len())
}

/// Reads the start of the file `path` into `data`.
fn get(path: *const c_char, data: &mut [u8]) -> bool {
    let fd = kidneyos_syscalls::open(path, O_RDONLY, 0);
    let read = kidneyos_syscalls::read(fd, data.as_mut_ptr(), data.len());
    fd >= 0 && kidneyos_syscalls::close(fd) == 0 && usize::try_from(read) == Ok(data.len())
}

/// The control registers of x87 (`fcw`) and SSE (`mxcsr`).
fn fpu_control() -> (u16, u32) {
    let (mut fcw, mut mxcsr) = (0u16, 0u32);
    // SAFETY: Both write only their operand.
    unsafe {
        asm!("fnstcw [{}]", in(reg) &raw mut fcw, options(nostack));
        asm!("stmxcsr [{}]", in(reg) &raw mut mxcsr, options(nostack));
    }
    (fcw, mxcsr)
}

/// Runs this program again in `mode`. Returns only on failure.
fn run_again(mode: u8) {
    exit_if(!put(MODE_PATH, &[mode]), 106);
    let argv = [SELF_PATH, core::ptr::null()];
    let envp = [core::ptr::null()];
    kidneyos_syscalls::execve(SELF_PATH, argv.as_ptr(), envp.as_ptr());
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
            // The parent's descriptor 10 is close-on-exec.
            exit_if(
                kidneyos_syscalls::close(10) != -i32::from(Errno::EBADF),
                113,
            );
            exit_if(open_or_create(FILE_PATH) < 0, 104);
            kidneyos_syscalls::exit(7);
        }
        b'e' => {
            let pid = kidneyos_syscalls::getpid().to_le_bytes();
            exit_if(!put(EXEC_PID_PATH, &pid), 105);
            run_again(b'c');
            kidneyos_syscalls::exit(107);
        }
        b'c' => {
            let mut pid = [0; 2];
            exit_if(!get(EXEC_PID_PATH, &mut pid), 108);
            exit_if(u16::from_le_bytes(pid) != kidneyos_syscalls::getpid(), 109);
            kidneyos_syscalls::exit(0);
        }
        b'r' => {
            let mut byte = 0;
            exit_if(kidneyos_syscalls::read(9, &raw mut byte, 1) != 1, 111);
            kidneyos_syscalls::exit(0);
        }
        // SAFETY: The kernel kills the process.
        b'i' => unsafe { asm!("ud2") },
        b'f' => {
            // Round towards zero.
            let (fcw, mxcsr) = (0x0F7Fu16, 0x7F80u32);
            // SAFETY: The program does no floating-point arithmetic.
            unsafe {
                asm!("fldcw [{}]", in(reg) &raw const fcw, options(nostack));
                asm!("ldmxcsr [{}]", in(reg) &raw const mxcsr, options(nostack));
            }
            run_again(b'g');
            kidneyos_syscalls::exit(112);
        }
        b'g' => {
            // The values of the System V ABI.
            exit_if(fpu_control() != (0x037F, 0x1F80), 113);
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
