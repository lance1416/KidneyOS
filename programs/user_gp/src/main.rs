#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Causes a general protection fault or a breakpoint exception in user mode,
//! which must kill only this process (`make KIDNEYOS_TEST=usergp smoke-test`).
//!
//! The pid selects the fault: processes that start together have consecutive
//! pids. Exits with 1 if it survives.

use core::arch::asm;
use core::ptr::read_volatile;
use kidneyos_syscalls::{exit, getpid};

/// The first address above the lower canonical half.
const NON_CANONICAL: usize = 0x0000_8000_0000_0000;

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    // SAFETY: Each of these faults.
    unsafe {
        match getpid() % 5 {
            0 => asm!("cli"),
            1 => asm!("hlt"),
            2 => asm!("int3"),
            // UMIP forbids it.
            3 => asm!("str {0:x}", out(reg) _),
            _ => {
                read_volatile(NON_CANONICAL as *const u8);
            }
        }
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
