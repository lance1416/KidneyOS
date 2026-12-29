#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks where `mmap` places a mapping: at a free hint, elsewhere for a null
//! or used hint (also one in the program), and over the old mapping with
//! `MAP_FIXED`.
//!
//! Exits with 0 on success, and otherwise with the number of the check that
//! failed.

use core::ffi::c_void;
use core::ptr::read_volatile;
use kidneyos_syscalls::defs::{Errno, MAP_FIXED, MAP_PRIVATE, O_CREAT, O_RDWR, PROT_READ};
use kidneyos_syscalls::{close, exit, mmap, open, write};

const PAGE_SIZE: usize = 4096;
/// The lowest address that `mmap` uses.
const MMAP_MIN_ADDR: usize = 0x1_0000;
const USER_TOP: usize = 0x7FFF_FFFF_F000;
// Statics, as the programs have no memset.
static ONES: [u8; PAGE_SIZE] = [1; PAGE_SIZE];
static TWOS: [u8; PAGE_SIZE] = [2; PAGE_SIZE];
/// A page of the program's read-only data.
#[repr(align(4096))]
struct Page([u8; PAGE_SIZE]);
static DATA: Page = Page([7; PAGE_SIZE]);
/// A free address.
const FREE: usize = 0x3456_7000;

fn check(number: i32, passed: bool) {
    if !passed {
        exit(number);
    }
}

/// Whether `addr` is a page of the user half that `mmap` can use.
fn is_valid(addr: *mut c_void) -> bool {
    let addr = addr as usize;
    addr.is_multiple_of(PAGE_SIZE) && (MMAP_MIN_ADDR..USER_TOP).contains(&addr)
}

/// The first byte of the page at `addr`.
fn first_byte(addr: *mut c_void) -> u8 {
    // SAFETY: The caller mapped the page for reading.
    unsafe { read_volatile(addr.cast::<u8>()) }
}

/// Maps the page of the file `fd` at `offset`.
fn map(addr: usize, flags: i32, fd: i32, offset: usize) -> *mut c_void {
    let offset = i64::try_from(offset).unwrap_or(-1);
    mmap(addr as *mut c_void, PAGE_SIZE, PROT_READ, flags, fd, offset)
}

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    // Two pages: the first of 1s, the second of 2s.
    let fd = open(c"/mmap_rules".as_ptr(), O_CREAT | O_RDWR, 0o666);
    check(1, fd >= 0);
    for page in [&ONES, &TWOS] {
        check(2, write(fd, page.as_ptr(), PAGE_SIZE) == 4096);
    }

    // A null hint: anywhere but page 0.
    let first = map(0, MAP_PRIVATE, fd, 0);
    check(3, is_valid(first));
    check(4, first_byte(first) == 1);

    // A used hint: elsewhere.
    let second = map(first as usize, MAP_PRIVATE, fd, PAGE_SIZE);
    check(5, is_valid(second) && second != first);
    check(6, first_byte(second) == 2);
    check(7, first_byte(first) == 1);

    // A free hint: there. An unaligned one is rounded up.
    check(8, map(FREE, MAP_PRIVATE, fd, 0) as usize == FREE);
    let next = FREE + PAGE_SIZE;
    check(9, map(next - 1, MAP_PRIVATE, fd, 0) as usize == next);

    // MAP_FIXED replaces the old mapping.
    check(
        10,
        map(FREE, MAP_PRIVATE | MAP_FIXED, fd, PAGE_SIZE) as usize == FREE,
    );
    check(11, first_byte(FREE as *mut c_void) == 2);

    // The pages of the program are in use: its code, and its data.
    let code = (main as extern "C" fn() -> !) as usize & !(PAGE_SIZE - 1);
    let addr = map(code, MAP_PRIVATE, fd, 0);
    check(13, is_valid(addr) && addr as usize != code);
    let data = DATA.0.as_ptr() as usize;
    let addr = map(data, MAP_PRIVATE, fd, 0);
    check(14, is_valid(addr) && addr as usize != data);
    check(15, first_byte(data as *mut c_void) == 7);
    // MAP_FIXED replaces the data page.
    check(
        16,
        map(data, MAP_PRIVATE | MAP_FIXED, fd, 0) as usize == data,
    );
    check(17, first_byte(data as *mut c_void) == 1);

    // The last page of the lower half isn't in user space.
    let enomem = Errno::ENOMEM.to_result();
    check(
        18,
        map(USER_TOP, MAP_PRIVATE | MAP_FIXED, fd, 0) as isize == enomem,
    );
    let addr = map(USER_TOP, MAP_PRIVATE, fd, 0);
    check(19, is_valid(addr) && addr as usize != USER_TOP);

    check(12, close(fd) == 0);
    exit(0);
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
