# Modernization Plan

Status: proposed (2026-12-01), against `main` at `379e0f9`.

This plan moves the existing KidneyOS code to modern Rust and to modern
kernel-design practice. It does not add large features (SMP, networking, new
file systems). It is written for the engineers who do the work and for the
reviewer who merges it.

## 1. Assessment

### What is good

- The toolchain and build are current: `nightly-2026-11-01`, edition 2024, a
  Nix devshell, one `make check` gate with `clippy -D warnings`, coverage, and
  QEMU smoke tests (boot, five user-program tests, four fault tests, a release
  boot).
- The x86_64 port is clean. The kernel is higher-half with W^X sections and an
  NX direct map, the identity map is gone, user stacks have guard pages, and
  the context switch already uses naked functions and saves the FPU state.
- Many modern idioms are in use: `&raw`, let-else, `unsafe extern`,
  `#[unsafe(no_mangle)]`, `offset_of!`, `is_aligned`.
- The teaching seams are clear: a `Scheduler` trait, a frame allocator with
  placement algorithms, and a `FileSystem`/`SimpleFileSystem` VFS with TempFS,
  FAT and VSFS.
- There are 67 host tests (paging, frame regions, allocators, TempFS, FAT,
  fs_manager), and the QA pass fixed the worst thread and fault bugs.

### What is old or weak

| Area | Finding |
|---|---|
| Global state | `static mut SYSTEM: MaybeUninit<SystemState>` plus `unwrap_system()` (47 calls). Subsystems reach into fields of the global from everywhere, so ownership and lock order are implicit. |
| Other `static mut` | GDT, TSS, IST stacks, IDT, and the serial and VGA writers. The writers hand out `&'static mut` with no lock, so a `println!` in an interrupt during a `println!` in a thread is undefined behaviour. The print macros also wrap the caller's arguments in `unsafe {}`. |
| Locks | Four kinds with no written rules: `Mutex` (a ticket spinlock that does **not** mask interrupts), `MutexIrq`, `SleepMutex`/`RwLock`/`Semaphore`, and `spin::Mutex` in arch paging and the page-fault fixup. Locks that interrupt handlers take are not all IRQ-safe: the keyboard IRQ takes the `input_buffer` ticket lock that the shell also holds, and `FRAMES`/`KERNEL_PAGES` do not mask interrupts. The `ticket_mutex` feature selects the same type on both branches. |
| Scheduler and sleep | Blocked threads stay in the ready queue, and `pop_runnable` scans past them. There is no wait-queue type; each lock keeps its own `VecDeque<Tid>`. `timer::sleep` spins while it holds the clock lock (it is unused, and `nanosleep` returns `ENOSYS`). `ThreadStatus` has an unused `Invalid` state, and the TCB has fields that are meaningless in some states (see its TODO). |
| Process model | A "process" is a PCB in a global table plus a TCB in the scheduler, joined by pid. File descriptors live in a global `BTreeMap<(pid, fd), OpenFile>` inside `RootFileSystem`. `exit` never closes descriptors, so files, pipe ends, cwd and mmap reference counts leak, and a pipe reader can hang forever. `execve` creates a new process with a new pid. `waitpid` can wait on any pid, not only children. The `PageManager` is per thread, the VMAs per process. |
| User memory | `get_*_from_user_space` return `&'static` and `&'static mut` references into user memory. A zero-length request with a null pointer is undefined behaviour. Pages that a VMA covers but that are not faulted in yet are rejected with `EFAULT`. `read`, `getdents`, `lseek64` and `fstat` write user memory while they hold the root file system lock, and a fault on an mmap page there deadlocks. |
| Errors | Syscalls mix `-errno` and bare `-1` (waitpid, clock_gettime). Errno values are loose `isize` constants. `vfs::Error::IO(String)` allocates. Some user-reachable paths panic the kernel: `link`/`rename` on a directory, a regular file used as a parent in `mkdir`/`open`/`symlink`/`link`, `symlink("")`, `open(dir, O_CREATE)`, an unsupported partition type. |
| Syscall ABI | `int 0x80` with three arguments. Leftovers from i686: `lseek64` passes the offset by pointer, `ftruncate` splits the size into halves, `mmap` passes a struct. Every syscall prints a debug line, and two smoke-test expectations depend on that line. `Timespec` and `CLOCK_*` are defined twice. Syscalls run with interrupts off for their whole length. |
| Memory | The buddy allocator is dead code. The heap is fixed to one region. Freed subblock frames never go back. No `unmap` exists, so the frames of a user address space leak when it is dropped, and `munmap` is a TODO. In `vma.rs` a shadowed `offset` makes every page of a multi-page mmap read the same file page. The page fault path takes the PCB lock and then the root file system lock, which is the reverse of the syscall order (ABBA deadlock). |
| Drivers | `BlockOp` is the only device abstraction. ATA waits are rdtsc busy loops that assume 2 GHz. A failed write leaves a stale semaphore post. Disks on the secondary channel are driven through the primary channel (`dev_no` bit mismatch). Device names keep their NUL padding. |
| Unsafe hygiene | About 237 `unsafe {}` blocks against 92 `SAFETY` comments, and 92 `unsafe fn` against 61 `# Safety` sections. Large `unsafe fn` bodies in ATA, partitions and the allocators have no per-operation reason. `unsafe impl Send/Sync` on TCB and the scheduler rely on "interrupts are off" with no type to enforce it. |
| Lints | 90 `#[allow]`, among them file-wide `#![allow(dead_code)]` on six block/ATA files and `#![allow(unused)]` on the semaphore. No `undocumented_unsafe_blocks`, `missing_safety_doc` or `allow_attributes_without_reason`. The `programs` workspace has no lints. |
| Tests | No tests for sync, threading, the scheduler, ELF parsing, syscall dispatch, user-pointer checks, pipes, the shell parser or ATA. `fs/basic.c`, `fs/mmap.c`, `example_c` and `exit` are built but no test runs them. VSFS tests are commented out. Smoke tests depend on kernel debug text. |
| Nightly | Only `negative_impls` (for `!Send` guards) in the kernel, plus `btreemap_alloc` and `slice_ptr_get` in tests. `core::alloc::Allocator` is used without a feature gate; check whether that is stable on a stable release before planning a move to stable. |
| Docs | No architecture or memory-map overview, no syscall/errno reference, no unsafe policy, no locking rules, no testing guide. The three assignment pages are placeholders. |

