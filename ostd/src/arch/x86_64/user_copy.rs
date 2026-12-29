//! The copies between user memory and kernel buffers.
//!
//! A page fault in a copy that the kernel can't handle ends the copy, which
//! then fails (see [`end_copy`]). So a copy is safe with any user address.

#[cfg(target_os = "none")]
use super::idt::TrapFrame;
use crate::mem::USER_TOP;
#[cfg(target_os = "none")]
use core::arch::global_asm;

#[cfg(target_os = "none")]
unsafe extern "C" {
    /// Copies `len` bytes from `src` to `dst`, and returns how many are left.
    /// One of the ranges is in user memory.
    ///
    /// It is the only code that sets AC, which lets the kernel access user
    /// pages (see [`super::user_access_allowed`]).
    fn user_copy(dst: *mut u8, src: *const u8, len: usize) -> usize;
    /// The only instruction of `user_copy` that accesses memory.
    fn user_copy_access();
    /// What follows it.
    fn user_copy_end();
}

#[cfg(target_os = "none")]
global_asm!(
    "
    .section .text.user_copy, \"ax\"
    .global user_copy
    .global user_copy_access
    .global user_copy_end
user_copy:
    mov %rdx, %rcx
    cmpb $0, {smap_on}(%rip)
    je user_copy_access
    stac
user_copy_access:
    rep movsb
user_copy_end:
    // rcx has the number of bytes left, also after a page fault.
    mov %rcx, %rax
    cmpb $0, {smap_on}(%rip)
    je 1f
    clac
1:
    ret
    ",
    smap_on = sym super::SMAP_ON,
    options(att_syntax),
);

/// Host tests have no user memory, so every copy fails.
#[cfg(not(target_os = "none"))]
unsafe fn user_copy(_dst: *mut u8, _src: *const u8, len: usize) -> usize {
    len
}

/// A page of the user memory couldn't be accessed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserCopyError;

fn is_user_range(addr: usize, len: usize) -> bool {
    addr.checked_add(len).is_some_and(|end| end <= USER_TOP)
}

/// Copies `dst.len()` bytes from user address `src` in the loaded page tables.
/// On failure, a part of `dst` can have changed.
pub fn copy_from_user(dst: &mut [u8], src: usize) -> Result<(), UserCopyError> {
    if !is_user_range(src, dst.len()) {
        return Err(UserCopyError);
    }
    // SAFETY: `dst` is a kernel buffer, so it doesn't overlap user memory. A
    // page fault on the user range ends the copy.
    let left = unsafe { user_copy(dst.as_mut_ptr(), src as *const u8, dst.len()) };
    if left == 0 {
        Ok(())
    } else {
        Err(UserCopyError)
    }
}

/// Copies `src` to user address `dst` in the loaded page tables. On failure, a
/// part of it can have been written.
pub fn copy_to_user(dst: usize, src: &[u8]) -> Result<(), UserCopyError> {
    if !is_user_range(dst, src.len()) {
        return Err(UserCopyError);
    }
    // SAFETY: As in `copy_from_user`. User pages hold no kernel data.
    let left = unsafe { user_copy(dst as *mut u8, src.as_ptr(), src.len()) };
    if left == 0 {
        Ok(())
    } else {
        Err(UserCopyError)
    }
}

/// If the page fault of `frame` came in a copy, makes the copy end with an
/// error when the handler returns, and returns true.
#[cfg(target_os = "none")]
pub(super) fn end_copy(frame: &mut TrapFrame) -> bool {
    let in_copy = frame.rip == user_copy_access as *const () as u64;
    if in_copy {
        frame.rip = user_copy_end as *const () as u64;
    }
    in_copy
}

#[cfg(target_os = "none")]
mod ktests {
    use super::{UserCopyError, copy_from_user, copy_to_user};
    use crate::arch::user_access_allowed;
    use crate::mem::{PHYS_MAP_OFFSET, USER_TOP};

    kernel_test! {
        /// A copy fails if the user address isn't mapped, and leaves AC clear.
        fn a_copy_of_an_unmapped_page_fails() {
            let mut buffer = [7; 16];
            for addr in [0, 0x40_0000, USER_TOP - 16] {
                assert_eq!(copy_from_user(&mut buffer, addr), Err(UserCopyError));
                assert_eq!(copy_to_user(addr, &buffer), Err(UserCopyError));
                assert!(!user_access_allowed());
            }
            assert_eq!(buffer, [7; 16]);
        }
    }

    kernel_test! {
        /// A copy fails for every address outside the user half.
        fn a_copy_of_a_kernel_address_fails() {
            let mut buffer = [0; 16];
            for addr in [USER_TOP - 15, USER_TOP, PHYS_MAP_OFFSET, usize::MAX - 3] {
                assert_eq!(copy_from_user(&mut buffer, addr), Err(UserCopyError));
                assert_eq!(copy_to_user(addr, &buffer), Err(UserCopyError));
            }
        }
    }
}
