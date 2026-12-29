//! [`Kernel`], the functions that this layer calls in the kernel.

use crate::mem::frame_allocator::CoreMapEntry;
use crate::task::Tid;
use core::alloc::AllocError;
use core::ops::Range;

/// What the kernel supplies: its policies, and its handlers of interrupts and
/// exceptions. [`entry!`] registers it.
pub trait Kernel: Sync {
    /// Starts the kernel, in the boot task with interrupts disabled. Memory can
    /// be allocated, and no other task exists.
    fn main(&self) -> !;

    /// Chooses `count` adjacent free frames. Returns their indexes in
    /// `core_map`. It runs with interrupts disabled, and must not allocate
    /// memory.
    fn place_frames(
        &self,
        core_map: &[CoreMapEntry],
        count: usize,
    ) -> Result<Range<usize>, AllocError>;

    /// Handles a system call of the running thread, and returns its result.
    fn system_call(&self, number: usize, args: [usize; 6]) -> isize;

    /// Handles a page fault on a user address, or in user mode. Returns whether
    /// to try the access again. If not, a user copy fails, and any other fault
    /// is fatal. For a fault in user mode it kills the process instead.
    fn page_fault(&self, fault: &PageFault) -> bool;

    /// Handles any other exception that the program caused.
    fn user_exception(&self, exception: &Exception) -> !;

    /// Handles interrupt request `irq` of a device, with interrupts disabled.
    fn interrupt(&self, irq: u8);

    /// Runs after each interrupt request. The kernel can switch to another
    /// task.
    fn preempt(&self);

    /// The running thread.
    fn current_tid(&self) -> Tid;

    /// Blocks the running thread until [`wake`](Self::wake) is called for it.
    /// Returns at once if it was called since the thread last slept. It may
    /// also return early.
    fn sleep(&self);

    /// Wakes thread `tid`, or makes its next [`sleep`](Self::sleep) return at
    /// once. Returns whether the thread exists. Interrupt handlers call it too.
    fn wake(&self, tid: Tid) -> bool;
}

/// A page fault.
#[derive(Clone, Copy, Debug)]
pub struct PageFault {
    pub address: usize,
    /// The address of the instruction.
    pub ip: usize,
    /// The CPU's error code.
    pub error_code: u64,
}

impl PageFault {
    /// Whether the page is present, so that the access broke its protection.
    pub fn is_present(&self) -> bool {
        self.error_code & (1 << 0) != 0
    }

    /// Whether the access was made in user mode.
    pub fn in_user_mode(&self) -> bool {
        self.error_code & (1 << 2) != 0
    }
}

/// An exception that isn't a page fault.
#[derive(Clone, Copy, Debug)]
pub struct Exception {
    pub vector: u8,
    pub name: &'static str,
    pub error_code: u64,
    /// The address of the instruction.
    pub ip: usize,
}

unsafe extern "Rust" {
    /// Only [`entry!`] defines it, with this type.
    #[link_name = "ostd_kernel"]
    safe static KERNEL: &'static dyn Kernel;
}

pub(crate) fn kernel() -> &'static dyn Kernel {
    KERNEL
}

/// Registers the kernel: a constant expression that implements [`Kernel`]. Use
/// it once in a program.
#[macro_export]
macro_rules! entry {
    ($kernel:expr) => {
        const _: () = {
            #[unsafe(export_name = "ostd_kernel")]
            static KERNEL: &'static dyn $crate::kernel::Kernel = &$kernel;
        };
    };
}

/// The kernel of the host tests of this crate, which don't call it.
#[cfg(test)]
mod tests {
    use super::*;

    struct NoKernel;

    crate::entry!(NoKernel);

    impl Kernel for NoKernel {
        fn main(&self) -> ! {
            unimplemented!()
        }

        fn place_frames(&self, _: &[CoreMapEntry], _: usize) -> Result<Range<usize>, AllocError> {
            unimplemented!()
        }

        fn system_call(&self, _: usize, _: [usize; 6]) -> isize {
            unimplemented!()
        }

        fn page_fault(&self, _: &PageFault) -> bool {
            unimplemented!()
        }

        fn user_exception(&self, _: &Exception) -> ! {
            unimplemented!()
        }

        fn interrupt(&self, _: u8) {
            unimplemented!()
        }

        fn preempt(&self) {
            unimplemented!()
        }

        fn current_tid(&self) -> Tid {
            unimplemented!()
        }

        fn sleep(&self) {
            unimplemented!()
        }

        fn wake(&self, _: Tid) -> bool {
            unimplemented!()
        }
    }
}
