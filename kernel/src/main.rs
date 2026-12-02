#![cfg_attr(not(test), no_std)]
#![cfg_attr(not(test), no_main)]
// The host test build has no kernel entry point, so the code that only the
// entry point reaches (boot, interrupt handlers, system calls) is unused
// there. The kernel target's build checks for dead code.
#![cfg_attr(
    test,
    allow(dead_code, reason = "the host test build has no kernel entry point")
)]

// First, so that the other modules can use its `kernel_test!` macro.
#[macro_use]
mod ktest;

mod arch;
mod block;
mod drivers;
pub mod fs;
mod interrupts;
pub mod mem;
mod paging;
mod rush;
pub mod sync;
mod system;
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
use crate::mem::vma::VMAList;
use crate::sync::mutex::sleep::SleepMutex;
use crate::sync::rwlock::sleep::RwLock;
use crate::system::SystemState;
use crate::threading::process::{
    AddressSpace, INIT_PID, Process, ProcessControlBlock, create_process_state,
};
use crate::threading::thread_control_block::ThreadControlBlock;
use crate::threading::thread_functions::ThreadFunction;
use alloc::boxed::Box;
use alloc::sync::Arc;
use kidneyos_shared::println;
use mem::KernelAllocator;
use paging::PageManager;
use threading::{create_thread_state, thread_system_start};
use vfs::tempfs::TempFS;

#[cfg_attr(not(test), global_allocator)]
static KERNEL_ALLOCATOR: KernelAllocator = KernelAllocator::new();

/// Returns the global kernel allocator (its methods hold interrupts off, and
/// take `&self` since the global allocator interface uses it too).
pub fn kernel_allocator() -> &'static KernelAllocator {
    &KERNEL_ALLOCATOR
}

#[cfg(not(test))]
#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    arch::disable_interrupts();
    // SAFETY: Interrupts are disabled, and the CPU halts below, so code that
    // held the console when it panicked never uses it again.
    unsafe { kidneyos_shared::console::emergency_print(format_args!("KidneyOS panic: {info}\n")) };
    // A test kernel ends QEMU at once with a failure exit code, rather than
    // leaving the smoke test to find the panic message.
    #[cfg(target_os = "none")]
    if ktest::TEST.is_some() {
        ktest::exit_qemu(ktest::QemuExitCode::Failure);
    }
    arch::halt_forever()
}

/// The user programs to start when booting, each as its own process (one
/// after the other, so they get consecutive pids). Chosen at build time with
/// `make KIDNEYOS_INIT=name,...` (default: pipes); see build.rs.
pub const INIT_PROGRAMS: &[&[u8]] = include!(concat!(env!("OUT_DIR"), "/init_programs.rs"));

/// The architecture-independent part of booting, after the architecture's
/// entry point (`kmain`) has set up memory (including the kernel allocator), the
/// descriptor tables and the PIT. Starts the threads, including a process for
/// each of the user programs in `init`, and continues as the kernel shell
/// (rush).
///
/// `page_manager` is the address space of the thread this becomes, and
/// `kernel_threads` are kernel threads to start besides the IDE driver's.
pub fn start_kernel(
    page_manager: PageManager,
    init: &[&[u8]],
    kernel_threads: &[ThreadFunction],
) -> ! {
    println!("Initializing Thread System...");
    let threads = create_thread_state();
    let process = create_process_state();
    println!("Finished Thread System initialization. Ready to start threading.");

    println!("Mounting root filesystem...");
    let mut root = RootFileSystem::new();
    // for now, we just use TempFS for the root filesystem
    root.mount_root(TempFS::new())
        .expect("Couldn't mount root FS");
    println!("Root filesystem mounted");

    // The kernel process (init), whose threads are the kernel's. They all
    // run in the kernel's address space.
    let kernel_space = Arc::new(AddressSpace::new(page_manager));
    let mut fds = FdTable::new();
    for file in OpenFile::standard_files() {
        fds.insert(file).expect("a new table has room");
    }
    let mut kernel_pcb = Some(ProcessControlBlock {
        cwd: root.root_cwd().expect("the root is mounted"),
        vmas: VMAList::new(),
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

    let ide_tcb = ThreadControlBlock::new_with_setup(
        ide_init,
        kernel.clone(),
        kernel_space.clone(),
        &process,
    );
    threads.scheduler.lock().push(Box::new(ide_tcb));
    for &function in kernel_threads {
        let tcb = ThreadControlBlock::new_with_setup(
            function,
            kernel.clone(),
            kernel_space.clone(),
            &process,
        );
        threads.scheduler.lock().push(Box::new(tcb));
    }

    let block_manager = BlockManager::default();
    let input_buffer = SpinLockIrq::new(InputBuffer::new());

    crate::system::init_system(SystemState {
        threads,
        process,
        block_manager: RwLock::new(block_manager),
        root_filesystem: SleepMutex::new(root),
        input_buffer,
    });
    println!("initialized system");

    thread_system_start(kernel, kernel_space, init);
}
