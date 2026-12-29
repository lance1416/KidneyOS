//! The system call dispatcher. See `docs/syscalls.md`.

use crate::fs::syscalls::{
    self, chdir, close, dup, dup2, dup3, fstat, ftruncate, getcwd, getdents64, link, lseek, mkdir,
    mmap, mount, munmap, open, pipe2, read, rename, rmdir, symlink, sync, umount2, unlink, write,
};
use crate::interrupts::timer;
use crate::mem::user::{Access, UserPtr, UserSlice, copy_to_user};
use crate::threading::process::{self, Pid, WaitFor};
use crate::threading::process_functions;
use crate::threading::scheduling::scheduler_yield_and_continue;
use crate::user_program::args::ProgramArgs;
use crate::user_program::random::getrandom;
use crate::user_program::time;
use alloc::vec::Vec;
pub use kidneyos_syscalls::defs::*;

/// Whether to print each system call and its result. Build with
/// `make KIDNEYOS_TRACE_SYSCALLS=1` to turn it on.
const TRACE: bool = match option_env!("KIDNEYOS_TRACE_SYSCALLS") {
    Some(value) => !value.is_empty(),
    None => false,
};

/// The most random bytes that one getrandom call returns.
const MAX_RANDOM: usize = 128 << 10;

/// A zeroed kernel buffer of `len` bytes, or `ENOMEM` if there is no memory.
pub fn zeroed_buffer(len: usize) -> Result<Vec<u8>, Errno> {
    let mut buffer = Vec::new();
    buffer.try_reserve_exact(len).map_err(|_| Errno::ENOMEM)?;
    buffer.resize(len, 0);
    Ok(buffer)
}

/// The number and arguments of a system call, from the registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyscallArgs {
    pub number: usize,
    /// rdi, rsi, rdx, r10, r8 and r9.
    pub args: [usize; 6],
}

