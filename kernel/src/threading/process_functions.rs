//! Starting, replacing, ending and reaping processes.

use super::process::{
    self, ExitStatus, INIT_PID, NoSuchChild, Pid, Process, ProcessControlBlock, Signal, WaitFor,
};
use super::thread_control_block::{ThreadControlBlock, ThreadCreateError};
use super::thread_functions;
use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::{Cwd, OpenFile};
use crate::fs::put_file;
use crate::system::{processes, root_filesystem, threads};
use crate::user_program::args::ProgramArgs;
use crate::user_program::elf::Elf;
use crate::user_program::loader::{self, ProgramImage};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Arguments;
use core::ptr::NonNull;
use kidneyos_shared::{eprintln, println};
use kidneyos_syscalls::defs::Errno;

impl From<ThreadCreateError> for Errno {
    fn from(error: ThreadCreateError) -> Self {
        match error {
            ThreadCreateError::NoTid => Self::EAGAIN,
            ThreadCreateError::OutOfMemory => Self::ENOMEM,
        }
    }
}

/// Loads the program in `data`, the contents of the file `path`, into a new
/// address space, with `args` on its stack.
pub fn load_program(data: &[u8], path: &str, args: &ProgramArgs) -> Result<ProgramImage, Errno> {
    let elf = Elf::parse_bytes(data).map_err(|_| Errno::ENOEXEC)?;
    Ok(loader::load_program(&elf, path, args)?)
}

/// Starts `image` as a new process, a child of `parent`, with the working
/// directory `cwd` and the files `fds`. Returns its pid.
///
/// On failure, `cwd` and `fds` are released. That takes the root file system
/// lock, so the caller must hold no lock.
pub fn start_user_process(
    image: ProgramImage,
    parent: Pid,
    cwd: Cwd,
    fds: FdTable<OpenFile>,
) -> Result<Pid, Errno> {
    let address_space = Arc::new(image.space);
    let pcb = ProcessControlBlock {
        cwd,
        fds,
        address_space: Some(address_space.clone()),
    };
    let mut pcb = Some(pcb);
    let added = processes().tree.lock().add(parent, |pid| {
        Arc::new(Process::new(pid, pcb.take().expect("made once")))
    });
    let Some(pid) = added else {
        // Every pid is in use.
        let pcb = pcb.expect("not used");
        drop(address_space);
        release_unused(pcb);
        return Err(Errno::EAGAIN);
    };
    let process = processes()
        .tree
        .lock()
        .get(pid)
        .cloned()
        .expect("just added");

    let thread = match ThreadControlBlock::new_user(
        image.entry,
        image.stack_pointer,
        process.clone(),
        address_space,
        processes(),
    ) {
        Ok(thread) => thread,
        Err(error) => {
            // The process never ran, so its parent must not see it.
            let cancelled = processes().tree.lock().cancel(pid);
            process.take_resources().release();
            // Freed without the tree lock.
            drop(cancelled);
            return Err(error.into());
        }
    };
    threads().scheduler.lock().push(Box::new(thread));
    Ok(pid)
}

/// Releases the resources of a process that was never created.
fn release_unused(mut pcb: ProcessControlBlock) {
    pcb.take_resources().release();
}

/// Starts the program at `path` with `args` as a child of the running process,
/// with the same working directory, and the same files but those with
/// `O_CLOEXEC`. Returns the child's pid.
pub fn spawn(path: &str, args: &ProgramArgs) -> Result<Pid, Errno> {
    let me = process::current();
    let cwd = me.pcb.lock().cwd.clone();
    let data = crate::fs::read_file(cwd.dir, path)?;
    let image = load_program(&data, path, args)?;
    drop(data);
    // `cwd` is still current: the process's only thread runs this.
    let fds = me.pcb.lock().fds.inherit();
    let cwd = root_filesystem().lock().share_cwd(&cwd);
    start_user_process(image, me.pid, cwd, fds)
}

/// Replaces the program of the running process with the one at `path`, which
/// gets `args`. The process keeps its pid, its working directory, and its files
/// but those with `O_CLOEXEC`. Returns only on failure.
pub fn execve(path: String, args: ProgramArgs) -> Errno {
    let (entry, stack_pointer) = match replace_image(&path, &args) {
        Ok(start) => start,
        Err(errno) => return errno,
    };
    drop(path);
    drop(args);
    // SAFETY: SSE is enabled. The registers hold only the state of the old
    // program.
    unsafe { crate::arch::FpuState::new().load() };
    // SAFETY: `replace_image` loaded the address space, where `entry` is the
    // program's entry point and `stack_pointer` is in its stack VMA. Nothing on
    // this stack needs to be dropped.
    unsafe { crate::arch::enter_user_mode(entry, stack_pointer) }
}

