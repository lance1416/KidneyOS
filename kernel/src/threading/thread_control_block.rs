//! Threads, and loading programs for them.

use super::thread_functions::ThreadFunction;
use crate::arch::{FpuState, PrepareThreadContext, SwitchThreadsContext};
use crate::threading::process::{AddressSpace, Process, ProcessState, Tid};
use crate::user_program::elf::{
    ElfArchitecture, ElfClass, ElfProgramHeader, ElfProgramType, ElfUsage,
};
use crate::{
    kernel_allocator,
    mem::vma::{VMA, VMAInfo, VMAList},
    paging::{PageManager, PageManagerDefault},
    user_program::elf::Elf,
};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::{
    mem::size_of,
    ops::Range,
    ptr::{NonNull, copy_nonoverlapping, write_bytes},
};
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, PHYS_MAP_OFFSET, USER_TOP};
use kidneyos_shared::paging::PageFlags;

/// The size of a kernel stack in frames: 16 KiB, as on x86-64 Linux.
pub const KERNEL_THREAD_STACK_FRAMES: usize = 4;
const KERNEL_THREAD_STACK_SIZE: usize = KERNEL_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
pub const USER_THREAD_STACK_FRAMES: usize = 4 * 1024;
pub const USER_THREAD_STACK_SIZE: usize = USER_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
/// The user stack ends one page below the non-canonical hole.
pub const USER_STACK_BOTTOM_VIRT: usize = 0x7FFF_FFFF_F000 - USER_THREAD_STACK_SIZE;
/// The initial user stack pointer. The System V ABI requires 16-byte alignment
/// at the entry point.
pub const USER_STACK_TOP_VIRT: usize = USER_STACK_BOTTOM_VIRT + USER_THREAD_STACK_SIZE;
const _: () = assert!(USER_STACK_TOP_VIRT.is_multiple_of(16));

/// The state of a thread.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadStatus {
    /// It runs (it is in `ThreadState::running_thread`).
    Running,
    /// It can run, and is in the scheduler's ready queue.
    Ready,
    /// It sleeps until [`thread_wakeup`](super::thread_sleep::thread_wakeup), in
    /// the scheduler's blocked set.
    Blocked,
    /// It has exited. The next thread that runs frees it.
    Dying,
}

/// The VMAs of a new user address space: the stack and its guard page.
pub fn user_stack_vmas() -> VMAList {
    let mut vmas = VMAList::new();
    // TODO: Use the stack segment of the ELF file.
    let stack_avail = vmas.add_vma(
        VMA::new(VMAInfo::Stack, USER_THREAD_STACK_SIZE, true),
        USER_STACK_BOTTOM_VIRT,
    );
    assert!(stack_avail, "stack virtual address range not available");
    // A stack overflow faults on the guard page, which kills the process.
    let guard_avail = vmas.add_vma(
        VMA::new(VMAInfo::Guard, PAGE_FRAME_SIZE, false),
        USER_STACK_BOTTOM_VIRT - PAGE_FRAME_SIZE,
    );
    assert!(guard_avail, "stack guard page address range not available");
    vmas
}

/// A program in a new address space.
pub struct ProgramImage {
    pub entry: NonNull<u8>,
    pub page_manager: PageManager,
}

/// A thread.
#[derive(Debug)]
pub struct ThreadControlBlock {
    pub kernel_stack_pointer: NonNull<u8>,
    /// The lowest address of the kernel stack. It is dangling in the first
    /// kernel thread, which runs on the boot stack.
    pub kernel_stack: NonNull<u8>,

    /// Where the thread starts: a [`ThreadFunction`], or a user address.
    pub ip: NonNull<u8>,
    /// The initial user stack pointer.
    pub sp: NonNull<u8>,

    pub tid: Tid,
    /// The process the thread belongs to.
    pub process: Arc<Process>,
    /// Whether the thread runs in kernel mode only.
    pub is_kernel: bool,
    pub status: ThreadStatus,
    /// Whether a wakeup came while the thread wasn't blocked. The next
    /// `thread_sleep` then returns at once.
    pub wake_pending: bool,
    /// The address space that the thread runs in. It stays until the thread is
    /// freed, even if the process has released it.
    pub address_space: Arc<AddressSpace>,
    /// The floating-point and SIMD registers, while the thread isn't running.
    pub fpu: FpuState,
}

