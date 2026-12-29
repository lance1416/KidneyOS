#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Checks anonymous mappings and `munmap`.
//!
//! Exits with 0 on success, and otherwise with the number of the check that
//! failed.

use core::ffi::c_void;
use core::ptr::{null_mut, read_volatile, write_volatile};
use kidneyos_syscalls::defs::{
    Errno, MAP_ANONYMOUS, MAP_FIXED, MAP_PRIVATE, O_CREAT, O_RDWR, PROT_EXEC, PROT_NONE, PROT_READ,
    PROT_WRITE,
};
use kidneyos_syscalls::{close, exit, frames_in_use, mmap, munmap, open, write};

const PAGE_SIZE: usize = 4096;
const PAGES: usize = 3;
/// The pages of the mapping that checks the frame count. Kernel threads of
/// the boot allocate and free a few frames meanwhile, so it is large.
const COUNTED_PAGES: usize = 256;
/// The change of the frame count that the check needs.
const COUNTED_FRAMES: i64 = 192;
const MMAP_MIN_ADDR: usize = 0x1_0000;
const USER_TOP: usize = 0x7FFF_FFFF_F000;

fn check(number: i32, passed: bool) {
    if !passed {
        exit(number);
    }
}

/// Maps `pages` anonymous pages for reading and writing.
fn map(addr: *mut u8, pages: usize, flags: i32) -> *mut u8 {
    let prot = PROT_READ | PROT_WRITE;
    let flags = MAP_PRIVATE | MAP_ANONYMOUS | flags;
    mmap(addr.cast::<c_void>(), pages * PAGE_SIZE, prot, flags, -1, 0).cast::<u8>()
}

fn get(page: *mut u8, i: usize) -> u8 {
    // SAFETY: The caller mapped the page.
    unsafe { read_volatile(page.add(i)) }
}

fn set(page: *mut u8, i: usize, value: u8) {
    // SAFETY: The caller mapped the page for writing.
    unsafe { write_volatile(page.add(i), value) }
}

/// The byte at `i` in page `page` of the pattern.
fn pattern(page: usize, i: usize) -> u8 {
    u8::try_from((page * 7 + i) % 251 + 1).unwrap_or(0)
}

fn page_has_pattern(base: *mut u8, page: usize) -> bool {
    let addr = base.wrapping_add(page * PAGE_SIZE);
    (0..PAGE_SIZE).all(|i| get(addr, i) == pattern(page, i))
}

fn page_is_zero(addr: *mut u8) -> bool {
    (0..PAGE_SIZE).all(|i| get(addr, i) == 0)
}

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    let base = map(null_mut(), PAGES, 0);
    let addr = base as usize;
    check(
        1,
        addr.is_multiple_of(PAGE_SIZE) && (MMAP_MIN_ADDR..USER_TOP).contains(&addr),
    );
    let page = |n: usize| base.wrapping_add(n * PAGE_SIZE);

    // New pages are zero, and keep what is written.
    for n in 0..PAGES {
        check(2, page_is_zero(page(n)));
        for i in 0..PAGE_SIZE {
            set(page(n), i, pattern(n, i));
        }
    }
    for n in 0..PAGES {
        check(3, page_has_pattern(base, n));
    }

    // munmap of the middle page. A system call can't read it any more.
    check(5, munmap(page(1).cast::<c_void>(), PAGE_SIZE) == 0);
    let fd = open(c"/mmap_anon".as_ptr(), O_CREAT | O_RDWR, 0o666);
    check(6, fd >= 0);
    let efault = Errno::EFAULT.to_result();
    check(7, write(fd, page(1), 1) == efault);
    check(8, write(fd, page(0), 1) == 1);
    check(9, page_has_pattern(base, 0) && page_has_pattern(base, 2));

    // A new page in the hole is zero: the old one left the TLB.
    check(10, map(page(1), 1, MAP_FIXED) == page(1));
    check(11, page_is_zero(page(1)));
    // So is a page that replaces a used one.
    check(12, map(page(0), 1, MAP_FIXED) == page(0));
    check(13, page_is_zero(page(0)));
    check(14, page_has_pattern(base, 2));

    // munmap accepts a range with nothing in it.
    check(15, munmap(base.cast::<c_void>(), PAGES * PAGE_SIZE) == 0);
    check(17, munmap(base.cast::<c_void>(), PAGES * PAGE_SIZE) == 0);

    // Bad arguments.
    let einval = Errno::EINVAL.to_result();
    check(
        18,
        munmap(page(0).wrapping_add(1).cast::<c_void>(), PAGE_SIZE) as isize == einval,
    );
    check(19, munmap(page(0).cast::<c_void>(), 0) as isize == einval);
    let top = USER_TOP - PAGE_SIZE;
    check(
        20,
        munmap(top as *mut c_void, 2 * PAGE_SIZE) as isize == einval,
    );
    // An anonymous mapping ignores the file descriptor.
    let prot = PROT_READ | PROT_WRITE;
    let anon = mmap(
        null_mut(),
        PAGE_SIZE,
        prot,
        MAP_PRIVATE | MAP_ANONYMOUS,
        99,
        0,
    );
    check(21, page_is_zero(anon.cast::<u8>()));

    // A write takes a frame, and munmap frees it.
    let frames_before = frames_in_use();
    let counted = map(null_mut(), COUNTED_PAGES, 0);
    for n in 0..COUNTED_PAGES {
        set(counted.wrapping_add(n * PAGE_SIZE), 0, 1);
    }
    let frames_mapped = frames_in_use();
    check(4, frames_mapped >= frames_before + COUNTED_FRAMES);
    check(
        16,
        munmap(counted.cast::<c_void>(), COUNTED_PAGES * PAGE_SIZE) == 0,
    );
    check(23, frames_in_use() <= frames_mapped - COUNTED_FRAMES);

    // PROT_NONE: neither the process nor a system call can use the page.
    let anonymous = MAP_PRIVATE | MAP_ANONYMOUS;
    let none = mmap(null_mut(), PAGE_SIZE, PROT_NONE, anonymous, -1, 0);
    check(24, (none as usize).is_multiple_of(PAGE_SIZE));
    check(25, write(fd, none.cast::<u8>(), 1) as isize == efault);

    // No page is both writable and executable.
    let prot = PROT_READ | PROT_WRITE | PROT_EXEC;
    let result = mmap(null_mut(), PAGE_SIZE, prot, anonymous, -1, 0);
    check(26, result as isize == Errno::EACCES.to_result());

    check(22, close(fd) == 0);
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