### Main risks

1. **Silent deadlocks** from the lock rules above (keyboard IRQ, page fault
   ABBA, fs lock held across user copies). They show up as hangs in smoke
   tests, which time out after 120 s and give little information.
2. **Undefined behaviour** in the console writers and in `&'static mut` user
   references. Today it "works"; new optimizations or a new nightly can break
   it.
3. **Resource leaks** on process exit (fds, pipe ends, frames). Long smoke
   runs and new tests will hit them first.
4. **Refactor collisions.** `unwrap_system()`, the lock types and the print
   macros are used everywhere. Parallel work must keep public names stable
   and change callers in a later sweep (see section 4).
5. **Slow feedback.** No GitHub Actions; a full build in amd64 emulation takes
   several minutes. Engineers must batch their container runs.

## 2. Target design principles

These are the rules that each workstream moves the code toward. When a
workstream finishes a module, the module must follow them.

1. **One owner for each piece of kernel state.** State is reached through a
   narrow accessor of the subsystem that owns it (for example
   `process::current()`, `fs::root()`), never by poking fields of a global
   struct. A uniprocessor kernel may keep one global, but it is initialized
   once (`spin::Once` or an equivalent), never `static mut`, and never
   `MaybeUninit` plus a hand-made state flag.
2. **Explicit `unsafe` boundaries.** Every `unsafe {}` block has a
   `// SAFETY:` comment that names the invariant. Every `unsafe fn` has a
   `# Safety` section. One unsafe operation per block where practical. Unsafe
   code lives in small, named modules (arch, raw paging, allocators, user
   copy); the rest of the kernel is safe Rust. Modules that are done turn on
   `#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]`.
