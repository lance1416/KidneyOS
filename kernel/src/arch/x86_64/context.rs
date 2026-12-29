//! Switching between the kernel stacks of threads.
//!
//! The SysV calling convention makes the caller save the other registers, so
//! `context_switch` saves only rbx, rbp and r12-r15. The kernel uses no x87 or
//! SSE registers; [`switch_fpu`] switches those of user programs.

use crate::threading::{thread_control_block::ThreadControlBlock, thread_functions::run_thread};
use alloc::boxed::Box;

/// Switches from the stack of `switch_from` to that of `switch_to`, and
/// returns `switch_from` in the context of `switch_to`.
///
/// A new thread starts in `prepare_thread`, with the stack that
/// [`ThreadControlBlock::new_with_setup`] builds: a [`SwitchThreadsContext`]
/// below a [`PrepareThreadContext`].
///
/// # Safety
///
/// Both must point to valid threads, `switch_to`'s stack pointer must point to
/// a `SwitchThreadsContext`, and interrupts must be disabled.
#[unsafe(naked)]
pub unsafe extern "C" fn context_switch(
    _switch_from: *mut ThreadControlBlock,
    _switch_to: *mut ThreadControlBlock,
) -> *mut ThreadControlBlock {
    core::arch::naked_asm!(
        // The return address is already on the stack, as the last field of
        // SwitchThreadsContext.
        "push rbp",
        "push rbx",
        "push r12",
        "push r13",
        "push r14",
        "push r15",
        "mov [rdi + {offset}], rsp",
        "mov rsp, [rsi + {offset}]",
        "pop r15",
        "pop r14",
        "pop r13",
        "pop r12",
        "pop rbx",
        "pop rbp",
        // rdi and rsi still hold the arguments: `prepare_thread` passes them
        // to `run_thread`.
        "mov rax, rdi",
        "ret",
        offset = const ThreadControlBlock::KERNEL_STACK_POINTER_OFFSET,
    )
}

/// What `context_switch` saves on the stack of a thread, from the stack
/// pointer up.
#[repr(C)]
pub struct SwitchThreadsContext {
    r15: usize,
    r14: usize,
    r13: usize,
    r12: usize,
    rbx: usize,
    rbp: usize,
    /// Where `context_switch` returns to.
    rip: unsafe extern "C" fn() -> !,
}

impl SwitchThreadsContext {
    /// The context of a new thread: `prepare_thread`, with zeroed registers
    /// (rbp = 0 ends the frame pointer chain).
    pub fn new() -> Self {
        Self {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            rbx: 0,
            rbp: 0,
            rip: prepare_thread,
        }
    }
}

/// What a new thread's stack has above its [`SwitchThreadsContext`]: the entry
/// function, as the return address of `prepare_thread`. Nothing reads it, but
/// it keeps the stack pointer 16-byte aligned.
#[repr(C)]
pub struct PrepareThreadContext {
    _entry_function: *const u8,
}

impl PrepareThreadContext {
    pub fn new(entry_function: *const u8) -> Self {
        Self {
            _entry_function: entry_function,
        }
    }
}

const _: () = assert!(
    (size_of::<SwitchThreadsContext>() + size_of::<PrepareThreadContext>()).is_multiple_of(16),
    "a new thread's stack pointer must stay 16-byte aligned"
);

/// Where a new thread starts. `context_switch` returns to it with
/// `switch_from` in rdi and `switch_to` in rsi, the arguments of `run_thread`.
#[unsafe(naked)]
unsafe extern "C" fn prepare_thread() -> ! {
    core::arch::naked_asm!(
        // The SysV ABI requires a 16-byte aligned stack at a call.
        "and rsp, -16",
        "call {run_thread}",
        "ud2", // run_thread never returns.
        run_thread = sym run_thread,
    )
}

/// The x87 and SSE registers of a thread that isn't running.
///
/// [`switch_fpu`] saves and restores them on every thread switch.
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
    /// thread must not need its registers any more.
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
