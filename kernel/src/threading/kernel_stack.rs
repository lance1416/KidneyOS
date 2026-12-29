//! Kernel stacks, each with an unmapped guard page below it.
//!
//! The stacks are in the kernel half, from [`KERNEL_STACKS_START`], in slots:
//! a guard page, then the stack. A new stack uses the lowest free slot. Every
//! address space shares the kernel half, so a stack is mapped in all of them.
//! A stack overflow faults on the guard page, and the kernel panics.

use super::process::Tid;
use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::kernel_allocator;
use core::ptr::NonNull;
use kidneyos_shared::mem::{KERNEL_BASE, KERNEL_STACKS_START, PAGE_FRAME_SIZE, PHYS_MAP_OFFSET};

/// The size of a kernel stack in frames: 32 KiB. In a debug build, `execve`
/// with a timer interrupt on top needs more than 16 KiB.
pub const KERNEL_STACK_FRAMES: usize = 8;
pub const KERNEL_STACK_SIZE: usize = KERNEL_STACK_FRAMES * PAGE_FRAME_SIZE;
/// The size of a slot: the guard page and the stack.
const SLOT_SIZE: usize = PAGE_FRAME_SIZE + KERNEL_STACK_SIZE;
/// The number of slots: at least one for each tid.
const SLOTS: usize = Tid::MAX as usize + 1;
/// The end of the kernel stacks.
pub const KERNEL_STACKS_END: usize = KERNEL_STACKS_START + SLOTS * SLOT_SIZE;
const _: () = assert!(KERNEL_STACKS_START > PHYS_MAP_OFFSET && KERNEL_STACKS_END <= KERNEL_BASE);

/// The slots in use, one bit each.
static USED_SLOTS: SpinLockIrq<[u64; SLOTS / 64]> = SpinLockIrq::new([0; SLOTS / 64]);

/// Marks the lowest free slot as used, and returns it.
fn allocate_slot() -> Option<usize> {
    let mut used = USED_SLOTS.lock();
    let (index, word) = used
        .iter_mut()
        .enumerate()
        .find(|(_, word)| **word != u64::MAX)?;
    let bit = word.trailing_ones();
    *word |= 1 << bit;
    Some(index * 64 + bit as usize)
}

fn free_slot(slot: usize) {
    USED_SLOTS.lock()[slot / 64] &= !(1 << (slot % 64));
}

/// There is no memory for a kernel stack.
#[derive(Debug, PartialEq, Eq)]
pub struct OutOfMemory;

/// The kernel stack of a thread. It owns its slot and its frames, and unmaps
/// and frees them when it is dropped.
#[derive(Debug)]
pub struct KernelStack {
    slot: usize,
    /// The frames, in the direct map.
    frames: NonNull<u8>,
}

impl KernelStack {
    /// Allocates and maps a zeroed stack. Fails if there is no memory.
    pub fn new() -> Result<Self, OutOfMemory> {
        let frames = kernel_allocator()
            .frame_alloc(KERNEL_STACK_FRAMES)
            .map_err(|_| OutOfMemory)?;
        // SAFETY: The frames were just allocated, and nothing else uses them.
        unsafe { frames.as_ptr().write_bytes(0, KERNEL_STACK_SIZE) };
        let Some(slot) = allocate_slot() else {
            // SAFETY: The frames came from `frame_alloc`, and nothing uses them.
            unsafe { kernel_allocator().frame_dealloc(frames) };
            return Err(OutOfMemory);
        };

        // SAFETY: Only this stack uses its slot, so nothing refers to it. The
        // frames are in the direct map, and only this stack uses them.
        #[cfg(target_os = "none")]
        let mapped = unsafe {
            crate::arch::map_kernel_frames(
                (slot_start(slot) + PAGE_FRAME_SIZE) as u64,
                (frames.as_ptr() as usize - PHYS_MAP_OFFSET) as u64,
                KERNEL_STACK_FRAMES,
            )
        };
        // Host tests have no kernel page tables.
        #[cfg(not(target_os = "none"))]
        let mapped = false;

        if !mapped {
            free_slot(slot);
            // SAFETY: The frames came from `frame_alloc`, and nothing maps them.
            unsafe { kernel_allocator().frame_dealloc(frames) };
            return Err(OutOfMemory);
        }
        Ok(Self { slot, frames })
    }

