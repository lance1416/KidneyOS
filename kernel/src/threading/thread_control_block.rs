use super::thread_functions::ThreadFunction;
use crate::arch::{FpuState, PrepareThreadContext, SwitchThreadsContext};
use crate::fs::fs_manager::RootFileSystem;
use crate::system::{running_thread_ppid, unwrap_system};
use crate::threading::process::{Pid, ProcessState, Tid};
use crate::user_program::elf::{
    ElfArchitecture, ElfClass, ElfProgramHeader, ElfProgramType, ElfUsage,
};
use crate::{
    Mutex,
    fs::fs_manager::FileSystemID,
    kernel_allocator,
    mem::vma::{VMA, VMAInfo, VMAList},
    paging::{PageManager, PageManagerDefault},
    user_program::elf::Elf,
    vfs::{INodeNum, OwnedPath},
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

// The stack size choice is based on that of x86-64 Linux and 32-bit Windows
// Linux: https://docs.kernel.org/next/x86/kernel-stacks.html
// Windows: https://techcommunity.microsoft.com/t5/windows-blog-archive/pushing-the-limits-of-windows-processes-and-threads/ba-p/723824
pub const KERNEL_THREAD_STACK_FRAMES: usize = 4;
const KERNEL_THREAD_STACK_SIZE: usize = KERNEL_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
pub const USER_THREAD_STACK_FRAMES: usize = 4 * 1024;
pub const USER_THREAD_STACK_SIZE: usize = USER_THREAD_STACK_FRAMES * PAGE_FRAME_SIZE;
/// The stack is at the top of the user half, ending at the last page below the
/// non-canonical hole.
pub const USER_STACK_BOTTOM_VIRT: usize = 0x7FFF_FFFF_F000 - USER_THREAD_STACK_SIZE;
/// Where the user stack pointer starts: the top of the stack, which is
/// 16-byte aligned as the System V ABI requires at the entry point.
pub const USER_STACK_TOP_VIRT: usize = USER_STACK_BOTTOM_VIRT + USER_THREAD_STACK_SIZE;
const _: () = assert!(USER_STACK_TOP_VIRT % 16 == 0);

/// Where a thread is in its life. Every thread has one of these from when it
/// is created until it is freed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadStatus {
    /// It is the running thread (`ThreadState::running_thread`).
    Running,
    /// It can run, and waits in the scheduler's ready queue.
    Ready,
    /// It sleeps until [`thread_wakeup`](super::thread_sleep::thread_wakeup)
    /// (it is in the scheduler's blocked set).
    Blocked,
    /// It has exited, and is freed by the next thread to run.
    Dying,
}

pub struct ProcessControlBlock {
    pub pid: Pid,
    // The Pid of the process' parent
    pub ppid: Pid,
    // The TIDs of this process' children threads
    pub child_tids: Vec<Tid>,
    // The TIDs of the threads waiting on this process to end
    pub waiting_thread: Option<Tid>,

    pub exit_code: Option<i32>,
    /// filesystem and inode of current working directory
    pub cwd: (FileSystemID, INodeNum),
    /// path to cwd (needed for getcwd syscall)
    pub cwd_path: OwnedPath,
    pub vmas: VMAList,
}

impl ProcessControlBlock {
    pub fn create(
        state: &ProcessState,
        root: &mut RootFileSystem,
        parent_pid: Pid,
    ) -> Arc<Mutex<ProcessControlBlock>> {
        let pid = state.allocate_pid();
        // open stdin, stdout, stderr
        root.open_standard_fds(pid);
        // TODO: inherit cwd from parent
        let cwd = root.get_root().expect("root filesystem is mounted");
        let mut vmas = VMAList::new();
        // set up stack
        // TODO: Handle stack section defined in the ELF file?
        let stack_avail = vmas.add_vma(
            VMA::new(VMAInfo::Stack, USER_THREAD_STACK_SIZE, true),
            USER_STACK_BOTTOM_VIRT,
        );
        assert!(stack_avail, "stack virtual address range not available");
        // A stack overflow faults on the guard page (killing the process)
        // rather than running into whatever is below.
        let guard_avail = vmas.add_vma(
            VMA::new(VMAInfo::Guard, PAGE_FRAME_SIZE, false),
            USER_STACK_BOTTOM_VIRT - PAGE_FRAME_SIZE,
        );
        assert!(guard_avail, "stack guard page address range not available");

        let pcb = Self {
            pid,
            ppid: parent_pid,
            child_tids: Vec::new(),
            waiting_thread: None,
            exit_code: None,
            vmas,
            cwd,
            cwd_path: "/".into(),
        };

        state.table.add(pcb)
    }
}

