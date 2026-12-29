//! Threads.

use super::kernel_stack::{self, KernelStack};
use super::thread_functions::ThreadFunction;
use crate::arch::{FpuState, PrepareThreadContext, SwitchThreadsContext};
use crate::mem::address_space::AddressSpace;
use crate::threading::process::{Process, ProcessState, Tid};
use alloc::sync::Arc;
use core::{
    mem::{offset_of, size_of},
    ptr::NonNull,
};
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

pub const USER_THREAD_STACK_FRAMES: usize = 4 * 1024;
pub const USER_THREAD_STACK_SIZE: usize = USER_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
/// The user stack ends one page below the non-canonical hole.
pub const USER_STACK_BOTTOM_VIRT: usize = 0x7FFF_FFFF_F000 - USER_THREAD_STACK_SIZE;
/// The end of the user stack. The program's arguments are below it.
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
    User { ip: NonNull<u8>, sp: NonNull<u8> },
}

/// A thread.
#[derive(Debug)]
pub struct ThreadControlBlock {
    /// The stack pointer, while the thread isn't running.
    kernel_stack_pointer: NonNull<u8>,
    /// The kernel stack. The first kernel thread has none: it runs on the boot
    /// stack.
    kernel_stack: Option<KernelStack>,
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
    /// The floating-point and SIMD registers, while the thread isn't running.
    pub fpu: FpuState,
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
    /// Creates a user thread of `process` that starts at `entry`, with the
    /// stack pointer `stack_pointer`.
    pub fn new_user(
        entry: NonNull<u8>,
        stack_pointer: NonNull<u8>,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let entry = Entry::User {
            ip: entry,
            sp: stack_pointer,
        };
        let mut new_thread = Self::new(entry, process, address_space, state)?;

        new_thread.push_to_stack(SwitchThreadsContext::new());

        Ok(new_thread)
    }

    /// Creates a kernel thread of `process` (the kernel process) that runs
    /// `entry`.
    pub fn new_with_setup(
        entry: ThreadFunction,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let mut new_thread = Self::new(Entry::Kernel(entry), process, address_space, state)?;

        // The first switch pops the second frame, and returns into the first.
        new_thread.push_to_stack(PrepareThreadContext::new(entry as *const u8));
        new_thread.push_to_stack(SwitchThreadsContext::new());

        Ok(new_thread)
    }

    fn new(
        entry: Entry,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let tid: Tid = state.allocate_tid().ok_or(ThreadCreateError::NoTid)?;

        let kernel_stack = KernelStack::new().inspect_err(|_| state.release_tid(tid))?;

        Ok(Self {
            kernel_stack_pointer: kernel_stack.top(),
            kernel_stack: Some(kernel_stack),
            entry,
            tid,
            process,
            // The caller sets up its stack before it can run.
            status: ThreadStatus::Ready,
            wake_pending: false,
            address_space,
            fpu: FpuState::new(),
        })
    }

    /// Creates the first kernel thread from the running code. Call it once.
    pub fn new_kernel_thread(
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Self {
        ThreadControlBlock {
            // The first context switch sets it.
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: None,
            entry: Entry::Boot,
            tid: state.allocate_tid().expect("the first tid"),
            process,
            status: ThreadStatus::Running,
            wake_pending: false,
            address_space,
            fpu: FpuState::new(),
        }
    }

    /// Pushes `value` onto the kernel stack of this thread, which hasn't run.
    fn push_to_stack<T>(&mut self, value: T) {
        let slot = self
            .allocate_stack_space(size_of::<T>())
            .expect("No Stack Space!")
            .as_ptr()
            .cast::<T>();
        // The stack is page-aligned, and the size of everything pushed is a
        // multiple of its alignment.
        assert!(slot.is_aligned(), "misaligned kernel stack pointer");
        // SAFETY: The slot was just allocated on this thread's stack.
        unsafe { slot.write(value) };
    }

    /// Moves the stack pointer down by `bytes`, if they fit, and returns it.
    fn allocate_stack_space(&mut self, bytes: usize) -> Option<NonNull<u8>> {
        if !self.has_stack_space(bytes) {
            return None;
        }

        Some(self.shift_stack_pointer_down(bytes))
    }

    /// Whether `bytes` more bytes fit on the kernel stack.
    fn has_stack_space(&self, bytes: usize) -> bool {
        let Some(stack) = &self.kernel_stack else {
            return false;
        };
        // SAFETY: Both pointers are in the kernel stack.
        let available_space =
            unsafe { self.kernel_stack_pointer.offset_from(stack.bottom()) as usize };

        available_space >= bytes
    }

    /// Moves the stack pointer down by `amount`, which must fit, and returns it.
    fn shift_stack_pointer_down(&mut self, amount: usize) -> NonNull<u8> {
        // SAFETY: The caller checked with `has_stack_space` that it fits.
        unsafe {
            let raw_pointer = self.kernel_stack_pointer.as_ptr().cast::<u8>();
            let new_pointer =
                NonNull::new(raw_pointer.sub(amount)).expect("Error shifting stack pointer.");
            self.kernel_stack_pointer = new_pointer;
            self.kernel_stack_pointer
        }
    }

    /// The offset of the saved stack pointer, for `arch::context_switch`.
    pub const KERNEL_STACK_POINTER_OFFSET: usize = offset_of!(Self, kernel_stack_pointer);

    /// The top of the kernel stack, if the thread has its own.
    pub fn kernel_stack_top(&self) -> Option<NonNull<u8>> {
        self.kernel_stack.as_ref().map(KernelStack::top)
    }

    pub fn entry(&self) -> Entry {
        self.entry
    }

    /// Whether the thread runs in kernel mode only.
    pub fn is_kernel(&self) -> bool {
        !matches!(self.entry, Entry::User { .. })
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
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: None,
            entry: Entry::Boot,
            tid,
            process: Arc::new(Process::new_for_test()),
            status,
            wake_pending: false,
            address_space: Arc::new(AddressSpace::new().expect("memory")),
            fpu: FpuState::new(),
        }
    }
}

// SAFETY: A TCB owns its kernel stack, and the kernel doesn't dereference the
// user addresses in `entry`. So it can move between threads like a `Box`.
unsafe impl Send for ThreadControlBlock {}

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
