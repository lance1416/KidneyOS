mod context_switch;
#[cfg(target_os = "none")]
mod ktests;
pub mod process;
pub mod process_functions;
pub mod scheduling;
pub mod thread_control_block;
pub mod thread_functions;
pub mod thread_sleep;

use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::OpenFile;
use crate::rush::rush_core::rush_loop;
use crate::system::unwrap_system;
use crate::threading::process::{AddressSpace, INIT_PID, Process, Tid};
use crate::threading::process_functions::start_user_process;
use crate::threading::scheduling::Scheduler;
use crate::user_program::elf::Elf;
use crate::{
    interrupts::{IntrLevel, intr_enable, intr_get_level, mutex_irq::SpinLockIrq},
    threading::scheduling::create_scheduler,
};
use alloc::boxed::Box;
use alloc::sync::Arc;
use kidneyos_shared::println;
use thread_control_block::ThreadControlBlock;

/// Both are used by every context switch, including from the timer interrupt,
/// so holding one with interrupts enabled would deadlock.
pub struct ThreadState {
    pub running_thread: SpinLockIrq<Option<Box<ThreadControlBlock>>>,
    pub scheduler: SpinLockIrq<Box<dyn Send + Scheduler>>,
}

pub fn create_thread_state() -> ThreadState {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);

    // Initialize the scheduler.
    let scheduler = SpinLockIrq::new(create_scheduler());

    // SAFETY: Interrupts must be disabled.

    ThreadState {
        running_thread: SpinLockIrq::new(None), // Drop Option<> and set this to the IDLE thread?
        scheduler,
    }
}

/// The tid of the running thread.
pub fn current_tid() -> Tid {
    unwrap_system()
        .threads
        .running_thread
        .lock()
        .as_ref()
        .expect("no running thread")
        .tid
}

/// The address space of the running thread. The `running_thread` lock is
/// released before this returns, so a caller that locks the address space
/// never holds both.
pub fn current_address_space() -> Arc<AddressSpace> {
    let running = crate::system::threads().running_thread.lock();
    let thread = running.as_ref().expect("no running thread");
    Arc::clone(&thread.address_space)
}

/// Thread system must have been previously enabled.
///
/// The running code becomes the first thread of the kernel process
/// (`kernel`), in its address space, and runs the kernel shell. `init_elfs`
/// are the user programs to start, each as its own process (a child of the
/// kernel process).
pub fn thread_system_start(
    kernel: Arc<Process>,
    kernel_space: Arc<AddressSpace>,
    init_elfs: &[&[u8]],
) -> ! {
    assert_eq!(intr_get_level(), IntrLevel::IntrOff);
    let system = unwrap_system();
    // We must 'turn the kernel thread into a thread'.
    // This amounts to just making a TCB that will be in control of the kernel stack and will
    // never exit.
    // This thread also does not need to enter the `run_thread` function.
    // SAFETY: The kernel thread's stack will be set up by the context switch following.
    let kernel_tcb = ThreadControlBlock::new_kernel_thread(kernel, kernel_space, &system.process);

    // SAFETY: Interrupts must be disabled.
    *system.threads.running_thread.lock() = Some(Box::new(kernel_tcb));

    for init_elf in init_elfs {
        let elf = Elf::parse_bytes(init_elf).expect("failed to parse provided elf file");
        let image = ThreadControlBlock::load_program(&elf)
            .expect("Failed to parse Elf for initial program.");
        let cwd = system
            .root_filesystem
            .lock()
            .root_cwd()
            .expect("root filesystem is mounted");
        let mut fds = FdTable::new();
        for file in OpenFile::standard_files() {
            fds.insert(file).expect("a new table has room");
        }
        start_user_process(image, INIT_PID, cwd, fds)
            .expect("Failed to start the initial program.");
    }
    if init_elfs.is_empty() {
        println!("No init program to run");
    }

    intr_enable();

    // Eventually, the scheduler may run the kernel thread again.
    // We may later replace this with code to clean up the kernel resources.
    // For now, we will act as the idle thread.
    // idle_function();
    rush_loop();

    // This function never returns.
}

// /// The function run by the idle thread.
// /// Continually yields and should never die.
// extern "C" fn idle_function() -> ! {
//     loop {
//         scheduler_yield_and_continue();
//     }
// }
