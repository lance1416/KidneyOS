#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::context_switch::requeue;
use super::process::Tid;
use super::thread_control_block::{ThreadControlBlock, ThreadStatus};
use crate::system::unwrap_system;
use crate::{
    arch,
    interrupts::{intr_disable, intr_enable},
    threading::scheduling::scheduler_yield_and_die,
};
use alloc::boxed::Box;

/// TODO: Thread arguments: Usually a void ptr, but Rust won't like that...
/// No arguments allowed for now.
///
/// A function that may be used for thread creation.
/// The return value will be the exit code of this thread.
pub type ThreadFunction = unsafe extern "C" fn() -> i32;

/// A function to safely close the current thread.
/// This is safe to call at any point in a threads runtime.
///
/// `exit_code` is the thread's result; nothing reads it yet (a process's exit
/// code is in its PCB).
pub fn exit_thread(_exit_code: i32) -> ! {
    // We will never return here so do not need to re-enable interrupts from here.
    intr_disable();
    scheduler_yield_and_die();
}

/// Frees what's left of a thread that has exited.
///
/// # Safety
///
/// `dying_thread` must not be running: its page tables mustn't be loaded,
/// and the current stack mustn't be its kernel stack.
pub unsafe fn clean_up_thread(mut dying_thread: Box<ThreadControlBlock>) {
    dying_thread.reap();
    // The running thread's page tables are loaded, not these, so they can be
    // freed (dropping loaded page tables panics).
    drop(dying_thread);
}

/// Forcibly stops the thread `tid`, which must be ready or blocked (not
/// running).
pub fn stop_thread(tid: Tid) {
    // The scheduler lock is a leaf lock, so it is released before the thread
    // is freed (which frees its memory).
    let tcb = unwrap_system().threads.scheduler.lock().remove(tid);
    let mut tcb = tcb.expect("no such thread waiting to run");
    tcb.status = ThreadStatus::Dying;
    // SAFETY: It isn't running: it was waiting in the scheduler.
    unsafe { clean_up_thread(tcb) };
}

/// A wrapper function to execute a thread's true function.
///
/// Newly created threads start here (via the architecture's thread entry
/// trampoline) the first time they are switched to.
///
/// # Safety
///
/// Only the thread entry trampoline may call it, with interrupts disabled,
/// right after `arch::context_switch` switched from `switched_from` to
/// `switched_to` (both from `Box::into_raw` in `switch_threads`).
pub(crate) unsafe extern "C" fn run_thread(
    switched_from: *mut ThreadControlBlock,
    switched_to: *mut ThreadControlBlock,
) -> ! {
    // SAFETY: Per the caller, both come from `Box::into_raw`, and nothing
    // else refers to them now.
    let (switched_to, switched_from) =
        unsafe { (Box::from_raw(switched_to), Box::from_raw(switched_from)) };
    let ThreadControlBlock {
        ip, sp, is_kernel, ..
    } = *switched_to;
    requeue(switched_to, switched_from);

    // Our scheduler will operate without interrupts.
    // Every new thread should start with them enabled.
    intr_enable();

    if is_kernel {
        // SAFETY: A kernel thread's `ip` is the `ThreadFunction` it was
        // created with.
        let entry_function: ThreadFunction = unsafe { core::mem::transmute(ip.as_ptr()) };
        // SAFETY: Kernel thread functions take no arguments and may run in
        // any kernel thread.
        let exit_code = unsafe { entry_function() };
        exit_thread(exit_code);
    } else {
        // SAFETY: `ip` and `sp` are the user entry point and stack, which
        // the thread's page tables (loaded by the switch) map.
        unsafe { arch::enter_user_mode(ip, sp) }
    }
}
