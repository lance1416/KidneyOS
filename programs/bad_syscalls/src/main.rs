#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]

//! Makes system calls with invalid and unusual arguments, and checks their
//! results (`make KIDNEYOS_TEST=badsyscall smoke-test`).
//!
//! Exits with 0 on success, and otherwise with the number of the check that
//! failed.

use core::ffi::c_void;
use core::ptr::null_mut;
use kidneyos_syscalls::defs::{
    CLOCK_MONOTONIC, Dirent64, Errno, GRND_NONBLOCK, MAP_FIXED, MAP_PRIVATE, MAP_SHARED, O_APPEND,
    O_CLOEXEC, O_CREAT, O_DIRECTORY, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY, PROT_READ, S_IFIFO,
    S_IFMT, S_IFREG, SEEK_CUR, SEEK_SET, Stat,
};
use kidneyos_syscalls::{
    Pid, Timespec, clock_gettime, close, dup, dup2, dup3, exit, fork, fstat, ftruncate, getdents64,
    getpid, getrandom, lseek, mmap, nanosleep, open, pipe, pipe2, read, spawn, waitpid, write,
};

/// The end of the user stack, above which nothing is mapped.
const STACK_TOP: usize = 0x7FFF_FFFF_F000;
const USER_TOP: usize = 0x8000_0000_0000;
const PAGE_SIZE: usize = 4096;

#[repr(align(8))]
struct DirentBuffer([u8; 256]);

fn check(number: i32, passed: bool) {
    if !passed {
        exit(number);
    }
}

/// Whether `result` is `-error`.
fn is_error(result: impl TryInto<isize>, error: Errno) -> bool {
    result
        .try_into()
        .is_ok_and(|result| result == error.to_result())
}

/// [`is_error`] for the result of `mmap`.
fn is_mmap_error(result: *mut c_void, error: Errno) -> bool {
    result as isize == error.to_result()
}

fn check_getrandom() {
    let mut buffer = [0u8; 16];
    let start = buffer.as_mut_ptr().cast::<c_void>();
    // The range starts in the stack and ends past it.
    let too_long = STACK_TOP - start as usize + 16;
    check(1, is_error(getrandom(start, too_long, 0), Errno::EFAULT));
    check(2, getrandom(start, buffer.len(), GRND_NONBLOCK) == 16);
    // An unknown flag.
    check(86, is_error(getrandom(start, 16, 8), Errno::EINVAL));
}

fn check_unimplemented() {
    check(3, is_error(fork(), Errno::ENOSYS));
}

fn check_nanosleep() {
    for (tv_sec, tv_nsec) in [(-1, 0), (0, -1), (0, 1_000_000_000)] {
        let duration = Timespec { tv_sec, tv_nsec };
        check(
            4,
            is_error(nanosleep(&raw const duration, null_mut()), Errno::EINVAL),
        );
    }
    check(
        80,
        is_error(nanosleep(core::ptr::null(), null_mut()), Errno::EFAULT),
    );
    let (mut start, mut end) = (Timespec::default(), Timespec::default());
    let duration = Timespec {
        tv_sec: 0,
        tv_nsec: 30_000_000,
    };
    check(81, clock_gettime(CLOCK_MONOTONIC, &raw mut start) == 0);
    check(82, nanosleep(&raw const duration, null_mut()) == 0);
    check(83, clock_gettime(CLOCK_MONOTONIC, &raw mut end) == 0);
    let slept = (end.tv_sec - start.tv_sec) * 1_000_000_000 + end.tv_nsec - start.tv_nsec;
    check(84, slept >= duration.tv_nsec);
}

fn check_mmap() {
    let fd = open(c"/bad_syscalls".as_ptr(), O_CREAT | O_RDWR, 0o666);
    check(5, fd >= 0);
    let fixed = MAP_PRIVATE | MAP_FIXED;
    for (number, addr) in [
        // The address plus the length overflows.
        (6, usize::MAX & !(PAGE_SIZE - 1)),
        // The end is past the user half.
        (7, USER_TOP - PAGE_SIZE),
        // In the kernel's half.
        (8, 0xFFFF_8000_0000_0000),
    ] {
        let addr = addr as *mut c_void;
        let result = mmap(addr, 2 * PAGE_SIZE, PROT_READ, fixed, fd, 0);
        check(number, is_mmap_error(result, Errno::ENOMEM));
        // Without MAP_FIXED, the address is only a hint.
        let result = mmap(addr, 2 * PAGE_SIZE, PROT_READ, MAP_PRIVATE, fd, 0);
        check(
            70 + number,
            result as usize >= PAGE_SIZE && result as usize <= USER_TOP - 2 * PAGE_SIZE,
        );
    }
    // The offset must be a whole number of pages, and not negative.
    let addr = 0x1000_0000 as *mut c_void;
    for (number, offset) in [
        (31, -(PAGE_SIZE.cast_signed() as i64)),
        (32, 1),
        (33, i64::MIN),
    ] {
        let result = mmap(addr, PAGE_SIZE, PROT_READ, MAP_PRIVATE, fd, offset);
        check(number, is_mmap_error(result, Errno::EINVAL));
    }
    check(
        34,
        is_mmap_error(
            mmap(addr, PAGE_SIZE, PROT_READ, MAP_PRIVATE, -1, 0),
            Errno::EBADF,
        ),
    );
    // Exactly one of MAP_SHARED and MAP_PRIVATE, and MAP_SHARED isn't
    // supported.
    for (number, flags) in [(70, 0), (71, MAP_SHARED), (72, MAP_SHARED | MAP_PRIVATE)] {
        let result = mmap(addr, PAGE_SIZE, PROT_READ, flags, fd, 0);
        check(number, is_mmap_error(result, Errno::EINVAL));
    }
    // A fixed address must be page-aligned, and not in the first pages.
    let result = mmap(
        addr.wrapping_byte_add(1),
        PAGE_SIZE,
        PROT_READ,
        fixed,
        fd,
        0,
    );
    check(73, is_mmap_error(result, Errno::EINVAL));
    let result = mmap(null_mut(), PAGE_SIZE, PROT_READ, fixed, fd, 0);
    check(74, is_mmap_error(result, Errno::EPERM));
    check(9, close(fd) == 0);
}

