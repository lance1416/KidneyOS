//! CPU features: which ones the CPU has (`cpuid`), and the protections that
//! the kernel turns on at boot.

use core::arch::{asm, x86_64::__cpuid_count};
use core::sync::atomic::Ordering;
use kidneyos_shared::println;

/// CPUID leaf 7, subleaf 0, EBX bit 7: SMEP.
const CPUID_7_EBX_SMEP: u32 = 1 << 7;

/// CPUID leaf 7, subleaf 0, EBX bit 20: SMAP.
const CPUID_7_EBX_SMAP: u32 = 1 << 20;

/// CR4 bit 20: Supervisor Mode Execution Prevention. With it, the kernel
/// can't execute code from a user page: an instruction fetch from a page with
/// the user bit set, in ring 0, is a page fault.
pub const CR4_SMEP: u64 = 1 << 20;

/// CR4 bit 21: Supervisor Mode Access Prevention. With it, a kernel read or
/// write of a page with the user bit set is a page fault, unless RFLAGS.AC is
/// set (see [`super::allow_user_access`]).
pub const CR4_SMAP: u64 = 1 << 21;

/// EBX of CPUID leaf 7, subleaf 0 (the structured extended features), or 0
/// if the CPU doesn't have leaf 7.
fn extended_features() -> u32 {
    if __cpuid_count(0, 0).eax >= 7 {
        __cpuid_count(7, 0).ebx
    } else {
        0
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

/// What to log for a protection.
fn state(on: bool) -> &'static str {
    if on {
        "on"
    } else {
        "off (the CPU doesn't have it)"
    }
}

/// Turns on SMEP (see [`CR4_SMEP`]) and SMAP (see [`CR4_SMAP`]) if the CPU
/// has them, and logs them.
///
/// # Safety
///
/// No code that the kernel runs may be in a user page, and from here on, the
/// kernel may touch user pages only through the user copies (in
/// `mem::user`): the kernel page tables must be loaded, and no user page
/// mapped yet.
pub unsafe fn enable_protections() {
    let features = extended_features();
    let smep = features & CPUID_7_EBX_SMEP != 0;
    let smap = features & CPUID_7_EBX_SMAP != 0;
    let bits = if smep { CR4_SMEP } else { 0 } | if smap { CR4_SMAP } else { 0 };
    // SAFETY: Only features that the CPU has. Per the caller, the kernel
    // doesn't execute from user pages, and only the user copies access them,
    // with AC set; so SMEP and SMAP change nothing for code that runs
    // correctly. AC is clear here: the boot code never sets it.
    unsafe { set_cr4_bits(bits) };
    // From here on, `stac` and `clac` exist.
    super::SMAP_ON.store(smap, Ordering::Relaxed);
    println!(
        "CPU protections: SMEP {}, SMAP {}",
        state(smep),
        state(smap)
    );
}
