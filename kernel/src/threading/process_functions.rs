//! Starting, replacing, ending and reaping processes.

use super::process::{
    self, AddressSpace, INIT_PID, NoSuchChild, Pid, Process, ProcessControlBlock, WaitFor,
};
use super::thread_control_block::{
    ProgramImage, ThreadControlBlock, ThreadCreateError, ThreadElfCreateError, USER_STACK_TOP_VIRT,
    user_stack_vmas,
};
use super::thread_functions;
use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::{Cwd, OpenFile};
use crate::system::{processes, root_filesystem, threads};
use crate::user_program::elf::Elf;
use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use core::fmt::Arguments;
use core::ptr::NonNull;
use kidneyos_shared::{eprintln, println};
use kidneyos_syscalls::defs::Errno;

impl From<ThreadElfCreateError> for Errno {
    fn from(error: ThreadElfCreateError) -> Self {
        match error {
            ThreadElfCreateError::OutOfMemory => Self::ENOMEM,
            _ => Self::ENOEXEC,
        }
    }
}

impl From<ThreadCreateError> for Errno {
    fn from(error: ThreadCreateError) -> Self {
        match error {
            ThreadCreateError::NoTid => Self::EAGAIN,
            ThreadCreateError::OutOfMemory => Self::ENOMEM,
        }
    }
}

/// Loads the program in `data` into a new address space.
pub fn load_program(data: &[u8]) -> Result<ProgramImage, Errno> {
    let elf = Elf::parse_bytes(data).map_err(|_| Errno::ENOEXEC)?;
    Ok(ThreadControlBlock::load_program(&elf)?)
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
    let address_space = Arc::new(AddressSpace::new(image.page_manager));
    let pcb = ProcessControlBlock {
        cwd,
        vmas: user_stack_vmas(),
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
        process.clone(),
        address_space,
        processes(),
    ) {
        Ok(thread) => thread,
        Err(error) => {
            // The process exits before it starts.
            finish_exit(&process, -1);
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

/// Starts the program at `path` as a child of the running process, with the same
/// files and working directory. Returns the child's pid.
pub fn spawn(path: &str) -> Result<Pid, Errno> {
    let me = process::current();
    let cwd = me.pcb.lock().cwd.clone();
    let data = crate::fs::read_file(cwd.dir, path)?;
    let image = load_program(&data)?;
    drop(data);
    // `cwd` is still current: the process's only thread runs this.
    let fds = me.pcb.lock().fds.duplicate();
    let cwd = root_filesystem().lock().share_cwd(&cwd);
    start_user_process(image, me.pid, cwd, fds)
}

/// Replaces the program of the running process with the one at `path`. The
/// process keeps its pid, files and working directory. Returns only on failure.
pub fn execve(path: String) -> Errno {
    let entry = match replace_image(&path) {
        Ok(entry) => entry,
        Err(errno) => return errno,
    };
    drop(path);
    // SAFETY: `replace_image` loaded the address space, where `entry` is the
    // program's entry point and USER_STACK_TOP_VIRT the top of its stack VMA.
    // Nothing on this stack needs to be dropped.
    unsafe {
        crate::arch::enter_user_mode(
            entry,
            NonNull::new(USER_STACK_TOP_VIRT as *mut u8).expect("not null"),
        )
    }
}

/// Replaces the image of the running process with the program at `path`, and
/// returns its entry point.
fn replace_image(path: &str) -> Result<NonNull<u8>, Errno> {
    let me = process::current();
    let cwd = me.pcb.lock().cwd.dir;
    let data = crate::fs::read_file(cwd, path)?;
    let image = load_program(&data)?;
    drop(data);

    let space = Arc::new(AddressSpace::new(image.page_manager));
    let (old_vmas, old_space) = {
        let mut pcb = me.pcb.lock();
        let old_vmas = core::mem::replace(&mut pcb.vmas, user_stack_vmas());
        (old_vmas, pcb.address_space.replace(space.clone()))
    };
    let old_thread_space = {
        let mut running = threads().running_thread.lock();
        let thread = running.as_mut().expect("no running thread");
        // SAFETY: Every address space maps the kernel half the same way. The
        // lock masks interrupts, so no switch comes before the thread has the
        // new address space.
        unsafe { space.lock().load() };
        core::mem::replace(&mut thread.address_space, space)
    };
    // The old address space isn't loaded any more.
    drop(old_thread_space);
    drop(old_space);
    root_filesystem().lock().release_vmas(&old_vmas);
    Ok(image.entry)
}

/// Ends the running process with `exit_code`: releases its resources, and
/// leaves its exit status for its parent.
///
/// The caller must hold no lock, since the thread never returns.
pub fn exit_process(exit_code: i32) -> ! {
    let process = process::current();
    assert_ne!(process.pid, INIT_PID, "the kernel process exits");
    println!("Process {} exited with code {exit_code}", process.pid);
    finish_exit(&process, exit_code);
    // The thread never returns to drop it.
    drop(process);
    thread_functions::exit_thread(exit_code);
}

/// Releases the resources of `process`, makes it a zombie and wakes its parent.
/// Its only thread must be the running one, or must never have run.
fn finish_exit(process: &Process, exit_code: i32) {
    process.take_resources().release();
    let (reaped, parent) = {
        let mut tree = processes().tree.lock();
        let parent = tree.parent(process.pid);
        let reaped = tree.exit(process.pid, exit_code);
        let parent = parent
            .filter(|&parent| parent != INIT_PID)
            .and_then(|parent| tree.get(parent).cloned());
        (reaped, parent)
    };
    // Freed without the tree lock.
    drop(reaped);
    if let Some(parent) = parent {
        parent.child_exited.wake_all();
    }
}

/// Ends the running process with exit code -1, because of an error that it made.
pub fn kill_process(reason: Arguments) -> ! {
    eprintln!("Process {} killed: {reason}", process::current().pid);
    exit_process(-1);
}

/// Waits until a child that `wait_for` selects exits, reaps it, and returns its
/// pid and exit code.
pub fn wait_for_child(wait_for: WaitFor) -> Result<(Pid, i32), Errno> {
    let me = process::current();
    let tree = &processes().tree;
    let mut result = Ok(None);
    me.child_exited.wait_until(|| {
        result = tree.lock().try_reap(me.pid, wait_for);
        !matches!(result, Ok(None))
    });
    match result {
        Ok(Some((pid, status, child))) => {
            // Freed without the locks.
            drop(child);
            Ok((pid, status))
        }
        Ok(None) => unreachable!("waits until there is a result"),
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