3. **Typed user memory.** The kernel never holds a Rust reference into user
   memory. User addresses are `UserPtr<T>` / `UserSlice<T>` / `UserCStr`
   values, and the only operations are checked `copy_from_user`,
   `copy_to_user` and `read_cstr(max_len)`, which return `Errno::EFAULT` on
   failure and fault in lazy VMA pages. No user copy happens while a kernel
   lock other than the process's own address-space lock is held.
4. **Typed errors.** One `Errno` enum, shared by kernel and user space through
   `kidneyos-syscalls`. Kernel subsystems return `Result<T, TheirError>`, and
   each error type has `From` into `Errno`. Syscall handlers return
   `Result<usize, Errno>`; only the dispatcher encodes it as `-errno` in
   `rax`. Nothing that user input can reach panics.
5. **Lock rules that the types enforce.** Three lock kinds, each with one
   purpose:
   - `SpinLockIrq` (today `MutexIrq`): masks interrupts; the only lock an
     interrupt handler may take; held for short, non-blocking sections.
   - `SleepMutex`, `RwLock`, `Semaphore`, `WaitQueue`: thread context only;
     may block.
   - Plain spinlocks only where no interrupt handler can ever take them, and
     only if a sleep lock does not fit.

   Guards are `!Send` through a marker type, not a nightly feature. A written
   lock order is in the design doc; a new lock must have a place in it.
6. **Blocking is one mechanism.** Every wait goes through a `WaitQueue` built
   on `thread_sleep`/`thread_wakeup` (which already handle the lost-wakeup
   race). Blocked threads are not in the ready queue. Timed waits use a
   timer-driven sleep queue, not spinning.
7. **Testable logic is separate from hardware.** Pure logic (descriptor
   encoding, page-table walks, allocator policy, VMA lists, path parsing,
   ELF parsing, scheduler policy, wait queues) is in code that builds for
   the host and has `#[test]`s. Hardware access is a thin layer under it.
8. **The teaching seams stay.** The `Scheduler` trait, the frame allocator and
   placement algorithms, and the VFS traits stay replaceable modules with
   small interfaces, because the assignments are built on them.
9. **Tests check behaviour, not log text.** Smoke tests check exit codes and
   explicit test markers, not kernel debug output.
10. **`#[expect(lint, reason = "...")]`, not `#[allow]`.** File-wide allows
    are not accepted.

## 3. Rules for every workstream

- **Branches.** One branch per workstream, from the current `main`. Rebase on
  `main` before review. The manager merges.
- **Every commit builds and passes.** Each commit must pass
  `make check-fmt clippy test iso` (for example with
  `git rebase -x 'make ...' main` in the container). The branch tip must pass
  the **full gate**:
  - `make check` (check-fast, programs, clippy, test, iso)
  - `make smoke-test` and `make smoke-programs`
  - `make KIDNEYOS_TEST=pagefault smoke-test`, and the same for `usergp`,
    `protfault` and `badsyscall`
  - `make PROFILE=release smoke-test`
- **Commit messages.** Conventional Commits, subject line only, no body, no
  `Co-Authored-By`. Engineers never push.
- **File ownership.** A workstream edits only the files that it owns (listed
  below) in its wave. If it needs a change in a file that another workstream
  of the same wave owns, it asks the director, who either moves the change to
  a later sweep or assigns it.
- **Stable names across a wave.** Inside a wave, public names that other
  workstreams call (`Mutex`, `MutexIrq`, `thread_sleep`, `thread_wakeup`,
  `take_wakeup`, `scheduler_yield_*`, `unwrap_system`, `running_process`,
  `println!`) keep their signatures. A workstream may add new APIs and
  deprecate old ones in docs; it does not change callers outside its files.
  Renames of callers happen in the next wave.
- **Bugs found on the way.** If the fix is inside owned files, fix it in its
  own `fix(...)` commit, with a test if possible. Otherwise write it in the
  shared notes for the director.
- **Report.** At the end: branch, commit list, full-gate result (with the
  command output summary), new tests, and open follow-ups.

## 4. Workstreams

