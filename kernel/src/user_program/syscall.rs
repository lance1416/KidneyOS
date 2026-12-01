// https://docs.google.com/document/d/1qMMU73HW541wME00Ngl79ou-kQ23zzTlGXJYo9FNh5M

use crate::fs::read_file;
use crate::fs::syscalls::{
    chdir, close, dup, dup2, fstat, ftruncate, getcwd, getdents, link, lseek, mkdir, mmap, mount,
    open, pipe, read, rename, rmdir, symlink, sync, unlink, unmount, write,
};
use crate::mem::util::{
    CStrError, get_cstr_from_user_space, get_mut_from_user_space, get_mut_slice_from_user_space,
};
use crate::system::{running_thread_pid, running_thread_ppid, running_thread_tid, unwrap_system};
use crate::threading::process::Pid;
use crate::threading::process_functions;
use crate::threading::scheduling::{scheduler_yield_and_continue, scheduler_yield_and_die};
use crate::threading::thread_control_block::{ThreadControlBlock, ThreadElfCreateError};
use crate::threading::thread_sleep::{take_wakeup, thread_sleep};
use crate::user_program::elf::Elf;
use crate::user_program::random::getrandom;
use crate::user_program::time::{get_rtc, get_tsc};
use alloc::boxed::Box;
use kidneyos_shared::println;
pub use kidneyos_syscalls::defs::*;

/// A system call's number and arguments, as user mode passed them in
/// registers (see [`crate::arch::x86_64::idt`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyscallArgs {
    pub number: usize,
    /// rdi, rsi, rdx, r10, r8 and r9.
    pub args: [usize; 6],
}

/// Converts a signed 64-bit argument back from its register.
fn arg_i64(arg: usize) -> i64 {
    i64::try_from(arg.cast_signed()).expect("i64 is as wide as isize")
}

/// Converts an int argument (passed sign-extended) back from its register.
// Intentional: an int is passed sign-extended, so truncating gets it back.
#[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
fn arg_i32(arg: usize) -> i32 {
    arg as i32
}

