//! Threads, and loading programs for them.

use super::kernel_stack::{self, KernelStack};
use super::thread_functions::ThreadFunction;
use crate::arch::{FpuState, PrepareThreadContext, SwitchThreadsContext};
use crate::threading::process::{AddressSpace, Process, ProcessState, Tid};
use crate::user_program::elf::{
    ElfArchitecture, ElfClass, ElfProgramHeader, ElfProgramType, ElfUsage,
};
use crate::{
    mem::vma::{VMA, VMAInfo, VMAList},
    paging::{PageManager, PageManagerDefault},
    user_program::elf::Elf,
};
use alloc::alloc::Global;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::{
    alloc::Allocator,
    mem::{offset_of, size_of},
    ops::Range,
    ptr::{NonNull, copy_nonoverlapping, write_bytes},
};
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, PHYS_MAP_OFFSET, USER_TOP};
use kidneyos_shared::paging::{FRAME_LAYOUT, PageFlags};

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

/// Where a thread starts.
#[derive(Clone, Copy, Debug)]
pub enum Entry {
    /// The first kernel thread, which was running before it had a TCB.
    Boot,
    /// A kernel thread, which runs a function.
    Kernel(ThreadFunction),
    /// A user thread: its entry point and initial stack pointer.
    User { ip: NonNull<u8>, sp: NonNull<u8> },
}

/// A thread.
#[derive(Debug)]
pub struct ThreadControlBlock {
    /// The stack pointer, while the thread isn't running.
    kernel_stack_pointer: NonNull<u8>,
    /// The kernel stack. The first kernel thread has none: it runs on the boot
    /// stack.
    kernel_stack: Option<KernelStack>,
    entry: Entry,
    tid: Tid,
    /// The process the thread belongs to.
    pub process: Arc<Process>,
    status: ThreadStatus,
    /// Whether a wakeup came while the thread wasn't blocked. The next
    /// `thread_sleep` then returns at once.
    pub wake_pending: bool,
    /// The address space that the thread runs in. It stays until the thread is
    /// freed, even if the process has released it.
    address_space: Arc<AddressSpace>,
    /// The floating-point and SIMD registers, while the thread isn't running.
    pub fpu: FpuState,
}

/// Why a thread can't be created.
#[derive(Debug, PartialEq, Eq)]
pub enum ThreadCreateError {
    /// Every tid is in use.
    NoTid,
    /// There is no memory for the kernel stack.
    OutOfMemory,
}

impl From<kernel_stack::OutOfMemory> for ThreadCreateError {
    fn from(_: kernel_stack::OutOfMemory) -> Self {
        Self::OutOfMemory
    }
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
                    if unsafe { page_manager.map_owned(frame, page, flags) }.is_err() {
                        // SAFETY: `allocate_frame` allocated it from Global with
                        // FRAME_LAYOUT, and nothing maps it.
                        unsafe { Global.deallocate(frame, FRAME_LAYOUT) };
                        return Err(ThreadElfCreateError::OutOfMemory);
                    }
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

    /// Creates a user thread of `process` that starts at `entry`.
    pub fn new_user(
        entry: NonNull<u8>,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let entry = Entry::User {
            ip: entry,
            sp: NonNull::new(USER_STACK_TOP_VIRT as *mut u8).expect("not null"),
        };
        let mut new_thread = Self::new(entry, process, address_space, state)?;

        new_thread.push_to_stack(SwitchThreadsContext::new());

        Ok(new_thread)
    }

    /// Creates a kernel thread of `process` (the kernel process) that runs
    /// `entry`.
    pub fn new_with_setup(
        entry: ThreadFunction,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let mut new_thread = Self::new(Entry::Kernel(entry), process, address_space, state)?;

        // The first switch pops the second frame, and returns into the first.
        new_thread.push_to_stack(PrepareThreadContext::new(entry as *const u8));
        new_thread.push_to_stack(SwitchThreadsContext::new());

        Ok(new_thread)
    }

