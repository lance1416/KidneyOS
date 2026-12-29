# Architecture

This page is a map of the kernel: its crates, its memory map, and which part
of the code does what.

KidneyOS is a 64-bit x86 kernel for one CPU, written in Rust (`no_std`). It
runs user programs in their own address spaces, and it has a small shell in
the kernel, rush. For the boot sequence, see
[From Bootloader to `main`](./bootloader-to-main.md).

## Crates

| Crate | Path | Contents |
| --- | --- | --- |
| `kidneyos` | `kernel/` | The kernel |
| `kidneyos-shared` | `shared/` | Page tables, memory constants, the console and Multiboot2 parsing |
| `kidneyos-syscalls` | `syscalls/` | The system call numbers, the errors, the shared types, and the stubs for user programs |
| User programs | `programs/` | Tests and examples, in a separate workspace |

## Subsystems

The paths are relative to `kernel/src/`.

| Subsystem | Path | Contents |
| --- | --- | --- |
| Architecture | `arch/x86_64/` | Boot, descriptor tables, exception handlers, the system call entries, the kernel's page tables, the register part of the context switch |
| Interrupts | `interrupts/` | The PIC, the timer, the page fault handler for user memory, `SpinLockIrq` |
| [Memory](./memory.md) | `mem/` | The frame allocator, the kernel heap, address spaces, VMAs, the user-copy functions |
| [Locks](./kernel-locking.md) | `sync/` | `Mutex`, `SleepMutex`, `RwLock`, `Semaphore`, `WaitQueue` |
| [Threads](./threads.md) and [processes](./process-model.md) | `threading/` | Thread control blocks, the scheduler, the context switch, the process tree |
| [System calls](./syscalls.md) | `user_program/` | The system call table, the ELF loader, the time and random calls |
| [Files](./file-system.md) | `fs/`, `vfs/` | File descriptors, pipes, mounts, path resolution, the file systems |
| [Block devices](./block-devices.md) | `block/`, `drivers/ata/` | Disks, partitions, the IDE driver |
| Input | `drivers/input/` | The keyboard driver, the input buffer, and the terminal, which reads lines |
| Shell | `rush/` | The kernel shell, with the commands `ls`, `cat`, `echo`, `cd`, `pwd` and `clear` |
| [Kernel tests](./testing.md#kernel-tests) | `ktest/` | The test runner |

## Replaceable parts

These interfaces are for teaching: a student can write a new implementation
without a change to the rest of the kernel. Keep them small.

| Part | Interface | Assignment |
| --- | --- | --- |
| Frame placement | [`PlacementAlgorithm`](./memory.md#physical-memory) | [Frame allocator](./assignments/frame-allocator.md) |
| Scheduling policy | [`Scheduler`](./threads.md#the-scheduler) | [Scheduler](./assignments/scheduler.md) |
| File system | [`SimpleFileSystem` and `FileSystem`](./file-system.md#adding-a-file-system) | [File system](./assignments/file-system.md) |

## Memory map

Each address space has its own lower half, for the user program, and the same
higher half, for the kernel.

| Virtual address | Contents |
| --- | --- |
| `0` to `USER_TOP` (`0x0000_7FFF_FFFF_F000`) | The program's segments, its memory-mapped files and its stack |
| `PHYS_MAP_OFFSET` (`0xFFFF_8000_0000_0000`) | The direct map: physical address `p` is at `p + PHYS_MAP_OFFSET`. The kernel heap is here. It isn't executable, and the kernel's code and constants are read-only in it. |
| `KERNEL_STACKS_START` (`0xFFFF_FF00_0000_0000`) | The [kernel stacks](./memory.md#kernel-stacks), each with a guard page below it |
| `KERNEL_BASE` (`0xFFFF_FFFF_8000_0000`) | The kernel image |

The constants are in `shared/src/mem/mod.rs`. The last page of the lower half,
from `USER_TOP` on, is never mapped.

The kernel's pages are global, so loading CR3 doesn't flush them from the TLB.
After boot, change a kernel mapping only with the functions in
`arch/x86_64/paging.rs`, which flush the page.

## Global state

`start_kernel` sets the global state once. Read it with the functions in
`system.rs`: `threads()`, `processes()`, `root_filesystem()`,
`block_manager()` and `input_buffer()`. `threading::process::current()`
returns the process of the running thread.

## The GS rule

Only the `syscall` entry stub (`arch/x86_64/syscall_entry.rs`) uses the
kernel's GS base, between its two `swapgs` instructions. Rust code and
interrupt handlers must not use GS. User programs can't change their GS base.