Sizes: **S** is up to about 300 changed lines, **M** up to about 1000,
**L** more than that.

### Wave 1 (parallel, disjoint files)

#### WS-A: Syscall boundary — ABI, `Errno`, typed user memory (L)

**Goal.** One clean, typed path from the trap frame to the kernel and back.

**Work.**
1. Add `Errno` (`#[repr(i32)]`, Linux values) in `kidneyos-syscalls::defs`,
   with the same values the loose constants have now. Keep the old constants
   as aliases only until the callers in owned files move, then remove them.
2. Add `kernel/src/mem/user.rs` (replace the unused
   `check_and_copy_user_memory`): `UserPtr<T>`, `UserSlice<T>`, `read_cstr`,
   `copy_from_user`, `copy_to_user`, restricted to `T: FromBytes/IntoBytes`
   (zerocopy is already a dependency). It checks overflow, `USER_TOP`,
   alignment and permissions, and accepts zero-length requests without
   touching memory. Pages that a VMA covers but that are not faulted in yet
   still give `EFAULT` in this wave: fault-in needs WS-M's
   `fault_in_user_page` and moves to the wave 3 sweep. Host-test the range
   logic against a fake page table.
3. Change the dispatcher to `fn(&mut SyscallArgs) -> Result<usize, Errno>`
   with six arguments (`rdi, rsi, rdx, r10, r8, r9`), a `match` on a
   `Syscall` enum built with `TryFrom<usize>`, and one place that encodes
   `-errno`. Remove the per-syscall `println!`; keep an opt-in trace behind a
   cargo feature or a `KIDNEYOS_TRACE_SYSCALLS` build flag.
4. Remove the i686 leftovers: `lseek(fd, off, whence)` by value, a 64-bit
   `ftruncate` length, and six-argument `mmap`. Update the stubs, `kidneyos.h`
   (generated) and the programs that use them. Remove the duplicate
   `Timespec`/`CLOCK_*` in `user_program/time.rs`.
5. Move every handler in `fs/syscalls.rs` and `user_program/syscall.rs` to
   `UserPtr`/`UserSlice` and `Result<_, Errno>`. Copy through kernel buffers,
   so that no handler touches user memory while it holds the root file system
   lock. Remove `#![allow(clippy::not_unsafe_ptr_arg_deref)]`.
6. Fix `waitpid` and `clock_gettime` to return real errno values; bound
   `dup2` file descriptors.
7. Change the smoke expectations that use `syscall number 0x..` to check exit
   codes or explicit test markers.
8. Turn on the unsafe lints (principle 2) for the owned kernel modules.

**Owns.** `syscalls/**`, `syscalls.mk`, `programs/**`, `programs.mk`,
`kernel/src/user_program/**`, `kernel/src/fs/syscalls.rs`,
`kernel/src/fs/mod.rs`, `kernel/src/mem/util.rs`, `kernel/src/mem/user.rs`,
`kernel/src/vfs/mod.rs` (only `Error` → `Errno`), `kernel/src/fs/fs_manager.rs`
(only signatures that the syscall layer needs; no restructuring),
`kernel/src/arch/x86_64/idt.rs` (only `system_call`), `Makefile` and
`build-support/qemu-smoke.bash` (only smoke expectations).

**Must not change.** Syscall numbers (no move to Linux x86_64 numbers in this
plan). The `int 0x80` entry. The `FileSystem` traits. The lock types and
threading APIs.

**Depends on.** Nothing.

**Acceptance.**
- Full gate passes.
- New host tests: `Errno` round trip, `Syscall::try_from`, user range checks
  (null, zero length, overflow, `USER_TOP` edge, unaligned, cross-page,
  read-only page), `read_cstr` length cap.
- `bad_syscalls` gets new checks: zero-length `read` with a null buffer
  returns 0; bad pointers in `lseek`, `ftruncate` and six-argument `mmap`
  return `EFAULT`/`EINVAL`; `waitpid` on a bad pid returns `ECHILD` (not
  `-1`).
