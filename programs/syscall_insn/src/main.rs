#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Makes system calls with the `syscall` instruction (not through the
//! system call stubs, so whatever `SYSCALL_INSN` is): `getpid`, a `write`, a
//! `read` into a page that isn't mapped yet, a call that fails with
//! `-errno`, `spawn` and `waitpid`, and `exit`. It also checks that a
//! `syscall` keeps every register but rax, rcx and r11.
//!
//! Exits with 0 if all of that works, and with the number of the check that
//! failed (10 and up) if not; for the register check, 1000 plus a bit for
//! each register that changed. A kernel without the `syscall` entry kills it
//! (#UD). (User programs have no console, so it can't print.)

use core::arch::{asm, global_asm};
use core::ffi::c_char;
use core::ptr::{addr_of, addr_of_mut};
use kidneyos_syscalls::{
    Errno, O_CREATE, PROT_READ, PROT_WRITE, SEEK_SET, SYS_CLOSE, SYS_EXIT, SYS_GETPID, SYS_LSEEK,
    SYS_MMAP, SYS_OPEN, SYS_READ, SYS_SPAWN, SYS_WAITPID, SYS_WRITE,
};

// Built first by programs.mk (see the syscall_insn rule there).
const CHILD_PROGRAM: &[u8] =
    include_bytes!("../../../build/programs/x86_64-unknown-linux-gnu/release/example_rust");

const CHILD_PATH: *const c_char = c"/syscall_insn_child".as_ptr();
const DATA_PATH: *const c_char = c"/syscall_insn_data".as_ptr();

/// The exit code of `example_rust`.
const CHILD_EXIT_CODE: i32 = 1;

const PAGE: usize = 4096;

/// Where the data file is mapped: two pages, which nothing touches before
/// the `read` into the second one.
const MAP_ADDRESS: usize = 0x2468_0000;

/// The data file's contents. A static, filled in place: building the array
/// on the stack would call `memcpy`, which user programs don't link.
static mut DATA: [u8; 2 * PAGE] = [0; 2 * PAGE];

kidneyos_syscalls::entry_point!(main);

/// Makes system call `number` with `args`, with the `syscall` instruction.
///
/// # Safety
///
/// The arguments must be valid for the system call (see the system call
/// stubs).
unsafe fn syscall(number: usize, args: [usize; 6]) -> isize {
    let result;
    // SAFETY: `syscall` enters the kernel, which reads only the registers
    // named here, and writes only rax, rcx and r11. The caller's contract
    // covers what the system call does with its arguments.
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") number => result,
            in("rdi") args[0],
            in("rsi") args[1],
            in("rdx") args[2],
            in("r10") args[3],
            in("r8") args[4],
            in("r9") args[5],
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack),
        );
    }
    result
}

/// [`syscall`] with up to three arguments.
///
/// # Safety
///
/// As for [`syscall`].
unsafe fn syscall3(number: usize, arg0: usize, arg1: usize, arg2: usize) -> isize {
    // SAFETY: Per the caller.
    unsafe { syscall(number, [arg0, arg1, arg2, 0, 0, 0]) }
}

fn exit(code: i32) -> ! {
    // SAFETY: Takes no pointers.
    unsafe { syscall3(SYS_EXIT, int(code), 0, 0) };
    // `exit` doesn't return.
    loop {
        core::hint::spin_loop();
    }
}

/// An `int` argument, sign-extended as the stubs pass it.
fn int(value: i32) -> usize {
    isize::try_from(value).unwrap_or(-1).cast_unsigned()
}

/// Exits with `number` unless `ok`.
fn check(number: i32, ok: bool) {
    if !ok {
        exit(number);
    }
}

fn fd_arg(fd: isize) -> usize {
    fd.cast_unsigned()
}

global_asm!(
    "
    .global syscall_insn_registers
// Fills every register that `syscall` must keep with a pattern, makes a
// getpid system call with `syscall`, and returns a bit for each register
// that changed. The System V ABI's callee-saved registers are saved and
// restored around it.
syscall_insn_registers:
    push rbx
    push rbp
    push r12
    push r13
    push r14
    push r15
    movabs rbx, 0x1111111111111101
    movabs rbp, 0x1111111111111102
    movabs rdi, 0x1111111111111103
    movabs rsi, 0x1111111111111104
    movabs rdx, 0x1111111111111105
    movabs r8, 0x1111111111111106
    movabs r9, 0x1111111111111107
    movabs r10, 0x1111111111111108
    movabs r12, 0x1111111111111109
    movabs r13, 0x111111111111110A
    movabs r14, 0x111111111111110B
    movabs r15, 0x111111111111110C
    mov eax, {getpid}
    syscall
    xor ecx, ecx
    .macro check_register reg, pattern, bit
    movabs r11, \\pattern
    cmp \\reg, r11
    setne al
    movzx eax, al
    shl eax, \\bit
    or ecx, eax
    .endm
    check_register rbx, 0x1111111111111101, 0
    check_register rbp, 0x1111111111111102, 1
    check_register rdi, 0x1111111111111103, 2
    check_register rsi, 0x1111111111111104, 3
    check_register rdx, 0x1111111111111105, 4
    check_register r8, 0x1111111111111106, 5
    check_register r9, 0x1111111111111107, 6
    check_register r10, 0x1111111111111108, 7
    check_register r12, 0x1111111111111109, 8
    check_register r13, 0x111111111111110A, 9
    check_register r14, 0x111111111111110B, 10
    check_register r15, 0x111111111111110C, 11
    .purgem check_register
    mov eax, ecx
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbp
    pop rbx
    ret
    ",
    getpid = const SYS_GETPID,
);

