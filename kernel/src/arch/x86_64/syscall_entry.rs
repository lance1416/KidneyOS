//! The `syscall` instruction: a second way into the system calls, next to
//! `int 0x80` (see `idt.rs`). Both build the same [`TrapFrame`] and call the
//! same `system_call`.
//!
//! `syscall` doesn't switch stacks: it only puts the user rip in rcx and the
//! user rflags in r11, loads the kernel code segment and masks rflags with
//! FMASK. The entry stub switches to the thread's kernel stack itself, with
//! the per-CPU area that `swapgs` makes GS point at.
//!
//! The GS rule: only the entry stub below uses GS, between its two `swapgs`.
//! It swaps back before it enables interrupts or calls Rust code, so no Rust
//! code and no interrupt handler ever runs with the kernel's GS base, and
//! nothing else needs `swapgs`. Interrupts are masked in that window (FMASK
//! clears IF), and an NMI there runs on its own stack (IST) and doesn't use
//! GS.
//!
//! The return is `sysretq` when [`can_sysret`] allows it, and the `iretq` of
//! `interrupt_common` otherwise.

use super::gdt::{USER_CODE_SELECTOR, USER_DATA_SELECTOR};
#[cfg(target_os = "none")]
use super::idt::{self, TrapFrame};
#[cfg(target_os = "none")]
use core::{
    arch::{asm, global_asm},
    mem::offset_of,
    sync::atomic::{AtomicU64, Ordering},
};
use kidneyos_shared::mem::USER_TOP;

/// The per-CPU area that GS points at in the entry stub (the GS rule).
#[cfg(target_os = "none")]
#[repr(C)]
struct PerCpu {
    /// The top of the running thread's kernel stack: the same value as
    /// TSS.rsp0, which `gdt::set_kernel_stack` sets.
    kernel_stack_top: AtomicU64,
    /// The user stack pointer, kept here while the stub switches stacks.
    user_stack_pointer: AtomicU64,
}

#[cfg(target_os = "none")]
static PER_CPU: PerCpu = PerCpu {
    kernel_stack_top: AtomicU64::new(0),
    user_stack_pointer: AtomicU64::new(0),
};

/// Sets the kernel stack of `syscall` (see `gdt::set_kernel_stack`, which
/// calls it with interrupts disabled).
#[cfg(target_os = "none")]
pub fn set_kernel_stack(top: u64) {
    PER_CPU.kernel_stack_top.store(top, Ordering::Relaxed);
}

/// rflags bits.
const RFLAGS_TF: u64 = 1 << 8;
const RFLAGS_IF: u64 = 1 << 9;
const RFLAGS_DF: u64 = 1 << 10;
const RFLAGS_NT: u64 = 1 << 14;
const RFLAGS_RF: u64 = 1 << 16;
const RFLAGS_VM: u64 = 1 << 17;
const RFLAGS_AC: u64 = 1 << 18;

/// The rflags bits that `syscall` clears: interrupts stay masked until
/// `system_call` enables them (after the stack switch and the second
/// `swapgs`), no single-step trap in the stub, the direction flag clear as
/// the ABI wants, and AC clear (the AC rule: this path doesn't go through
/// the `clac` of `interrupt_common`).
const FMASK: u64 = RFLAGS_IF | RFLAGS_TF | RFLAGS_DF | RFLAGS_AC | RFLAGS_NT;

/// Whether `sysretq` can return to the user frame with code segment `cs`,
/// stack segment `ss`, instruction pointer `rip` and flags `rflags`; if not,
/// the return is through `iretq`.
///
/// `sysretq` loads the fixed user selectors and doesn't check rip: on Intel
/// CPUs, a non-canonical rcx makes it raise #GP in ring 0, on the user stack.
/// So it is only used for an ordinary return to user code: the user
/// selectors, rip canonical and below `USER_TOP`, interrupts enabled (as in
/// user mode) and no trap or virtual-8086 flags. A frame that a handler
/// changed in another way returns through `iretq`.
pub fn can_sysret(cs: u64, ss: u64, rip: u64, rflags: u64) -> bool {
    let canonical = !(1 << 47..0xFFFF_8000_0000_0000).contains(&rip);
    cs == u64::from(USER_CODE_SELECTOR)
        && ss == u64::from(USER_DATA_SELECTOR)
        && canonical
        && usize::try_from(rip).is_ok_and(|rip| rip < USER_TOP)
        && rflags & RFLAGS_IF != 0
        && rflags & (RFLAGS_RF | RFLAGS_TF | RFLAGS_VM) == 0
}