    /// The lowest address of the stack.
    pub fn bottom(&self) -> NonNull<u8> {
        NonNull::new((slot_start(self.slot) + PAGE_FRAME_SIZE) as *mut u8).expect("not null")
    }

    /// The address just above the stack.
    pub fn top(&self) -> NonNull<u8> {
        // SAFETY: The stack is KERNEL_STACK_SIZE bytes long.
        unsafe { self.bottom().add(KERNEL_STACK_SIZE) }
    }
}

impl Drop for KernelStack {
    fn drop(&mut self) {
        // SAFETY: A stack is dropped with its thread, which doesn't run any
        // more. If it does, its next stack access faults.
        #[cfg(target_os = "none")]
        let unmapped = unsafe {
            crate::arch::unmap_kernel_pages(self.bottom().as_ptr() as u64, KERNEL_STACK_FRAMES)
        };
        #[cfg(target_os = "none")]
        assert!(unmapped, "a kernel stack wasn't mapped");
        free_slot(self.slot);
        // SAFETY: The frames came from `frame_alloc`, and nothing maps them any
        // more.
        unsafe { kernel_allocator().frame_dealloc(self.frames) };
    }
}

/// The start of `slot`, which is its guard page.
fn slot_start(slot: usize) -> usize {
    KERNEL_STACKS_START + slot * SLOT_SIZE
}

/// Whether `address` is in the guard page of a kernel stack.
pub fn is_guard_page(address: u64) -> bool {
    let Ok(address) = usize::try_from(address) else {
        return false;
    };
    (KERNEL_STACKS_START..KERNEL_STACKS_END).contains(&address)
        && (address - KERNEL_STACKS_START) % SLOT_SIZE < PAGE_FRAME_SIZE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_guard_page_is_just_below_the_stack() {
        let guard = slot_start(7);
        let bottom = guard + PAGE_FRAME_SIZE;
        assert!(is_guard_page(guard as u64));
        assert!(is_guard_page((bottom - 1) as u64));
        assert!(!is_guard_page(bottom as u64));
        assert!(!is_guard_page((bottom + KERNEL_STACK_SIZE - 1) as u64));
        // The next slot starts with its guard page.
        assert_eq!(bottom + KERNEL_STACK_SIZE, slot_start(8));
        assert!(is_guard_page(slot_start(8) as u64));
    }

    #[test]
    fn addresses_outside_the_stacks_are_not_guard_pages() {
        assert!(!is_guard_page(KERNEL_STACKS_START as u64 - 1));
        assert!(!is_guard_page(KERNEL_STACKS_END as u64));
        assert!(!is_guard_page(0));
        assert!(!is_guard_page(PHYS_MAP_OFFSET as u64));
    }
}

#[cfg(target_os = "none")]
pub use ktests::stack_overflow_test;

