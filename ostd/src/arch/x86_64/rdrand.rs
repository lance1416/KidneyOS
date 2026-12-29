//! Random numbers from the CPU.

use core::arch::x86_64::{__cpuid, _rdrand64_step};

/// CPUID leaf 1, ECX bit 30: RDRAND.
const CPUID_1_ECX_RDRAND: u32 = 1 << 30;

/// How often to try RDRAND. Intel's manual says that more failures in a row
/// mean a broken CPU.
const TRIES: usize = 10;

/// Returns a random number from RDRAND, or `None` if it gives none.
#[target_feature(enable = "rdrand")]
fn random_u64() -> Option<u64> {
    let mut number = 0;
    (0..TRIES)
        .any(|_| _rdrand64_step(&mut number) == 1)
        .then_some(number)
}

/// Fills `buffer` with random bytes. Returns `None` if the CPU has no working
/// RDRAND.
pub fn getrandom(buffer: &mut [u8]) -> Option<()> {
    if __cpuid(1).ecx & CPUID_1_ECX_RDRAND == 0 {
        return None;
    }
    for chunk in buffer.chunks_mut(size_of::<u64>()) {
        // SAFETY: The CPU has RDRAND.
        let number = unsafe { random_u64() }?;
        chunk.copy_from_slice(&number.to_le_bytes()[..chunk.len()]);
    }
    Some(())
}
