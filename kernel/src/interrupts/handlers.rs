//! Handlers for page faults and for exceptions in user mode.
use crate::interrupts::{intr_disable, intr_enable};
use crate::mem::address_space::fault_in_user_page;
use crate::mem::vma::FaultError;
use crate::threading::process::Signal;
use crate::threading::process_functions::kill_process;

/// Bit 0 of a page fault's error code: the page is present, so the access
/// broke its protection.
const PAGE_FAULT_PRESENT: u32 = 1 << 0;
/// Bit 2 of a page fault's error code: the access was made in user mode.
const PAGE_FAULT_USER: u32 = 1 << 2;

/// Handles a page fault on `vaddr` by the instruction at `return_ip`.
///
/// Installs a page from the VMA that covers `vaddr`. If that fails, or the
/// page is present, a fault in user mode kills the process, and a fault in
/// the kernel panics.
///
/// Installing a page can sleep, so interrupts are enabled meanwhile if the
/// faulting code had them enabled. They are disabled when this returns.
pub fn page_fault(vaddr: usize, error_code: u32, return_ip: usize, interrupts_were_enabled: bool) {
    if interrupts_were_enabled {
        intr_enable();
    }
    let mut signal = Signal::Sigsegv;
    if error_code & PAGE_FAULT_PRESENT == 0 {
        match fault_in_user_page(vaddr) {
            Ok(()) => {
                intr_disable();
                return;
            }
            Err(FaultError::OutOfMemory) => signal = Signal::Sigkill,
            Err(FaultError::Io) => signal = Signal::Sigbus,
            Err(FaultError::NotMapped) => {}
        }
    }
    if error_code & PAGE_FAULT_USER != 0 {
        kill_process(
            signal,
            format_args!(
                "page fault with error code {error_code:#b} when accessing {vaddr:#X} from \
                 instruction at {return_ip:#X}"
            ),
        );
    }
    panic!(
        "page fault with error code {error_code:#b} occurred when trying to access {vaddr:#X} from instruction at {return_ip:#X}"
    );
}

/// Kills the running process for an exception it caused in user mode.
pub fn user_exception(signal: Signal, name: &str, error_code: u64, return_ip: usize) -> ! {
    intr_enable();
    kill_process(
        signal,
        format_args!("{name} with error code {error_code:#X} at instruction {return_ip:#X}"),
    );
}
