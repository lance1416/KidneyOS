//! The system call interface of KidneyOS (see `docs/syscalls.md`): the
//! definitions that the kernel and the user programs share, and the stubs that
//! make the calls.

#![no_std]

pub type Pid = u16;

pub mod defs;
pub use defs::*;

/// Defines a Rust program's entry point, `_start`, which calls `$main`: an
/// `extern "C"` function that never returns, with the parameters `argc: usize`,
/// `argv: *const *const c_char` and `envp: *const *const c_char`. It can leave
/// out the last ones, or all of them.
///
/// The kernel starts a program with the stack pointer aligned to 16 bytes, but
/// a function expects a return address below that. The call of `$main` from
/// `_start` pushes one.
#[macro_export]
macro_rules! entry_point {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        pub unsafe extern "C" fn _start() -> ! {
            ::core::arch::naked_asm!(
                "xor ebp, ebp", // the end of the frame pointer chain
                "mov rdi, [rsp]", // argc
                "lea rsi, [rsp + 8]", // argv
                "lea rdx, [rsi + 8 * rdi + 8]", // envp, after argv and its null
                "call {main}",
                "ud2", // $main doesn't return.
                main = sym $main,
            )
        }
    };
}

/// The system call instruction: `syscall`, or `int 0x80` with the `int80`
/// feature. `docs/syscalls.md` has the calling convention.
#[cfg(feature = "stubs")]
mod raw {
    use core::arch::asm;

    /// The system call instruction, for `asm!`.
    #[cfg(feature = "int80")]
    macro_rules! syscall_insn {
        () => {
            "int 0x80"
        };
    }
    #[cfg(not(feature = "int80"))]
    macro_rules! syscall_insn {
        () => {
            "syscall"
        };
    }

    /// Makes system call `number` with `args`.
    ///
    /// # Safety
    ///
    /// The memory that the system call writes to must not be in use as something
    /// else.
    pub unsafe fn syscall6(number: usize, args: [usize; 6]) -> isize {
        let result;
        // SAFETY: The system call reads only the registers named here, and
        // writes only rax (and, with `syscall`, rcx and r11). The caller makes
        // sure that it can write to its memory.
        unsafe {
            asm!(
                syscall_insn!(),
                inlateout("rax") number => result,
                in("rdi") args[0],
                in("rsi") args[1],
                in("rdx") args[2],
                in("r10") args[3],
                in("r8") args[4],
                in("r9") args[5],
                lateout("rcx") _,
                lateout("r11") _,
            );
        }
        result
    }

    /// [`syscall6`] with fewer arguments.
    ///
    /// # Safety
    ///
    /// As for [`syscall6`].
    pub unsafe fn syscall3(number: usize, arg0: usize, arg1: usize, arg2: usize) -> isize {
        // SAFETY: The caller meets `syscall6`'s contract for this system call;
        // the other arguments are 0.
        unsafe { syscall6(number, [arg0, arg1, arg2, 0, 0, 0]) }
    }

    /// [`syscall6`] with fewer arguments.
    ///
    /// # Safety
    ///
    /// As for [`syscall6`].
    pub unsafe fn syscall2(number: usize, arg0: usize, arg1: usize) -> isize {
        // SAFETY: The caller meets `syscall6`'s contract for this system call;
        // the other arguments are 0.
        unsafe { syscall3(number, arg0, arg1, 0) }
    }

    /// [`syscall6`] with fewer arguments.
    ///
    /// # Safety
    ///
    /// As for [`syscall6`].
    pub unsafe fn syscall1(number: usize, arg0: usize) -> isize {
        // SAFETY: The caller meets `syscall6`'s contract for this system call;
        // the other arguments are 0.
        unsafe { syscall3(number, arg0, 0, 0) }
    }

    /// [`syscall6`] with fewer arguments.
    ///
    /// # Safety
    ///
    /// As for [`syscall6`].
    pub unsafe fn syscall0(number: usize) -> isize {
        // SAFETY: The caller meets `syscall6`'s contract for this system call;
        // the other arguments are 0.
        unsafe { syscall3(number, 0, 0, 0) }
    }

