//! Threads, processes and scheduling.

mod context_switch;
#[cfg(target_os = "none")]
pub mod ktests;
pub mod process;
pub mod process_functions;
pub mod scheduling;
pub mod thread_control_block;
pub mod thread_functions;
pub mod thread_sleep;

use crate::InitProgram;
use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::OpenFile;
use crate::mem::address_space::AddressSpace;
use crate::rush::rush_core::rush_loop;
use crate::system::{processes, root_filesystem, threads};
use crate::threading::process::{INIT_PID, Process, Tid};
use crate::threading::process_functions::{load_program, start_user_process};
use crate::threading::scheduling::Scheduler;
use crate::user_program::args::ProgramArgs;
use crate::{
    interrupts::{IntrLevel, intr_enable, intr_get_level, mutex_irq::SpinLockIrq},
    threading::scheduling::create_scheduler,
};
use alloc::boxed::Box;
use alloc::sync::Arc;
use ostd::println;
use thread_control_block::ThreadControlBlock;

/// The threads, except for those that are being switched. Every context switch
/// takes both locks, also in the timer interrupt, so they mask interrupts.
pub struct ThreadState {
    pub running_thread: SpinLockIrq<Option<Box<ThreadControlBlock>>>,
    pub scheduler: SpinLockIrq<Box<dyn Send + Scheduler>>,
    /// The thread that the CPU just left, until [`context_switch`] puts it in
    /// the scheduler or frees it.
    switched_out: SpinLockIrq<Option<Box<ThreadControlBlock>>>,
}

/// Creates the thread state, without a running thread.
pub fn create_thread_state() -> ThreadState {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);

    let scheduler = SpinLockIrq::new(create_scheduler());

    ThreadState {
        running_thread: SpinLockIrq::new(None), // Drop Option<> and set this to the IDLE thread?
        scheduler,
        switched_out: SpinLockIrq::new(None),
    }
}

/// The tid of the running thread.
pub fn current_tid() -> Tid {
    threads()
        .running_thread
        .lock()
        .as_ref()
        .expect("no running thread")
        .tid()
}

/// The address space of the running thread. The `running_thread` lock is
/// released before this returns.
pub fn current_address_space() -> Arc<AddressSpace> {
    let running = threads().running_thread.lock();
    let thread = running.as_ref().expect("no running thread");
    Arc::clone(thread.address_space())
}

/// Starts the thread system. The running code becomes the first thread of the
/// kernel process (`kernel`), in its address space, and runs the kernel shell.
///
/// Each program in `init` starts as a child of the kernel process.
pub fn thread_system_start(
    kernel: Arc<Process>,
    kernel_space: Arc<AddressSpace>,
    init: &[InitProgram],
) -> ! {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);
    // The running code keeps its stack, the boot stack.
    let kernel_tcb = ThreadControlBlock::new_boot_thread(kernel, kernel_space, processes());

    *threads().running_thread.lock() = Some(Box::new(kernel_tcb));

    for (name, elf) in init {
        let image = load_program(elf, name, &ProgramArgs::from_name(name))
            .expect("Failed to load the initial program.");
        let cwd = root_filesystem()
            .root_cwd()
            .expect("root filesystem is mounted");
        let mut fds = FdTable::new();
        for file in OpenFile::standard_files() {
            fds.insert(file, false).expect("a new table has room");
        }
        start_user_process(image, INIT_PID, cwd, fds)
            .expect("Failed to start the initial program.");
    }
    if init.is_empty() {
        println!("No init program to run");
    }

    intr_enable();

    rush_loop();
}