#[cfg(target_os = "none")]
mod ktests {
    use super::{KERNEL_STACK_FRAMES, KERNEL_STACK_SIZE, KernelStack, OutOfMemory, slot_start};
    use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts};
    use crate::kernel_allocator;
    use crate::mem::address_space::AddressSpace;
    use crate::system::processes;
    use crate::threading::thread_control_block::{ThreadControlBlock, ThreadCreateError};
    use crate::threading::{current_address_space, process};
    use core::{hint::black_box, ptr::NonNull};
    use kidneyos_shared::mem::{PAGE_FRAME_SIZE, PHYS_MAP_OFFSET};
    use kidneyos_shared::println;

    /// Checks that `pages` maps the stack to its frames, and not its guard page.
    fn assert_mapped(pages: &AddressSpace, stack: &KernelStack) {
        let bottom = stack.bottom().as_ptr() as usize;
        let frames = stack.frames.as_ptr() as usize - PHYS_MAP_OFFSET;
        for index in 0..KERNEL_STACK_FRAMES {
            let page = bottom + index * PAGE_FRAME_SIZE;
            let translation = pages.translate(page).expect("the stack is mapped");
            assert_eq!(translation.phys, (frames + index * PAGE_FRAME_SIZE) as u64);
            assert!(translation.flags.write && !translation.flags.user);
            assert!(!translation.flags.exec);
        }
        assert!(
            pages.translate(bottom - 1).is_none(),
            "the guard page is mapped"
        );
    }

    kernel_test! {
        /// A kernel stack is mapped in every address space, also in those made
        /// before it, above an unmapped guard page. Dropping it unmaps and frees
        /// it.
        fn a_kernel_stack_is_in_every_address_space() {
            let older = AddressSpace::new().expect("memory");
            let stack = KernelStack::new().expect("memory for a stack");
            let newer = AddressSpace::new().expect("memory");
            let frames_in_use = kernel_allocator().frames_in_use();
            let bottom = stack.bottom().as_ptr() as usize;
            assert_eq!(bottom, slot_start(stack.slot) + PAGE_FRAME_SIZE);
            assert_eq!(stack.top().as_ptr() as usize - bottom, KERNEL_STACK_SIZE);
            assert_mapped(&older, &stack);
            assert_mapped(&newer, &stack);

            drop(stack);
            assert!(older.translate(bottom).is_none());
            assert!(newer.translate(bottom).is_none());
            assert_eq!(kernel_allocator().frames_in_use(), frames_in_use - KERNEL_STACK_FRAMES);
            // A new stack uses the lowest free slot.
            let again = KernelStack::new().expect("memory for a stack");
            assert!(again.bottom().as_ptr() as usize <= bottom);
        }
    }

    /// A list of frame runs, linked through their first word.
    type Runs = Option<NonNull<u8>>;

    /// Allocates runs of frames until no run of `KERNEL_STACK_FRAMES` frames
    /// is free.
    fn take_stack_sized_runs() -> Runs {
        let mut runs: Runs = None;
        let mut frames = 1 << 20;
        while frames >= KERNEL_STACK_FRAMES {
            match kernel_allocator().frame_alloc(frames) {
                Ok(run) => {
                    // SAFETY: The run was just allocated, and nothing else uses
                    // it.
                    unsafe { run.cast::<Runs>().write(runs) };
                    runs = Some(run);
                }
                Err(_) => frames /= 2,
            }
        }
        runs
    }

    fn free_runs(mut runs: Runs) {
        while let Some(run) = runs {
            // SAFETY: `take_stack_sized_runs` wrote the next run there.
            runs = unsafe { run.cast::<Runs>().read() };
            // SAFETY: The run came from `frame_alloc`, and nothing else uses it.
            unsafe { kernel_allocator().frame_dealloc(run) };
        }
    }

    kernel_test! {
        /// Without memory for its kernel stack, a thread fails to start.
        fn a_thread_without_memory_for_its_stack_fails() {
            let process = process::current();
            let space = current_address_space();
            let (stack, thread) = {
                // No other thread may allocate while the memory is used up.
                let _interrupts = hold_interrupts(IntrLevel::IntrOff);
                let runs = take_stack_sized_runs();
                let stack = KernelStack::new();
                let thread = ThreadControlBlock::new_user(
                    NonNull::dangling(),
                    NonNull::dangling(),
                    process,
                    space,
                    processes(),
                );
                free_runs(runs);
                (stack, thread)
            };
            assert_eq!(stack.err(), Some(OutOfMemory));
            assert_eq!(thread.err(), Some(ThreadCreateError::OutOfMemory));
        }
    }

    /// Recurses until the stack overflows.
    fn recurse(depth: usize) -> usize {
        let frame = black_box([0_u8; 256]);
        if depth == 0 {
            return 0;
        }
        // Not a tail call: the frame stays until the call returns.
        recurse(depth - 1) + usize::from(black_box(frame)[0])
    }

    /// `KIDNEYOS_TEST=stackoverflow`: overflows the stack of a kernel thread.
    /// The kernel must panic.
    pub fn stack_overflow_test() -> i32 {
        println!("KIDNEYOS_TEST=stackoverflow: recursing");
        let result = recurse(black_box(usize::MAX));
        println!("KIDNEYOS_TEST=stackoverflow: failed: returned {result}");
        crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure)
    }
}