    /// Ends the process with `code`.
    ///
    /// # Safety
    ///
    /// No destructor runs: the caller must not need one to run.
    pub unsafe fn exit(code: i32) -> ! {
        // SAFETY: `SYS_EXIT` reads only rax and rdi, and does not return.
        unsafe {
            asm!(
                syscall_insn!(),
                in("rax") super::SYS_EXIT,
                // Sign-extended, like every other argument.
                in("rdi") i64::from(code),
                options(noreturn),
            )
        }
    }
}

/// The stubs: C functions that each make one system call and return its result,
/// which is `-errno` if the call failed. `include/kidneyos.h` declares them.
#[cfg(feature = "stubs")]
mod stubs {
    use super::raw::{self, syscall0, syscall1, syscall2, syscall3, syscall6};
    use super::{
        Dirent64, Pid, SYS_CHDIR, SYS_CLOCK_GETTIME, SYS_CLOSE, SYS_DUP, SYS_DUP2, SYS_DUP3,
        SYS_EXECVE, SYS_FORK, SYS_FRAMES_IN_USE, SYS_FSTAT, SYS_FTRUNCATE, SYS_GETCWD,
        SYS_GETDENTS64, SYS_GETPID, SYS_GETPPID, SYS_GETRANDOM, SYS_LINK, SYS_LSEEK, SYS_MKDIR,
        SYS_MMAP, SYS_MOUNT, SYS_MUNMAP, SYS_NANOSLEEP, SYS_OPEN, SYS_PIPE, SYS_PIPE2, SYS_READ,
        SYS_RENAME, SYS_RMDIR, SYS_SCHED_YIELD, SYS_SPAWN, SYS_SYMLINK, SYS_SYNC, SYS_UMOUNT2,
        SYS_UNLINK, SYS_WAIT4, SYS_WRITE, Stat, Timespec,
    };
    use core::ffi::{c_char, c_void};