fn check_getdents64() {
    let fd = open(c"/".as_ptr(), O_RDONLY, 0);
    check(10, fd >= 0);
    let mut buffer = DirentBuffer([0; 256]);
    let size = buffer.0.len() - 1;
    #[expect(clippy::cast_ptr_alignment, reason = "misaligned on purpose")]
    let misaligned = buffer.0.as_mut_ptr().wrapping_add(1).cast::<Dirent64>();
    check(
        11,
        is_error(getdents64(fd, misaligned, size), Errno::EINVAL),
    );
    // Aligned, but in the kernel's half.
    let kernel = 0xFFFF_8000_0000_0000_usize as *mut Dirent64;
    check(35, is_error(getdents64(fd, kernel, size), Errno::EFAULT));
    // Too small for one entry.
    let aligned = (&raw mut buffer).cast::<Dirent64>();
    check(61, is_error(getdents64(fd, aligned, 8), Errno::EINVAL));
    check(12, close(fd) == 0);
}

fn check_dup2() {
    let mut fds = [0; 2];
    check(13, pipe(fds.as_mut_ptr()) == 0);
    let [reader, writer] = fds;

    // Onto itself: the descriptor stays open.
    check(14, dup2(reader, reader) == reader);
    check(15, write(writer, b"x".as_ptr(), 1) == 1);
    let mut byte = 0;
    check(16, read(reader, &raw mut byte, 1) == 1);

    // Onto another open descriptor: that one is replaced.
    let other = dup(writer);
    check(17, other >= 0);
    check(18, dup2(reader, other) == other);
    check(19, write(writer, b"y".as_ptr(), 1) == 1);
    check(20, read(reader, &raw mut byte, 1) == 1 && byte == b'y');
    check(21, write(writer, b"z".as_ptr(), 1) == 1);
    check(22, read(other, &raw mut byte, 1) == 1 && byte == b'z');
}

fn check_waitpid() {
    let mut status = 0;
    // No such process.
    check(
        23,
        is_error(
            waitpid(i32::from(Pid::MAX), &raw mut status, 0),
            Errno::ECHILD,
        ),
    );
    // No child.
    check(62, is_error(waitpid(-1, &raw mut status, 0), Errno::ECHILD));
    // An unknown option.
    check(85, is_error(waitpid(-1, &raw mut status, 4), Errno::EINVAL));
    // Not a child of itself.
    check(
        24,
        is_error(
            waitpid(i32::from(getpid()), &raw mut status, 0),
            Errno::ECHILD,
        ),
    );
}

fn check_clock_gettime() {
    let mut time = Timespec::default();
    check(
        25,
        is_error(clock_gettime(99, &raw mut time), Errno::EINVAL),
    );
    check(
        26,
        is_error(clock_gettime(CLOCK_MONOTONIC, null_mut()), Errno::EFAULT),
    );
    check(27, clock_gettime(CLOCK_MONOTONIC, &raw mut time) == 0);
}

fn check_dup2_bounds() {
    // Past the largest descriptor, and negative.
    check(28, is_error(dup2(0, 1024), Errno::EBADF));
    check(29, is_error(dup2(0, -1), Errno::EBADF));
    check(30, dup2(0, 1023) == 1023 && close(1023) == 0);
}

fn check_zero_length() {
    let fd = open(c"/bad_syscalls".as_ptr(), O_RDWR, 0);
    check(36, fd >= 0);
    // A null buffer is valid for zero bytes, but not for one.
    check(37, read(fd, null_mut(), 0) == 0);
    check(38, write(fd, core::ptr::null(), 0) == 0);
    check(39, getrandom(null_mut(), 0, 0) == 0);
    check(40, is_error(read(fd, null_mut(), 1), Errno::EFAULT));
    check(41, is_error(write(fd, core::ptr::null(), 1), Errno::EFAULT));
    check(42, close(fd) == 0);
}

