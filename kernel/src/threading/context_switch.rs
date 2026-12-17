//! Switching from one thread to another.

use crate::{
    arch,
    interrupts::{IntrLevel, intr_get_level},
    threading::thread_functions::clean_up_thread,
};

use super::thread_control_block::{ThreadControlBlock, ThreadStatus};
use crate::system::threads;
use alloc::boxed::Box;

/// Switches from the running thread to `switch_to`. Returns when the running
/// thread runs again (never, if it is dying).
///
/// The thread switched from gets `status_for_current_thread` (`Ready`, `Blocked`
/// or `Dying`). It goes back to the scheduler, or is freed if it is dying.
///
/// # Safety
///
/// Only the scheduler may call it, with interrupts disabled. `switch_to` must
/// come from the scheduler.
pub unsafe fn switch_threads(
    status_for_current_thread: ThreadStatus,
    switch_to: Box<ThreadControlBlock>,
) {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);
    let threads = threads();

    // These are raw pointers because the thread switched to takes ownership of
    // the TCB of the thread switched from.
    let switch_from = Box::into_raw(
        threads
            .running_thread
            .lock()
            .take()
            .expect("Why is nothing running!?"),
    );
    let switch_to = Box::into_raw(switch_to);

    {
        // SAFETY: Both pointers come from `Box::into_raw` above, and nothing
        // else refers to the TCBs until they are boxed again.
        let (from, to) = unsafe { (&mut *switch_from, &*switch_to) };

        assert_eq!(
            to.status,
            ThreadStatus::Ready,
            "Cannot switch to a non-ready thread."
        );
        assert_eq!(
            from.status,
            ThreadStatus::Running,
            "The thread to switch out of must be in the running state."
        );
        from.status = status_for_current_thread;

        // SAFETY: Every address space maps the kernel half (where this code,
        // the stacks and the TCBs are) the same way.
        unsafe { to.address_space.lock().load() };

        // Interrupts in user mode use the kernel stack in the TSS, so it must
        // be the next thread's. Kernel threads never leave ring 0.
        if !to.is_kernel {
            let top = to
                .kernel_stack_top()
                .expect("a user thread has a kernel stack");
            // SAFETY: The kernel stack lives as long as its TCB, and only this
            // thread runs in user mode until the next switch.
            unsafe { arch::set_kernel_stack(top) };
        }

        // SAFETY: SSE is enabled at boot, and `to.fpu` was either created by
        // `FpuState::new` or saved by an earlier switch.
        unsafe { arch::switch_fpu(&mut from.fpu, &to.fpu) };
    }

    // RFLAGS isn't switched, so a set AC would stay set in the next thread. See
    // `arch::allow_user_access`.
    debug_assert!(!arch::user_access_allowed(), "a thread switch with AC set");
    // SAFETY: One is the running thread, the other a ready one whose stack holds
    // a `SwitchThreadsContext`. Interrupts are disabled.
    let previous = unsafe { arch::context_switch(switch_from, switch_to) };
    // This thread runs again, after a switch from the thread `previous`.

    // SAFETY: `switch_from` is this thread's TCB, from `Box::into_raw` in the
    // call that switched back. `previous` is from `Box::into_raw` in the same
    // call. Nothing else refers to them.
    let (this, previous) = unsafe { (Box::from_raw(switch_from), Box::from_raw(previous)) };
    requeue(this, previous);
}

/// Ends a switch, in the thread switched to (`this`): makes it the running
/// thread, and puts `previous` back in the scheduler, or frees it if it is
/// dying. Interrupts must be disabled.
pub(super) fn requeue(mut this: Box<ThreadControlBlock>, previous: Box<ThreadControlBlock>) {
    let threads = threads();

    this.status = ThreadStatus::Running;
    *threads.running_thread.lock() = Some(this);

    if previous.status == ThreadStatus::Dying {
        // SAFETY: `previous` isn't running: `this` is, on its own stack and with
        // its own page tables.
        unsafe { clean_up_thread(previous) };
    } else {
        threads.scheduler.lock().push(previous);
    }
}
