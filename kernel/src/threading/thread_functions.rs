//! The start and the end of a thread.

use super::context_switch::requeue;
use super::thread_control_block::{Entry, ThreadControlBlock, ThreadStatus};
use crate::system::processes;
use crate::{
    arch,
    interrupts::{intr_disable, intr_enable},
    threading::scheduling::scheduler_yield_and_die,
};
use alloc::boxed::Box;

/// The function of a kernel thread. It returns the thread's exit code.
pub type ThreadFunction = fn() -> i32;

/// Ends the running thread.
///
/// The caller must hold no lock or sleep lock, since the thread never returns.
/// `_exit_code` is unused: the exit code of a process is in the process tree.
pub fn exit_thread(_exit_code: i32) -> ! {
    intr_disable();
    scheduler_yield_and_die();
}

/// Frees a thread that has exited, with its kernel stack.
///
/// # Safety
///
/// `dying_thread` must not be running: its page tables must not be loaded, and
/// the current stack must not be its kernel stack.
pub unsafe fn clean_up_thread(dying_thread: Box<ThreadControlBlock>) {
    assert_eq!(
        dying_thread.status(),
        ThreadStatus::Dying,
        "only a dying thread is freed"
    );
    let tid = dying_thread.tid();
    // This can free its page tables, which aren't loaded.
    drop(dying_thread);
    processes().release_tid(tid);
}

/// Runs a new thread, the first time that it is switched to.
///
/// # Safety
///
/// Only the thread entry trampoline may call it, with interrupts disabled, right
/// after `arch::context_switch` switched from `switched_from` to `switched_to`
/// (both from `Box::into_raw` in `switch_threads`).
pub(crate) unsafe extern "C" fn run_thread(
    switched_from: *mut ThreadControlBlock,
    switched_to: *mut ThreadControlBlock,
) -> ! {
    // SAFETY: Per the caller, both come from `Box::into_raw`, and nothing else
    // refers to them.
    let (switched_to, switched_from) =
        unsafe { (Box::from_raw(switched_to), Box::from_raw(switched_from)) };
    let entry = switched_to.entry();
    requeue(switched_to, switched_from);

    // The switch disabled interrupts.
    intr_enable();

    match entry {
        Entry::Kernel(function) => exit_thread(function()),
        // SAFETY: `ip` and `sp` are the user entry point and stack in the
        // thread's address space, which the switch loaded.
        Entry::User { ip, sp } => unsafe { arch::enter_user_mode(ip, sp) },
        Entry::Boot => unreachable!("the first kernel thread is running already"),
    }
}

#[cfg(test)]
mod tests {
    use super::ThreadFunction;

    fn seven() -> i32 {
        7
    }

    #[test]
    fn safe_code_can_call_a_thread_function() {
        let function: ThreadFunction = seven;
        assert_eq!(function(), 7);
    }
}