- `fs/basic.c` and `fs/mmap.c` run in `smoke-programs`. `mmap.c` reads a
  multi-page file, which is the regression test for the `vma.rs` offset bug
  (that fix is WS-M's; until WS-M merges, test only the first page, and WS-M
  extends it).
- No `get_*_from_user_space` callers remain in owned files.

#### WS-B: Kernel state, console and input (M)

**Goal.** Remove `static mut` from kernel state and the console, and make
printing and keyboard input safe from interrupts.

**Work.**
1. Replace `static mut SYSTEM` and its hand-made state machine with
   `spin::Once<SystemState>` (or a small `InitOnce` type). Keep
   `unwrap_system()` and `system_initialized()` as they are for callers.
2. Put the serial and VGA writers behind one IRQ-safe console lock. The print
   macros take the lock and do not wrap the caller's arguments in `unsafe`.
   Add an emergency path for panic and NMI (`try_lock`, then force) so that a
   panic while printing still prints. Use volatile writes for VGA MMIO and
   `nomem, nostack` options on port I/O where correct. Keep
   `video_memory_writer()` callable from the files that WS-A owns (it may
   return a guard; it stays `unsafe fn` until wave 2 changes the callers).
3. Replace `static mut` GDT, TSS and IST stacks with types that make the
   init-once and "TSS stack written only with interrupts off" rules explicit.
   Split `tss_descriptor` and the segment encodings into pure functions and
   host-test them.
4. Make the keyboard input buffer an IRQ-safe structure (a lock that masks
   interrupts, or a lock-free single-producer ring), so the keyboard IRQ can
   never deadlock against the shell. Fix the wrapped-buffer `Display` bug.
   Rush waits on a `WaitQueue`/semaphore instead of yielding in a loop, if
   WS-C's type has merged; otherwise keep the loop and leave a note.
5. Turn on the unsafe lints for the owned modules.

**Owns.** `kernel/src/system.rs`, `kernel/src/main.rs`, `shared/src/serial.rs`,
`shared/src/video_memory.rs`, `shared/src/macros.rs`, `shared/src/lib.rs`,
`kernel/src/arch/x86_64/gdt.rs`, `kernel/src/arch/x86_64/kmain.rs`,
`kernel/src/arch/x86_64/mod.rs`, `kernel/src/drivers/input/**`,
`kernel/src/rush/**`.

