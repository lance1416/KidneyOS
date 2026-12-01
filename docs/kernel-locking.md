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

## Choosing a lock

1. Does an interrupt handler use the data? Use `SpinLockIrq`.
2. Can the section wait for something, or is it long? Use a sleep lock.
3. Otherwise, use `Mutex`.

## Lock order

Take locks in this order (top first). Never take a lock above one you hold.

1. `root_filesystem` (`Mutex`)
2. The process table (`RwLock`), then a process's `ProcessControlBlock`
   (`Mutex`)
3. The waiters of a `WaitQueue`, or the timer's `SLEEPERS` (`SpinLockIrq`)
4. `running_thread` (`SpinLockIrq`)
5. `scheduler` (`SpinLockIrq`)
6. The kernel heap allocator (interrupts off). Anything may allocate, so it
   is always last.

Notes:

- `thread_wakeup` (and so `wake_one` and `wake_all`) takes `running_thread`
  and then `scheduler`. A `WaitQueue` wakes its waiters while it holds its own
  lock, so the waiters' lock comes before both.
- The timer interrupt takes `SLEEPERS` only to remove the next expired
  sleeper. It releases it before it calls `thread_wakeup`.
- The context switch (`switch_threads`) takes `running_thread` and
  `scheduler` one at a time, with interrupts off.

## Known exceptions

These do not follow the rules yet. Other workstreams of the
[modernization plan](./modernization-plan.md) fix them:

- The keyboard interrupt takes `input_buffer`, a `Mutex`, which the shell
  also takes (WS-B).
- `FRAMES` and `KERNEL_PAGES` in `arch/x86_64/paging.rs`, and
  `PAGE_FAULT_FIXUP` in `arch/x86_64/idt.rs`, use `spin::Mutex`, which does
  not mask interrupts (WS-M).
