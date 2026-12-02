//! CPU features: which ones the CPU has (`cpuid`), and the protections that
//! the kernel turns on at boot.

use core::arch::asm;
use kidneyos_shared::println;

/// CPUID leaf 7, subleaf 0, EBX bit 7: SMEP.
const CPUID_7_EBX_SMEP: u32 = 1 << 7;

/// CR4 bit 20: Supervisor Mode Execution Prevention. With it, the kernel
/// can't execute code from a user page: an instruction fetch from a page with
/// the user bit set, in ring 0, is a page fault.
pub const CR4_SMEP: u64 = 1 << 20;

/// The registers `[eax, ebx, ecx, edx]` that `cpuid` gives for `leaf` and
/// `subleaf`.
fn cpuid(leaf: u32, subleaf: u32) -> [u32; 4] {
    let (eax, ebx, ecx, edx): (u32, u64, u32, u32);
    // SAFETY: cpuid only writes eax, ebx, ecx and edx, and every x86_64 CPU
    // has it. LLVM reserves rbx, so it is saved in another register and
    // swapped back.
    unsafe {
        asm!(
            "mov {ebx:r}, rbx",
            "cpuid",
            "xchg {ebx:r}, rbx",
            ebx = out(reg) ebx,
            inout("eax") leaf => eax,
            inout("ecx") subleaf => ecx,
            out("edx") edx,
            options(nomem, nostack, preserves_flags),
        );
    }
    #[expect(
        clippy::cast_possible_truncation,
        reason = "cpuid writes ebx, the low 32 bits"
    )]
    [eax, ebx as u32, ecx, edx]
}

/// EBX of CPUID leaf 7, subleaf 0 (the structured extended features), or 0
/// if the CPU doesn't have leaf 7.
fn extended_features() -> u32 {
    let [max_leaf, ..] = cpuid(0, 0);
    if max_leaf >= 7 { cpuid(7, 0)[1] } else { 0 }
}

/// Reads CR4.
pub fn cr4() -> u64 {
    let cr4: u64;
    // SAFETY: Only reads CR4.
    unsafe { asm!("mov {}, cr4", out(reg) cr4, options(nomem, nostack, preserves_flags)) };
    cr4
}

/// Turns on SMEP (see [`CR4_SMEP`]) if the CPU has it, and logs it.
///
/// # Safety
///
/// No code that the kernel runs may be in a user page: the kernel page tables
/// must be loaded.
pub unsafe fn enable_protections() {
    let smep = extended_features() & CPUID_7_EBX_SMEP != 0;
    if smep {
        // SAFETY: Per the caller, the kernel doesn't execute from user pages,
        // so SMEP changes nothing for code that runs correctly.
        unsafe {
            asm!(
                "mov {tmp}, cr4",
                "or {tmp}, {smep}",
                "mov cr4, {tmp}",
                tmp = out(reg) _,
                smep = const CR4_SMEP,
                options(nostack, preserves_flags),
            );
        }
    }
    println!(
        "CPU protections: SMEP {}",
        if smep {
            "on"
        } else {
            "off (the CPU doesn't have it)"
        }
    );
}
