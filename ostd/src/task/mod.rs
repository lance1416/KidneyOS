//! [`Task`], a kernel stack with the registers of the code that runs on it, and
//! the switch between two of them.
//!
//! This module knows nothing of threads, processes or scheduling: the kernel
//! chooses the task to run next, and calls [`switch_to`].

pub mod kernel_stack;

use crate::arch::{self, FpuState, StartContext};
use crate::interrupts::IntrLevel;
use crate::interrupts::mutex_irq::{SpinLockIrq, SwitchedNesting, hold_interrupts};
use crate::sync::held_spinlocks;
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::fmt;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use kernel_stack::{KernelStack, OutOfMemory};

/// The number of a thread. No thread has number 0.
pub type Tid = u16;
pub(crate) type AtomicTid = AtomicU16;

/// The first function of a task. It starts with interrupts disabled.
pub type TaskEntry = fn() -> !;

/// A kernel stack, and the registers of the code that runs on it while it
/// doesn't run.
///
/// Dropping a task that has run frees its stack, without dropping what is on
/// it. The running task is never dropped.
pub struct Task {
    /// `None` for the task of the boot code, which runs on the boot stack.
    stack: Option<KernelStack>,
    /// Where the task starts. `None` for the task of the boot code.
    entry: Option<TaskEntry>,
    /// Whether the task runs. Only [`switch_to`] changes it.
    running: AtomicBool,
    /// The saved registers. Only [`switch_to`] uses them, with interrupts
    /// disabled.
    context: UnsafeCell<Context>,
}

struct Context {
    /// The stack pointer. A [`StartContext`], or what `arch::context_switch`
    /// saved, is above it.
    stack_pointer: *mut u8,
    fpu: FpuState,
}

// SAFETY: A task owns its stack. Its context is used only in `switch_to`, by
// one CPU with interrupts disabled.
unsafe impl Send for Task {}
// SAFETY: See above.
unsafe impl Sync for Task {}

impl fmt::Debug for Task {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Task")
            .field("stack", &self.stack)
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

/// The running task. `None` until [`adopt_boot_code`].
static CURRENT: SpinLockIrq<Option<Arc<Task>>> = SpinLockIrq::new(None);
/// The task that the CPU just left, until the next one has its own stack.
static PREVIOUS: SpinLockIrq<Option<Arc<Task>>> = SpinLockIrq::new(None);

impl Task {
    /// Creates a task that calls `entry` when it first runs.
    pub fn new(entry: TaskEntry) -> Result<Arc<Self>, OutOfMemory> {
        let stack = KernelStack::new()?;
        let slot = stack.top().cast::<StartContext>().as_ptr().wrapping_sub(1);
        assert!(slot.is_aligned(), "a misaligned kernel stack");
        // SAFETY: The slot is at the top of the new stack, which nothing else
        // uses and which is larger.
        unsafe { slot.write(StartContext::new()) };
        Ok(Arc::new(Self {
            stack: Some(stack),
            entry: Some(entry),
            ..Self::without_stack(slot.cast())
        }))
    }

    fn without_stack(stack_pointer: *mut u8) -> Self {
        Self {
            stack: None,
            entry: None,
            running: AtomicBool::new(false),
            context: UnsafeCell::new(Context {
                stack_pointer,
                fpu: FpuState::new(),
            }),
        }
    }

    /// The running task.
    ///
    /// # Panics
    ///
    /// Before the kernel's `main`.
    pub fn current() -> Arc<Self> {
        CURRENT.lock().clone().expect("no task runs yet")
    }

    /// A task that can't run, for host tests.
    #[cfg(not(target_os = "none"))]
    pub fn new_for_test() -> Arc<Self> {
        Arc::new(Self::without_stack(ptr::null_mut()))
    }
}

/// Makes the boot code a task. Call it once, before any other function of this
/// module.
pub(crate) fn adopt_boot_code() {
    let task = Task::without_stack(ptr::null_mut());
    task.running.store(true, Ordering::Relaxed);
    let before = CURRENT.lock().replace(Arc::new(task));
    assert!(before.is_none(), "the boot code is a task already");
}

/// Whether the running task has its own kernel stack, which user mode needs.
pub(crate) fn current_has_stack() -> bool {
    CURRENT
        .lock()
        .as_ref()
        .is_some_and(|task| task.stack.is_some())
}

/// Runs `next` instead of the running task. Returns when another task switches
/// back, with the interrupt state of the call.
///
/// # Panics
///
/// If `next` is the running task, or the running task holds a spinlock.
pub fn switch_to(next: Arc<Task>) {
    let _interrupts = hold_interrupts(IntrLevel::IntrOff);
    // The next task has its own interrupt guards.
    let _nesting = SwitchedNesting::save();
    held_spinlocks::debug_assert_none_held();
    // RFLAGS isn't switched, so a set AC would stay set in the next task. See
    // `arch::user_access_allowed`.
    debug_assert!(!arch::user_access_allowed(), "a task switch with AC set");
    assert!(
        !next.running.swap(true, Ordering::Relaxed),
        "the next task runs already"
    );

    // Interrupts and system calls from user mode use this stack.
    if let Some(stack) = &next.stack {
        // SAFETY: `CURRENT` keeps the stack until the next switch, and only
        // this task can enter user mode until then.
        unsafe { arch::set_kernel_stack(stack.top()) };
    }

    let to = next.context.get();
    let previous = CURRENT.lock().replace(next).expect("no task runs yet");
    previous.running.store(false, Ordering::Relaxed);
    let from = previous.context.get();
    // The next task drops it: this stack may never run again.
    *PREVIOUS.lock() = Some(previous);

    // SAFETY: `PREVIOUS` and `CURRENT` keep the two tasks, which differ. `from`
    // is the context of the running code, and `to` holds what `Task::new` or an
    // earlier switch put there. Interrupts are disabled, and SSE is enabled.
    unsafe {
        arch::switch_fpu(&mut (*from).fpu, &(*to).fpu);
        arch::context_switch(&raw mut (*from).stack_pointer, (*to).stack_pointer);
    }
    // This task runs again.
    drop_previous();
}

/// Ends a switch, on the stack of the task switched to.
fn drop_previous() {
    let previous = PREVIOUS.lock().take();
    // This can free its stack, which the CPU has left.
    drop(previous);
}

/// Runs a new task, after the first switch to it. Interrupts are disabled.
///
/// # Safety
///
/// Only `arch::context_switch` may call it, through `prepare_task`.
pub(crate) unsafe extern "C" fn start_task() -> ! {
    drop_previous();
    let entry = Task::current().entry;
    entry.expect("a new task has an entry function")()
}
