//! Kernel tests of processes. The process tree has host tests (see process.rs).

use super::process::{self, INIT_PID, WaitFor};
use super::process_functions::{parent_pid, wait_for_child};
use super::scheduling::scheduler_yield_and_continue;
use super::thread_control_block::{Entry, ThreadControlBlock, ThreadCreateError};
use crate::interrupts::timer;
use crate::ktest::with_full_memory;
use crate::system::{processes, threads};
use alloc::sync::Arc;
use core::hint::{black_box, spin_loop};
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use kidneyos_syscalls::defs::Errno;
use ostd::println;

kernel_test! {
    /// The process of the kernel threads is init, which has no parent.
    fn the_kernel_process_is_init() {
        assert_eq!(process::current().pid, INIT_PID);
        assert_eq!(parent_pid(), 0);
    }
}

kernel_test! {
    /// A kernel thread runs in the kernel process's address space.
    fn a_kernel_thread_has_its_process_address_space() {
        let space = process::current()
            .pcb
            .lock()
            .address_space
            .clone()
            .expect("the kernel process has an address space");
        let running = threads().running_thread.lock();
        let thread = running.as_ref().expect("a thread runs");
        assert!(Arc::ptr_eq(thread.address_space(), &space));
    }
}

kernel_test! {
    /// waitpid fails at once with ECHILD for a process that isn't a child.
    fn waitpid_for_a_non_child_fails() {
        for pid in [30_000, INIT_PID] {
            assert_eq!(wait_for_child(WaitFor::Child(pid), true), Err(Errno::ECHILD));
        }
    }
}

kernel_test! {
    /// Without memory for its kernel stack, a thread fails to start.
    fn a_thread_without_memory_for_its_stack_fails() {
        let process = process::current();
        let space = super::current_address_space();
        let thread = with_full_memory(|| {
            ThreadControlBlock::new(Entry::User { ip: 0, sp: 0 }, process, space, processes())
        });
        assert_eq!(thread.err(), Some(ThreadCreateError::OutOfMemory));
    }
}

/// How many rounds `context_switch_ping_pong` does.
const PING_PONG_ROUNDS: u64 = 100;
/// How often it yields in one round before it fails.
const PING_PONG_MAX_YIELDS: u32 = 100_000;
/// Whose turn it is: odd for the partner, even for the test.
static PING_PONG_TURN: AtomicU64 = AtomicU64::new(0);

/// The partner thread of `context_switch_ping_pong`, which main.rs starts. It
/// ends after the last round.
pub fn context_switch_partner() -> i32 {
    loop {
        let turn = PING_PONG_TURN.load(Ordering::Acquire);
        if turn % 2 == 1 {
            PING_PONG_TURN.store(turn + 1, Ordering::Release);
        } else if turn >= 2 * PING_PONG_ROUNDS {
            return 0;
        }
        scheduler_yield_and_continue();
    }
}

kernel_test! {
    /// Passes the turn to the partner thread and back, with two context
    /// switches in each round.
    fn context_switch_ping_pong() {
        let kept = black_box(0x5EED_0000_u64);
        for round in 0..PING_PONG_ROUNDS {
            PING_PONG_TURN.store(2 * round + 1, Ordering::Release);
            let mut yields = 0;
            while PING_PONG_TURN.load(Ordering::Acquire) != 2 * round + 2 {
                yields += 1;
                assert!(
                    yields < PING_PONG_MAX_YIELDS,
                    "round {round}: the partner thread didn't take its turn"
                );
                scheduler_yield_and_continue();
            }
            assert_eq!(black_box(kept) + round, 0x5EED_0000 + round);
        }
    }
}

static PREEMPTION_TEST_THREADS: AtomicUsize = AtomicUsize::new(0);
static PREEMPTION_TEST_STARTED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// Checks that the timer preempts threads. Two kernel threads run it, and each
/// spins without yielding until the other has started.
pub fn preemption_test() -> i32 {
    let me = PREEMPTION_TEST_THREADS.fetch_add(1, Ordering::Relaxed) % 2;
    let other = 1 - me;
    PREEMPTION_TEST_STARTED[me].store(true, Ordering::Relaxed);

    let start = timer::ticks();
    while !PREEMPTION_TEST_STARTED[other].load(Ordering::Relaxed) {
        spin_loop();
    }
    let waited = timer::ticks() - start;

    if waited > 0 {
        println!(
            "Preemption test: thread {me} was preempted while spinning, \
             and saw thread {other} start {waited} ticks later"
        );
    } else {
        println!("Preemption test: thread {me} started after thread {other}");
    }
    0
}