#[derive(Debug)]
pub enum ThreadElfCreateError {
    UnsupportedArchitecture,
    NotExecutable,
    InvalidEntryPoint,
    /// A loadable segment isn't in the user half, or overlaps another one.
    InvalidSegment,
    /// There is no memory for the loadable segments.
    OutOfMemory,
}

/// The pages and page flags of a loaded segment.
struct LoadedSegment {
    pages: Range<usize>,
    flags: PageFlags,
}

impl ThreadControlBlock {
    /// Loads the program `elf` into a new address space.
    pub fn load_program(elf: &Elf) -> Result<ProgramImage, ThreadElfCreateError> {
        // Position-independent executables have the type `Shared`.
        let executable = matches!(elf.header.usage, ElfUsage::Executable | ElfUsage::Shared);

        if !executable {
            return Err(ThreadElfCreateError::NotExecutable);
        }

        if (elf.header.class, elf.header.architecture) != (ElfClass::Elf64, ElfArchitecture::X8664)
        {
            return Err(ThreadElfCreateError::UnsupportedArchitecture);
        }

        let entry = usize::try_from(elf.header.program_entry)
            .map_err(|_| ThreadElfCreateError::InvalidEntryPoint)?;
        if entry >= USER_TOP {
            return Err(ThreadElfCreateError::InvalidEntryPoint);
        }
        let entry =
            NonNull::new(entry as *mut u8).ok_or(ThreadElfCreateError::InvalidEntryPoint)?;

        let mut page_manager = PageManager::default();
        let mut segments = Vec::new();
        for program_header in &elf.program_headers {
            if program_header.program_type != ElfProgramType::Load {
                continue;
            }
            // On an error, dropping the page manager frees the loaded frames.
            Self::load_segment(program_header, &mut page_manager, &mut segments)?;
        }

        Ok(ProgramImage {
            entry,
            page_manager,
        })
    }

    /// Maps and fills a loadable segment in `page_manager`, and adds it to
    /// `segments`. Two segments can share a page. It then has the flags of both,
    /// but can't be both writable and executable.
    fn load_segment(
        program_header: &ElfProgramHeader,
        page_manager: &mut PageManager,
        segments: &mut Vec<LoadedSegment>,
    ) -> Result<(), ThreadElfCreateError> {
        let start = usize::try_from(program_header.virtual_address)
            .map_err(|_| ThreadElfCreateError::InvalidSegment)?;
        let memory_size = usize::try_from(program_header.memory_size)
            .map_err(|_| ThreadElfCreateError::InvalidSegment)?;
        if memory_size == 0 {
            return Ok(());
        }
        // The first `data.len()` bytes come from the file. The rest (for
        // example, .bss) is zero. The parser checks that the data fits in
        // `memory_size`.
        let end = start
            .checked_add(memory_size)
            .ok_or(ThreadElfCreateError::InvalidSegment)?;
        let data_end = start + program_header.data.len();

        let pages = start - start % PAGE_FRAME_SIZE
            ..end
                .checked_next_multiple_of(PAGE_FRAME_SIZE)
                .ok_or(ThreadElfCreateError::InvalidSegment)?;
        if pages.end > USER_TOP {
            return Err(ThreadElfCreateError::InvalidSegment);
        }
        // W^X: a writable segment is never executable.
        let flags = PageFlags {
            write: program_header.writable,
            user: true,
            exec: program_header.executable && !program_header.writable,
        };
        // Segments may overlap only in the pages at their ends.
        if segments.iter().any(|segment| {
            let overlap_start = segment.pages.start.max(pages.start);
            let overlap_end = segment.pages.end.min(pages.end);
            overlap_end > overlap_start + PAGE_FRAME_SIZE
        }) {
            return Err(ThreadElfCreateError::InvalidSegment);
        }

        for page in pages.clone().step_by(PAGE_FRAME_SIZE) {
            let shared_flags = segments
                .iter()
                .filter(|segment| segment.pages.contains(&page))
                .fold(None, |merged: Option<PageFlags>, segment| {
                    let merged = merged.unwrap_or(segment.flags);
                    Some(PageFlags {
                        write: merged.write || segment.flags.write,
                        user: true,
                        exec: merged.exec || segment.flags.exec,
                    })
                });
            let kernel_page = match shared_flags {
                Some(old) => {
                    let merged = PageFlags {
                        write: old.write || flags.write,
                        user: true,
                        exec: old.exec || flags.exec,
                    };
                    if merged.write && merged.exec {
                        return Err(ThreadElfCreateError::InvalidSegment);
                    }
                    let phys = page_manager
                        .translate(page)
                        .expect("a loaded segment's page is mapped")
                        .phys;
                    let phys = usize::try_from(phys).expect("physical addresses fit in usize");
                    // SAFETY: Nothing runs in this address space yet.
                    unsafe { page_manager.protect(page, merged) };
                    (phys + PHYS_MAP_OFFSET) as *mut u8
                }
                None => {
                    let frame = page_manager
                        .allocate_frame()
                        .ok_or(ThreadElfCreateError::OutOfMemory)?;
                    // SAFETY: The frame was just allocated, for a page.
                    unsafe { write_bytes(frame.as_ptr(), 0, PAGE_FRAME_SIZE) };
                    // SAFETY: The frame comes from the page manager's allocator, the
                    // page isn't mapped, and nothing runs in this address space yet.
                    unsafe { page_manager.map_owned(frame, page, flags) };
                    frame.as_ptr()
                }
            };

            // Fill the segment's part of the page. A shared page isn't zero.
            let page_end = page + PAGE_FRAME_SIZE;
            let (part_start, part_end) = (start.max(page), end.min(page_end));
            let data_part_end = data_end.clamp(part_start, part_end);
            let data = program_header
                .data
                .get(part_start - start..data_part_end - start)
                .unwrap_or_default();
            // SAFETY: Both parts are inside the page, which `kernel_page` maps.
            unsafe {
                let at = kernel_page.add(part_start - page);
                copy_nonoverlapping(data.as_ptr(), at, data.len());
                write_bytes(at.add(data.len()), 0, part_end - part_start - data.len());
            }
        }
        segments.push(LoadedSegment { pages, flags });

        Ok(())
    }