**Must not change.** The `SystemState` field set (WS-E moves fields in wave
2), the print macro names and syntax, the IDT (`idt.rs` is WS-A's in wave 1).

**Depends on.** Nothing.

**Acceptance.**
- Full gate passes.
- No `static mut` remains in owned files.
- New host tests: GDT/TSS descriptor encoding, VGA scroll and cursor logic
  (buffer split from MMIO), input ring buffer (wrap, overflow, display).
- A new `KIDNEYOS_TEST=printstorm` smoke test: a kernel thread prints in a
  loop while the timer and keyboard IRQ paths print; it passes when it ends
  without a fault or a hang. (Add the mode in `kmain.rs`; ask WS-A for the
  `Makefile` line, or add it after WS-A merges.)

#### WS-C: Locks, wait queues and the scheduler (L)

**Goal.** Three lock kinds with clear rules, one blocking mechanism, and a
scheduler that does not hold blocked threads in the ready queue.

**Work.**
1. Write `docs/kernel-locking.md`: the lock kinds, which contexts may take
   them, and the lock order. Link it from `docs/SUMMARY.md`.
2. Rename `MutexIrq` to `SpinLockIrq` (keep `MutexIrq` as an alias for this
   wave). Replace `impl !Send` with a `PhantomData<*const ()>` marker and
   remove `#![feature(negative_impls)]`. Remove the dead `ticket_mutex`
   feature.
3. Add `WaitQueue` (`wait_until(cond)`, `wake_one`, `wake_all`) on top of
   `thread_sleep`/`thread_wakeup`. Rebuild `SleepMutex`, `RwLock` and
   `Semaphore` on it. Remove `#![allow(unused)]` from the semaphore.
4. Keep blocked threads out of the ready queue: the scheduler gets a
   `blocked` set, `thread_wakeup` moves a thread back. `pop_runnable`
   becomes `pop`. The `Scheduler` trait stays small (it is an assignment
   seam).
5. Replace `ThreadStatus::Invalid` and the state-dependent fields with an
   enum where it removes impossible states, without changing the TCB
   construction API (WS-E changes that).
6. Add a timer sleep queue: `sleep_until(ticks)` and `sleep(Duration)`, woken
   from the timer interrupt. Remove the spinning `timer::sleep`. (WS-A or a
   wave 2 item wires `nanosleep` to it.)
7. Make the logic host-testable: scheduler policy, wait-queue bookkeeping and
   the sleep queue are plain data structures with `#[test]`s; only the
   context switch and interrupt masking are hardware code.
8. Turn on the unsafe lints for the owned modules and document the
   `unsafe impl Send/Sync` on the scheduler and TCB.

**Owns.** `kernel/src/sync/**`, `kernel/src/interrupts/mod.rs`,
`kernel/src/interrupts/mutex_irq.rs`, `kernel/src/interrupts/timer.rs`,
`kernel/src/interrupts/pic.rs`, `kernel/src/threading/scheduling/**`,
`kernel/src/threading/thread_sleep.rs`,
`kernel/src/threading/context_switch.rs`,
`kernel/src/threading/thread_functions.rs`,
`kernel/src/threading/thread_control_block.rs` (only `ThreadStatus` and the
fields the scheduler needs), `kernel/src/threading/Readme.md`,
`docs/kernel-locking.md`, `docs/SUMMARY.md`.

**Must not change.** The signatures of `thread_sleep`, `thread_wakeup`,
`take_wakeup`, `scheduler_yield_*`, `Mutex`, `MutexIrq` (as an alias), and
`SleepMutex` (other workstreams call them). The FIFO policy (no new policy in
this plan). Process code (`process.rs`, `process_functions.rs`).

**Depends on.** Nothing.

**Acceptance.**
- Full gate passes; the `waitpid` and `pipes` programs still pass (they cover
  the lost-wakeup race).
- The kernel builds without `#![feature(negative_impls)]`.
- New host tests: FIFO order, blocked threads skipped and re-queued on wake,
  wake before sleep (pending wakeup), `WaitQueue` wake one and wake all, sleep
  queue ordering and expiry.
- A new `KIDNEYOS_TEST=sleep` smoke test: two kernel threads sleep for
  different times and wake in order.

#### WS-M: Memory — allocator, paging and VMA correctness (M)

**Goal.** No leaks and no deadlocks in the memory subsystem; clear unsafe
boundaries; tests for the pure parts.

**Work.**
1. Fix the `vma.rs` `offset` shadowing bug (each page of an mmap reads its own
   file page). Fill a page before mapping it. Free the frame and mapping on a
   read error.
2. Fix the page-fault lock order: copy the VMA's backing information, drop the
   PCB lock, read the file into the new frame, then take the PCB lock again
   and install the page (check that no other fault installed it meanwhile).
   Write the rule in a comment and in WS-C's lock order (send it to WS-C or
   the director). Put this sequence in one function,
   `fault_in_user_page(vaddr) -> Result<(), Errno>`, that the page-fault
   handler calls; WS-A's user-copy functions call it in the wave 3 sweep.
3. Add `unmap` to the page manager and free user frames when an address space
   is dropped. Free subblock frames that become empty, or document why not.
4. Decide about the buddy allocator: delete it, or keep it as an assignment
   alternative with tests. (Recommendation: keep only if an assignment uses
   it; otherwise delete.)
5. Make `FRAMES` and `KERNEL_PAGES` IRQ-safe (mask interrupts) or prove in a
   `SAFETY` comment that no interrupt path takes them.
6. Replace `&'static mut ListNode` free lists with `Option<NonNull<_>>`;
   replace the `FIRST_ALLOCATION` flag with a state enum; bounds-check
   `frame_dealloc`; replace `halt!`-style loops on allocation failure with a
   clear panic message.
7. Add `# Safety` sections and `SAFETY` comments in `mem/**`,
   `shared/src/paging.rs` and `arch/x86_64/paging.rs`; turn on the unsafe
   lints there.

