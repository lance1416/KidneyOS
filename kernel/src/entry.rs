//! What the kernel supplies to the layer below it (see [`Kernel`]).

use crate::drivers::{ata::ata_interrupt, input::keyboard::atkbd};
use crate::mem::address_space::fault_in_user_page;
use crate::mem::frame_allocator::KernelPlacement;
use crate::mem::vma::FaultError;
use crate::system::system_initialized;
use crate::threading::process::{Signal, Tid};
use crate::threading::process_functions::kill_process;
use crate::threading::scheduling::scheduler_yield_and_continue;
use crate::threading::{current_tid, thread_sleep};
use crate::user_program::syscall;
use core::alloc::AllocError;
use core::ops::Range;
use ostd::interrupts::mutex_irq::SpinLockIrq;
use ostd::kernel::{Exception, Kernel, PageFault};
use ostd::mem::frame_allocator::{CoreMapEntry, PlacementAlgorithm};

struct KidneyOs;

ostd::entry!(KidneyOs);

/// The policy that places the kernel's frames. `None` until the first
/// allocation.
static PLACEMENT: SpinLockIrq<Option<KernelPlacement>> = SpinLockIrq::new(None);

impl Kernel for KidneyOs {
    fn main(&self) -> ! {
        crate::start_kernel()
    }

    fn place_frames(
        &self,
        core_map: &[CoreMapEntry],
        count: usize,
    ) -> Result<Range<usize>, AllocError> {
        PLACEMENT
            .lock()
            .get_or_insert_default()
            .place(core_map, count)
    }

    fn system_call(&self, number: usize, args: [usize; 6]) -> isize {
        syscall::handler(&syscall::SyscallArgs { number, args })
    }

    fn page_fault(&self, fault: &PageFault) -> bool {
        // The kernel can fault on a user address before there is a process.
        system_initialized() && page_fault(fault)
    }

    fn user_exception(&self, exception: &Exception) -> ! {
        let Exception {
            name,
            error_code,
            ip,
            ..
        } = exception;
        kill_process(
            exception_signal(exception.vector),
            format_args!("{name} with error code {error_code:#X} at instruction {ip:#X}"),
        );
    }

    fn interrupt(&self, irq: u8) {
        match irq {
            1 => atkbd::on_keyboard_interrupt(),
            14 | 15 => ata_interrupt::on_ide_interrupt(irq),
            _ => {}
        }
    }

    fn preempt(&self) {
        scheduler_yield_and_continue();
    }

    fn current_tid(&self) -> Tid {
        current_tid()
    }

    fn sleep(&self) {
        thread_sleep::thread_sleep();
    }

    fn wake(&self, tid: Tid) -> bool {
        thread_sleep::wake_thread(tid)
    }
}

/// Installs a page from the VMA that covers the address. If that fails, or the
/// page is present, a fault in user mode kills the process, and for a fault in
/// the kernel, this returns false.
fn page_fault(fault: &PageFault) -> bool {
    let mut signal = Signal::Sigsegv;
    if !fault.is_present() {
        match fault_in_user_page(fault.address) {
            Ok(()) => return true,
            Err(FaultError::OutOfMemory) => signal = Signal::Sigkill,
            Err(FaultError::Io) => signal = Signal::Sigbus,
            Err(FaultError::NotMapped) => {}
        }
    }
    if fault.in_user_mode() {
        let PageFault {
            address,
            ip,
            error_code,
        } = fault;
        kill_process(
            signal,
            format_args!(
                "page fault with error code {error_code:#b} when accessing {address:#X} from \
                 instruction at {ip:#X}"
            ),
        );
    }
    false
}

/// The signal that Linux sends for an exception in user mode.
fn exception_signal(vector: u8) -> Signal {
    match vector {
        // Divide error, and x87 and SIMD floating-point exceptions.
        0 | 16 | 19 => Signal::Sigfpe,
        // Debug exception and breakpoint.
        1 | 3 => Signal::Sigtrap,
        // Invalid opcode.
        6 => Signal::Sigill,
        // Segment not present, stack-segment fault and alignment check.
        11 | 12 | 17 => Signal::Sigbus,
        _ => Signal::Sigsegv,
    }
}