/// Replaces the image of the running process with the program at `path`, and
/// returns its entry point and initial stack pointer.
fn replace_image(path: &str, args: &ProgramArgs) -> Result<(NonNull<u8>, NonNull<u8>), Errno> {
    let me = process::current();
    let cwd = me.pcb.lock().cwd.dir;
    let data = crate::fs::read_file(cwd, path)?;
    let image = load_program(&data, path, args)?;
    drop(data);

    let space = Arc::new(image.space);
    // The process and its thread change to the new address space together.
    let old_space = {
        let mut pcb = me.pcb.lock();
        let mut running = threads().running_thread.lock();
        let thread = running.as_mut().expect("no running thread");
        // The lock masks interrupts, so no switch comes before the thread has
        // the new address space.
        space.load();
        let _ = thread.replace_address_space(space.clone());
        pcb.address_space.replace(space)
    };
    if let Some(old_space) = old_space {
        // It isn't loaded any more.
        let mut root = root_filesystem().lock();
        old_space.unmap_all(|refs| root.update_file_refs(refs));
    }
    let closed = me.pcb.lock().fds.take_close_on_exec();
    for file in closed {
        // The new program has started, so there is no one to give an error to.
        let _ = put_file(file);
    }
    Ok((image.entry, image.stack_pointer))
}

/// Ends the running process, which called `exit` with `exit_code`.
///
/// The caller must hold no lock, since the thread never returns.
pub fn exit_process(exit_code: i32) -> ! {
    println!(
        "Process {} exited with code {exit_code}",
        process::current().pid
    );
    end_process(ExitStatus::Exited(exit_code));
}

/// Ends the running process: releases its resources, and leaves `status` for
/// its parent.
fn end_process(status: ExitStatus) -> ! {
    let process = process::current();
    assert_ne!(process.pid, INIT_PID, "the kernel process exits");
    finish_exit(&process, status);
    // The thread never returns to drop it.
    drop(process);
    thread_functions::exit_thread();
}

/// Releases the resources of `process`, makes it a zombie and wakes its parent.
/// Its only thread must be the running one.
fn finish_exit(process: &Process, status: ExitStatus) {
    process.take_resources().release();
    let (reaped, parent) = {
        let mut tree = processes().tree.lock();
        let parent = tree.parent(process.pid);
        let reaped = tree.exit(process.pid, status);
        let parent = parent.and_then(|parent| tree.get(parent).cloned());
        (reaped, parent)
    };
    // Freed without the tree lock.
    drop(reaped);
    if let Some(parent) = parent {
        parent.child_exited.wake_all();
    }
}

/// Ends the running process because of an error that it made. Its parent sees
/// that `signal` killed it.
pub fn kill_process(signal: Signal, reason: Arguments) -> ! {
    eprintln!("Process {} killed: {reason}", process::current().pid);
    end_process(ExitStatus::Killed(signal));
}

/// Reaps a child that `wait_for` selects, and returns its pid and exit status.
/// If none has exited yet, waits for one if `block`, else returns `None`.
pub fn wait_for_child(wait_for: WaitFor, block: bool) -> Result<Option<(Pid, ExitStatus)>, Errno> {
    let me = process::current();
    let tree = &processes().tree;
    let mut result = Ok(None);
    me.child_exited.wait_until(|| {
        result = tree.lock().try_reap(me.pid, wait_for);
        !block || !matches!(result, Ok(None))
    });
    match result {
        Ok(Some((pid, status, child))) => {
            // Freed without the locks.
            drop(child);
            Ok(Some((pid, status)))
        }
        Ok(None) => Ok(None),
        Err(NoSuchChild) => Err(Errno::ECHILD),
    }
}

/// The parent of the running process (0 for the kernel process).
pub fn parent_pid() -> Pid {
    let pid = process::current().pid;
    processes().tree.lock().parent(pid).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_without_memory_for_its_stack_fails_with_enomem() {
        assert_eq!(Errno::from(ThreadCreateError::OutOfMemory), Errno::ENOMEM);
        assert_eq!(Errno::from(ThreadCreateError::NoTid), Errno::EAGAIN);
    }
}
