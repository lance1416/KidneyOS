use crate::{
    arch,
    interrupts::{IntrLevel, intr_get_level},
    threading::thread_functions::clean_up_thread,
};

use super::thread_control_block::{ThreadControlBlock, ThreadStatus};
use crate::system::threads;
use alloc::boxed::Box;

/// Switches from the running thread to `switch_to`, leaving the running one
/// with the status `status_for_current_thread` (`Ready`, `Blocked` or
/// `Dying`). Returns when the running thread is switched to again (a dying
/// one never is).
///
/// After the switch, the thread switched from goes back to the scheduler (a
/// blocked one to its blocked set), or is freed if it is dying.
///
/// # Safety
///
/// Only the scheduler may call it, with interrupts disabled, and with
/// `switch_to` taken from the scheduler (so it is ready).
pub unsafe fn switch_threads(
    status_for_current_thread: ThreadStatus,
    switch_to: Box<ThreadControlBlock>,
) {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);
    let threads = threads();

    // The TCBs are handed to the assembly as raw pointers, since the thread
    // switched to takes ownership of the one switched from.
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

        // Interrupts taken in user mode switch to the stack in the TSS, so it
        // must point at the top of the kernel stack of the thread we resume,
        // whether it runs for the first time or not. Kernel threads never
        // leave ring 0, so the TSS isn't used for them.
        if !to.is_kernel {
            // SAFETY: The thread's kernel stack lives as long as its TCB, and
            // only it runs in user mode until the next switch.
            unsafe { arch::set_kernel_stack(to.kernel_stack_top()) };
        }

        // SAFETY: SSE is enabled at boot, and `to.fpu` was either created by
        // `FpuState::new` or saved by an earlier switch.
        unsafe { arch::switch_fpu(&mut from.fpu, &to.fpu) };
    }

    // RFLAGS isn't switched, so AC would go on to the next thread. Per the AC
    // rule (see `arch::allow_user_access`), it is never set here.
    debug_assert!(!arch::user_access_allowed(), "a thread switch with AC set");
    // SAFETY: Both are valid threads (the running one, and a ready one whose
    // stack holds a `SwitchThreadsContext`), and interrupts are disabled.
    let previous = unsafe { arch::context_switch(switch_from, switch_to) };
    // We run again: some thread switched back to this one, and `previous`
    // is the thread it switched from.

    // SAFETY: `switch_from` is this thread's TCB, which the thread that
    // switched back passed in after taking it out of the scheduler; nothing
    // else refers to it now. `previous` is that thread's TCB, from
    // `Box::into_raw` in its own call of this function.
    let (this, previous) = unsafe { (Box::from_raw(switch_from), Box::from_raw(previous)) };
    requeue(this, previous);
}

/// The second half of a switch, in the thread switched to (`this`): makes it
/// the running thread, and puts `previous` (the thread switched from) back in
/// the scheduler, or frees it if it is dying. Interrupts must be disabled.
pub(super) fn requeue(mut this: Box<ThreadControlBlock>, previous: Box<ThreadControlBlock>) {
    let threads = threads();

    this.status = ThreadStatus::Running;
    *threads.running_thread.lock() = Some(this);

    if previous.status == ThreadStatus::Dying {
        // SAFETY: It isn't running: this thread is, on its own stack and with
        // its own page tables loaded.
        unsafe { clean_up_thread(previous) };
    } else {
        threads.scheduler.lock().push(previous);
    }
}
