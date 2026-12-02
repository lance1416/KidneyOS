// https://docs.google.com/document/d/1qMMU73HW541wME00Ngl79ou-kQ23zzTlGXJYo9FNh5M

//! The system call dispatcher.

use crate::fs::syscalls::{
    self, chdir, close, dup, dup2, fstat, ftruncate, getcwd, getdents, link, lseek, mkdir, mmap,
    mount, open, pipe, read, rename, rmdir, symlink, sync, unlink, unmount, write,
};
use crate::mem::user::{UserPtr, UserSlice, copy_to_user};
use crate::threading::process::{self, Pid, WaitFor};
use crate::threading::process_functions;
use crate::threading::scheduling::scheduler_yield_and_continue;
use crate::user_program::random::getrandom;
use crate::user_program::time::{get_rtc, get_tsc};
use alloc::vec;
pub use kidneyos_syscalls::defs::*;

/// Set `KIDNEYOS_TRACE_SYSCALLS` (to anything but the empty string) when the
/// kernel is built, as in `make KIDNEYOS_TRACE_SYSCALLS=1 run`, to print each
/// system call and its result.
const TRACE: bool = match option_env!("KIDNEYOS_TRACE_SYSCALLS") {
    Some(value) => !value.is_empty(),
    None => false,
};

/// The most random bytes that one getrandom call gives.
const MAX_RANDOM: usize = 128 << 10;

/// A system call's number and arguments, as user mode passed them in
/// registers (see [`crate::arch::x86_64::idt`]).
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

        // Only the tests need these yet.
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
    Exit = SYS_EXIT,
    /// Not implemented yet.
    Fork = SYS_FORK,
    Read = SYS_READ,
    Write = SYS_WRITE,
    Open = SYS_OPEN,
    Close = SYS_CLOSE,
    Waitpid = SYS_WAITPID,
    Link = SYS_LINK,
    Unlink = SYS_UNLINK,
    Execve = SYS_EXECVE,
    Chdir = SYS_CHDIR,
    Getpid = SYS_GETPID,
    Mount = SYS_MOUNT,
    Unmount = SYS_UNMOUNT,
    Sync = SYS_SYNC,
    Rename = SYS_RENAME,
    Mkdir = SYS_MKDIR,
    Rmdir = SYS_RMDIR,
    Dup = SYS_DUP,
    Pipe = SYS_PIPE,
    Dup2 = SYS_DUP2,
    Getppid = SYS_GETPPID,
    Symlink = SYS_SYMLINK,
    Mmap = SYS_MMAP,
    Ftruncate = SYS_FTRUNCATE,
    Fstat = SYS_FSTAT,
    Lseek = SYS_LSEEK,
    Getdents = SYS_GETDENTS,
    /// Not implemented yet.
    Nanosleep = SYS_NANOSLEEP,
    SchedYield = SYS_SCHED_YIELD,
    Getcwd = SYS_GETCWD,
    ClockGettime = SYS_CLOCK_GETTIME,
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
            // A value above isize::MAX would read as an error in user mode.
            // The handlers return counts, offsets, fds, pids and user
            // addresses, which are all smaller.
            debug_assert!(value <= isize::MAX as usize);
            value.cast_signed()
        }
        Err(errno) => errno.to_result(),
    }
}

/// This function is responsible for processing syscalls made by user programs.
/// Its return value is the syscall return value, whose meaning depends on the syscall.
/// It might not actually return sometimes, such as when the syscall is exit.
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

