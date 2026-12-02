//! Starting, replacing, ending and reaping processes.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::process::{
    self, AddressSpace, INIT_PID, NoSuchChild, Pid, Process, ProcessControlBlock, WaitFor,
};
use super::thread_control_block::{
    ProgramImage, ThreadControlBlock, ThreadElfCreateError, USER_STACK_TOP_VIRT, user_stack_vmas,
};
use super::thread_functions;
use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::{Cwd, OpenFile};
use crate::system::{root_filesystem, unwrap_system};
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

/// Loads the program in `data` into a new address space.
pub fn load_program(data: &[u8]) -> Result<ProgramImage, Errno> {
    let elf = Elf::parse_bytes(data).map_err(|_| Errno::ENOEXEC)?;
    Ok(ThreadControlBlock::load_program(&elf)?)
}

/// Starts `image` as a new process, a child of `parent`, with the working
/// directory `cwd` and the files `fds`. Returns its pid.
///
/// On failure, `cwd` and `fds` are released. Takes the root file system lock
/// then, so the caller must hold no lock.
pub fn start_user_process(
    image: ProgramImage,
    parent: Pid,
    cwd: Cwd,
    fds: FdTable<OpenFile>,
) -> Result<Pid, Errno> {
    let system = unwrap_system();
    let address_space = Arc::new(AddressSpace::new(image.page_manager));
    let pcb = ProcessControlBlock {
        cwd,
        vmas: user_stack_vmas(),
        fds,
        address_space: Some(address_space.clone()),
    };
    let mut pcb = Some(pcb);
    let added = system.process.tree.lock().add(parent, |pid| {
        Arc::new(Process::new(pid, pcb.take().expect("made once")))
    });
    let Some(pid) = added else {
        // Every pid is in use.
        let pcb = pcb.expect("not used");
        drop(address_space);
        release_unused(pcb);
        return Err(Errno::EAGAIN);
    };
    let process = system
        .process
        .tree
        .lock()
        .get(pid)
        .cloned()
        .expect("just added");

    let Some(thread) =
        ThreadControlBlock::new_user(image.entry, process.clone(), address_space, &system.process)
    else {
        // Every tid is in use: the process exits before it starts.
        finish_exit(&process, -1);
        return Err(Errno::EAGAIN);
    };
    system.threads.scheduler.lock().push(Box::new(thread));
    Ok(pid)
}

/// Releases what a process that never started would have owned.
fn release_unused(mut pcb: ProcessControlBlock) {
    pcb.take_resources().release();
}

/// Starts the program at `path` (relative to the running process's working
/// directory) as a child of the running process, which shares its files and
/// working directory with it. Returns the child's pid.
pub fn spawn(path: &str) -> Result<Pid, Errno> {
    let me = process::current();
    let cwd = me.pcb.lock().cwd.clone();
    let data = crate::fs::read_file(cwd.dir, path)?;
    let image = load_program(&data)?;
    drop(data);
    // The cwd may have changed meanwhile (not in a process with one thread,
    // which is running this).
    let fds = me.pcb.lock().fds.duplicate();
    let cwd = root_filesystem().lock().share_cwd(&cwd);
    start_user_process(image, me.pid, cwd, fds)
}

/// Replaces the program of the running process with the one at `path`. The
/// process keeps its pid, files and working directory. Returns only on
/// failure; on success, it runs the new program.
pub fn execve(path: String) -> Errno {
    let entry = match replace_image(&path) {
        Ok(entry) => entry,
        Err(errno) => return errno,
    };
    drop(path);
    // SAFETY: `entry` is the new program's entry point and
    // USER_STACK_TOP_VIRT the top of its stack VMA, in the address space that
    // `replace_image` loaded. Nothing on this stack needs to be dropped:
    // `replace_image` has returned, and `path` is dropped.
    unsafe {
        crate::arch::enter_user_mode(
            entry,
            NonNull::new(USER_STACK_TOP_VIRT as *mut u8).expect("not null"),
        )
    }
}

/// Loads the program at `path` in place of the running process's, and
/// returns its entry point.
fn replace_image(path: &str) -> Result<NonNull<u8>, Errno> {
    let system = unwrap_system();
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
        let mut running = system.threads.running_thread.lock();
        let thread = running.as_mut().expect("no running thread");
        // SAFETY: Every address space maps the kernel half (where this code
        // and its stack are) the same way. With the running thread's lock
        // held (interrupts masked), no switch sees the thread with the old
        // address space and the new one loaded.
        unsafe { space.lock().load() };
        core::mem::replace(&mut thread.address_space, space)
    };
    // Not loaded any more, so the old page tables and frames can go.
    drop(old_thread_space);
    drop(old_space);
    root_filesystem().lock().release_vmas(&old_vmas);
    Ok(image.entry)
}

/// Ends the running process with `exit_code`: closes its files, gives up
/// its memory, and leaves its exit status for its parent.
///
/// The caller must hold no lock (as at the start or the end of a system
/// call, or in a fault handler for a fault in user mode): the thread never
/// returns, so a lock that it holds would never be released.
pub fn exit_process(exit_code: i32) -> ! {
    let process = process::current();
    assert_ne!(process.pid, INIT_PID, "the kernel process exits");
    println!("Process {} exited with code {exit_code}", process.pid);
    finish_exit(&process, exit_code);
    // Nothing that this frame owns may be left when the thread dies.
    drop(process);
    thread_functions::exit_thread(exit_code);
}

/// Releases the resources of `process`, whose only thread is the running
/// one or never ran, makes it a zombie and tells its parent.
fn finish_exit(process: &Process, exit_code: i32) {
    process.take_resources().release();
    let (reaped, parent) = {
        let mut tree = unwrap_system().process.tree.lock();
        let parent = tree.parent(process.pid);
        let reaped = tree.exit(process.pid, exit_code);
        let parent = parent
            .filter(|&parent| parent != INIT_PID)
            .and_then(|parent| tree.get(parent).cloned());
        (reaped, parent)
    };
    // Freed outside the tree lock (the allocators come after it).
    drop(reaped);
    if let Some(parent) = parent {
        parent.child_exited.wake_all();
    }
}

/// Ends the running process because of something it did wrong (like a page
/// fault outside its memory), with exit code -1.
pub fn kill_process(reason: Arguments) -> ! {
    eprintln!("Process {} killed: {reason}", process::current().pid);
    exit_process(-1);
}

/// Waits for a child of the running process that `wait_for` asks for to
/// exit, reaps it, and returns its pid and exit code.
pub fn wait_for_child(wait_for: WaitFor) -> Result<(Pid, i32), Errno> {
    let me = process::current();
    let tree = &unwrap_system().process.tree;
    let mut result = Ok(None);
    me.child_exited.wait_until(|| {
        result = tree.lock().try_reap(me.pid, wait_for);
        !matches!(result, Ok(None))
    });
    match result {
        Ok(Some((pid, status, child))) => {
            // Freed outside the locks: the last reference to the child can
            // be this one.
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
    unwrap_system().process.tree.lock().parent(pid).unwrap_or(0)
}