/// Called by `syscall_entry` with the frame, with interrupts disabled.
/// Returns whether to return with `sysretq`.
#[cfg(target_os = "none")]
extern "C" fn syscall_dispatch(frame: &mut TrapFrame) -> bool {
    idt::system_call(frame);
    can_sysret(frame.cs, frame.ss, frame.rip, frame.rflags)
}

#[cfg(target_os = "none")]
global_asm!(
    "
    .section .text.syscall_entry, \"ax\"
    .global syscall_entry
syscall_entry:
    // The GS rule: GS is the per-CPU area from here to the next swapgs.
    // Interrupts are masked (FMASK).
    swapgs
    mov %rsp, %gs:{user_rsp}
    mov %gs:{kernel_rsp}, %rsp
    // The frame that the CPU pushes for an interrupt from user mode.
    pushq ${user_ss}
    pushq %gs:{user_rsp}
    pushq %r11 // rflags
    pushq ${user_cs}
    pushq %rcx // rip
    swapgs
    // The rest of the TrapFrame, as the int 0x80 stub and interrupt_common
    // push it.
    pushq $0 // error code
    pushq ${vector}
    push %rax
    push %rbx
    push %rcx
    push %rdx
    push %rsi
    push %rdi
    push %rbp
    push %r8
    push %r9
    push %r10
    push %r11
    push %r12
    push %r13
    push %r14
    push %r15
    mov %rsp, %rdi // &mut TrapFrame
    // As in interrupt_common: rbx keeps the frame, and the stack is
    // 16-byte aligned at the call.
    mov %rsp, %rbx
    and $-16, %rsp
    call {dispatch}
    mov %rbx, %rsp
    test %al, %al
    jz interrupt_return
    // The sysret check passed (see can_sysret). Interrupts are masked
    // again (system_call masks them before it returns).
    pop %r15
    pop %r14
    pop %r13
    pop %r12
    pop %r11
    pop %r10
    pop %r9
    pop %r8
    pop %rbp
    pop %rdi
    pop %rsi
    pop %rdx
    pop %rcx
    pop %rbx
    pop %rax
    // vector, error code, rip, cs, rflags, rsp, ss
    mov 16(%rsp), %rcx
    mov 32(%rsp), %r11
    mov 40(%rsp), %rsp
    sysretq
    ",
    user_rsp = const offset_of!(PerCpu, user_stack_pointer),
    kernel_rsp = const offset_of!(PerCpu, kernel_stack_top),
    user_ss = const USER_DATA_SELECTOR,
    user_cs = const USER_CODE_SELECTOR,
    vector = const idt::SYSCALL,
    dispatch = sym syscall_dispatch,
    options(att_syntax),
);

#[cfg(target_os = "none")]
mod msr {
    pub const EFER: u32 = 0xC000_0080;
    pub const STAR: u32 = 0xC000_0081;
    pub const LSTAR: u32 = 0xC000_0082;
    pub const FMASK: u32 = 0xC000_0084;
    pub const GS_BASE: u32 = 0xC000_0101;
    pub const KERNEL_GS_BASE: u32 = 0xC000_0102;

    /// EFER.SCE: the `syscall` and `sysret` instructions.
    pub const EFER_SCE: u64 = 1;
}

#[cfg(target_os = "none")]
fn read_msr(msr: u32) -> u64 {
    let (low, high): (u32, u32);
    // SAFETY: Only reads an MSR that every x86_64 CPU has (the callers'),
    // which changes nothing.
    unsafe {
        asm!("rdmsr", in("ecx") msr, out("eax") low, out("edx") high, options(nomem, nostack, preserves_flags))
    };
    u64::from(high) << 32 | u64::from(low)
}

/// # Safety
///
/// Writing `value` to `msr` must not break the code that runs after.
#[cfg(target_os = "none")]
unsafe fn write_msr(msr: u32, value: u64) {
    #[expect(
        clippy::cast_possible_truncation,
        reason = "wrmsr takes the value in two 32-bit halves"
    )]
    let (low, high) = (value as u32, (value >> 32) as u32);
    // SAFETY: Per the caller.
    unsafe {
        asm!("wrmsr", in("ecx") msr, in("eax") low, in("edx") high, options(nomem, nostack, preserves_flags))
    };
}

