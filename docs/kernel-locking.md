# Kernel Locking

KidneyOS runs on one CPU. Two things can run at the same time as a thread:
another thread (the timer interrupt preempts threads), and an interrupt
handler (it runs on top of the interrupted thread, with interrupts masked).
Every lock in the kernel guards against one or both of these. This page tells
you which lock to use, where you can take it, and in which order.

## What runs with interrupts enabled

- User mode.
- System calls. The `int 0x80` gate masks interrupts, and so does the
  `syscall` instruction (FMASK). The system call entry (`system_call` in
  `arch/x86_64/idt.rs`, for both) enables them again before it runs the
  system call, and masks them before it returns to user mode. So
  the timer can preempt a thread in the middle of a system call, and a
  system call can sleep.
- Kernel threads.
- The page fault handler for user pages (`interrupts::handlers::page_fault`),
  if the code that faulted had interrupts enabled. It masks them again
  before it returns.

Interrupts are masked in interrupt handlers (until they return), in the
other exception handlers, while a `SpinLockIrq` is held, and in a
`hold_interrupts(IntrLevel::IntrOff)` scope. Code that runs with interrupts
enabled may be preempted at any point, also while it holds a `Mutex`.

## Lock kinds

| Lock | Where | Blocks? | Takes it in an IRQ handler? |
|------|-------|---------|-----------------------------|
| `SpinLockIrq` | `interrupts/mutex_irq.rs` | No: masks interrupts, then spins | Yes. It is the only lock an IRQ handler may take. |
| `Mutex` (ticket spinlock) | `sync/mutex.rs` | No: spins, interrupts stay on | No |
| `SleepMutex`, `RwLock`, `Semaphore`, `WaitQueue` | `sync/` | Yes: the thread sleeps | No |

### `SpinLockIrq`

It masks interrupts while it is held (`hold_interrupts`), and restores the
previous level when the guard is dropped. Because the holder cannot be
preempted or interrupted on one CPU, it never really spins; it spins only if
the same lock is taken twice, which is a bug (a deadlock).

Use it for data that an interrupt handler uses: the scheduler and the running
thread (`ThreadState`), the timer's sleep queue, and the waiters of each
`WaitQueue`.

Rules:

- Keep the critical section short: interrupts (and the timer) are off.
- Do not block while you hold it: no `thread_sleep`, no sleep lock, no
  `timer::sleep`.
- The guard is `!Send`: release it on the thread that took it.

`hold_interrupts(IntrLevel::IntrOff)` without a lock does the same for data
that has no lock of its own, such as the kernel heap allocator.

### `Mutex` (ticket spinlock)

A plain fair spinlock. It does not mask interrupts, so a thread that holds it
can be preempted, and the next thread that wants it spins until the holder
runs again and releases it. Use it only for short sections over data that no
interrupt handler uses.

Rules:

- Never take it in an interrupt handler. If the interrupted thread holds it,
  the handler spins forever.
- Do not block while you hold it (the same reason: a waiter spins for the
  whole time).

### Sleep locks: `SleepMutex`, `RwLock`, `Semaphore` and `WaitQueue`

A thread that cannot get one of these sleeps until it is woken, so other
threads run. Use them for long sections and for sections that wait (disk I/O,
pipes, the console input).

- `WaitQueue` is the base: `wait_until(condition)` blocks until `condition`
  returns true. The condition is checked with the queue's `SpinLockIrq` held,
  so it must be short and must not block; it is also where the waiter takes
  what it waited for. Whoever makes the condition true calls `wake_one` or
  `wake_all`. A wakeup that comes after a thread joins the queue but before it
  sleeps is not lost (see `thread_sleep` and `take_wakeup`).
- `SleepMutex`, `RwLock` and `Semaphore` are built on `WaitQueue`.

Rules:

- Thread context only, with interrupts enabled. Never in an interrupt
  handler, and never while you hold a `SpinLockIrq` or a `Mutex`.
- `wake_one` and `wake_all` do not block, so an interrupt handler may call
  them.
- The `SleepMutex` and `RwLock` guards are `!Send`.

### Sleeping for a time

`timer::sleep(duration)` and `timer::sleep_until(tick)` block the thread
until the timer interrupt wakes it. The same rules as for sleep locks apply
(a debug build asserts that interrupts are enabled).

`WaitQueue::wait_until_timeout(timeout, condition)` waits for a condition, as
`wait_until` does, but gives up after `timeout` (in whole timer ticks) and
returns false. The ATA driver uses it to wait for a disk interrupt.

### No sleeping with a spinlock held

No thread sleeps or yields while it holds a spinlock (checked in debug
builds).

Every `Mutex` guard, and so every `SpinLockIrq` guard, counts as a held
spinlock while it lives (`sync::held_spinlocks`). Each sleep path asserts at
its entry, before it takes its own locks, that the count is 0: `SleepMutex`,
`RwLock` and `Semaphore` locking, `WaitQueue::wait_until` and
`wait_until_timeout`, and `timer::sleep_until`. The panic message has the
count and the sleep path's location.

KidneyOS has one CPU, so one counter is enough. A thread that holds a `Mutex`
can be preempted, so the timer's preemption path saves the thread's count,
sets the counter to 0 for the threads that run next, and restores the count
when the thread runs again. The scheduler takes its locks one at a time and
holds none across the switch itself, so every switch happens with a count of
0. `make KIDNEYOS_TEST=sleeplock smoke-test` checks that the assert fires
(debug builds only).

## Choosing a lock

