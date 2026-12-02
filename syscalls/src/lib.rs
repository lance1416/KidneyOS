#![no_std]

pub type Pid = u16;

pub mod defs;
pub use defs::*;

/// Defines a Rust program's entry point, `_start`, which calls `$main` (an
/// `extern "C" fn() -> !`).
///
/// `_start` isn't called but jumped to, with no return address on the stack:
/// on x86_64 the kernel starts programs with the stack pointer 16-byte
/// aligned, as the System V ABI specifies for the entry point, whereas a
/// function expects the stack pointer to be 8 bytes off that (because of its
/// return address). Calling `$main` from `_start` gets that right.
#[macro_export]
macro_rules! entry_point {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        pub unsafe extern "C" fn _start() -> ! {
            ::core::arch::naked_asm!(
                "xor ebp, ebp", // the end of the frame pointer chain
                "call {main}",
                "ud2", // $main doesn't return.
                main = sym $main,
            )
        }
    };
}

/// The system call instruction: `int 0x80`, or `syscall` with the
/// `syscall-insn` feature.
///
/// The system call number goes in rax, up to six arguments in rdi, rsi, rdx,
/// r10, r8 and r9 (as for Linux's `syscall`), and the result comes back in
/// rax: a value, or `-errno`. With `int 0x80`, the kernel preserves every
/// other register; `syscall` also overwrites rcx and r11 (the CPU puts the
/// return address and rflags there).
#[cfg(feature = "stubs")]
mod raw {
    use core::arch::asm;

    /// The instruction, for `asm!`.
    #[cfg(not(feature = "syscall-insn"))]
    macro_rules! syscall_insn {
        () => {
            "int 0x80"
        };
    }
    #[cfg(feature = "syscall-insn")]
    macro_rules! syscall_insn {
        () => {
            "syscall"
        };
    }

