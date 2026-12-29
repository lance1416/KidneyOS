# Scheduler

In this assignment, you replace the FIFO scheduling policy with a priority
scheduler that has aging. Read [Threads](../threads.md) first.

## Background

A policy implements the `Scheduler` trait
(`kernel/src/threading/scheduling/scheduler.rs`). It holds the ready threads,
and `pop` chooses the next one. When the running thread has used its time
slice, the kernel calls `should_switch` to ask whether another thread must
run. The kernel handles blocked threads and the context switch.

`FIFOScheduler` (`fifo_scheduler.rs`, in the same directory) is an example.

## Tasks

1. Add the field `pub priority: u8` to `ThreadControlBlock`
   (`kernel/src/threading/thread_control_block.rs`). A higher number is a
   higher priority. Each new thread gets the priority 31.
2. Write `PriorityScheduler` in a new file, `priority_scheduler.rs`:
   - `pop` returns the thread with the highest priority. Threads with equal
     priorities run in the order in which they became ready.
   - `should_switch` returns whether a ready thread has a priority that is at
     least that of the running thread.
3. Use it in the kernel: set `KernelPolicy` in `scheduling/mod.rs`.
4. A thread with a low priority can now starve. Add aging: each time that
   `pop` or `should_switch` passes over a ready thread, the thread counts as
   one level higher. When it gets the CPU, it goes back to its own priority.
   Don't change `priority` for this.

The kernel calls the policy with interrupts masked, so the methods must be
short and must not sleep.

## Tests

Put these tests at the end of `priority_scheduler.rs`. `policy_test`
(`policy_test.rs`) has the checks for every policy. The last test needs aging.

```rust,ignore
#[cfg(test)]
mod tests {
    use super::*;
    use crate::threading::scheduling::policy_test::policy_test;
    use crate::threading::thread_control_block::ThreadStatus;

    fn thread(tid: Tid, priority: u8) -> Box<ThreadControlBlock> {
        let mut thread = ThreadControlBlock::new_for_test(tid, ThreadStatus::Ready);
        thread.priority = priority;
        Box::new(thread)
    }

    #[test]
    fn priority_passes_the_policy_test() {
        policy_test::<PriorityScheduler>();
    }

    #[test]
    fn the_highest_priority_runs_first() {
        let mut policy = PriorityScheduler::new();
        for (tid, priority) in [(1, 10), (2, 40), (3, 40), (4, 31)] {
            policy.push(thread(tid, priority));
        }
        for expected in [2, 3, 4, 1] {
            assert_eq!(policy.pop().map(|thread| thread.tid()), Some(expected));
        }
    }

    #[test]
    fn a_higher_priority_keeps_the_cpu() {
        let mut policy = PriorityScheduler::new();
        policy.push(thread(1, 31));
        assert!(!policy.should_switch(&thread(2, 40)));
        assert!(policy.should_switch(&thread(3, 31)));
        assert!(policy.should_switch(&thread(4, 10)));
    }

    #[test]
    fn a_low_priority_does_not_starve() {
        let mut policy = PriorityScheduler::new();
        policy.push(thread(1, 0));
        policy.push(thread(2, 63));
        let mut runs = [0; 2];
        for _ in 0..1000 {
            let thread = policy.pop().expect("two threads are ready");
            runs[usize::from(thread.tid()) - 1] += 1;
            policy.push(thread);
        }
        assert!(runs[0] > 0, "the low priority never ran");
        assert!(runs[1] > 10 * runs[0], "the priorities had no effect: {runs:?}");

        let running = policy.remove(2).expect("it is ready");
        assert!((0..100).any(|_| policy.should_switch(&running)));
    }
}
```

This kernel test checks that the running thread keeps the CPU. Add it to
`kernel/src/arch/x86_64/ktests.rs`.

```rust,ignore
kernel_test! {
    /// The partner thread doesn't run while this one has a higher priority.
    fn a_higher_priority_keeps_the_cpu() {
        let set_priority = |priority| {
            let mut running = crate::system::threads().running_thread.lock();
            running.as_mut().expect("a thread runs").priority = priority;
        };
        set_priority(63);
        PING_PONG_TURN.store(1, Ordering::Release);
        for _ in 0..5 {
            scheduler_yield_and_continue();
        }
        let turn = PING_PONG_TURN.load(Ordering::Acquire);
        set_priority(31);
        assert_eq!(turn, 1, "the partner ran");
        while PING_PONG_TURN.load(Ordering::Acquire) == 1 {
            scheduler_yield_and_continue();
        }
    }
}
```

Run the host tests with the filter `priority`, and the kernel tests with
`make ktest`.

## Extensions

- Write a multi-level feedback queue: a thread that uses its whole time slice
  moves down a level, and all threads move to the top level at a fixed
  interval. `interrupts::timer::ticks` returns the time.
- Add priority donation: a thread that waits for a `SleepMutex` gives its
  priority to the thread that holds it. The lock must then store its owner.
