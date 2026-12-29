//! x86_64 support.
//!
//! `boot.s` enters long mode and the higher half. [`kmain`] then sets up the
//! descriptor tables ([`gdt`], [`idt`]) and the page tables ([`paging`]), and
//! starts the architecture-independent kernel.
//!
//! Host tests build only the parts that need no hardware.

#[cfg(target_os = "none")]
mod boot;
mod context;
#[cfg(target_os = "none")]
mod cpu;
mod gdt;
#[cfg(target_os = "none")]
mod idt;
#[cfg(target_os = "none")]
mod kmain;
#[cfg(target_os = "none")]
mod ktests;
#[cfg(target_os = "none")]
mod paging;
mod rdrand;
#[cfg(any(test, target_os = "none"))]
mod syscall_entry;
mod user_copy;

pub(crate) use context::{FpuState, StartContext, context_switch, switch_fpu};
pub(crate) use gdt::set_kernel_stack;
#[cfg(target_os = "none")]
pub use kmain::printstorm_test;
#[cfg(target_os = "none")]
pub(crate) use paging::{
    flush_tlb_page, load_kernel_page_tables, load_page_tables, loaded_page_tables,
    map_kernel_frames, share_kernel_half, unmap_kernel_pages,
};
pub use rdrand::getrandom;
pub use user_copy::{copy_from_user, copy_to_user};

use crate::interrupts::mutex_irq;
use crate::mem::USER_TOP;
use crate::sync::held_spinlocks;
use core::{
    arch::asm,
    sync::atomic::{AtomicBool, Ordering, compiler_fence},
};

/// Whether SMAP is on. Set once at boot by `cpu::enable_protections`. Without
/// SMAP, `stac` and `clac` are invalid instructions.
static SMAP_ON: AtomicBool = AtomicBool::new(false);

/// RFLAGS.AC, the alignment check flag. With SMAP on, the kernel can access
/// user pages only while it is set.
const RFLAGS_AC: u64 = 1 << 18;

/// Returns whether AC is set.
///
/// The AC rule: AC is set only during a user copy (`user_copy.rs`).
/// `interrupt_common` clears it at entry and `iretq` restores it, so an
/// interrupt handler, and a thread that it switches to, runs with AC clear.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub(crate) fn user_access_allowed() -> bool {
    let flags: u64;
    // SAFETY: Only reads the flags, through the stack.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags & RFLAGS_AC != 0
}

/// Returns whether maskable interrupts are enabled.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub(crate) fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: Only reads the flags, through the stack.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    // IF (interrupt enable flag)
    flags & (1 << 9) != 0
}

/// Enables maskable interrupts.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub(crate) fn enable_interrupts() {
    compiler_fence(Ordering::SeqCst);
    // SAFETY: Only sets IF; the fence keeps memory accesses of the masked
    // section before it.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Disables maskable interrupts.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub(crate) fn disable_interrupts() {
    // SAFETY: Only clears IF; the fence keeps memory accesses of the masked
    // section after it.
    unsafe { asm!("cli", options(nomem, nostack)) };
    compiler_fence(Ordering::SeqCst);
}

/// Enables interrupts, waits for one to be handled, and disables them again.
///
/// Call it with interrupts disabled. `sti` takes effect after the next
/// instruction, so no interrupt can come before the `hlt`.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn wait_for_interrupt() {
    compiler_fence(Ordering::SeqCst);
    // SAFETY: Only waits; the IDT handles every interrupt.
    unsafe { asm!("sti", "hlt", "cli", options(nostack)) };
    compiler_fence(Ordering::SeqCst);
}

/// The time stamp counter (TSC), read after all earlier instructions.
pub fn read_tsc() -> u64 {
    let high: u64;
    let low: u64;
    // SAFETY: Only writes rax and rdx, whose upper halves become 0.
    unsafe {
        asm!(
            "lfence",
            "rdtsc",
            out("rax") low,
            out("rdx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    high << 32 | low
}

/// Halts the CPU forever.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: Only stops the CPU; with interrupts disabled, only an NMI
        // wakes it up again.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
    }
}

/// Enters user mode at `ip` with the stack pointer `sp`, new floating-point
/// registers and interrupts enabled. What is on the kernel stack is lost
/// without being dropped.
///
/// If the loaded page tables don't map `ip` or `sp` for user mode, the program
/// gets a page fault.
///
/// # Panics
///
/// If `ip` isn't a user address, the running task has no kernel stack, or it
/// holds a spinlock or an interrupt guard.
pub fn enter_user_mode(ip: usize, sp: usize) -> ! {
    held_spinlocks::assert_none_held();
    assert!(
        !mutex_irq::interrupts_held_off(),
        "entering user mode with interrupts held off"
    );
    // With an address that isn't canonical, `iretq` raises #GP in ring 0.
    assert!(ip < USER_TOP, "{ip:#X} is not a user address");
    assert!(
        crate::task::current_has_stack(),
        "user mode needs a kernel stack"
    );
    // SAFETY: SSE is enabled, and the kernel doesn't use the registers.
    unsafe { FpuState::new().load() };
    // IF, and the reserved bit 1.
    const USER_RFLAGS: u64 = 0x202;
    // SAFETY: `ip` is canonical. `task::switch_to` set the kernel stack of the
    // running task, so interrupts from user mode have a stack. User mode can
    // access only user pages.
    unsafe {
        asm!(
            // iretq clears the data segment registers that hold a kernel
            // descriptor, so load the user's.
            "mov ds, {data:e}",
            "mov es, {data:e}",
            // The interrupt frame iretq returns with.
            "push {data}", // ss
            "push {sp}",
            "push {rflags}",
            "push {code}", // cs
            "push {ip}",
            // Don't leak kernel values to user mode.
            "xor eax, eax",
            "xor ebx, ebx",
            "xor ecx, ecx",
            "xor edx, edx",
            "xor esi, esi",
            "xor edi, edi",
            "xor ebp, ebp",
            "xor r8d, r8d",
            "xor r9d, r9d",
            "xor r10d, r10d",
            "xor r11d, r11d",
            "xor r12d, r12d",
            "xor r13d, r13d",
            "xor r14d, r14d",
            "xor r15d, r15d",
            "iretq",
            data = in(reg) u64::from(gdt::USER_DATA_SELECTOR),
            code = const gdt::USER_CODE_SELECTOR,
            rflags = const USER_RFLAGS,
            sp = in(reg) sp,
            ip = in(reg) ip,
            options(noreturn),
        )
    }
}