fn check_lseek_ftruncate() {
    let fd = open(c"/bad_syscalls".as_ptr(), O_RDWR, 0);
    check(43, fd >= 0);
    check(44, ftruncate(fd, 0) == 0);
    check(45, write(fd, b"0123456789".as_ptr(), 10) == 10);

    check(46, lseek(fd, 4, SEEK_SET) == 4);
    let mut byte = 0;
    check(47, read(fd, &raw mut byte, 1) == 1 && byte == b'4');
    check(48, lseek(fd, 1 << 40, SEEK_SET) == 1 << 40);
    check(49, lseek(fd, 2, SEEK_SET) == 2);
    // An invalid whence, and offsets that are negative or overflow.
    check(50, is_error(lseek(fd, 0, 99), Errno::EINVAL));
    check(51, is_error(lseek(fd, -1, SEEK_SET), Errno::EINVAL));
    check(52, is_error(lseek(fd, -3, SEEK_CUR), Errno::EINVAL));
    check(53, is_error(lseek(fd, i64::MAX, SEEK_CUR), Errno::EINVAL));
    // The failed calls did not move the offset.
    check(54, lseek(fd, 0, SEEK_CUR) == 2);

    // A negative size.
    check(55, is_error(ftruncate(fd, -1), Errno::EINVAL));
    check(56, is_error(ftruncate(fd, i64::MIN), Errno::EINVAL));
    check(57, ftruncate(fd, 3) == 0);
    let mut stat = Stat::default();
    check(58, fstat(fd, &raw mut stat) == 0 && stat.st_size == 3);
    check(87, stat.st_mode & S_IFMT == S_IFREG);
    check(59, is_error(fstat(fd, null_mut()), Errno::EFAULT));
    check(60, close(fd) == 0);
}

/// The access mode, `O_APPEND`, close-on-exec and `fstat` of a pipe.
fn check_open_flags() {
    let path = c"/bad_syscalls".as_ptr();
    let mut byte = 0u8;
    let fd = open(path, O_RDONLY, 0);
    check(88, is_error(write(fd, b"x".as_ptr(), 1), Errno::EBADF));
    check(89, close(fd) == 0);
    let fd = open(path, O_WRONLY | O_TRUNC | O_APPEND, 0);
    check(90, is_error(read(fd, &raw mut byte, 1), Errno::EBADF));
    check(91, write(fd, b"ab".as_ptr(), 2) == 2);
    check(92, lseek(fd, 0, SEEK_SET) == 0);
    check(93, write(fd, b"c".as_ptr(), 1) == 1);
    check(94, lseek(fd, 0, SEEK_CUR) == 3 && close(fd) == 0);
    // An unknown flag, and a file that is not a directory.
    check(95, is_error(open(path, 0o4000, 0), Errno::EINVAL));
    check(96, is_error(open(path, O_DIRECTORY, 0), Errno::ENOTDIR));

    let mut fds = [0; 2];
    check(97, is_error(pipe2(fds.as_mut_ptr(), 1), Errno::EINVAL));
    check(98, pipe2(fds.as_mut_ptr(), O_CLOEXEC) == 0);
    let mut stat = Stat::default();
    check(99, fstat(fds[0], &raw mut stat) == 0);
    check(100, stat.st_mode & S_IFMT == S_IFIFO);
    check(101, is_error(dup3(fds[0], fds[0], 0), Errno::EINVAL));
    check(102, dup3(fds[0], fds[1], O_CLOEXEC) == fds[1]);
    check(103, close(fds[0]) == 0 && close(fds[1]) == 0);
}

/// `spawn` with a bad path fails and starts no child.
fn check_spawn() {
    let argv = [core::ptr::null()];
    let envp = [core::ptr::null()];
    let kernel = 0xFFFF_8000_0000_0000_usize as *const core::ffi::c_char;
    for (number, path) in [(63, core::ptr::null()), (64, kernel)] {
        check(
            number,
            is_error(spawn(path, argv.as_ptr(), envp.as_ptr()), Errno::EFAULT),
        );
    }
    let missing = c"/no_such_program".as_ptr();
    check(
        65,
        is_error(spawn(missing, argv.as_ptr(), envp.as_ptr()), Errno::ENOENT),
    );
    let mut status = 0;
    check(66, is_error(waitpid(-1, &raw mut status, 0), Errno::ECHILD));
}

kidneyos_syscalls::entry_point!(main);

extern "C" fn main() -> ! {
    check_getrandom();
    check_unimplemented();
    check_nanosleep();
    check_mmap();
    check_getdents64();
    check_dup2();
    check_waitpid();
    check_clock_gettime();
    check_dup2_bounds();
    check_zero_length();
    check_lseek_ftruncate();
    check_open_flags();
    check_spawn();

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
