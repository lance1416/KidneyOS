# Threads

This page describes how the kernel represents, schedules and switches threads.
The code is in `kernel/src/threading/`.

## Thread control blocks

A `ThreadControlBlock` (TCB) holds a thread's id, status, process, address
space, kernel stack and saved floating-point registers. Exactly one place owns
each TCB:

- `ThreadState::running_thread`, for the thread that runs
- `ThreadState::scheduler`, for every other thread

`system::threads()` returns the `ThreadState`.

| Status | Meaning |
| --- | --- |
| `Running` | The thread has the CPU. |
| `Ready` | The thread can run. |
| `Blocked` | The thread waits for a wakeup. |
| `Dying` | The thread has ended. The next thread frees it. |

The fields that the context switch depends on are private: the kernel stack,
the entry point (`entry()`), the tid (`tid()`), the status (`status()`) and the
address space (`address_space()`). Only the context switch and the wakeup code
change the status, and each change checks the old status:

| Method | Change |
| --- | --- |
| `start_running` | `Ready` to `Running` |
| `stop_running` | `Running` to `Ready`, `Blocked` or `Dying` |
| `unblock` | `Blocked` to `Ready` |

## Kinds of threads

| Constructor | Thread |
| --- | --- |
| `new_user` | Runs a program in user mode. |
| `new_with_setup` | Runs a kernel function (`ThreadFunction`). |
| `new_kernel_thread` | The boot code, which becomes the kernel shell. It keeps the boot stack. |

Each other thread has its own kernel stack of 32 KiB, with a guard page below
it (see [Kernel stacks](./memory.md#kernel-stacks)). Dropping the TCB frees
the stack.

There is no idle thread. If no thread can run, `scheduler_yield` waits for an
interrupt.

## The scheduler

A scheduling policy implements the `Scheduler` trait
(`scheduling/scheduler.rs`):

```rust,ignore
pub trait Scheduler {
    fn new() -> Self
    where
        Self: Sized;
    fn push(&mut self, thread: Box<ThreadControlBlock>);
    fn pop(&mut self) -> Option<Box<ThreadControlBlock>>;
    fn should_switch(&mut self, running: &ThreadControlBlock) -> bool;
    fn remove(&mut self, tid: Tid) -> Option<Box<ThreadControlBlock>>;
    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock>;
}
```

A policy holds only ready threads. `ThreadQueues` wraps it and keeps the
blocked threads. `should_switch` has a default, which always lets the next
thread run. The kernel uses `FIFOScheduler`; to change the policy, set
`KernelPolicy` in `scheduling/mod.rs`.

A thread gives up the CPU when it blocks, when it ends, or when a timer,
keyboard or disk interrupt preempts it.

## The context switch

`switch_threads` (`context_switch.rs`) runs with interrupts masked:

1. It takes the running TCB out of `running_thread`, and sets its status.
2. It loads the address space of the next thread and, for a user thread, sets
   the kernel stack in the TSS.
3. It saves and restores the floating-point registers (`fxsave64` and
   `fxrstor64`).
4. It calls `context_switch` (`arch/x86_64/context.rs`), which saves the
   callee-saved registers on the old stack and restores them from the new one.
5. On the new stack, `requeue` puts the next thread in `running_thread`. It
   gives the previous thread back to the scheduler, or frees it if it is
   dying.

A new thread starts in `run_thread` (`thread_functions.rs`), which enables
interrupts and then calls the kernel function or enters user mode.

## Sleeping and waking

`thread_sleep` blocks the running thread, and `thread_wakeup` makes it ready
again. A wakeup that comes before the thread sleeps is kept (`wake_pending`),
and the next `thread_sleep` returns at once. Most code uses the
[sleep locks](./kernel-locking.md#sleep-locks), which are built on these
functions.
