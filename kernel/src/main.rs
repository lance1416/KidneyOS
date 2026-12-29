#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
#![cfg_attr(
    test,
    allow(dead_code, reason = "the host test build has no kernel entry point")
)]

// First, so that the other modules can use `kernel_test!`.
#[macro_use]
mod ktest;
#[macro_use]
mod kernel;

mod arch;
mod block;
mod drivers;
mod entry;
pub mod fs;
mod interrupts;
pub mod mem;
mod rush;
pub mod sync;
mod system;
mod task;
mod threading;
mod user_program;
pub mod vfs;

extern crate alloc;

use crate::block::block_core::BlockManager;
use crate::drivers::ata::ata_core::ide_init;
use crate::drivers::input::input_core::InputBuffer;
use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::OpenFile;
use crate::fs::fs_manager::RootFileSystem;
use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::mem::address_space::AddressSpace;
use crate::sync::rwlock::sleep::RwLock;
use crate::system::SystemState;
use crate::threading::process::{INIT_PID, Process, ProcessControlBlock, create_process_state};
use crate::threading::thread_control_block::{Entry, ThreadControlBlock};
use crate::threading::thread_functions::ThreadFunction;
use alloc::boxed::Box;
use alloc::sync::Arc;
use mem::KernelAllocator;
use ostd::println;
use threading::{create_thread_state, thread_system_start};
use vfs::tempfs::TempFS;

#[cfg_attr(not(test), global_allocator)]
static KERNEL_ALLOCATOR: KernelAllocator = KernelAllocator::new();

/// Returns the global kernel allocator.
pub fn kernel_allocator() -> &'static KernelAllocator {
    &KERNEL_ALLOCATOR
}

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    arch::disable_interrupts();
    // SAFETY: Interrupts are disabled and the CPU halts below, so code that
    // held the console never uses it again.
    unsafe { ostd::console::emergency_print(format_args!("KidneyOS panic: {info}\n")) };
    // A test kernel ends QEMU with a failure exit code.
    #[cfg(target_os = "none")]
    if ktest::TEST.is_some() {
        ktest::exit_qemu(ktest::QemuExitCode::Failure);
    }
    arch::halt_forever()
}

/// The name and the ELF file of a program that is built into the kernel.
pub type InitProgram = (&'static str, &'static [u8]);

/// The user programs that the kernel starts at boot, each as its own process.
/// `make KIDNEYOS_INIT=name,...` chooses them (see build.rs).
pub const INIT_PROGRAMS: &[InitProgram] = include!(concat!(env!("OUT_DIR"), "/init_programs.rs"));

/// The kernel threads that start in addition to the IDE driver's thread. They
/// depend on `KIDNEYOS_TEST` (see `docs/testing.md`).
#[cfg(target_os = "none")]
fn kernel_threads() -> &'static [ThreadFunction] {
    use interrupts::timer::sleep_test;
    use threading::ktests::{context_switch_partner, preemption_test};

    match ktest::TEST {
        Some("sleep") => &[sleep_test::long, sleep_test::short],
        Some("printstorm") => &[preemption_test, preemption_test, arch::printstorm_test],
        Some("ktest") => &[
            ktest::run,
            context_switch_partner,
            sync::semaphore::ktest_partner,
        ],
        Some("sleeplock") => &[sync::held_spinlocks::sleep_under_lock_test],
        Some("masklock") => &[sync::mutex::ticket::masked_wait_test],
        Some("stackoverflow") => &[task::kernel_stack::stack_overflow_test],
        // The other tests run in the boot code, in the IDE driver's thread, or
        // in user programs.
        None | Some("pagefault" | "ata" | "usergp" | "protfault" | "badsyscall") => {
            &[preemption_test, preemption_test]
        }
        Some(test) => panic!("unknown KIDNEYOS_TEST {test:?}"),
    }
}

#[cfg(not(target_os = "none"))]
fn kernel_threads() -> &'static [ThreadFunction] {
    &[]
}

/// Starts the kernel threads and a process for each of [`INIT_PROGRAMS`], and
/// continues as the kernel shell (rush).
fn start_kernel() -> ! {
    // The address space of the kernel threads: only the kernel half.
    let kernel_space = AddressSpace::new().expect("memory for the kernel's address space");
    kernel_space.load();
    user_program::time::init();

    println!("Initializing Thread System...");
    let threads = create_thread_state();
    let process = create_process_state();
    println!("Finished Thread System initialization. Ready to start threading.");

    println!("Mounting root filesystem...");
    let root = RootFileSystem::new();
    let cwd = root
        .mount_root(TempFS::new())
        .expect("Couldn't mount root FS");
    println!("Root filesystem mounted");

    // The kernel process (pid 1). All kernel threads belong to it.
    let kernel_space = Arc::new(kernel_space);
    let mut fds = FdTable::new();
    for file in OpenFile::standard_files() {
        fds.insert(file, false).expect("a new table has room");
    }
    let mut kernel_pcb = Some(ProcessControlBlock {
        cwd,
        fds,
        address_space: Some(kernel_space.clone()),
    });
    let mut tree = process.tree.lock();
    let pid = tree.add(0, |pid| {
        Arc::new(Process::new(pid, kernel_pcb.take().expect("made once")))
    });
    assert_eq!(pid, Some(INIT_PID), "the kernel process is the first");
    let kernel = tree.get(INIT_PID).cloned().expect("just added");
    drop(tree);

    let ide_tcb = ThreadControlBlock::new(
        Entry::Kernel(ide_init),
        kernel.clone(),
        kernel_space.clone(),
        &process,
    )
    .expect("memory for the IDE driver's thread");
    threads.scheduler.lock().push(Box::new(ide_tcb));
    for &function in kernel_threads() {
        let tcb = ThreadControlBlock::new(
            Entry::Kernel(function),
            kernel.clone(),
            kernel_space.clone(),
            &process,
        )
        .expect("memory for a kernel thread");
        threads.scheduler.lock().push(Box::new(tcb));
    }

    let block_manager = BlockManager::default();
    let input_buffer = SpinLockIrq::new(InputBuffer::new());

    crate::system::init_system(SystemState {
        threads,
        process,
        block_manager: RwLock::new(block_manager),
        root_filesystem: root,
        input_buffer,
    });
    println!("initialized system");

    thread_system_start(kernel, kernel_space, INIT_PROGRAMS);
}
