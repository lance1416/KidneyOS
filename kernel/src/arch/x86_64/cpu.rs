//! CPU feature detection, and the CPU features that the kernel turns on.

use core::arch::{
    asm,
    x86_64::{__cpuid_count, CpuidResult},
};
use core::sync::atomic::Ordering;
use kidneyos_shared::println;

/// CPUID leaf 1, EDX bit 7: machine-check exceptions (MCE).
const CPUID_1_EDX_MCE: u32 = 1 << 7;

/// CPUID leaf 1, EDX bit 13: global pages (PGE).
const CPUID_1_EDX_PGE: u32 = 1 << 13;

/// CPUID leaf 7, subleaf 0, EBX bit 7: SMEP.
const CPUID_7_EBX_SMEP: u32 = 1 << 7;

/// CPUID leaf 7, subleaf 0, EBX bit 20: SMAP.
const CPUID_7_EBX_SMAP: u32 = 1 << 20;

/// CPUID leaf 7, subleaf 0, ECX bit 2: UMIP.
const CPUID_7_ECX_UMIP: u32 = 1 << 2;

/// CR4 bit 6: Machine-Check Enable. A hardware error raises a machine-check
/// exception. Without it, the error resets the machine.
pub const CR4_MCE: u64 = 1 << 6;

/// CR4 bit 7: Page Global Enable. A CR3 load doesn't flush global pages from
/// the TLB.
pub const CR4_PGE: u64 = 1 << 7;

/// CR4 bit 11: User-Mode Instruction Prevention. The instructions that store the
/// addresses of kernel tables (`sgdt`, `sidt`, `sldt`, `str` and `smsw`) raise
/// #GP in user mode.
pub const CR4_UMIP: u64 = 1 << 11;

/// CR4 bit 20: Supervisor Mode Execution Prevention. An instruction fetch from
/// a user page in ring 0 is a page fault.
pub const CR4_SMEP: u64 = 1 << 20;

/// CR4 bit 21: Supervisor Mode Access Prevention. A kernel access to a user
/// page is a page fault unless RFLAGS.AC is set (see
/// [`super::allow_user_access`]).
pub const CR4_SMAP: u64 = 1 << 21;

/// CPUID leaf 7, subleaf 0, or zeroes if the CPU doesn't have the leaf.
fn extended_features() -> CpuidResult {
    if __cpuid_count(0, 0).eax >= 7 {
        __cpuid_count(7, 0)
    } else {
        CpuidResult {
            eax: 0,
            ebx: 0,
            ecx: 0,
            edx: 0,
        }
    }
}

/// Reads CR4.
pub fn cr4() -> u64 {
    let cr4: u64;
    // SAFETY: Only reads CR4.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4
}

/// Sets the `bits` in CR4.
///
/// # Safety
///
/// The CPU must have the features of `bits`, and turning them on must not
/// break the code that runs after.
unsafe fn set_cr4_bits(bits: u64) {
    // SAFETY: Per the caller.
    unsafe {
        asm!(
            "mov {tmp}, cr4",
            "or {tmp}, {bits}",
            "mov cr4, {tmp}",
            tmp = out(reg) _,
            bits = in(reg) bits,
            options(nostack, preserves_flags),
        );
    }
}

/// Turns on machine-check exceptions ([`CR4_MCE`]) if the CPU has them.
///
/// # Safety
///
/// The GDT, the TSS and the IDT must be loaded.
pub unsafe fn enable_machine_checks() {
    if __cpuid_count(1, 0).edx & CPUID_1_EDX_MCE != 0 {
        // SAFETY: The CPU has them. Per the caller, there is a handler.
        unsafe { set_cr4_bits(CR4_MCE) };
    }
}

/// Turns on global pages ([`CR4_PGE`]) if the CPU has them, and logs it.
///
/// # Safety
///
/// The kernel page tables must be loaded, and every later change to a global
/// page must be followed by an `invlpg` (see `paging.rs`).
pub unsafe fn enable_global_pages() {
    let pge = __cpuid_count(1, 0).edx & CPUID_1_EDX_PGE != 0;
    if pge {
        // SAFETY: The CPU has PGE. Per the caller, changes to global pages are
        // flushed. Setting PGE flushes the whole TLB.
        unsafe { set_cr4_bits(CR4_PGE) };
    }
    println!("Global pages: {}", state(pge));
}

/// How a feature's state is logged.
fn state(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off (the CPU doesn't have it)"
    }
}

/// Turns on SMEP ([`CR4_SMEP`]), SMAP ([`CR4_SMAP`]) and UMIP ([`CR4_UMIP`]) if
/// the CPU has them, and logs it.
///
/// # Safety
///
/// The kernel page tables must be loaded and map no user page. From here on,
/// the kernel must not run code from user pages, and may access them only
/// through the user copies (`mem::user`).
pub unsafe fn enable_protections() {
    let features = extended_features();
    let smep = features.ebx & CPUID_7_EBX_SMEP != 0;
    let smap = features.ebx & CPUID_7_EBX_SMAP != 0;
    let umip = features.ecx & CPUID_7_ECX_UMIP != 0;
    let bits = if smep { CR4_SMEP } else { 0 }
        | if smap { CR4_SMAP } else { 0 }
        | if umip { CR4_UMIP } else { 0 };
    // SAFETY: The CPU has these features. Per the caller, the kernel follows
    // their rules. AC is clear: the boot code never sets it.
    unsafe { set_cr4_bits(bits) };
    super::SMAP_ON.store(smap, Ordering::Relaxed);
    println!(
        "CPU protections: SMEP {}, SMAP {}, UMIP {}",
        state(smep),
        state(smap),
        state(umip)
    );
}