// TODO: The kernel thread has no stack of its own to free, and no ip or sp;
// make that impossible to get wrong when the TCB construction changes (WS-E).
#[derive(Debug)]
pub struct ThreadControlBlock {
    pub kernel_stack_pointer: NonNull<u8>,
    // Kept so we can free the kernel stack later.
    pub kernel_stack: NonNull<u8>,

    // The user virtual address containing the user instruction pointer to
    // switch to next time this thread is run.
    pub ip: NonNull<u8>,
    // Like above, but the stack pointer.
    pub sp: NonNull<u8>,

    pub tid: Tid,
    // The PID of the parent PCB.
    pub pid: Pid,
    // If true, we'll make an effort to run this thread in kernel mode.
    // Otherwise, we'll run this thread in user mode.
    pub is_kernel: bool,
    pub status: ThreadStatus,
    /// Whether a wakeup came while the thread wasn't blocked, for its next
    /// `thread_sleep` (see there). Always false while it is blocked.
    pub wake_pending: bool,
    pub page_manager: PageManager,
    /// The thread's floating-point and SIMD registers, while it isn't running.
    pub fpu: FpuState,
}

#[derive(Debug)]
pub enum ThreadElfCreateError {
    UnsupportedArchitecture,
    NotExecutable,
    InvalidEntryPoint,
    /// A loadable segment doesn't fit in the user part of the address space,
    /// or overlaps another one.
    InvalidSegment,
    /// There isn't enough memory for the loadable segments.
    OutOfMemory,
}

/// A loadable segment of a program: the pages it is mapped at, and what they
/// allow.
struct LoadedSegment {
    pages: Range<usize>,
    flags: PageFlags,
}

impl ThreadControlBlock {
    pub fn new_from_elf(
        elf: Elf,
        state: &ProcessState,
    ) -> Result<ThreadControlBlock, ThreadElfCreateError> {
        // Shared ELFs can count as a "Relocatable Executable" if the entry point is set.
        let executable = matches!(elf.header.usage, ElfUsage::Executable | ElfUsage::Shared);

        if !executable {
            return Err(ThreadElfCreateError::NotExecutable);
        }

        // Only 64-bit x86-64 programs.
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
            // On an error, dropping the page manager frees the frames loaded
            // so far.
            Self::load_segment(program_header, &mut page_manager, &mut segments)?;
        }

        let any_running_thread = unwrap_system().threads.running_thread.lock().is_some();
        let ppid = if !any_running_thread {
            0
        } else {
            running_thread_ppid()
        };
        let pcb =
            ProcessControlBlock::create(state, &mut unwrap_system().root_filesystem.lock(), ppid);
        let pid = pcb.lock().pid;

