//! The start and the end of a thread.

use super::context_switch::finish_switch;
use super::thread_control_block::{Entry, ThreadControlBlock, ThreadStatus};
use crate::system::{processes, threads};
use crate::threading::scheduling::scheduler_yield_and_die;
use alloc::boxed::Box;
use ostd::arch;
use ostd::interrupts::{intr_disable, intr_enable};

/// The function of a kernel thread. Nothing uses its result.
pub type ThreadFunction = fn() -> i32;

/// Ends the running thread.
///
/// The caller must hold no lock or sleep lock, since the thread never returns.
pub fn exit_thread() -> ! {
    intr_disable();
    scheduler_yield_and_die();
}

/// Frees a thread that has exited, with its kernel stack.
pub fn clean_up_thread(thread: Box<ThreadControlBlock>) {
    assert_eq!(
        thread.status(),
        ThreadStatus::Dying,
        "only a dying thread is freed"
    );
    let tid = thread.tid();
    drop(thread);
    processes().release_tid(tid);
}

/// Runs a new thread, the first time that it is switched to.
pub fn run_thread() -> ! {
    finish_switch();
    let entry = threads()
        .running_thread
        .lock()
        .as_ref()
        .expect("this thread runs")
        .entry();
    intr_enable();

    match entry {
        Entry::Kernel(function) => {
            function();
            exit_thread();
        }
        Entry::User { ip, sp } => arch::enter_user_mode(ip, sp),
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
