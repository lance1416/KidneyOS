//! Kernel tests of processes. The process tree has host tests (see process.rs).

use super::process::{self, INIT_PID, WaitFor};
use super::process_functions::{parent_pid, wait_for_child};
use super::thread_control_block::{Entry, ThreadControlBlock, ThreadCreateError};
use crate::ktest::with_full_memory;
use crate::system::{processes, threads};
use alloc::sync::Arc;
use kidneyos_syscalls::defs::Errno;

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