    #[expect(
        clippy::cast_possible_truncation,
        reason = "the results are i32 in the C API, and the kernel's results are -errno or values that fit"
    )]
    fn result_i32(result: isize) -> i32 {
        result as i32
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "getpid and getppid cannot fail, so the result is a pid"
    )]
    fn result_pid(result: isize) -> Pid {
        result as Pid
    }

    #[expect(
        clippy::cast_sign_loss,
        reason = "signed arguments are passed sign-extended to the register width"
    )]
    fn arg_i32(value: i32) -> usize {
        value as isize as usize
    }

    // The C programs link this crate without `core`, so the conversions below
    // must not panic.
    const _: () = assert!(usize::BITS == 64);

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an i64 fills a 64-bit register, sign bits included"
    )]
    fn arg_i64(value: i64) -> usize {
        value as usize
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn exit(code: i32) {
        // SAFETY: The process ends, so it needs no destructors.
        unsafe { raw::exit(code) }
    }

    /// Not implemented: fails with `ENOSYS`.
    #[unsafe(no_mangle)]
    pub extern "C" fn fork() -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall0(SYS_FORK) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn read(fd: i32, buffer: *mut u8, count: usize) -> isize {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        unsafe { syscall3(SYS_READ, arg_i32(fd), buffer as usize, count) }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn write(fd: i32, buffer: *const u8, count: usize) -> isize {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        unsafe { syscall3(SYS_WRITE, arg_i32(fd), buffer as usize, count) }
    }

    /// Opens the file `path` and returns its descriptor. `flags` has `O_*`
    /// values. `mode` is ignored: KidneyOS has no file permissions.
    #[unsafe(no_mangle)]
    pub extern "C" fn open(path: *const c_char, flags: i32, mode: u32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall3(SYS_OPEN, path as usize, arg_i32(flags), mode as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn close(fd: i32) -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall1(SYS_CLOSE, arg_i32(fd)) })
    }

    /// Returns the new offset.
    #[unsafe(no_mangle)]
    pub extern "C" fn lseek(fd: i32, offset: i64, whence: i32) -> i64 {
        // SAFETY: The call has no pointer arguments.
        let result = unsafe { syscall3(SYS_LSEEK, arg_i32(fd), arg_i64(offset), arg_i32(whence)) };
        result as i64
    }

    /// Writes the path of the working directory to `buf`, and returns its size
    /// with the NUL byte. Fails with `ERANGE` if it doesn't fit.
    #[unsafe(no_mangle)]
    pub extern "C" fn getcwd(buf: *mut c_char, size: usize) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_GETCWD, buf as usize, size) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn chdir(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall1(SYS_CHDIR, path as usize) })
    }

    /// `mode` is ignored: KidneyOS has no file permissions.
    #[unsafe(no_mangle)]
    pub extern "C" fn mkdir(path: *const c_char, mode: u32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_MKDIR, path as usize, mode as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn fstat(fd: i32, statbuf: *mut Stat) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_FSTAT, arg_i32(fd), statbuf as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn unlink(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall1(SYS_UNLINK, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn link(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_LINK, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn symlink(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_SYMLINK, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn rename(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_RENAME, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn rmdir(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall1(SYS_RMDIR, path as usize) })
    }

    /// Fills `output` with the next entries of a directory, and returns the
    /// number of bytes used (0 at the end).
    #[unsafe(no_mangle)]
    pub extern "C" fn getdents64(fd: i32, output: *mut Dirent64, size: usize) -> isize {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        unsafe { syscall3(SYS_GETDENTS64, arg_i32(fd), output as usize, size) }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn ftruncate(fd: i32, size: i64) -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall2(SYS_FTRUNCATE, arg_i32(fd), arg_i64(size)) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sync() -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall0(SYS_SYNC) })
    }

    /// Unmounts the file system at `target`.
    #[unsafe(no_mangle)]
    pub extern "C" fn umount(target: *const c_char) -> i32 {
        umount2(target, 0)
    }

    /// [`umount`]. `flags` must be 0.
    #[unsafe(no_mangle)]
    pub extern "C" fn umount2(target: *const c_char, flags: i32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_UMOUNT2, target as usize, arg_i32(flags)) })
    }

    /// Mounts a file system at `target`. The types are `"tmpfs"`, which has no
    /// `source`, and `"fat"` and `"vsfs"`, whose `source` is the name of a block
    /// device, for example `"hda1"`. `flags` must be 0, and `data` is ignored.
    #[unsafe(no_mangle)]
    pub extern "C" fn mount(
        source: *const c_char,
        target: *const c_char,
        filesystem_type: *const c_char,
        flags: usize,
        data: *const c_void,
    ) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe {
            syscall6(
                SYS_MOUNT,
                [
                    source as usize,
                    target as usize,
                    filesystem_type as usize,
                    flags,
                    data as usize,
                    0,
                ],
            )
        })
    }

    /// Waits for the child `pid` (any child, if it is -1 or 0) to exit, and
    /// returns its pid. Writes its status to `stat`, unless that is null.
    /// With `WNOHANG` in `options`, returns 0 if no child has exited.
    #[unsafe(no_mangle)]
    pub extern "C" fn waitpid(pid: i32, stat: *mut i32, options: i32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall3(SYS_WAIT4, arg_i32(pid), stat as usize, arg_i32(options)) })
    }

    /// Starts the program at `path` as a child process, and returns its pid.
    /// `argv` and `envp` are arrays of strings that end with a null pointer.
    #[unsafe(no_mangle)]
    pub extern "C" fn spawn(
        path: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall3(SYS_SPAWN, path as usize, argv as usize, envp as usize) })
    }

    /// Returns the number of physical frames in use.
    #[unsafe(no_mangle)]
    pub extern "C" fn frames_in_use() -> i64 {
        // SAFETY: The call has no pointer arguments.
        unsafe { syscall0(SYS_FRAMES_IN_USE) as i64 }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn dup(fd: i32) -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall1(SYS_DUP, arg_i32(fd)) })
    }

    /// Makes `new_fd` refer to the file of `old_fd`, and returns `new_fd`. Closes
    /// the file that `new_fd` referred to, unless it is the same.
    #[unsafe(no_mangle)]
    pub extern "C" fn dup2(old_fd: i32, new_fd: i32) -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall2(SYS_DUP2, arg_i32(old_fd), arg_i32(new_fd)) })
    }

    /// [`dup2`], with `O_CLOEXEC` or 0 in `flags`. Fails with `EINVAL` if the
    /// descriptors are the same.
    #[unsafe(no_mangle)]
    pub extern "C" fn dup3(old_fd: i32, new_fd: i32, flags: i32) -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall3(SYS_DUP3, arg_i32(old_fd), arg_i32(new_fd), arg_i32(flags)) })
    }

    /// Makes a pipe, and writes its read end to `fds[0]` and its write end to
    /// `fds[1]`.
    #[unsafe(no_mangle)]
    pub extern "C" fn pipe(fds: *mut i32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall1(SYS_PIPE, fds as usize) })
    }

    /// [`pipe`], with `O_CLOEXEC` or 0 in `flags`.
    #[unsafe(no_mangle)]
    pub extern "C" fn pipe2(fds: *mut i32, flags: i32) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_PIPE2, fds as usize, arg_i32(flags)) })
    }

    /// Replaces the program of the process. Returns only if it fails. `argv` and
    /// `envp` are arrays of strings that end with a null pointer.
    #[unsafe(no_mangle)]
    pub extern "C" fn execve(
        filename: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall3(SYS_EXECVE, filename as usize, argv as usize, envp as usize) })
    }

    /// Sleeps for `duration`. `remainder` is not used: nothing interrupts the
    /// call.
    #[unsafe(no_mangle)]
    pub extern "C" fn nanosleep(duration: *const Timespec, remainder: *mut Timespec) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_NANOSLEEP, duration as usize, remainder as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getpid() -> Pid {
        // SAFETY: The call has no pointer arguments.
        result_pid(unsafe { syscall0(SYS_GETPID) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getppid() -> Pid {
        // SAFETY: The call has no pointer arguments.
        result_pid(unsafe { syscall0(SYS_GETPPID) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sched_yield() -> i32 {
        // SAFETY: The call has no pointer arguments.
        result_i32(unsafe { syscall0(SYS_SCHED_YIELD) })
    }

    /// Writes the time of the clock `clock_id` (`CLOCK_*`) to `timespec`.
    #[unsafe(no_mangle)]
    pub extern "C" fn clock_gettime(clock_id: i32, timespec: *mut Timespec) -> i32 {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        result_i32(unsafe { syscall2(SYS_CLOCK_GETTIME, arg_i32(clock_id), timespec as usize) })
    }

    /// Fills `buf` with random bytes, and returns their number, which can be less
    /// than `size`. `flags` can have `GRND_*` values, which have no effect.
    #[unsafe(no_mangle)]
    pub extern "C" fn getrandom(buf: *mut c_void, size: usize, flags: u32) -> isize {
        // SAFETY: The kernel checks the pointers, and writes only to what they name.
        unsafe { syscall3(SYS_GETRANDOM, buf as usize, size, flags as usize) }
    }

    /// Maps `length` bytes of the file `fd` from `offset` on, which is a
    /// multiple of the page size, or zeroes with `MAP_ANONYMOUS`, and returns
    /// the address. `flags` must have `MAP_PRIVATE`. `addr` is a hint, or with
    /// `MAP_FIXED` the address.
    #[unsafe(no_mangle)]
    pub extern "C" fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void {
        // SAFETY: Without MAP_FIXED, the kernel maps only addresses that are
        // not in use. With it, the caller gives up what is at `addr`.
        let result = unsafe {
            syscall6(
                SYS_MMAP,
                [
                    addr as usize,
                    length,
                    arg_i32(prot),
                    arg_i32(flags),
                    arg_i32(fd),
                    arg_i64(offset),
                ],
            )
        };
        result as *mut c_void
    }

    /// Removes the mappings of the pages from `addr`, which is page-aligned,
    /// to `addr + length`.
    #[unsafe(no_mangle)]
    pub extern "C" fn munmap(addr: *mut c_void, length: usize) -> i32 {
        // SAFETY: The caller gives up the memory. An access to it faults.
        result_i32(unsafe { syscall2(SYS_MUNMAP, addr as usize, length) })
    }
}

#[cfg(feature = "stubs")]
pub use stubs::*;