/// This function is responsible for processing syscalls made by user programs.
/// Its return value is the syscall return value, whose meaning depends on the syscall.
/// It might not actually return sometimes, such as when the syscall is exit.
pub fn handler(call: &SyscallArgs) -> isize {
    let syscall_number = call.number;
    let [arg0, arg1, arg2, arg3, arg4, arg5] = call.args;
    println!("syscall number {syscall_number:#X} with arguments: {arg0:#X} {arg1:#X} {arg2:#X}");
    // TODO: Start implementing this by branching on syscall_number.
    // Add todo!()'s for any syscalls that aren't implemented.
    // Return an error if an invalid syscall number is provided.
    // Translate between syscall names and numbers: https://x86.syscall.sh/
    match syscall_number {
        SYS_EXIT => {
            // The exit status is an int in C, which the stubs pass
            // sign-extended, so truncating the register gets it back.
            #[allow(clippy::cast_possible_truncation, clippy::cast_possible_wrap)]
            process_functions::exit_process(arg0 as i32);
        }
        SYS_OPEN => open(arg0 as _, arg1),
        SYS_READ => read(arg0, arg1 as _, arg2 as _),
        SYS_WRITE => write(arg0, arg1 as _, arg2 as _),
        SYS_LSEEK => lseek(arg0, arg_i64(arg1), arg2),
        SYS_CLOSE => close(arg0),
        SYS_CHDIR => chdir(arg0 as _),
        SYS_GETCWD => getcwd(arg0 as _, arg1 as _),
        SYS_MKDIR => mkdir(arg0 as _),
        SYS_RMDIR => rmdir(arg0 as _),
        SYS_FSTAT => fstat(arg0 as _, arg1 as _),
        SYS_UNLINK => unlink(arg0 as _),
        SYS_GETDENTS => getdents(arg0, arg1 as _, arg2 as _),
        SYS_LINK => link(arg0 as _, arg1 as _),
        SYS_SYMLINK => symlink(arg0 as _, arg1 as _),
        SYS_RENAME => rename(arg0 as _, arg1 as _),
        SYS_FTRUNCATE => ftruncate(arg0, arg1 as u64),
        SYS_UNMOUNT => unmount(arg0 as _),
        SYS_MOUNT => mount(arg0 as _, arg1 as _, arg2 as _),
        SYS_SYNC => sync(),
        SYS_WAITPID => {
            // There is no process with a pid that doesn't fit, and a process
            // isn't its own child.
            let Ok(wait_pid) = Pid::try_from(arg0) else {
                return Errno::ECHILD.to_result();
            };
            if wait_pid == running_thread_pid() {
                return Errno::ECHILD.to_result();
            }

            // The status is optional.
            let status_ptr = if arg1 == 0 {
                None
            } else {
                match unsafe { get_mut_from_user_space(arg1 as *mut i32) } {
                    Some(ptr) => Some(ptr),
                    None => return -EFAULT,
                }
            };

            let system = unwrap_system();
            let pcb_ref = match system.process.table.get(wait_pid) {
                Some(pcb) => pcb,
                None => return Errno::ECHILD.to_result(),
            };
            let mut parent_pcb = pcb_ref.lock();

            // Someone else is waiting for it already.
            if parent_pcb.waiting_thread.is_some() {
                return Errno::ECHILD.to_result();
            }

            parent_pcb.waiting_thread = Some(running_thread_tid());
            drop(parent_pcb);

            while pcb_ref.lock().exit_code.is_none() {
                thread_sleep();
            }

            // `exit_process` wakes us while holding the lock it sets the exit
            // code under, so it has by now. If we saw the exit code without
            // sleeping, a later sleep mustn't end because of that wakeup.
            take_wakeup();

            let parent_pcb = pcb_ref.lock();
            let exit_code = parent_pcb
                .exit_code
                .expect("loop only exits once exit_code is set");
            if let Some(status_ptr) = status_ptr {
                *status_ptr = (exit_code & 0xff) << 8;
            }

            let parent_pid = parent_pcb.pid;
            system.process.table.remove(parent_pid);

            isize::try_from(parent_pid).expect("Pid fits in isize")
        }
        SYS_DUP => dup(arg0.cast_signed()),
        SYS_PIPE => pipe(arg0 as _),
        SYS_DUP2 => dup2(arg0.cast_signed(), arg1.cast_signed()),
        SYS_EXECVE => {
            let cstr = match unsafe { get_cstr_from_user_space(arg0 as *const u8) } {
                Ok(cstr) => cstr,
                Err(CStrError::Fault) => return -EFAULT,
                Err(CStrError::BadUtf8) => return -ENOENT, // ?
            };

            let Ok(data) = read_file(cstr) else {
                return -EIO;
            };

            let system = unwrap_system();

            let elf = Elf::parse_bytes(&data).ok();

            let Some(elf) = elf else { return -ENOEXEC };

            let control = match ThreadControlBlock::new_from_elf(elf, &system.process) {
                Ok(control) => control,
                Err(ThreadElfCreateError::OutOfMemory) => return -ENOMEM,
                Err(_) => return -ENOEXEC,
            };

            system.threads.scheduler.lock().push(Box::new(control));

            scheduler_yield_and_die();
        }
        SYS_GETPID => isize::try_from(running_thread_pid()).expect("Pid fits in isize"),
        SYS_GETPPID => isize::try_from(running_thread_ppid()).expect("Pid fits in isize"),
        SYS_SCHED_YIELD => {
            scheduler_yield_and_continue();
            0
        }
        SYS_CLOCK_GETTIME => {
            let timespec = match arg0 {
                CLOCK_REALTIME => get_rtc(),
                CLOCK_MONOTONIC => get_tsc(),
                _ => return -EINVAL, // Only supporting realtime and monotonic for now
            };

            let Some(timespec_ptr) =
                (unsafe { get_mut_from_user_space(arg1 as *mut kidneyos_syscalls::Timespec) })
            else {
                return -EFAULT;
            };

            *timespec_ptr = timespec;
            0
        }
        SYS_GETRANDOM => {
            let Some(buffer) = (unsafe { get_mut_slice_from_user_space(arg0 as *mut u8, arg1) })
            else {
                return -EFAULT;
            };

            getrandom(buffer, arg2)
        }
        SYS_MMAP => mmap(
            arg0,
            arg1,
            arg_i32(arg2),
            arg_i32(arg3),
            arg_i32(arg4),
            arg_i64(arg5),
        ),
        // Including fork and nanosleep, which aren't implemented yet.
        _ => -ENOSYS,
    }
}

#[cfg(test)]
mod tests {
    use super::Errno;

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
