//! Switching between kernel stacks.
//!
//! The SysV calling convention makes the caller save the other registers, so
//! `context_switch` saves only rbx, rbp and r12-r15. The kernel uses no x87 or
//! SSE registers; [`switch_fpu`] switches those of user programs.

use crate::task::start_task;
use alloc::boxed::Box;

/// Saves the registers on the stack and the stack pointer in `*from`, and
/// continues with those that `to` points at. Returns when another switch
/// continues with the saved ones.
///
/// # Safety
///
/// `from` must be valid for a write. `to` must point at a new
/// [`StartContext`], or come from an earlier switch and not have been used
/// since, and its stack must be valid. Interrupts must be disabled.
#[unsafe(naked)]
pub unsafe extern "C" fn context_switch(_from: *mut *mut u8, _to: *mut u8) {
    core::arch::naked_asm!(
        // The return address is already on the stack.
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi], rsp",
        "mov rsp, rsi",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        "ret",
    )
}

/// The top of the stack of a task that hasn't run: what `context_switch` pops,
/// from the stack pointer up.
#[repr(C)]
pub struct StartContext {
    r15: usize,
    r14: usize,
    r13: usize,
    r12: usize,
    rbx: usize,
    rbp: usize,
    /// Where `context_switch` returns to.
    rip: unsafe extern "C" fn() -> !,
    /// Keeps the size a multiple of 16.
    _padding: usize,
}

const _: () = assert!(size_of::<StartContext>().is_multiple_of(16));

impl StartContext {
    /// The context of a new task, which starts in `prepare_task`. rbp = 0 ends
    /// the frame pointer chain.
    pub fn new() -> Self {
        Self {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            rbx: 0,
            rbp: 0,
            rip: prepare_task,
            _padding: 0,
        }
    }
}

/// Where a new task starts.
#[unsafe(naked)]
unsafe extern "C" fn prepare_task() -> ! {
    core::arch::naked_asm!(
        // The SysV ABI requires a 16-byte aligned stack at a call.
        "and rsp, -16",
        "call {start_task}",
        "ud2", // It never returns.
        start_task = sym start_task,
    )
}

/// The x87 and SSE registers of a task that isn't running.
///
/// [`switch_fpu`] saves and restores them on every task switch.
#[derive(Debug)]
pub struct FpuState(Box<FxSaveArea>);

/// The 512-byte, 16-byte aligned area of `fxsave` and `fxrstor`.
#[repr(C, align(16))]
#[derive(Debug)]
struct FxSaveArea([u8; 512]);

impl FpuState {
    /// The state after `fninit`, with all SIMD floating-point exceptions
    /// masked (x87 control word 0x37F, MXCSR 0x1F80).
    pub fn new() -> Self {
        let mut area = Box::new(FxSaveArea([0; 512]));
        area.0[0..2].copy_from_slice(&0x037F_u16.to_le_bytes());
        area.0[24..28].copy_from_slice(&0x1F80_u32.to_le_bytes());
        Self(area)
    }

    /// Loads the x87 and SSE registers.
    ///
    /// # Safety
    ///
    /// SSE must be enabled (see `enable_sse` in kmain.rs), and the running
    /// task must not need its registers any more.
    pub unsafe fn load(&self) {
        // SAFETY: The area is 512 bytes, 16-byte aligned, and holds a valid
        // state.
        unsafe {
            core::arch::asm!(
                "fxrstor64 [{}]",
                in(reg) self.0.0.as_ptr(),
                options(nostack, preserves_flags, readonly),
            );
        }
    }
}

/// Saves the x87 and SSE registers in `from`, and loads those of `to`.
///
/// # Safety
///
/// SSE must be enabled (see `enable_sse` in kmain.rs), and `to` must come from
/// [`FpuState::new`] or a previous save.
pub unsafe fn switch_fpu(from: &mut FpuState, to: &FpuState) {
    // SAFETY: Both areas are 512 bytes and 16-byte aligned.
    unsafe {
        core::arch::asm!(
            "fxsave64 [{from}]",
            "fxrstor64 [{to}]",
            from = in(reg) from.0.0.as_mut_ptr(),
            to = in(reg) to.0.0.as_ptr(),
            options(nostack, preserves_flags),
        );
    }
}
