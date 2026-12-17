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
#[cfg(any(test, target_os = "none"))]
mod syscall_entry;

pub use context::{
    FpuState, PrepareThreadContext, SwitchThreadsContext, context_switch, switch_fpu,
};
pub use gdt::set_kernel_stack;
#[cfg(target_os = "none")]
pub use paging::{
    flush_tlb_page, load_page_tables, loaded_page_tables, map_kernel_frames, share_kernel_half,
    unmap_kernel_pages,
};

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

/// Sets AC if SMAP is on, so that the kernel can access user pages.
///
/// The AC rule: AC is set only during one user copy (`mem::user`).
/// `interrupt_common` clears it at entry and `iretq` restores it, so an
/// interrupt handler, and a thread that it switches to, runs with AC clear.
///
/// # Safety
///
/// The caller must call [`forbid_user_access`] right after its access to user
/// memory, before it calls any other code.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub unsafe fn allow_user_access() {
    if SMAP_ON.load(Ordering::Relaxed) {
        // SAFETY: SMAP is on, so the CPU has `stac`. The asm is a compiler
        // barrier for memory, so the copy stays in the AC window.
        unsafe { asm!("stac", options(nostack)) };
    }
}

/// Clears AC (see [`allow_user_access`]), if SMAP is on.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn forbid_user_access() {
    if SMAP_ON.load(Ordering::Relaxed) {
        // SAFETY: SMAP is on, so the CPU has `clac`. The asm is a compiler
        // barrier for memory, so the copy stays in the AC window.
        unsafe { asm!("clac", options(nostack)) };
    }
}

/// Returns whether AC is set (see [`allow_user_access`]).
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn user_access_allowed() -> bool {
    let flags: u64;
    // SAFETY: Only reads the flags, through the stack.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    flags & RFLAGS_AC != 0
}

/// Returns whether maskable interrupts are enabled.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn interrupts_enabled() -> bool {
    let flags: u64;
    // SAFETY: Only reads the flags, through the stack.
    unsafe { asm!("pushfq", "pop {}", out(reg) flags, options(nomem, preserves_flags)) };
    // IF (interrupt enable flag)
    flags & (1 << 9) != 0
}

/// Enables maskable interrupts.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn enable_interrupts() {
    compiler_fence(Ordering::SeqCst);
    // SAFETY: Only sets IF; the fence keeps memory accesses of the masked
    // section before it.
    unsafe { asm!("sti", options(nomem, nostack)) };
}

/// Disables maskable interrupts.
#[inline(always)]
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn disable_interrupts() {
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

/// Halts the CPU forever.
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub fn halt_forever() -> ! {
    loop {
        // SAFETY: Only stops the CPU; with interrupts disabled, only an NMI
        // wakes it up again.
        unsafe { asm!("cli", "hlt", options(nomem, nostack)) }
    }
}

/// Enters user mode at `ip` with the stack pointer `sp`.
///
/// # Safety
///
/// The loaded page tables must map `ip` and `sp` for user mode, and the kernel
/// stack must have been set with [`set_kernel_stack`].
#[deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]
pub unsafe fn enter_user_mode(ip: core::ptr::NonNull<u8>, sp: core::ptr::NonNull<u8>) -> ! {
    // IF, and the reserved bit 1.
    const USER_RFLAGS: u64 = 0x202;
    // SAFETY: Per the caller, user mode can run at ip and sp.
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
            sp = in(reg) sp.as_ptr(),
            ip = in(reg) ip.as_ptr(),
            options(noreturn),
        )
    }
}