unsafe extern "C" {
    /// See the assembly above.
    fn syscall_insn_registers() -> u32;
}

/// Opens `path` with `flags`.
fn open(path: *const c_char, flags: usize) -> isize {
    // SAFETY: `path` is a NUL-terminated string.
    unsafe { syscall3(SYS_OPEN, path as usize, flags, 0) }
}

/// Writes `data` to the file `fd`.
fn write(fd: isize, data: &[u8]) -> isize {
    // SAFETY: `data` is readable.
    unsafe { syscall3(SYS_WRITE, fd_arg(fd), data.as_ptr() as usize, data.len()) }
}

fn close(fd: isize) -> isize {
    // SAFETY: Takes no pointers.
    unsafe { syscall3(SYS_CLOSE, fd_arg(fd), 0, 0) }
}

/// Writes `data` to the new file `path`.
fn create(path: *const c_char, data: &[u8]) -> bool {
    let fd = open(path, O_CREATE);
    fd >= 0 && write(fd, data).cast_unsigned() == data.len() && close(fd) == 0
}

/// The byte at `index` of the data file.
fn expected(index: usize) -> u8 {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "only the low byte is wanted"
    )]
    let byte = (index * 7 + 3) as u8;
    byte
}

extern "C" fn main() -> ! {
    // SAFETY: Takes no arguments.
    let pid = unsafe { syscall3(SYS_GETPID, 0, 0, 0) };
    check(10, pid > 0);

    // SAFETY: The assembly saves the registers that the ABI wants kept.
    let changed = unsafe { syscall_insn_registers() };
    check(1000 + i32::try_from(changed).unwrap_or(0), changed == 0);

    // A write: two pages of data to a file.
    let data = addr_of_mut!(DATA).cast::<u8>();
    for index in 0..2 * PAGE {
        // SAFETY: In `DATA`, which only this function uses.
        unsafe { data.add(index).write(expected(index)) };
    }
    // SAFETY: Filled above, and not written while the slice lives.
    check(11, create(DATA_PATH, unsafe { &*addr_of!(DATA) }));

    // A read into a page that isn't mapped yet: the second page of a
    // mapping of the file. The kernel faults it in to write it.
    let fd = open(DATA_PATH, 0);
    check(12, fd >= 0);
    // SAFETY: Maps two pages where the program has nothing.
    let map = unsafe {
        syscall(
            SYS_MMAP,
            [
                MAP_ADDRESS,
                2 * PAGE,
                int(PROT_READ | PROT_WRITE),
                0,
                fd_arg(fd),
                0,
            ],
        )
    };
    check(13, map.cast_unsigned() == MAP_ADDRESS);
    // SAFETY: Takes no pointers.
    check(
        14,
        unsafe { syscall3(SYS_LSEEK, fd_arg(fd), 0, int(SEEK_SET)) } == 0,
    );
    let second = (MAP_ADDRESS + PAGE) as *mut u8;
    // SAFETY: `second` is the second page of the mapping, which nothing else
    // uses.
    let read = unsafe { syscall3(SYS_READ, fd_arg(fd), second as usize, PAGE) };
    check(15, read.cast_unsigned() == PAGE);
    for index in 0..PAGE {
        // SAFETY: In the mapping, which the read filled.
        check(16, unsafe { second.add(index).read() } == expected(index));
    }
    check(17, close(fd) == 0);

    // A call that fails: closing a file that isn't open.
    check(18, close(fd) == -(Errno::EBADF as isize));

    // spawn and waitpid.
    check(19, create(CHILD_PATH, CHILD_PROGRAM));
    let argv = [CHILD_PATH, core::ptr::null()];
    let envp: [*const c_char; 1] = [core::ptr::null()];
    // SAFETY: `CHILD_PATH` is a string, and `argv` and `envp` end with null.
    let child = unsafe {
        syscall3(
            SYS_SPAWN,
            CHILD_PATH as usize,
            argv.as_ptr() as usize,
            envp.as_ptr() as usize,
        )
    };
    check(20, child > 0);
    let mut status: i32 = 0;
    // SAFETY: `status` is writable.
    let waited = unsafe { syscall3(SYS_WAITPID, fd_arg(child), (&raw mut status) as usize, 0) };
    check(
        21,
        waited == child && (status >> 8) & 0xff == CHILD_EXIT_CODE,
    );

    exit(0);
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    exit(99);
}