    /// Makes system call `number` with `args`.
    ///
    /// # Safety
    ///
    /// The arguments must be valid for the system call: the kernel checks
    /// that pointer arguments are in the process's memory, but it writes to
    /// that memory, which must not be in use as something else.
    pub unsafe fn syscall6(number: usize, args: [usize; 6]) -> isize {
        let result;
        // SAFETY: The instruction enters the kernel, which reads only the
        // registers named here, writes only rax (and, for `syscall`, rcx and
        // r11, marked as clobbered for both), and keeps every other register.
        // The caller's contract covers what the system call does with its
        // arguments.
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
    /// Nothing in the process runs after this, and no destructor runs: the
    /// caller must not need one to run.
    pub unsafe fn exit(code: i32) -> ! {
        // SAFETY: `SYS_EXIT` ends the process and does not return, as
        // `noreturn` says. It reads only rax and rdi.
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

// The stubs are a C library of sorts for KidneyOS's user programs, and are
// exported under the names of the C functions. The kernel only uses the
// definitions above, and disables the `stubs` feature: otherwise these
// symbols would replace the C library's functions of the same names in the
// kernel's host tests. (cbindgen expands this crate with its default
// features, so include/kidneyos.h always has them.)
#[cfg(feature = "stubs")]
mod stubs {
    use super::raw::{self, syscall0, syscall1, syscall2, syscall3, syscall6};
    use super::{
        Dirent, Pid, SYS_CHDIR, SYS_CLOCK_GETTIME, SYS_CLOSE, SYS_DUP, SYS_DUP2, SYS_EXECVE,
        SYS_FORK, SYS_FRAMES_IN_USE, SYS_FSTAT, SYS_FTRUNCATE, SYS_GETCWD, SYS_GETDENTS,
        SYS_GETPID, SYS_GETPPID, SYS_GETRANDOM, SYS_LINK, SYS_LSEEK, SYS_MKDIR, SYS_MMAP,
        SYS_MOUNT, SYS_NANOSLEEP, SYS_OPEN, SYS_PIPE, SYS_READ, SYS_RENAME, SYS_RMDIR,
        SYS_SCHED_YIELD, SYS_SPAWN, SYS_SYMLINK, SYS_SYNC, SYS_UNLINK, SYS_UNMOUNT, SYS_WAITPID,
        SYS_WRITE, Stat, Timespec,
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

    // The 64-bit values fill a register. These are casts and not `try_from`
    // because the C programs link this crate without core's panic code.
    const _: () = assert!(usize::BITS == 64);

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "an i64 fills a 64-bit register, sign bits included"
    )]
    fn arg_i64(value: i64) -> usize {
        value as usize
    }

    #[expect(
        clippy::cast_possible_truncation,
        reason = "a u64 fills a 64-bit register"
    )]
    fn arg_u64(value: u64) -> usize {
        value as usize
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn exit(code: i32) {
        // SAFETY: Exiting is sound at any point: the process ends.
        unsafe { raw::exit(code) }
    }

    /// Returns the child's pid (a `pid_t`), or `-errno`.
    #[unsafe(no_mangle)]
    pub extern "C" fn fork() -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall0(SYS_FORK) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn read(fd: i32, buffer: *mut u8, count: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_READ, arg_i32(fd), buffer as usize, count) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn write(fd: i32, buffer: *const u8, count: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_WRITE, arg_i32(fd), buffer as usize, count) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn open(name: *const c_char, flags: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_OPEN, name as usize, flags) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn close(fd: i32) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_CLOSE, arg_i32(fd)) })
    }

    /// Returns the new offset, or `-errno`.
    #[unsafe(no_mangle)]
    pub extern "C" fn lseek(fd: i32, offset: i64, whence: i32) -> i64 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        let result = unsafe { syscall3(SYS_LSEEK, arg_i32(fd), arg_i64(offset), arg_i32(whence)) };
        result as i64
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getcwd(buf: *mut i8, size: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_GETCWD, buf as usize, size) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn chdir(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_CHDIR, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn mkdir(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_MKDIR, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn fstat(fd: i32, statbuf: *mut Stat) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_FSTAT, arg_i32(fd), statbuf as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn unlink(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_UNLINK, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn link(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_LINK, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn symlink(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_SYMLINK, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn rename(source: *const c_char, dest: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_RENAME, source as usize, dest as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn rmdir(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_RMDIR, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getdents(fd: i32, output: *mut Dirent, size: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_GETDENTS, arg_i32(fd), output as usize, size) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn ftruncate(fd: i32, size: u64) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_FTRUNCATE, arg_i32(fd), arg_u64(size)) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn sync() -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall0(SYS_SYNC) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn unmount(path: *const c_char) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_UNMOUNT, path as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn mount(
        device: *const c_char,
        target: *const c_char,
        filesystem_type: *const c_char,
    ) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe {
            syscall3(
                SYS_MOUNT,
                device as usize,
                target as usize,
                filesystem_type as usize,
            )
        })
    }

    /// Takes and returns a `pid_t`, as in POSIX: the pid that exited, or
    /// `-errno`.
    #[unsafe(no_mangle)]
    pub extern "C" fn waitpid(pid: i32, stat: *mut i32, options: i32) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_WAITPID, arg_i32(pid), stat as usize, arg_i32(options)) })
    }

    /// Starts the program at `path` as a child process (see `SYS_SPAWN`).
    /// Returns its pid, or `-errno`. `argv` and `envp` are not passed on
    /// yet (as in `execve`).
    #[unsafe(no_mangle)]
    pub extern "C" fn spawn(
        path: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_SPAWN, path as usize, argv as usize, envp as usize) })
    }

    /// The number of physical frames that the kernel has in use (see
    /// `SYS_FRAMES_IN_USE`).
    #[unsafe(no_mangle)]
    pub extern "C" fn frames_in_use() -> i64 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        unsafe { syscall0(SYS_FRAMES_IN_USE) as i64 }
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn dup(fd: i32) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_DUP, arg_i32(fd)) })
    }

    /// Makes `new_fd` refer to the file of `old_fd`, and closes the file that
    /// `new_fd` referred to (unless it is the same). Returns `new_fd`, or
    /// `-errno`.
    #[unsafe(no_mangle)]
    pub extern "C" fn dup2(old_fd: i32, new_fd: i32) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_DUP2, arg_i32(old_fd), arg_i32(new_fd)) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn pipe(fds: *mut i32) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall1(SYS_PIPE, fds as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn execve(
        filename: *const c_char,
        argv: *const *const c_char,
        envp: *const *const c_char,
    ) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_EXECVE, filename as usize, argv as usize, envp as usize) })
    }

    // Seems to reference __kernel_timespec as the inputs for this syscall.
    // Not sure if we have this implemented.
    #[unsafe(no_mangle)]
    pub extern "C" fn nanosleep(duration: *const Timespec, remainder: *mut Timespec) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_NANOSLEEP, duration as usize, remainder as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getpid() -> Pid {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_pid(unsafe { syscall0(SYS_GETPID) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getppid() -> Pid {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_pid(unsafe { syscall0(SYS_GETPPID) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn scheduler_yield() -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall0(SYS_SCHED_YIELD) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn clock_gettime(clock_id: i32, timespec: *mut Timespec) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall2(SYS_CLOCK_GETTIME, arg_i32(clock_id), timespec as usize) })
    }

    #[unsafe(no_mangle)]
    pub extern "C" fn getrandom(buf: *mut i8, size: usize, flags: usize) -> i32 {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
        result_i32(unsafe { syscall3(SYS_GETRANDOM, buf as usize, size, flags) })
    }

    /// Returns the address of the mapping, or `-errno`.
    #[unsafe(no_mangle)]
    pub extern "C" fn mmap(
        addr: *mut c_void,
        length: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: i64,
    ) -> *mut c_void {
        // SAFETY: The kernel checks each pointer argument against the
        // process's memory, and writes only to the memory that the arguments
        // name, as the C API says.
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
}

#[cfg(feature = "stubs")]
pub use stubs::*;
