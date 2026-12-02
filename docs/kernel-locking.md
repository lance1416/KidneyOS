# Kernel Locking

KidneyOS runs on one CPU. Two things can run at the same time as a thread:
another thread (the timer interrupt preempts threads), and an interrupt
handler (it runs on top of the interrupted thread, with interrupts masked).
Every lock in the kernel guards against one or both of these. This page tells
you which lock to use, where you can take it, and in which order.

## Lock kinds

| Lock | Where | Blocks? | Takes it in an IRQ handler? |
|------|-------|---------|-----------------------------|
| `SpinLockIrq` (old name `MutexIrq`) | `interrupts/mutex_irq.rs` | No: masks interrupts, then spins | Yes. It is the only lock an IRQ handler may take. |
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

## Choosing a lock

1. Does an interrupt handler use the data? Use `SpinLockIrq`.
2. Can the section wait for something, or is it long? Use a sleep lock.
3. Otherwise, use `Mutex`.

## Lock order

Take locks in this order (top first). Never take a lock above one you hold.

1. `root_filesystem` (`Mutex`)
2. The block manager (`RwLock`), then an ATA channel (`SleepMutex`, held for
   a whole disk command; see [Block Devices](./block-devices.md))
3. The process table (`RwLock`), then a process's `ProcessControlBlock`
   (`Mutex`)
4. The waiters of a `WaitQueue`, or the timer's `SLEEPERS` (`SpinLockIrq`;
   never both: a timed wait arms the timer before it joins the queue)
5. `running_thread` (`SpinLockIrq`; the running TCB, which holds its
   `PageManager`)
6. `scheduler` (`SpinLockIrq`)
7. The memory allocators: the kernel heap (interrupts off), then
   `KERNEL_PAGES` and then `FRAMES` (both `SpinLockIrq` leaf locks, in
   `arch/x86_64/paging.rs`). Anything may allocate, so they are always last.

### `running_thread` and `scheduler` are leaf locks

While you hold `running_thread`, you may take only `scheduler` and the memory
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
- `stop_thread` releases `scheduler` before it frees the stopped thread.

Notes:

- A `WaitQueue` wakes its waiters while it holds its own lock, so the
  waiters' lock comes before `running_thread` and `scheduler`.
- The timer interrupt takes `SLEEPERS` only to remove the next expired
  sleeper. It releases it before it calls `thread_wakeup`.

### Page faults in user memory

A page fault on a user page (`mem::vma::fault_in_user_page`) can come while
the kernel copies to or from user memory, so it must not need a lock that the
faulting code holds. It works in four steps:

1. It locks the PCB only to copy the VMA's backing information, then
   releases it.
2. It allocates and fills the frame. For a memory-mapped file, it takes only
   the `root_filesystem` lock.
3. It locks the PCB and then `running_thread` to install the page.
4. It checks the VMA again, and does not install the page if another fault
   mapped it in the meantime.

From this:

- No code may hold the PCB lock or the `running_thread` lock and then take
  the `root_filesystem` lock.
- No code may touch a memory-mapped user page while it holds the
  `root_filesystem`, PCB or `running_thread` lock: the fault would deadlock.
  The user-copy work of WS-A removes the violations that exist now (`read`,
  `getdents`, `lseek64` and `fstat`).
- `VMAInfo` and `VMAList` are not `Clone`, because a clone takes the
  `root_filesystem` lock and a caller would do it under the PCB lock. A
  future `fork` must take the `root_filesystem` lock first.

## Known exceptions

These do not follow the rules yet. Other workstreams of the
[modernization plan](./modernization-plan.md) fix them:

- `root_filesystem` and the `ProcessControlBlock` locks are plain `Mutex`es
  (ticket spinlocks), but code holds them across work that blocks: for
  example, ATA I/O sleeps on a wait queue while the `root_filesystem` lock
  is held. This breaks the rule "can wait: use a sleep lock". WS-F
  (`root_filesystem`) and WS-E (the PCB) must make them sleep locks. Until
  then, do not add new blocking work under them.
- The keyboard interrupt takes `input_buffer`, a `Mutex`, which the shell
  also takes (WS-B).
- `PAGE_FAULT_FIXUP` in `arch/x86_64/idt.rs` uses `spin::Mutex`, which does
  not mask interrupts.