    fn new(
        entry: Entry,
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Result<Self, ThreadCreateError> {
        let tid: Tid = state.allocate_tid().ok_or(ThreadCreateError::NoTid)?;

        let kernel_stack = KernelStack::new().inspect_err(|_| state.release_tid(tid))?;

        Ok(Self {
            kernel_stack_pointer: kernel_stack.top(),
            kernel_stack: Some(kernel_stack),
            entry,
            tid,
            process,
            // The caller sets up its stack before it can run.
            status: ThreadStatus::Ready,
            wake_pending: false,
            address_space,
            fpu: FpuState::new(),
        })
    }

    /// Creates the first kernel thread from the running code. Call it once.
    pub fn new_kernel_thread(
        process: Arc<Process>,
        address_space: Arc<AddressSpace>,
        state: &ProcessState,
    ) -> Self {
        ThreadControlBlock {
            // The first context switch sets it.
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: None,
            entry: Entry::Boot,
            tid: state.allocate_tid().expect("the first tid"),
            process,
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
    fn has_stack_space(&self, bytes: usize) -> bool {
        let Some(stack) = &self.kernel_stack else {
            return false;
        };
        // SAFETY: Both pointers are in the kernel stack.
        let available_space =
            unsafe { self.kernel_stack_pointer.offset_from(stack.bottom()) as usize };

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

    /// The offset of the saved stack pointer, for `arch::context_switch`.
    pub const KERNEL_STACK_POINTER_OFFSET: usize = offset_of!(Self, kernel_stack_pointer);

    /// The top of the kernel stack, if the thread has its own.
    pub fn kernel_stack_top(&self) -> Option<NonNull<u8>> {
        self.kernel_stack.as_ref().map(KernelStack::top)
    }

    pub fn entry(&self) -> Entry {
        self.entry
    }

    /// Whether the thread runs in kernel mode only.
    pub fn is_kernel(&self) -> bool {
        !matches!(self.entry, Entry::User { .. })
    }

    pub fn tid(&self) -> Tid {
        self.tid
    }

    pub fn status(&self) -> ThreadStatus {
        self.status
    }

    /// Makes a ready thread the running one.
    pub(super) fn start_running(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Ready,
            "only a ready thread can run"
        );
        self.status = ThreadStatus::Running;
    }

    /// Stops the running thread, which becomes `Ready`, `Blocked` or `Dying`.
    pub(super) fn stop_running(&mut self, status: ThreadStatus) {
        assert_eq!(
            self.status,
            ThreadStatus::Running,
            "the thread isn't running"
        );
        assert_ne!(status, ThreadStatus::Running, "the thread must stop");
        self.status = status;
    }

    /// Makes a blocked thread ready.
    pub(super) fn unblock(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Blocked,
            "the thread isn't blocked"
        );
        self.status = ThreadStatus::Ready;
    }

    pub fn address_space(&self) -> &Arc<AddressSpace> {
        &self.address_space
    }

    /// Replaces the address space, and returns the old one.
    pub(super) fn replace_address_space(&mut self, space: Arc<AddressSpace>) -> Arc<AddressSpace> {
        core::mem::replace(&mut self.address_space, space)
    }

    /// A thread without a stack, for the scheduler tests. It can't run.
    #[cfg(test)]
    pub fn new_for_test(tid: Tid, status: ThreadStatus) -> Self {
        Self {
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: None,
            entry: Entry::Boot,
            tid,
            process: Arc::new(Process::new_for_test()),
            status,
            wake_pending: false,
            address_space: Arc::new(AddressSpace::new(
                PageManager::new_in(Global, 0).expect("memory"),
            )),
            fpu: FpuState::new(),
        }
    }
}

// SAFETY: A TCB owns its kernel stack, and the kernel doesn't dereference the
// user addresses in `entry`. So it can move between threads like a `Box`.
unsafe impl Send for ThreadControlBlock {}

#[cfg(test)]
mod tests {
    use super::{ThreadControlBlock, ThreadStatus};

    #[test]
    fn a_thread_runs_after_it_was_ready() {
        let mut thread = ThreadControlBlock::new_for_test(1, ThreadStatus::Ready);
        thread.start_running();
        thread.stop_running(ThreadStatus::Blocked);
        thread.unblock();
        assert_eq!(thread.status(), ThreadStatus::Ready);
    }

    #[test]
    #[should_panic = "only a ready thread can run"]
    fn a_dying_thread_never_runs_again() {
        ThreadControlBlock::new_for_test(1, ThreadStatus::Dying).start_running();
    }

    #[test]
    #[should_panic = "the thread isn't blocked"]
    fn only_a_blocked_thread_is_unblocked() {
        ThreadControlBlock::new_for_test(1, ThreadStatus::Dying).unblock();
    }
}