macro_rules! syscalls {
    ($($(#[$meta:meta])* $name:ident = $number:ident,)*) => {
        /// A system call, by its number (`SYS_*`).
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Syscall {
            $($(#[$meta])* $name,)*
        }

        // Only the tests use these.
        #[cfg(test)]
        impl Syscall {
            /// All system calls.
            pub const ALL: &[Self] = &[$(Self::$name,)*];

            /// The call's number.
            pub const fn number(self) -> usize {
                match self {
                    $(Self::$name => $number,)*
                }
            }
        }

        impl TryFrom<usize> for Syscall {
            /// An unknown number gives [`Errno::ENOSYS`].
            type Error = Errno;

            fn try_from(number: usize) -> Result<Self, Errno> {
                match number {
                    $($number => Ok(Self::$name),)*
                    _ => Err(Errno::ENOSYS),
                }
            }
        }
    };
}

syscalls! {
    Read = SYS_READ,
    Write = SYS_WRITE,
    Open = SYS_OPEN,
    Close = SYS_CLOSE,
    Fstat = SYS_FSTAT,
    Lseek = SYS_LSEEK,
    Mmap = SYS_MMAP,
    Munmap = SYS_MUNMAP,
    Pipe = SYS_PIPE,
    SchedYield = SYS_SCHED_YIELD,
    Dup = SYS_DUP,
    Dup2 = SYS_DUP2,
    Nanosleep = SYS_NANOSLEEP,
    Getpid = SYS_GETPID,
    /// Not implemented.
    Fork = SYS_FORK,
    Execve = SYS_EXECVE,
    Exit = SYS_EXIT,
    Wait4 = SYS_WAIT4,
    Ftruncate = SYS_FTRUNCATE,
    Getcwd = SYS_GETCWD,
    Chdir = SYS_CHDIR,
    Rename = SYS_RENAME,
    Mkdir = SYS_MKDIR,
    Rmdir = SYS_RMDIR,
    Link = SYS_LINK,
    Unlink = SYS_UNLINK,
    Symlink = SYS_SYMLINK,
    Getppid = SYS_GETPPID,
    Sync = SYS_SYNC,
    Mount = SYS_MOUNT,
    Umount2 = SYS_UMOUNT2,
    Getdents64 = SYS_GETDENTS64,
    ClockGettime = SYS_CLOCK_GETTIME,
    Dup3 = SYS_DUP3,
    Pipe2 = SYS_PIPE2,
    Getrandom = SYS_GETRANDOM,
    Spawn = SYS_SPAWN,
    FramesInUse = SYS_FRAMES_IN_USE,
}

/// Converts a signed 64-bit argument back from its register.
fn arg_i64(arg: usize) -> i64 {
    i64::try_from(arg.cast_signed()).expect("i64 is as wide as isize")
}

/// Converts an int argument (passed sign-extended) back from its register.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    reason = "an int is passed sign-extended, so truncating gets it back"
)]
fn arg_i32(arg: usize) -> i32 {
    arg as i32
}

/// Encodes a system call's result for user mode: the value, or `-errno`.
pub fn encode(result: Result<usize, Errno>) -> isize {
    match result {
        Ok(value) => {
            // A larger value would be an error in user mode. Counts, offsets,
            // fds, pids and user addresses are all smaller.
            debug_assert!(value <= isize::MAX as usize);
            value.cast_signed()
        }
        Err(errno) => errno.to_result(),
    }
}

/// Runs the system call `call`, and returns its result for user mode. Doesn't
/// return if the process exits or runs a new program.
pub fn handler(call: &SyscallArgs) -> isize {
    if TRACE {
        let name = Syscall::try_from(call.number);
        kidneyos_shared::println!("syscall {:#x} {name:?} {:x?}", call.number, call.args);
    }
    let result = dispatch(call);
    if TRACE {
        kidneyos_shared::println!("syscall {:#x} -> {result:?}", call.number);
    }
    encode(result)
}

/// Runs the system call `call`, without the trace.
pub fn dispatch(call: &SyscallArgs) -> Result<usize, Errno> {
    let [arg0, arg1, arg2, arg3, arg4, arg5] = call.args;
    match Syscall::try_from(call.number)? {
        Syscall::Exit => process_functions::exit_process(arg_i32(arg0)),
        Syscall::Open => open(arg0, arg_i32(arg1)),
        Syscall::Read => read(arg0, arg1, arg2),
        Syscall::Write => write(arg0, arg1, arg2),
        Syscall::Lseek => lseek(arg0, arg_i64(arg1), arg_i32(arg2)),
        Syscall::Close => close(arg0),
        Syscall::Chdir => chdir(arg0),
        Syscall::Getcwd => getcwd(arg0, arg1),
        Syscall::Mkdir => mkdir(arg0),
        Syscall::Rmdir => rmdir(arg0),
        Syscall::Fstat => fstat(arg0, arg1),
        Syscall::Unlink => unlink(arg0),
        Syscall::Getdents64 => getdents64(arg0, arg1, arg2),
        Syscall::Link => link(arg0, arg1),
        Syscall::Symlink => symlink(arg0, arg1),
        Syscall::Rename => rename(arg0, arg1),
        Syscall::Ftruncate => ftruncate(arg0, arg_i64(arg1)),
        Syscall::Umount2 => umount2(arg0, arg_i32(arg1)),
        Syscall::Mount => mount(arg0, arg1, arg2, arg3),
        Syscall::Sync => sync(),
        Syscall::Wait4 => wait4(arg_i32(arg0), arg1, arg_i32(arg2), arg3),
        Syscall::Spawn => {
            let path = syscalls::read_path(arg0, Errno::ENOENT)?;
            let args = ProgramArgs::from_user(arg1, arg2)?;
            Ok(pid_result(process_functions::spawn(&path, &args)?))
        }
        Syscall::Dup => dup(arg0),
        Syscall::Dup2 => dup2(arg0, arg1),
        Syscall::Dup3 => dup3(arg0, arg1, arg_i32(arg2)),
        Syscall::Pipe => pipe2(arg0, 0),
        Syscall::Pipe2 => pipe2(arg0, arg_i32(arg1)),
        Syscall::Execve => execve(arg0, arg1, arg2),
        Syscall::FramesInUse => {
            let frames = crate::kernel_allocator().frames_in_use();
            // The leak tests compare the counts in the log.
            kidneyos_shared::println!("Process {} frames in use: {frames}", process::current().pid);
            Ok(frames)
        }
        Syscall::Getpid => Ok(pid_result(process::current().pid)),
        Syscall::Getppid => Ok(pid_result(process_functions::parent_pid())),
        Syscall::SchedYield => {
            scheduler_yield_and_continue();
            Ok(0)
        }
        Syscall::ClockGettime => clock_gettime(arg_i32(arg0), arg1),
        Syscall::Getrandom => fill_random(arg0, arg1, arg_i32(arg2)),
        Syscall::Mmap => mmap(
            arg0,
            arg1,
            arg_i32(arg2),
            arg_i32(arg3),
            arg_i32(arg4),
            arg_i64(arg5),
        ),
        Syscall::Munmap => munmap(arg0, arg1).map(|()| 0),
        Syscall::Nanosleep => nanosleep(arg0),
        Syscall::Fork => Err(Errno::ENOSYS),
    }
}

/// A pid as a system call result.
fn pid_result(pid: Pid) -> usize {
    usize::from(pid)
}

/// Fills the `size` bytes at `buf` with random bytes, up to [`MAX_RANDOM`], and
/// returns their number.
fn fill_random(buf: usize, size: usize, flags: i32) -> Result<usize, Errno> {
    const KNOWN: u32 = GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE;
    if flags.cast_unsigned() & !KNOWN != 0 {
        return Err(Errno::EINVAL);
    }
    let buf = UserSlice::<u8>::new(buf, size).truncate(MAX_RANDOM);
    let mut data = zeroed_buffer(buf.len())?;
    getrandom(&mut data).ok_or(Errno::ENOSYS)?;
    // The whole (truncated) buffer must be accessible, not only the part that
    // the call fills. Linux gives a short result instead of EFAULT.
    copy_to_user(buf, &data)?;
    Ok(data.len())
}

/// Waits until the child `pid` (any child, if it is -1 or 0) exits, writes its
/// status to `status` if that isn't null, and returns its pid. With `WNOHANG`,
/// returns 0 if no child has exited. The kernel measures no resource usage, so
/// `rusage` gets zeroes if it isn't null.
fn wait4(pid: i32, status: usize, options: i32, rusage: usize) -> Result<usize, Errno> {
    /// The size of `struct rusage`.
    const RUSAGE_SIZE: usize = 144;

    // No child stops or continues, so the last two have no effect.
    if options & !(WNOHANG | WUNTRACED | WCONTINUED) != 0 {
        return Err(Errno::EINVAL);
    }
    let wait_for = match pid {
        // 0 is the caller's process group, and there is only one group.
        -1 | 0 => WaitFor::Any,
        // Other process groups and larger pids don't exist.
        pid => WaitFor::Child(Pid::try_from(pid).map_err(|_| Errno::ECHILD)?),
    };

    // Check it before waiting, since a child can be reaped only once.
    let status = UserPtr::<i32>::new(status);
    if !status.is_null() {
        status.as_slice().check(Access::Write)?;
    }
    let rusage = UserSlice::<u8>::new(rusage, if rusage == 0 { 0 } else { RUSAGE_SIZE });
    rusage.check(Access::Write)?;

    let block = options & WNOHANG == 0;
    let Some((pid, exit_status)) = process_functions::wait_for_child(wait_for, block)? else {
        return Ok(0);
    };
    if !status.is_null() {
        status.write(&exit_status.wait_status())?;
    }
    copy_to_user(rusage, &[0; RUSAGE_SIZE][..rusage.len()])?;
    Ok(pid_result(pid))
}

/// Replaces the program of the running process. Returns only on failure.
fn execve(path: usize, argv: usize, envp: usize) -> Result<usize, Errno> {
    let path = syscalls::read_path(path, Errno::ENOENT)?;
    let args = ProgramArgs::from_user(argv, envp)?;
    Err(process_functions::execve(path, args))
}

/// Writes the time on `clock` to `time`.
fn clock_gettime(clock: i32, time: usize) -> Result<usize, Errno> {
    let now = match clock {
        CLOCK_REALTIME | CLOCK_REALTIME_COARSE => time::realtime(),
        // The clock is not adjusted, and the machine doesn't suspend.
        CLOCK_MONOTONIC | CLOCK_MONOTONIC_RAW | CLOCK_MONOTONIC_COARSE | CLOCK_BOOTTIME => {
            time::monotonic()
        }
        _ => return Err(Errno::EINVAL),
    };
    UserPtr::<Timespec>::new(time).write(&time::to_timespec(now))?;
    Ok(0)
}

/// Blocks for the time in `duration`. Nothing interrupts the call, so there is
/// never a remainder.
fn nanosleep(duration: usize) -> Result<usize, Errno> {
    let duration = UserPtr::<Timespec>::new(duration).read()?;
    let duration = time::from_timespec(duration).ok_or(Errno::EINVAL)?;
    timer::sleep(duration);
    Ok(0)
}

// `make test` doesn't test kidneyos-syscalls, so its `Errno` tests are here.
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn syscall_round_trip() {
        for &syscall in Syscall::ALL {
            assert_eq!(Syscall::try_from(syscall.number()), Ok(syscall));
        }
    }

    #[test]
    fn syscall_numbers() {
        assert_eq!(Syscall::try_from(0), Ok(Syscall::Read));
        assert_eq!(Syscall::try_from(60), Ok(Syscall::Exit));
        assert_eq!(Syscall::try_from(217), Ok(Syscall::Getdents64));
        assert_eq!(Syscall::try_from(318), Ok(Syscall::Getrandom));
        assert_eq!(Syscall::try_from(1000), Ok(Syscall::Spawn));
    }

    #[test]
    fn syscall_unknown_numbers() {
        for number in [4, 1002, usize::MAX] {
            assert_eq!(Syscall::try_from(number), Err(Errno::ENOSYS));
        }
        for number in 0..0x400 {
            if let Ok(syscall) = Syscall::try_from(number) {
                assert_eq!(syscall.number(), number);
            }
        }
    }

    #[test]
    fn encode_results() {
        assert_eq!(encode(Ok(0)), 0);
        assert_eq!(encode(Ok(42)), 42);
        assert_eq!(encode(Err(Errno::EFAULT)), -14);
        assert_eq!(encode(Err(Errno::ENOSYS)), -38);
        for &errno in Errno::all() {
            assert_eq!(Errno::from_result(encode(Err(errno))), Some(errno));
        }
    }

    #[test]
    fn errno_round_trip() {
        for &errno in Errno::all() {
            assert_eq!(Errno::from_i32(errno.as_i32()), Some(errno));
            assert_eq!(Errno::try_from(i32::from(errno)), Ok(errno));
            assert_eq!(Errno::from_result(errno.to_result()), Some(errno));
        }
    }

    #[test]
    fn errno_linux_values() {
        assert_eq!(Errno::ENOENT.as_i32(), 2);
        assert_eq!(Errno::EFAULT.as_i32(), 14);
        assert_eq!(Errno::ECHILD.as_i32(), 10);
        assert_eq!(Errno::ENOSYS.as_i32(), 38);
        assert_eq!(Errno::ELOOP.as_i32(), 40);
    }

    #[test]
    fn errno_unknown_values() {
        assert_eq!(Errno::from_i32(0), None);
        assert_eq!(Errno::from_i32(-2), None);
        assert_eq!(Errno::try_from(1000), Err(1000));
        assert_eq!(Errno::from_result(0), None);
        assert_eq!(Errno::from_result(2), None);
        assert_eq!(Errno::from_result(isize::MIN), None);
    }
}

kernel_test! {
    /// The buffers of `write` and `getrandom` give `ENOMEM` when no frame is
    /// free.
    fn syscall_buffers_without_memory() {
        use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};

        /// A user address. The calls fail before they use it.
        const BUFFER: usize = 0x40_0000;
        const COUNT: usize = 128 << 10;

        let allocator = crate::kernel_allocator();
        // No interrupt handler allocates while memory is full.
        let _interrupts = hold_interrupts(IntrLevel::IntrOff);
        let mut taken = [None; 64];
        let mut taken_count = 0;
        let mut frames = 1 << 20;
        while frames > 0 && taken_count < taken.len() {
            match allocator.frame_alloc(frames) {
                Ok(start) => {
                    taken[taken_count] = Some(start);
                    taken_count += 1;
                }
                Err(_) => frames /= 2,
            }
        }

        let write = crate::fs::syscalls::write(1, BUFFER, COUNT);
        let random = dispatch(&SyscallArgs {
            number: SYS_GETRANDOM,
            args: [BUFFER, COUNT, 0, 0, 0, 0],
        });

        for start in taken.into_iter().flatten() {
            // SAFETY: The frames came from `frame_alloc`, and nothing uses them.
            unsafe { allocator.frame_dealloc(start) };
        }
        assert_eq!(frames, 0, "memory is full");
        assert_eq!(write, Err(Errno::ENOMEM));
        assert_eq!(random, Err(Errno::ENOMEM));
    }
}