        Ok(ThreadControlBlock::new_with_page_manager(
            entry,
            pid,
            page_manager,
            state,
        ))
    }

    /// Maps a loadable segment in `page_manager` (in frames the page manager
    /// owns) and fills it, adding it to `segments` (the ones loaded so far).
    /// A page can hold the end of one segment and the start of the next; it
    /// then allows what either segment needs, but never both writes and
    /// execution.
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
        // The segment occupies `memory_size` bytes in memory, of which only
        // the first `data.len()` (the file size) come from the file; the rest
        // (e.g. .bss) must be zero. The parser guarantees
        // memory_size >= data.len().
        let end = start
            .checked_add(memory_size)
            .ok_or(ThreadElfCreateError::InvalidSegment)?;
        let data_end = start + program_header.data.len();

        // The mapped pages must lie entirely in user space.
        let pages = start - start % PAGE_FRAME_SIZE
            ..end
                .checked_next_multiple_of(PAGE_FRAME_SIZE)
                .ok_or(ThreadElfCreateError::InvalidSegment)?;
        if pages.end > USER_TOP {
            return Err(ThreadElfCreateError::InvalidSegment);
        }
        // W^X: only read-only segments marked executable (normally .text)
        // can be executed.
        let flags = PageFlags {
            write: program_header.writable,
            user: true,
            exec: program_header.executable && !program_header.writable,
        };
        // Segments must not overlap, except in the pages at their ends.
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
                    // SAFETY: The frame comes from the page manager's
                    // allocator, the page is not mapped yet (see above), and
                    // nothing runs in this address space yet.
                    unsafe { page_manager.map_owned(frame, page, flags) };
                    frame.as_ptr()
                }
            };

            // Fill the part of the page in the segment: from the file, then
            // zeros. A new frame is zero already, but a shared one isn't.
            let page_end = page + PAGE_FRAME_SIZE;
            let (part_start, part_end) = (start.max(page), end.min(page_end));
            let data_part_end = data_end.clamp(part_start, part_end);
            let data = program_header
                .data
                .get(part_start - start..data_part_end - start)
                .unwrap_or_default();
            // SAFETY: Both parts are inside the page, which `kernel_page`
            // maps.
            unsafe {
                let at = kernel_page.add(part_start - page);
                copy_nonoverlapping(data.as_ptr(), at, data.len());
                write_bytes(at.add(data.len()), 0, part_end - part_start - data.len());
            }
        }
        segments.push(LoadedSegment { pages, flags });

        Ok(())
    }

    pub fn new_with_page_manager(
        entry_instruction: NonNull<u8>,
        pid: Pid,
        page_manager: PageManager,
        state: &ProcessState,
    ) -> Self {
        let mut new_thread = Self::new(entry_instruction, false, pid, page_manager, state);

        // Now, we must build the stack frames for our new thread.
        new_thread.push_to_stack(SwitchThreadsContext::new());

        // Our thread can now be run via the `switch_threads` method.
        new_thread
    }

    #[allow(unused)]
    pub fn new_with_setup(
        entry: ThreadFunction,
        is_kernel: bool,
        parent_pid: Pid,
        file_system: &mut RootFileSystem,
        state: &mut ProcessState,
    ) -> Self {
        let ip = NonNull::new(entry as *mut u8).expect("function pointers are non-null");

        let mut new_thread = Self::new(
            ip,
            is_kernel,
            ProcessControlBlock::create(state, file_system, parent_pid)
                .lock()
                .pid,
            PageManager::default(),
            state,
        );

        // Now, we must build the stack frames for our new thread.
        // In order (of creation), we have:
        //  * prepare_thread frame
        //  * switch_threads
        new_thread.push_to_stack(PrepareThreadContext::new(ip.as_ptr()));
        new_thread.push_to_stack(SwitchThreadsContext::new());

        new_thread.ip = ip; // !!!

        // Our thread can now be run via the `switch_threads` method.
        new_thread
    }

    pub fn new(
        entry_instruction: NonNull<u8>,
        is_kernel: bool,
        pid: Pid,
        page_manager: PageManager,
        state: &ProcessState,
    ) -> Self {
        let tid: Tid = state.allocate_tid();

        let (kernel_stack, kernel_stack_pointer) = Self::map_stacks();

        // Create our new TCB.
        Self {
            kernel_stack_pointer,
            kernel_stack,
            ip: NonNull::new(entry_instruction.as_ptr()).expect("failed to create ip"),
            sp: NonNull::new(USER_STACK_TOP_VIRT as *mut u8).expect("failed to create sp"),
            tid,
            pid, // Potentially could be swapped to directly copy the pid of the running thread
            is_kernel,
            // It can run once the callers below have set up its stack.
            status: ThreadStatus::Ready,
            wake_pending: false,
            page_manager,
            fpu: FpuState::new(),
        }
    }

    fn map_stacks() -> (NonNull<u8>, NonNull<u8>) {
        // Allocate a kernel stack for this thread. In x86 stacks grow downward,
        // so we must pass in the top of this memory to the thread.
        let (kernel_stack, kernel_stack_pointer_top);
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

    /// Creates the 'kernel thread'.
    ///
    /// # Safety
    /// Should only be used once while starting the threading system.
    pub fn new_kernel_thread(
        page_manager: PageManager,
        file_system: &mut RootFileSystem,
        state: &ProcessState,
    ) -> Self {
        ThreadControlBlock {
            kernel_stack_pointer: NonNull::dangling(), // This will be set in the context switch immediately following.
            kernel_stack: NonNull::dangling(),
            ip: NonNull::dangling(),
            sp: NonNull::dangling(),
            tid: state.allocate_tid(),
            pid: ProcessControlBlock::create(state, file_system, 0)
                .lock()
                .pid,
            is_kernel: true,
            status: ThreadStatus::Running,
            wake_pending: false,
            page_manager,
            fpu: FpuState::new(),
        }
    }

    /// Pushes `value` onto this (not yet running) thread's kernel stack.
    fn push_to_stack<T>(&mut self, value: T) {
        let slot = self
            .allocate_stack_space(size_of::<T>())
            .expect("No Stack Space!")
            .as_ptr()
            .cast::<T>();
        // The stack is page aligned, and everything pushed has a size that is
        // a multiple of its alignment.
        assert!(slot.is_aligned(), "misaligned kernel stack pointer");
        // SAFETY: The slot was just allocated on this thread's stack.
        unsafe { slot.write(value) };
    }

    /// If possible without stack-smashing, moves the stack pointer down and returns the new value.
    fn allocate_stack_space(&mut self, bytes: usize) -> Option<NonNull<u8>> {
        if !self.has_stack_space(bytes) {
            return None;
        }

        Some(self.shift_stack_pointer_down(bytes))
    }

    /// Check if `bytes` bytes will fit on the kernel stack.
    const fn has_stack_space(&self, bytes: usize) -> bool {
        // SAFETY: Calculates the distance between the top and bottom of the kernel stack pointers.
        let available_space =
            unsafe { self.kernel_stack_pointer.offset_from(self.kernel_stack) as usize };

        available_space >= bytes
    }

    /// Moves the stack pointer down and returns the new position.
    fn shift_stack_pointer_down(&mut self, amount: usize) -> NonNull<u8> {
        // SAFETY: `has_stack_space` must have returned true for this amount before calling.
        unsafe {
            let raw_pointer = self.kernel_stack_pointer.as_ptr().cast::<u8>();
            let new_pointer =
                NonNull::new(raw_pointer.sub(amount)).expect("Error shifting stack pointer.");
            self.kernel_stack_pointer = new_pointer;
            self.kernel_stack_pointer
        }
    }

    /// The initial (highest) address of this thread's kernel stack.
    pub fn kernel_stack_top(&self) -> NonNull<u8> {
        // SAFETY: `map_stacks` allocated KERNEL_THREAD_STACK_SIZE bytes at `kernel_stack`.
        unsafe { self.kernel_stack.add(KERNEL_THREAD_STACK_SIZE) }
    }

    pub fn reap(&mut self) {
        assert_eq!(
            self.status,
            ThreadStatus::Dying,
            "A thread must be dying to be reaped."
        );

        // Most of the TCB (including the address space) is dropped
        // automatically, but the kernel stack must be freed here. Every
        // constructor except `new_kernel_thread` gets it from `map_stacks`
        // (the frame allocator). The kernel thread runs on the boot stack,
        // which isn't the frame allocator's, and its `kernel_stack` is
        // dangling.
        // TODO(WS-E): make who owns the kernel stack part of the type.
        if self.kernel_stack == NonNull::dangling() {
            debug_assert!(
                self.is_kernel,
                "only the kernel thread has no kernel stack of its own"
            );
        } else {
            // The caller guarantees that the thread doesn't run, so nothing
            // uses its kernel stack.
            kernel_allocator().frame_dealloc(self.kernel_stack);
            self.kernel_stack = NonNull::dangling();
        }
        self.kernel_stack_pointer = NonNull::dangling();
        self.ip = NonNull::dangling();
        self.sp = NonNull::dangling();
    }

    /// A thread with id `tid` and status `status`, for the scheduler tests:
    /// it has no stack, and can't run.
    #[cfg(test)]
    pub fn new_for_test(tid: Tid, status: ThreadStatus) -> Self {
        Self {
            kernel_stack_pointer: NonNull::dangling(),
            kernel_stack: NonNull::dangling(),
            ip: NonNull::dangling(),
            sp: NonNull::dangling(),
            tid,
            pid: 0,
            is_kernel: true,
            status,
            wake_pending: false,
            page_manager: PageManager::new_in(alloc::alloc::Global, 0),
            fpu: FpuState::new(),
        }
    }
}

// SAFETY: A TCB owns what its pointers point to (its kernel stack; ip and sp
// are addresses in its own address space, never dereferenced by the kernel),
// so it can move between threads like a `Box`. It isn't `Sync`: it is only
// reached through the `SpinLockIrq`s of `ThreadState`, or by the context
// switch with interrupts masked.
unsafe impl Send for ThreadControlBlock {}
