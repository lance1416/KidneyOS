# Architecture

This page is a map of the kernel: how it boots, where things are in memory,
and which part of the code does what. The pages that it links to give the
details.

KidneyOS is a 64-bit x86 kernel for one CPU, written in Rust (`no_std`). It
runs user programs (in Rust or C) in their own address spaces, and it has a
small shell in the kernel, rush.

## The crates

| Crate | Path | What it is |
|---|---|---|
| `kidneyos` | `kernel/` | The kernel. |
| `kidneyos-shared` | `shared/` | Code that the kernel and its host tests share: page tables, memory constants, the serial port and screen writers, Multiboot2 parsing, `bitfield!`. |
| `kidneyos-syscalls` | `syscalls/` | The system call numbers, `Errno`, the shared ABI types, and the system call stubs for user programs. Its build script makes the C header `syscalls/include/kidneyos.h`. |
| user programs | `programs/` | A separate workspace of test and example programs, built for user space. |

## Boot

[From Bootloader to `main`](./bootloader-to-main.md) tells the full story. In
short:

1. GRUB loads the kernel ELF and jumps to the 32-bit boot stub
   (`arch/x86_64/boot.s`).
2. The boot stub makes temporary page tables, turns on long mode, and calls
   `kmain`.
3. `kmain` (`arch/x86_64/kmain.rs`) sets up the GDT, TSS and IDT, the
   `syscall` entry, SSE, the
   frame allocator, the kernel's page tables, the kernel heap, the PIC and the
   timer.
4. `start_kernel` (`main.rs`) mounts the root file system, makes the kernel
   process (pid 1, init) and its threads, starts the init programs, and turns
   the boot thread into the shell.

## Memory map

Each address space has the same higher half (the kernel's) and its own lower
half (the user program's). The constants are in `shared/src/mem/mod.rs` and
`kernel/src/threading/thread_control_block.rs`.

| Virtual address | What is there |
|---|---|
| `0` to `USER_TOP` (`0x0000_8000_0000_0000`) | User space: the program's segments, its memory mappings, and its stack, which ends at `USER_STACK_TOP_VIRT`. |
| `PHYS_MAP_OFFSET` (`0xFFFF_8000_0000_0000`) | The direct map of all physical memory: physical address `p` is at `p + PHYS_MAP_OFFSET`. The frame allocator and the kernel heap give out memory here. |
| `KERNEL_BASE` (`0xFFFF_FFFF_8000_0000`) | The kernel image (code, data and BSS), in the top 2 GiB. |

The kernel's pages in the higher half are global (CR4.PGE): a CR3 load
doesn't flush them from the TLB. So every change to a kernel mapping after
boot flushes the page with `invlpg` (`map_fresh_frame` and `unmap_kernel_page`
in `arch/x86_64/paging.rs`). User pages are never global.

Kernel threads run in the kernel process's address space, which has no user
half. A system call runs in the calling process's address space, and it
reaches user memory only through the user-copy functions in `mem/user.rs`
(see [Unsafe Code](./unsafe.md)).

## The subsystems

All paths are in `kernel/src/`.

| Subsystem | Path | What it does |
|---|---|---|
| Architecture | `arch/x86_64/` | Boot, GDT, IDT and exception handlers, the kernel's page tables, the context switch's register code. |
| Interrupts | `interrupts/` | The PIC, the timer, the interrupt handlers, and `SpinLockIrq`. |
| Memory | `mem/`, `paging.rs` | The frame allocator, the kernel heap (`kernel_allocator.rs`, `subblock_allocator.rs`), memory mappings (`vma.rs`), and the user-copy functions (`user.rs`). |
| Locks | `sync/` | `Mutex`, `SleepMutex`, `RwLock`, `Semaphore` and `WaitQueue`. See [Kernel Locking](./kernel-locking.md). |
| Threads and processes | `threading/` | Thread control blocks, the scheduler, the context switch, sleeping, and processes (pids, the process tree, `spawn`, `execve`, `exit` and `waitpid`). `threading/Readme.md` gives the details. |
| System calls | `user_program/` | The system call dispatcher (the `int 0x80` entry is in `arch/x86_64/idt.rs`, the `syscall` entry in `arch/x86_64/syscall_entry.rs`), the ELF loader, and the time and random calls. See [System Calls](./syscalls.md). |
| Files | `fs/`, `vfs/` | The file descriptor table, pipes, the mount table and path resolution, the file system interface, and the file systems (TempFS, FAT, VSFS). See [The File System Layer](./file-system.md). |
| Block devices | `block/`, `drivers/ata/` | Disks, partitions and the IDE (ATA) driver. See [Block Devices and the ATA Driver](./block-devices.md). |
| Input | `drivers/input/` | The keyboard driver and the input buffer. |
| Shell | `rush/` | The kernel shell, with `ls`, `cd`, `pwd` and `clear`. |
| Kernel tests | `ktest/` | The runner for tests that run in the kernel. See [Testing](./testing.md). |

## GS

The kernel uses no GS or FS base, with one exception, the GS rule: only the
`syscall` entry stub (`arch/x86_64/syscall_entry.rs`) uses GS, between its
two `swapgs` instructions, to find the kernel stack. No Rust code and no
interrupt handler runs with the kernel's GS base, so they need no `swapgs`.
User programs can't change their GS base.

## The kernel state

The state that the whole kernel uses is set once, in `start_kernel`, and is
read through accessors in `system.rs`: `threads()`, `processes()`,
`root_filesystem()`, `block_manager()` and `input_buffer()`. The running
thread's process is `threading::process::current()`, and its thread id is
`threading::current_tid()`.

## More

- [Kernel Locking](./kernel-locking.md): the lock kinds, where each can be
  taken, and the lock order.
- [Unsafe Code](./unsafe.md): the rules for `unsafe` and the lints that
  check them.
- [Testing](./testing.md): the kinds of tests and how to run them.
- [The File System Layer](./file-system.md) and
  [Block Devices and the ATA Driver](./block-devices.md).
- [System Calls](./syscalls.md): the calling convention, the numbers, the
  errors and the rules for user pointers.
- [Processes](./process-model.md): how processes start, end and are reaped.