/// Runs the system call `call`.
pub fn dispatch(call: &SyscallArgs) -> Result<usize, Errno> {
    let [arg0, arg1, arg2, arg3, arg4, arg5] = call.args;
    match Syscall::try_from(call.number)? {
        Syscall::Exit => process_functions::exit_process(arg_i32(arg0)),
        Syscall::Open => open(arg0, arg1),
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
        Syscall::Getdents => getdents(arg0, arg1, arg2),
        Syscall::Link => link(arg0, arg1),
        Syscall::Symlink => symlink(arg0, arg1),
        Syscall::Rename => rename(arg0, arg1),
        Syscall::Ftruncate => ftruncate(arg0, arg1 as u64),
        Syscall::Unmount => unmount(arg0),
        Syscall::Mount => mount(arg0, arg1, arg2),
        Syscall::Sync => sync(),
        Syscall::Waitpid => waitpid(arg_i32(arg0), arg1),
        Syscall::Spawn => {
            let path = syscalls::read_path(arg0, Errno::ENOENT)?;
            Ok(pid_result(process_functions::spawn(&path)?))
        }
        Syscall::Dup => dup(arg0),
        Syscall::Pipe => pipe(arg0),
        Syscall::Dup2 => dup2(arg0, arg1),
        Syscall::Execve => execve(arg0),
        Syscall::FramesInUse => {
            let frames = crate::kernel_allocator().frames_in_use();
            // In the log, for the leak tests that compare the counts.
            kidneyos_shared::println!("Process {} frames in use: {frames}", process::current().pid);
            Ok(frames)
        }
        Syscall::Getpid => Ok(pid_result(process::current().pid)),
        Syscall::Getppid => Ok(pid_result(process_functions::parent_pid())),
        Syscall::SchedYield => {
            scheduler_yield_and_continue();
            Ok(0)
        }
        Syscall::ClockGettime => clock_gettime(arg0, arg1),
        Syscall::Getrandom => {
            // No flags are implemented yet.
            let buf = UserSlice::<u8>::new(arg0, arg1).truncate(MAX_RANDOM);
            let mut data = vec![0; buf.len()];
            let n = getrandom(&mut data);
            // The whole (truncated) buffer must be mapped and present, not only the
            // part that the call fills: a large count into a short buffer gives
            // EFAULT, where Linux gives a short result. This holds until user copies
            // fault pages in (wave 3).
            copy_to_user(buf, &data[..n])?;
            Ok(n)
        }
        Syscall::Mmap => mmap(
            arg0,
            arg1,
            arg_i32(arg2),
            arg_i32(arg3),
            arg_i32(arg4),
            arg_i64(arg5),
        ),
        Syscall::Fork | Syscall::Nanosleep => Err(Errno::ENOSYS),
    }
}

/// A pid as a system call result.
fn pid_result(pid: Pid) -> usize {
    usize::from(pid)
}

/// Waits for the child `pid` of the running process (any child, if it is
/// -1 or 0) to exit, writes its status to `status` (if it isn't null) and
/// returns its pid. Gives ECHILD if there is no such child.
fn waitpid(pid: i32, status: usize) -> Result<usize, Errno> {
    let wait_for = match pid {
        // 0 is any child in the caller's process group, and every process
        // is in one group.
        -1 | 0 => WaitFor::Any,
        // There is no process with a pid that doesn't fit, and process
        // groups aren't supported.
        pid => WaitFor::Child(Pid::try_from(pid).map_err(|_| Errno::ECHILD)?),
    };

    // The status is optional. Check it before waiting, as a child can only
    // be reaped once.
    let status = UserPtr::<i32>::new(status);
    if !status.is_null() {
        status.as_slice().check(crate::mem::user::Access::Write)?;
    }

    let (pid, exit_code) = process_functions::wait_for_child(wait_for)?;
    if !status.is_null() {
        status.write(&((exit_code & 0xff) << 8))?;
    }
    Ok(pid_result(pid))
}

/// Replaces the running process's program with the one at `path`. Returns
/// only on failure.
fn execve(path: usize) -> Result<usize, Errno> {
    let path = syscalls::read_path(path, Errno::ENOENT)?;
    Err(process_functions::execve(path))
}

/// Writes the time on `clock` to `time`.
fn clock_gettime(clock: usize, time: usize) -> Result<usize, Errno> {
    let timespec = match clock {
        CLOCK_REALTIME => get_rtc(),
        CLOCK_MONOTONIC => get_tsc(),
        _ => return Err(Errno::EINVAL), // Only supporting realtime and monotonic for now
    };
    UserPtr::<Timespec>::new(time).write(&timespec)?;
    Ok(0)
}

// The Errno tests are here, not in kidneyos-syscalls, because `make test`
// leaves that crate out (it is built for user programs).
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
        assert_eq!(Syscall::try_from(0x1), Ok(Syscall::Exit));
        assert_eq!(Syscall::try_from(0x2A), Ok(Syscall::Pipe));
        assert_eq!(Syscall::try_from(0x8c), Ok(Syscall::Lseek));
        assert_eq!(Syscall::try_from(0x5a), Ok(Syscall::Mmap));
        assert_eq!(Syscall::try_from(0x163), Ok(Syscall::Getrandom));
        assert_eq!(Syscall::try_from(0x200), Ok(Syscall::Spawn));
        assert_eq!(Syscall::try_from(0x201), Ok(Syscall::FramesInUse));
    }

    #[test]
    fn syscall_unknown_numbers() {
        for number in [0, 0x8, 0x202, usize::MAX] {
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
    fn errno_all_is_complete() {
        for value in -1000..1000 {
            if let Some(errno) = Errno::from_i32(value) {
                assert_eq!(errno.as_i32(), value);
                assert!(
                    Errno::all().contains(&errno),
                    "{errno:?} is missing from all()"
                );
            }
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
