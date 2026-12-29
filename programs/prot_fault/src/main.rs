#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Causes a protection fault on a present page in a VMA of this process, which
//! must kill only this process (`make KIDNEYOS_TEST=protfault smoke-test`).
//!
//! The pid selects the fault: processes that start together have consecutive
//! pids. Exits with a nonzero code if it survives.

use core::ffi::c_void;
use core::hint::black_box;
use core::mem::transmute;
use core::ptr::{read_volatile, write_volatile};
use kidneyos_syscalls::defs::{MAP_PRIVATE, O_CREAT, O_RDONLY, O_RDWR, PROT_READ};
use kidneyos_syscalls::{close, exit, ftruncate, getpid, mmap, open, write};

const MAPPING: *mut u8 = 0x1234_5000 as *mut u8;
const RET: u8 = 0xC3;

/// Jumps to the stack, which is not executable.
fn execute_stack() {
    let code = black_box([RET]);
    // SAFETY: It faults before the first instruction.
    let function: extern "C" fn() = unsafe { transmute(code.as_ptr()) };
    function();
}

/// Writes to a read-only page of a file mapping, after a read maps the page.
fn write_read_only_mapping() {
    let path = c"/prot_fault".as_ptr();
    let fd = open(path, O_CREAT | O_RDWR, 0o666);
    if fd < 0 || ftruncate(fd, 4096) < 0 || close(fd) < 0 {
        exit(2);
    }
    let fd = open(path, O_RDONLY, 0);
    let mapping = mmap(
        MAPPING.cast::<c_void>(),
        4096,
        PROT_READ,
        MAP_PRIVATE,
        fd,
        0,
    );
    if mapping.cast::<u8>() != MAPPING {
        exit(3);
    }
    // SAFETY: The mapping is valid to read, and the write faults.
    unsafe {
        read_volatile(MAPPING);
        write_volatile(MAPPING, 1);
    }
}

/// Jumps to code in a file mapping without `PROT_EXEC`.
fn execute_mapping() {
    let fd = open(c"/prot_fault_code".as_ptr(), O_CREAT | O_RDWR, 0o666);
    if fd < 0 || write(fd, [RET].as_ptr(), 1) != 1 {
        exit(4);
    }
    let address = MAPPING.cast::<c_void>();
    let mapping = mmap(address, 4096, PROT_READ, MAP_PRIVATE, fd, 0);
    if mapping != address {
        exit(5);
    }
    // SAFETY: The page is mapped for reading, and the jump faults.
    unsafe {
        read_volatile(MAPPING);
        let function: extern "C" fn() = transmute(MAPPING);
        function();
    }
}

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    match getpid() % 3 {
        0 => execute_stack(),
        1 => execute_mapping(),
        _ => write_read_only_mapping(),
    }

    exit(1);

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
