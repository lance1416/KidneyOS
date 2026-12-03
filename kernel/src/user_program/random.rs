//! Random numbers from the CPU.

use core::arch::{asm, x86_64::__cpuid};

/// CPUID leaf 1, ECX bit 30: RDRAND.
const CPUID_1_ECX_RDRAND: u32 = 1 << 30;

/// Returns a random number from RDRAND, or `None` if it has none ready.
///
/// # Safety
///
/// The CPU must have RDRAND.
unsafe fn generate_random_i32() -> Option<i32> {
    let mut random_int: i32;
    let success: u8;

    // SAFETY: Per the caller. rdrand only writes the two output registers and the flags.
    unsafe {
        asm!(
            "rdrand {0:e}",
            "setc {1}",
            out(reg) random_int,
            out(reg_byte) success,
            options(nostack, nomem),
        );
    }

    (success == 1).then_some(random_int)
}

/// Fills `buffer` with random bytes, and returns their number. It is less than
/// the buffer's length if RDRAND has no more random numbers ready. Returns
/// `None` if the CPU doesn't have RDRAND.
pub fn getrandom(buffer: &mut [u8]) -> Option<usize> {
    if __cpuid(1).ecx & CPUID_1_ECX_RDRAND == 0 {
        return None;
    }
    let mut bytes_written: usize = 0;

    for chunk in buffer.chunks_mut(size_of::<i32>()) {
        // SAFETY: The CPU has RDRAND.
        let Some(random_int) = (unsafe { generate_random_i32() }) else {
            break;
        };
        chunk.copy_from_slice(&random_int.to_le_bytes()[..chunk.len()]);
        bytes_written += chunk.len();
    }

    Some(bytes_written)
}
