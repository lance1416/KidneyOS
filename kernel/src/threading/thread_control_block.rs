//! Threads.

use super::thread_functions::{ThreadFunction, run_thread};
use crate::mem::address_space::AddressSpace;
use crate::task::{Task, kernel_stack};
use crate::threading::process::{Process, ProcessState, Tid};
use alloc::sync::Arc;
use ostd::mem::{PAGE_FRAME_SIZE, USER_TOP};

pub const USER_THREAD_STACK_FRAMES: usize = 4 * 1024;
pub const USER_THREAD_STACK_SIZE: usize = USER_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
pub const USER_STACK_BOTTOM_VIRT: usize = USER_TOP - USER_THREAD_STACK_SIZE;
/// The end of the user stack, at the end of user space. The program's arguments are below it.
pub const USER_STACK_TOP_VIRT: usize = USER_STACK_BOTTOM_VIRT + USER_THREAD_STACK_SIZE;
const _: () = assert!(USER_STACK_TOP_VIRT.is_multiple_of(PAGE_FRAME_SIZE));

/// The state of a thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadStatus {
    /// It runs (it is in `ThreadState::running_thread`).
    Running,
    /// It can run, and is in the scheduler's ready queue.
    Ready,
    /// It sleeps until [`thread_wakeup`](super::thread_sleep::thread_wakeup), in
    /// the scheduler's blocked set.
    Blocked,
    /// It has exited. The next thread that runs frees it.
    Dying,
}

/// Where a thread starts.
#[derive(Clone, Copy, Debug)]
pub enum Entry {
    /// The first kernel thread, which was running before it had a TCB.
    Boot,
    /// A kernel thread, which runs a function.
    Kernel(ThreadFunction),
    /// A user thread: its entry point and initial stack pointer.
    User { ip: usize, sp: usize },
}

/// A thread.
#[derive(Debug)]
pub struct ThreadControlBlock {
    /// The kernel stack and the saved registers.
    task: Arc<Task>,
    entry: Entry,
    tid: Tid,
    /// The process the thread belongs to.
    pub process: Arc<Process>,
    status: ThreadStatus,
    /// Whether a wakeup came while the thread wasn't blocked. The next
    /// `thread_sleep` then returns at once.
    pub wake_pending: bool,
    /// The address space that the thread runs in. It stays until the thread is
    /// freed, even if the process has released it.
    address_space: Arc<AddressSpace>,
}

/// Why a thread can't be created.
#[derive(Debug, PartialEq, Eq)]
pub enum ThreadCreateError {
    /// Every tid is in use.
    NoTid,
    /// There is no memory for the kernel stack.
    OutOfMemory,
}

impl From<kernel_stack::OutOfMemory> for ThreadCreateError {
    fn from(_: kernel_stack::OutOfMemory) -> Self {
        Self::OutOfMemory
    }
}

impl ThreadControlBlock {
    /// Creates a thread of `process` that starts at `entry`: a user thread, or a
    /// kernel thread if `process` is the kernel process.
    pub fn new(
        entry: Entry,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let tid = state.allocate_tid().ok_or(ThreadCreateError::NoTid)?;
        let task = Task::new(run_thread).inspect_err(|_| state.release_tid(tid))?;
        Ok(Self {
            task,
            entry,
            tid,
            process,
            status: ThreadStatus::Ready,
            wake_pending: false,
            address_space,
        })
    }

    /// Creates the first kernel thread from the running code. Call it once.
    pub fn new_boot_thread(
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Self {
        Self {
            task: Task::current(),
            entry: Entry::Boot,
            tid: state.allocate_tid().expect("the first tid"),
            process,
            status: ThreadStatus::Running,
            wake_pending: false,
            address_space,
        }
    }

    pub fn task(&self) -> &Arc<Task> {
        &self.task
    }

    pub fn entry(&self) -> Entry {
        self.entry
    }

    pub fn tid(&self) -> Tid {
        self.tid
    }

    pub fn status(&self) -> ThreadStatus {
        self.status
    }

    /// Makes a ready thread the running one.
    pub(super) fn start_running(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Ready,
            "only a ready thread can run"
        );
        self.status = ThreadStatus::Running;
    }

    /// Stops the running thread, which becomes `Ready`, `Blocked` or `Dying`.
    pub(super) fn stop_running(&mut self, status: ThreadStatus) {
        assert_eq!(
            self.status,
            ThreadStatus::Running,
            "the thread isn't running"
        );
        assert_ne!(status, ThreadStatus::Running, "the thread must stop");
        self.status = status;
    }

    /// Makes a blocked thread ready.
    pub(super) fn unblock(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Blocked,
            "the thread isn't blocked"
        );
        self.status = ThreadStatus::Ready;
    }

    pub fn address_space(&self) -> &Arc<AddressSpace> {
        &self.address_space
    }

    /// Replaces the address space, and returns the old one.
    pub(super) fn replace_address_space(&mut self, space: Arc<AddressSpace>) -> Arc<AddressSpace> {
        core::mem::replace(&mut self.address_space, space)
    }

    /// A thread without a stack, for the scheduler tests. It can't run.
    #[cfg(test)]
    pub fn new_for_test(tid: Tid, status: ThreadStatus) -> Self {
        Self {
            task: Task::new_for_test(),
            entry: Entry::Boot,
            tid,
            process: Arc::new(Process::new_for_test()),
            status,
            wake_pending: false,
            address_space: Arc::new(AddressSpace::new().expect("memory")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ThreadControlBlock, ThreadStatus};

    #[test]
    fn a_thread_runs_after_it_was_ready() {
        let mut thread = ThreadControlBlock::new_for_test(1, ThreadStatus::Ready);
        thread.start_running();
        thread.stop_running(ThreadStatus::Blocked);
        thread.unblock();
        assert_eq!(thread.status(), ThreadStatus::Ready);
    }

    #[test]
    #[should_panic = "only a ready thread can run"]
    fn a_dying_thread_never_runs_again() {
        ThreadControlBlock::new_for_test(1, ThreadStatus::Dying).start_running();
    }

    #[test]
    #[should_panic = "the thread isn't blocked"]
    fn only_a_blocked_thread_is_unblocked() {
        ThreadControlBlock::new_for_test(1, ThreadStatus::Dying).unblock();
    }
}
