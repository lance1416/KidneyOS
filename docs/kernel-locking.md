# Kernel Locking

This page explains which lock to use, where you can take it, and in which
order. The paths in the tables are relative to `ostd/src/`; `Semaphore` is in
`kernel/src/sync/`.

KidneyOS runs on one CPU. A thread can be preempted by another thread, or
interrupted by an interrupt handler. Each lock guards against one or both.

## Where interrupts are enabled

Interrupts are enabled in user mode, in kernel threads, in system calls, and
in the page fault handler for user memory if the faulting code had them
enabled. Code there can be preempted at any point, except while it holds a
`Mutex`.

Interrupts are masked in interrupt handlers, while a `SpinLockIrq` is held,
and in the scope of a `hold_interrupts(IntrLevel::IntrOff)` guard.

## Choosing a lock

1. If an interrupt handler uses the data, use `SpinLockIrq`.
2. If the section is long or can wait for something, use a sleep lock.
3. Otherwise, use `Mutex`.

| Lock | Code | A thread that waits | Allowed in interrupt handlers |
| --- | --- | --- | --- |
| `SpinLockIrq` | `interrupts/mutex_irq.rs` | Panics: the holder runs with interrupts masked, so it can't release the lock | Yes |
| `Mutex` | `sync/mutex.rs` | Panics: the holder isn't preempted, so no other thread can run while it is held | No |
| `SleepMutex`, `RwLock`, `Semaphore`, `WaitQueue` | `sync/` | Sleeps | No, except `wake_one` and `wake_all` |

### `SpinLockIrq`

This lock masks interrupts while it is held, and then restores the previous
state. Examples are the scheduler, the process tree, the page tables and the
contents of pipes.

- Keep the section short.
- Don't sleep while you hold it.
- Don't take the same lock twice: the kernel panics.

`hold_interrupts(IntrLevel::IntrOff)` does the same for data without a lock,
such as the kernel heap.

Interrupts stay masked until the last of these guards is dropped, so the
guards may be dropped in any order. Each thread has its own count of them: a
thread switch saves it, and restores it when the thread runs again.
`hold_interrupts(IntrLevel::IntrOn)` and `intr_enable` panic while the count is
not 0.

### `Mutex`

This lock leaves interrupts enabled, but stops preemption: if a timer interrupt
comes while a thread holds it, the thread gives up the CPU when it releases its
last spinlock.

- Keep the section short: no other thread runs meanwhile.
- Don't sleep while you hold it.
- Never take it in an interrupt handler: the interrupted thread can hold it.
- Don't take the same lock twice: the kernel panics.

### Sleep locks

A thread that can't get a sleep lock sleeps until it is woken. Take these
locks only in a thread, with interrupts enabled and no spinlock held.

`WaitQueue` is the base of the others. `wait_until(condition)` sleeps until
`condition` returns true, and `wait_until_timeout` also gives up after a time.
The code that makes the condition true then calls `wake_one` or `wake_all`.
The condition runs with a `SpinLockIrq` held, so it must be short and must not
sleep.

`timer::sleep` and `timer::sleep_until` follow the same rules as sleep locks.

### The check for held spinlocks

No thread may sleep or yield while it holds a `Mutex` or a `SpinLockIrq`.
The kernel counts the held spinlocks (`sync/held_spinlocks.rs`), and panics at
the sleep or yield if the count is not 0.

## Lock order

Take locks in this order. Never take a lock that is above one you hold.

| Order | Lock | Kind |
| --- | --- | --- |
| 1 | The mount table and then one mounted file system, or the unread input of the terminal (never both) | `RwLock`, `SleepMutex` |
| 2 | The block manager, and then an ATA channel | `RwLock`, `SleepMutex` |
| 3 | A process's `ProcessControlBlock` (`Process::pcb`) | `Mutex` |
| 4 | The waiters of a `WaitQueue`, or the timer's `SLEEPERS` (never both) | `SpinLockIrq` |
| 5 | `running_thread` | `SpinLockIrq` |
| 6 | The process tree, the tid allocator, the contents of a pipe, the keyboard input buffer | `SpinLockIrq` |
| 7 | An `AddressSpace` | `SpinLockIrq` |
| 8 | `scheduler` | `SpinLockIrq` |
| 9 | The kernel heap, then `KERNEL_PAGES`, then `FRAMES` | Interrupts masked, `SpinLockIrq` |
| 10 | The console | Interrupts masked |

Any code can allocate memory and print, so these locks are last. If the
console is already held, the print macros write directly to the serial port.
The kernel drops this output if the port is absent, or stuck for about 0.1 s.

While you hold a lock of rows 6 to 8, take only the locks of rows 9 and 10.

## File systems

`RootFileSystem` (`kernel/src/fs/fs_manager/`) has a lock for the mount table and one for
each mounted file system. A thread that waits for one disk doesn't stop work on
the other file systems.

- An operation on a path holds the mount table for reading until it ends. Only
  `mount` and `umount2` take it for writing.
- An operation on an open file locks only its file system. The open file is a
  reference, so the file system can't be unmounted.
- No thread holds the locks of two file systems. A path that goes from one to
  another (`Walk` in `resolve.rs`) unlocks the first before it locks the
  second.
- After the unlock, another thread can remove an inode. An operation on two
  paths holds a reference to the first inode while it resolves the second path.

## Rules for processes and files

- Don't do I/O, take a sleep lock or copy user memory while you hold the PCB
  lock. Clone what you need (for example the `Arc<OpenFile>`), release the
  lock, and then do the work.
- Don't touch user memory while you hold a file system, PCB,
  `running_thread` or address space lock. The access can cause a page fault,
  which takes these locks.
- Drop the last `Arc<OpenFile>` of a regular file only with no lock held,
  because closing it locks its file system.
- Release the lock of the pipe or of the process tree before you wake the
  threads that wait for a change to it.
- End a process only from its own thread, with no lock held. The thread never
  returns, so it can't release a lock.

## Page faults in user memory

`AddressSpace::fault` (`kernel/src/mem/address_space.rs`) maps a missing page:

1. It locks the address space, copies what it needs to know about the page,
   and releases the lock.
2. It allocates and fills a frame. For a memory-mapped file, it holds only the
   lock of the file system.
3. It locks the address space again, and maps the frame. If the VMA has
   changed, it starts again. If another fault has mapped the page, it frees
   the frame.

A mapping holds a reference to its file. `mmap`, `munmap`, `execve` and exit
change the references with the address space unlocked.

The handler for page faults on kernel addresses (`set_page_fault_fixup`) takes
no lock.