/// Turns on `syscall`, with `syscall_entry` as its entry point.
///
/// # Safety
///
/// Must be called once, after `gdt::init` (whose selectors STAR names), with
/// interrupts disabled.
#[cfg(target_os = "none")]
pub unsafe fn init() {
    unsafe extern "C" {
        fn syscall_entry();
    }
    // `syscall` loads CS = STAR[47:32] and SS = that + 8; `sysretq` loads
    // CS = STAR[63:48] + 16 and SS = STAR[63:48] + 8, with RPL 3.
    const _: () = assert!(super::gdt::KERNEL_DATA_SELECTOR == super::gdt::KERNEL_CODE_SELECTOR + 8);
    const _: () = assert!(USER_CODE_SELECTOR == (super::gdt::KERNEL_DATA_SELECTOR + 16) | 3);
    const _: () = assert!(USER_DATA_SELECTOR == (super::gdt::KERNEL_DATA_SELECTOR + 8) | 3);
    let star = u64::from(super::gdt::KERNEL_DATA_SELECTOR) << 48
        | u64::from(super::gdt::KERNEL_CODE_SELECTOR) << 32;
    let per_cpu = &raw const PER_CPU as u64;
    // SAFETY: The GS rule: user mode starts with GS base 0, and only the
    // entry stub swaps in the per-CPU area. STAR names the GDT's selectors
    // (checked above). LSTAR is the entry stub, which follows the GS rule
    // and masks with FMASK. Nothing runs in user mode yet.
    unsafe {
        write_msr(msr::STAR, star);
        write_msr(msr::LSTAR, syscall_entry as *const () as u64);
        write_msr(msr::FMASK, FMASK);
        write_msr(msr::GS_BASE, 0);
        write_msr(msr::KERNEL_GS_BASE, per_cpu);
        write_msr(msr::EFER, read_msr(msr::EFER) | msr::EFER_SCE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_CS: u64 = USER_CODE_SELECTOR as u64;
    const USER_SS: u64 = USER_DATA_SELECTOR as u64;
    const USER_FLAGS: u64 = RFLAGS_IF | 0x2;

    fn sysret(rip: u64) -> bool {
        can_sysret(USER_CS, USER_SS, rip, USER_FLAGS)
    }

    #[test]
    fn ordinary_return() {
        assert!(sysret(0x40_1000));
        // Flags that user code may set.
        assert!(can_sysret(
            USER_CS,
            USER_SS,
            0x40_1000,
            USER_FLAGS | RFLAGS_DF | RFLAGS_AC | 0xFF
        ));
    }

    #[test]
    fn rip_at_user_top() {
        let top = USER_TOP as u64;
        assert!(sysret(top - 1));
        assert!(!sysret(top));
        assert!(!sysret(top + 0x1000));
    }

    #[test]
    fn non_canonical_rip() {
        assert!(!sysret(0x0000_8000_0000_0000));
        assert!(!sysret(0x1234_5678_9ABC_DEF0));
        assert!(!sysret(0xFFFF_7FFF_FFFF_FFFF));
        // Canonical, but a kernel address.
        assert!(!sysret(0xFFFF_FFFF_8000_0000));
    }

    #[test]
    fn kernel_selectors() {
        let kernel_cs = u64::from(super::super::gdt::KERNEL_CODE_SELECTOR);
        let kernel_ss = u64::from(super::super::gdt::KERNEL_DATA_SELECTOR);
        assert!(!can_sysret(kernel_cs, USER_SS, 0x40_1000, USER_FLAGS));
        assert!(!can_sysret(USER_CS, kernel_ss, 0x40_1000, USER_FLAGS));
        assert!(!can_sysret(kernel_cs, kernel_ss, 0x40_1000, USER_FLAGS));
    }

    #[test]
    fn flags() {
        assert!(!can_sysret(
            USER_CS,
            USER_SS,
            0x40_1000,
            USER_FLAGS & !RFLAGS_IF
        ));
        for flag in [RFLAGS_RF, RFLAGS_TF, RFLAGS_VM] {
            assert!(!can_sysret(USER_CS, USER_SS, 0x40_1000, USER_FLAGS | flag));
        }
    }

    #[test]
    fn fmask_clears_the_entry_flags() {
        for flag in [RFLAGS_IF, RFLAGS_TF, RFLAGS_DF, RFLAGS_AC, RFLAGS_NT] {
            assert_ne!(FMASK & flag, 0);
        }
    }
}
