# Threads

This page describes how the kernel represents, schedules and switches threads.
The code is in `kernel/src/threading/`, and in `ostd/src/task/` for the switch.

## Thread control blocks

A `ThreadControlBlock` (TCB) holds a thread's id, status, process, address
space and `Task`. The task (`ostd::task::Task`) owns the kernel stack and the
saved registers. Exactly one place owns each TCB:

- `ThreadState::running_thread`, for the thread that runs
- `ThreadState::scheduler`, for every other thread
- `ThreadState::switched_out`, during a switch, for the previous thread

`system::threads()` returns the `ThreadState`.

| Status | Meaning |
| --- | --- |
| `Running` | The thread has the CPU. |
| `Ready` | The thread can run. |
| `Blocked` | The thread waits for a wakeup. |
| `Dying` | The thread has ended. The next thread frees it. |

The fields that the context switch depends on are private: the task
(`task()`), the entry point (`entry()`), the tid (`tid()`), the status
(`status()`) and the address space (`address_space()`). Only the context switch and the wakeup code
change the status, and each change checks the old status:

| Method | Change |
| --- | --- |
| `start_running` | `Ready` to `Running` |
| `stop_running` | `Running` to `Ready`, `Blocked` or `Dying` |
| `unblock` | `Blocked` to `Ready` |

## Kinds of threads

| Constructor | Thread |
| --- | --- |
| `new` with `Entry::User` | Runs a program in user mode. |
| `new` with `Entry::Kernel` | Runs a kernel function (`ThreadFunction`). |
| `new_boot_thread` | The boot code, which becomes the kernel shell. It keeps the boot stack. |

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

A thread gives up the CPU when it blocks, when it ends, or when an interrupt
preempts it. While it holds a `Mutex`, an interrupt preempts it only when it
releases the lock.

## The context switch

`switch_threads` (`context_switch.rs`) runs with interrupts masked:

1. It loads the address space of the next thread, puts the thread in
   `running_thread`, and moves the previous one to `switched_out`.
2. It calls `task::switch_to`, which sets the kernel stack in the TSS, saves and
   restores the floating-point registers (`fxsave64` and `fxrstor64`), and calls
   `context_switch` (`ostd/src/arch/x86_64/context.rs`). That saves the
   callee-saved registers on the old stack and restores them from the new one.
3. On the new stack, `finish_switch` gives the previous thread back to the
   scheduler, or frees it if it is dying.

A new thread starts in `run_thread` (`thread_functions.rs`), which finishes the
switch, enables interrupts and then calls the kernel function or enters user mode.

## Sleeping and waking

`thread_sleep` blocks the running thread, and `wake_thread` makes it ready
again. A wakeup that comes before the thread sleeps is kept (`wake_pending`),
and the next `thread_sleep` returns at once. Most code uses the
[sleep locks](./kernel-locking.md#sleep-locks), which are built on these
functions.