**Owns.** `kernel/src/mem/**` except `util.rs` and `user.rs` (WS-A),
`kernel/src/paging.rs`, `kernel/src/arch/x86_64/paging.rs`,
`shared/src/paging.rs`, `shared/src/mem/**`, `shared/src/bit_array.rs`,
`shared/src/multiboot2.rs`, `kernel/src/interrupts/handlers.rs`.

**Must not change.** The memory layout (`KERNEL_BASE`, `PHYS_MAP_OFFSET`,
`USER_TOP`). The `PageManager` ownership (per thread today; WS-E moves it to
the process). The frame allocator and placement-algorithm interfaces
(assignment seam). `idt.rs` (`PAGE_FAULT_FIXUP` waits for wave 2).

**Depends on.** Nothing. (It extends WS-A's `mmap.c` test when both have
merged.)

**Acceptance.**
- Full gate passes.
- New host tests: `VMAList` (`vma_at`, overlaps, `add_vma` refusal),
  page-table `unmap` and drop freeing frames (count frames before and after
  with a test allocator), subblock frame release, `bit_array`, multiboot2
  parsing over a byte buffer.
- A new user program (or an extension of `bss`) that maps and touches many
  pages in several processes in a row; with a small memory configuration it
  must not run out of frames (proves address-space frames are freed).

### Wave 2 (after wave 1 merges)

#### WS-E: Process model (L)

**Goal.** A process owns its resources; exit releases all of them.

**Work.** Move the fd table from `RootFileSystem` into the PCB
(`FdTable` of `Arc<OpenFile>`). Move the `PageManager` from the TCB to the
PCB (address space per process). Close all fds, drop pipe ends and release
cwd and mmap references on exit. Zombie state and reaping: `waitpid` only on
children, `ECHILD` otherwise, reparent orphans to init. `execve` replaces the
image and keeps the pid. Replace `running_process()` and friends with
`process::current()` / `thread::current()`. Remove `TempOpen`-style hacks
that exist only because of the global fd table.

**Owns.** `kernel/src/threading/process*.rs`,
`kernel/src/threading/thread_control_block.rs`, `kernel/src/threading/mod.rs`,
`kernel/src/system.rs`, the fd parts of `kernel/src/fs/fs_manager.rs`,
callers of the removed accessors.

**Depends on.** WS-A, WS-B, WS-C, WS-M.

**Acceptance.** Full gate; new programs: exit with open files and pipes (the
reader gets EOF), `execve` keeps the pid, `waitpid` on a non-child returns
`ECHILD`, a loop that starts and reaps 200 processes without leaking
(free-frame count printed at start and end must match).

#### WS-F: File system layer (L)

**Goal.** No user-reachable panic in the fs layer; `fs_manager.rs` split
into modules with one job each.

**Work.** Split `fs_manager.rs` into path resolution, mount table, dentry
cache and open-file handling. Check inode types before calling the VFS (fixes
the `link`/`rename`/`mkdir`/`open`/`symlink` panics). Pipe EOF wakeup when the
last writer closes. Correct cache updates on failed `unlink`/`rmdir`, `link`
of directories, `chdir` error path. `vfs::Error` without `String`
allocation. Iterative path resolution with a symlink depth limit. Remove the
`lookup(x, "x")` hack. Re-enable or delete the VSFS tests.

**Depends on.** WS-A; coordinate with WS-E on the fd table (do WS-E's fd
move first, or run WS-F first and let WS-E build on the split; the director
picks when wave 2 starts).

**Acceptance.** Full gate; host tests for every panic path listed in section
1 (each returns an `Errno`), pipe EOF, symlink loop (`ELOOP`), `..` across a
mount point.

#### WS-D: Block layer and ATA driver (M)

**Goal.** A small device model and a correct ATA driver.

**Work.** A `BlockDevice` trait with typed `BlockError`
(`core::error::Error`, no deprecated `description()`). ATA: fix the
secondary-channel bug, strip name padding, replace rdtsc busy loops with the
WS-C sleep queue and a timeout, remove the stale semaphore post, time out
IDENTIFY on an absent device. Partition parsing returns errors instead of
panicking, with overflow checks. Remove the file-wide `allow(dead_code)`.