1. Does an interrupt handler use the data? Use `SpinLockIrq`.
2. Can the section wait for something, or is it long? Use a sleep lock.
3. Otherwise, use `Mutex`.

## Lock order

Take locks in this order (top first). Never take a lock above one you hold.

1. `root_filesystem` (`SleepMutex`; it may be held across disk I/O, but not
   across a pipe read or write, which take no file system lock)
2. The block manager (`RwLock`), then an ATA channel (`SleepMutex`, held for
   a whole disk command; see [Block Devices](./block-devices.md))
3. A process's `ProcessControlBlock` (`Process::pcb`, a `Mutex`)
4. The waiters of a `WaitQueue` (for example `Process::child_exited`), or
   the timer's `SLEEPERS` (`SpinLockIrq`; never both: a timed wait arms the
   timer before it joins the queue)
5. `running_thread` (`SpinLockIrq`; the running TCB, which holds an `Arc` of
   its process and of its address space)
6. The process tree (`ProcessState::tree`) and the tid allocator
   (`SpinLockIrq` leaf locks)
7. An `AddressSpace` (`SpinLockIrq`, a leaf lock: the page tables)
8. `scheduler` (`SpinLockIrq`)
9. The memory allocators: the kernel heap (interrupts off), then
   `KERNEL_PAGES` and then `FRAMES` (both `SpinLockIrq` leaf locks, in
   `arch/x86_64/paging.rs`). Anything may allocate, so they are always last.

### `running_thread` and `scheduler` are leaf locks

While you hold `running_thread`, you may take only the leaf locks below it
(the process tree, an address space, `scheduler`) and the memory
allocators. While you hold `scheduler`, you may take only the memory
allocators. Never block while you hold either of them.

The scheduler code follows this rule:

- `thread_wakeup` (and so `wake_one` and `wake_all`) holds `running_thread`
  and then `scheduler`, to move the thread from the blocked set to the ready
  queue (or to record the wakeup of the running thread). It allocates only.
- `scheduler_yield` holds `scheduler` only to pop the next thread.
- `switch_threads` takes `running_thread` to take the running TCB out, and
  after the switch takes `running_thread` and then `scheduler` one at a time,
  with interrupts off. It frees a dying thread with no lock held.
- `switch_threads` loads the address space of the thread it switches to with
  the address space's lock held.

Notes:

- A `WaitQueue` wakes its waiters while it holds its own lock, so the
  waiters' lock comes before `running_thread` and `scheduler`.
- The timer interrupt takes `SLEEPERS` only to remove the next expired
  sleeper. It releases it before it calls `thread_wakeup`.

### Processes

- The PCB holds what a process owns: its file descriptor table, working
  directory, VMAs and address space. Never hold the PCB lock across I/O, a
  sleep lock or a user copy. A system call clones what it needs (the
  `Arc<OpenFile>` of a descriptor, the working directory) under the lock,
  releases the lock, and then does the work.
- A regular file is closed when its last `Arc<OpenFile>` goes to
  `fs::put_file`, which takes the `root_filesystem` lock. So drop a file's
  `Arc` with no lock held, unless another reference (the descriptor table)
  is sure to outlive it. Pipe ends close when they are dropped.
- A pipe (`fs/pipe.rs`) keeps its contents and its count of open ends under
  a `SpinLockIrq` leaf lock. Readers and writers check it in the condition of
  the pipe's `readable` and `writable` wait queues, so it comes after the
  waiters' lock. Code that changes the pipe releases the pipe lock and then
  wakes the other side. Pipe I/O takes no file system lock.
- `waitpid` checks the process tree in the condition of
  `Process::child_exited.wait_until`, so the tree lock comes after the
  waiters' lock. A process that exits updates the tree, releases the tree
  lock, and then wakes its parent.
- A process exits only from its own (and only) thread, with no lock held:
  at the end of the `exit` system call, or in the fault handler for a fault
  in user mode. The thread never returns, so a lock or sleep lock that it
  held would never be released. No system call ends another process.

### Page faults in user memory

A page fault on a user page (`mem::vma::fault_in_user_page`) can come while
the kernel copies to or from user memory, so it must not need a lock that the
faulting code holds. It works in four steps:

1. It locks the PCB only to copy the VMA's backing information, then
   releases it.
2. It allocates and fills the frame. For a memory-mapped file, it takes only
   the `root_filesystem` lock.
3. It locks the PCB and then the running thread's address space to install
   the page.
4. It checks the VMA again, and does not install the page if another fault
   mapped it in the meantime.

From this:

- No code may hold the PCB lock, the `running_thread` lock or an address
  space lock and then take the `root_filesystem` lock.
- No code may touch a memory-mapped user page while it holds the
  `root_filesystem`, PCB or `running_thread` lock: the fault would deadlock.
  The user-copy work of WS-A removes the violations that exist now (`read`,
  `getdents`, `lseek64` and `fstat`).
- `VMAInfo` and `VMAList` are not `Clone`, because a clone takes the
  `root_filesystem` lock and a caller would do it under the PCB lock. A
  future `fork` must take the `root_filesystem` lock first.

### The page fault fixup

The handler for page faults on kernel addresses (`set_page_fault_fixup` in
`arch/x86_64/idt.rs`) is in an atomic slot, not behind a lock. It used to be
behind a `spin::Mutex`, which does not mask interrupts. That could deadlock:
the old deadlock needs a preemption inside `set_page_fault_fixup`, and then a
page fault in another thread, which spun on the lock with interrupts off. The
page fault handler now takes no lock to find the fixup, and the fixup may be
set anywhere.
