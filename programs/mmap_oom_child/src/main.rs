#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Writes to more anonymous memory than the machine has, which kills it.
//! `mmap_oom` starts it.

use core::ptr::{null_mut, write_volatile};
use kidneyos_syscalls::defs::{MAP_ANONYMOUS, MAP_PRIVATE, PROT_READ, PROT_WRITE};
use kidneyos_syscalls::{exit, mmap};

const PAGE_SIZE: usize = 4096;
/// More than the memory of the test machine.
const SIZE: usize = 256 << 20;

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let prot = PROT_READ | PROT_WRITE;
    let flags = MAP_PRIVATE | MAP_ANONYMOUS;
    let base = mmap(null_mut(), SIZE, prot, flags, -1, 0).cast::<u8>();
    for offset in (0..SIZE).step_by(PAGE_SIZE) {
        // SAFETY: The page is in the mapping.
        unsafe { write_volatile(base.wrapping_add(offset), 1) };
    }
    // Not killed.
    exit(0);
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(not(test))]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}