**Owns.** `kernel/src/drivers/ata/**`, `kernel/src/block/**`.

**Depends on.** WS-C.

**Acceptance.** Full gate; host tests for the partition parser (including
corrupt tables) using `block_from_file`; a smoke test with a second disk on
the secondary channel that reads a known sector.

#### WS-T: Test infrastructure (M)

**Goal.** Fast, precise tests that do not depend on log text.

**Work.** QEMU `isa-debug-exit` so a test sets the QEMU exit code. An
in-kernel test runner (`KIDNEYOS_TEST=ktest`) that runs registered kernel
tests (for code that cannot run on the host: context switch, paging on real
hardware, IRQ paths). A testing guide in `docs/`. Lints for the `programs`
workspace. Run every built program in some test, or delete it.

**Depends on.** WS-A and WS-B (they own the `Makefile` lines and `kmain.rs`
in wave 1).

### Wave 3 (cleanup)

- **WS-S: Sweep (M).** Change all callers to the new names (`SpinLockIrq`,
  `process::current()`, the safe console API), remove the aliases and
  `unwrap_system()`, turn on the unsafe lints and
  `clippy::allow_attributes_without_reason` for the whole workspace, change
  `#[allow]` to `#[expect]`, make the user-copy functions fault in lazy VMA
  pages through `fault_in_user_page`, make the syscall path enable interrupts after
  entry (preemptible syscalls) with a test, and move `PAGE_FAULT_FIXUP` to an
  IRQ-safe lock.
- **WS-X: Optional modern arch features (M).** `syscall`/`sysret` entry next
  to `int 0x80`; SMEP/SMAP (with `stac`/`clac` in the user-copy functions
  from WS-A); global pages for the kernel half. Each is a separate commit
  and has a smoke test. Do this only if the user wants it.
- **WS-K: Stable toolchain check (S).** After WS-C removes `negative_impls`,
  check whether the kernel builds on a stable release (the open question is
  `core::alloc::Allocator`; if it is not stable, use a local trait). Move to
  stable only if it builds with no loss; otherwise document why nightly
  stays.
- **Docs.** Architecture and memory-map overview, syscall ABI and errno
  reference, unsafe policy. Each wave-2 workstream writes the part for its
  own area; the sweep links them.

## 5. Ordering and parallelism

```text
Wave 1:  WS-A  WS-B  WS-C  WS-M     (parallel, disjoint files)
Wave 2:  WS-E  WS-F  WS-D  WS-T     (WS-D and WS-T parallel with the others;
                                     WS-E and WS-F share fs_manager.rs, so
                                     run them one after the other)
Wave 3:  WS-S, then WS-K and WS-X (optional)
```

Merge order in wave 1: any order works, because the files do not overlap and
public names stay stable. Recommended: WS-C first (the other three use its
locks), then WS-M, WS-B, WS-A. Each later branch rebases on `main` and runs
the full gate again before merge.

## 6. Staffing

| Workstream | Engineer | Size | Why |
|---|---|---|---|
| WS-A Syscall boundary | 1 | L | The largest wave-1 item; touches the ABI, user programs and every handler. |
| WS-B Kernel state, console, input | 1 | M | Removes the clearest undefined behaviour; independent files. |
| WS-C Locks, wait queues, scheduler | 1 | L | The base that waves 2 and 3 build on. |
| WS-M Memory | 1 | M | Real bugs (leaks, mmap offset, ABBA deadlock) in files nobody else edits. |

**First wave: 4 engineers** (WS-A, WS-B, WS-C, WS-M). If only 3 are
available, defer WS-M to wave 2 (it has no dependants in wave 1) and keep
WS-A, WS-B and WS-C.

Wave 2 needs 3 engineers (WS-E then WS-F on one track or two, WS-D, WS-T).
Wave 3 needs 1 engineer for the sweep. The director reviews every branch
before merge against the principles in section 2 and the acceptance criteria
above.
