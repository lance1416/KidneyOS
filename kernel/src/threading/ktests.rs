//! Kernel tests (see `crate::ktest`) of the process model, for what needs a
//! running kernel. The process tree itself has host tests (see process.rs).

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use super::process::{self, INIT_PID, WaitFor};
use super::process_functions::{parent_pid, wait_for_child};
use crate::system::unwrap_system;
use alloc::sync::Arc;
use kidneyos_syscalls::defs::Errno;

kernel_test! {
    /// Kernel threads belong to the kernel process, which is init (pid 1)
    /// and has no parent.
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
        let running = unwrap_system().threads.running_thread.lock();
        let thread = running.as_ref().expect("a thread runs");
        assert!(Arc::ptr_eq(&thread.address_space, &space));
    }
}

kernel_test! {
    /// waitpid for a process that is not a child fails at once with ECHILD
    /// (through the wait queue, without sleeping).
    fn waitpid_for_a_non_child_fails() {
        assert_eq!(wait_for_child(WaitFor::Child(30_000)), Err(Errno::ECHILD));
        assert_eq!(wait_for_child(WaitFor::Child(INIT_PID)), Err(Errno::ECHILD));
    }
}