    /// Creates a user thread of `process` that starts at `entry`. Returns `None`
    /// if every tid is in use.
    pub fn new_user(
        entry: NonNull<u8>,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Option<Self> {
        let mut new_thread = Self::new(entry, false, process, address_space, state)?;

        new_thread.push_to_stack(SwitchThreadsContext::new());

        Some(new_thread)
    }

    /// Creates a kernel thread of `process` (the kernel process) that runs
    /// `entry`.
    pub fn new_with_setup(
        entry: ThreadFunction,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Self {
        let ip = NonNull::new(entry as *mut u8).expect("function pointers are non-null");

        let mut new_thread =
            Self::new(ip, true, process, address_space, state).expect("a tid for a kernel thread");

        // The first switch pops the second frame, and returns into the first.
        new_thread.push_to_stack(PrepareThreadContext::new(ip.as_ptr()));
        new_thread.push_to_stack(SwitchThreadsContext::new());

        new_thread.ip = ip; // !!!

        new_thread
    }

    fn new(
        entry_instruction: NonNull<u8>,
        is_kernel: bool,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Option<Self> {
        let tid: Tid = state.allocate_tid()?;

        let (kernel_stack, kernel_stack_pointer) = Self::map_stacks();

        Some(Self {
            kernel_stack_pointer,
            kernel_stack,
            ip: entry_instruction,
            sp: NonNull::new(USER_STACK_TOP_VIRT as *mut u8).expect("failed to create sp"),
            tid,
            process,
            is_kernel,
            // The caller sets up its stack before it can run.
            status: ThreadStatus::Ready,
            wake_pending: false,
            address_space,
            fpu: FpuState::new(),
        })
    }

    /// Allocates a kernel stack, and returns its lowest address and its top.
    fn map_stacks() -> (NonNull<u8>, NonNull<u8>) {
        let (kernel_stack, kernel_stack_pointer_top);
        // SAFETY: The allocation has `KERNEL_THREAD_STACK_SIZE` bytes and belongs
        // to this thread only.
        unsafe {
            kernel_stack = kernel_allocator()
                .frame_alloc(KERNEL_THREAD_STACK_FRAMES)
                .expect("could not allocate kernel stack")
                .cast::<u8>();
            kernel_stack_pointer_top = kernel_stack.add(KERNEL_THREAD_STACK_SIZE);
            write_bytes(kernel_stack.as_ptr(), 0, KERNEL_THREAD_STACK_SIZE);
        }
        (kernel_stack, kernel_stack_pointer_top)
    }

    /// Creates the first kernel thread from the running code. Call it once.
    pub fn new_kernel_thread(
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Self {
        ThreadControlBlock {
            kernel_stack_pointer: NonNull::dangling(), // This will be set in the context switch immediately following.
            kernel_stack: NonNull::dangling(),
            ip: NonNull::dangling(),
            sp: NonNull::dangling(),
            tid: state.allocate_tid().expect("the first tid"),
            process,
            is_kernel: true,
            status: ThreadStatus::Running,
            wake_pending: false,
            address_space,
            fpu: FpuState::new(),
        }
    }

    /// Pushes `value` onto the kernel stack of this thread, which hasn't run.
    fn push_to_stack<T>(&mut self, value: T) {
        let slot = self
            .allocate_stack_space(size_of::<T>())
            .expect("No Stack Space!")
            .as_ptr()
            .cast::<T>();
        // The stack is page-aligned, and the size of everything pushed is a
        // multiple of its alignment.
        assert!(slot.is_aligned(), "misaligned kernel stack pointer");
        // SAFETY: The slot was just allocated on this thread's stack.
        unsafe { slot.write(value) };
    }

    /// Moves the stack pointer down by `bytes`, if they fit, and returns it.
    fn allocate_stack_space(&mut self, bytes: usize) -> Option<NonNull<u8>> {
        if !self.has_stack_space(bytes) {
            return None;
        }

        Some(self.shift_stack_pointer_down(bytes))
    }

    /// Whether `bytes` more bytes fit on the kernel stack.
    const fn has_stack_space(&self, bytes: usize) -> bool {
        // SAFETY: Both pointers are in the kernel stack's allocation.
        let available_space =
            unsafe { self.kernel_stack_pointer.offset_from(self.kernel_stack) as usize };

        available_space >= bytes
    }

    /// Moves the stack pointer down by `amount`, which must fit, and returns it.
    fn shift_stack_pointer_down(&mut self, amount: usize) -> NonNull<u8> {
        // SAFETY: The caller checked with `has_stack_space` that it fits.
        unsafe {
            let raw_pointer = self.kernel_stack_pointer.as_ptr().cast::<u8>();
            let new_pointer =
                NonNull::new(raw_pointer.sub(amount)).expect("Error shifting stack pointer.");
            self.kernel_stack_pointer = new_pointer;
            self.kernel_stack_pointer
        }
    }

    /// The top of the kernel stack.
    pub fn kernel_stack_top(&self) -> NonNull<u8> {
        // SAFETY: `map_stacks` allocated KERNEL_THREAD_STACK_SIZE bytes.
        unsafe { self.kernel_stack.add(KERNEL_THREAD_STACK_SIZE) }
    }

    /// Frees the kernel stack. The thread must be dying.
    ///
    /// # Safety
    ///
    /// The thread must not be running.
    pub unsafe fn reap(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Dying,
            "A thread must be dying to be reaped."
        );

        // TODO: Make the ownership of the kernel stack part of its type.
        if self.kernel_stack == NonNull::dangling() {
            debug_assert!(
                self.is_kernel,
                "only the kernel thread has no kernel stack of its own"
            );
        } else {
            // SAFETY: Per the caller, the thread isn't running, and a dying
            // thread doesn't run again. So nothing uses its stack.
            unsafe { kernel_allocator().frame_dealloc(self.kernel_stack) };
            self.kernel_stack = NonNull::dangling();
        }
        self.kernel_stack_pointer = NonNull::dangling();
        self.ip = NonNull::dangling();
        self.sp = NonNull::dangling();
    }

    /// A thread without a stack, for the scheduler tests. It can't run.
    #[cfg(test)]
    pub fn new_for_test(tid: Tid, status: ThreadStatus) -> Self {
        Self {
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: NonNull::dangling(),
            ip: NonNull::dangling(),
            sp: NonNull::dangling(),
            tid,
            process: Arc::new(Process::new_for_test()),
            is_kernel: true,
            status,
            wake_pending: false,
            address_space: Arc::new(AddressSpace::new(PageManager::new_in(
                alloc::alloc::Global,
                0,
            ))),
            fpu: FpuState::new(),
        }
    }
}

// SAFETY: A TCB owns its kernel stack, and the kernel doesn't dereference `ip`
// and `sp`. So it can move between threads like a `Box`.
unsafe impl Send for ThreadControlBlock {}
