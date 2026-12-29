# Memory

This page describes how the kernel manages physical memory, its heap, and the
memory of processes. The code is in `ostd/src/` and, for processes and the
placement of frames, in `kernel/src/mem/`. For what is at which address, see the
[memory map](./architecture.md#memory-map).

## Physical memory

Physical memory is divided into frames of 4 KiB. Two allocators hand them out:

| Allocator | Frames from | Used for |
| --- | --- | --- |
| `KernelAllocator` (`mem/kernel_allocator.rs`) | All free memory | The kernel heap, [kernel stacks](#kernel-stacks), user pages and the page tables of processes |
| `FrameAllocator` (`arch/x86_64/paging.rs`) | All free memory until `KernelAllocator` takes it, and then frames from `KernelAllocator` | The kernel's own page tables. It never frees a frame. |

`KernelAllocator` gets its frames from `FrameAllocatorSolution`
(`mem/frame_allocator.rs`), which keeps a core map with one entry for each
frame from the lowest free region to the highest. The frames between the
regions, which aren't free memory, are always marked as allocated. A
`PlacementAlgorithm` chooses which free frames to use:

```rust,ignore
pub trait PlacementAlgorithm: Default {
    fn place(
        &mut self,
        core_map: &[CoreMapEntry],
        frames_requested: usize,
    ) -> Result<Range<usize>, AllocError>;
}
```

`kernel/src/mem/frame_allocator/placement_algorithms.rs` has `NextFit`,
`FirstFit` and `BestFit`. The kernel uses `NextFit`; to change it, set
`KernelPlacement` there. The allocator checks that the frames that a policy
returns are free.

### The kernel's reserve

User memory and file data leave `RESERVED_FRAMES` (256 frames, 1 MiB, in
`mem/frame.rs`) free for the kernel: its stacks, page tables and heap, for the
work that is in progress when memory runs out. These allocations fail when
they would go below it:

- The frames and page tables of user address spaces (`UserFrames`). A page
  fault then kills the process, a system call gives `ENOMEM`, and `spawn` or
  `execve` gives `ENOMEM`.
- The growth of a tmpfs file or a new entry in a tmpfs, which gives `ENOSPC`.
- The buffer of a pipe, which gives `ENOMEM`.

The reserve counts frames, not runs of frames. A heap allocation of more than one
frame can still fail if the free frames aren't adjacent.

## The kernel heap

`KernelAllocator` is the global allocator, so `Box`, `Vec` and the other types
of `alloc` use it. `mem/subblock_allocator.rs` splits frames into subblocks of
16 to 2048 bytes, with one free list for each size. A larger allocation gets
whole frames. The largest supported alignment is 4096 bytes.

The allocator masks interrupts while it works, so any context can allocate.

## Kernel stacks

Each thread, except the first kernel thread, has a kernel stack of 32 KiB
(`KernelStack`, in `task/kernel_stack.rs`). Its frames come from
`KernelAllocator`, and don't have to be adjacent. It is mapped in its own slot
from `KERNEL_STACKS_START`, with an unmapped guard page below it. A new stack
uses the lowest free slot, so the page tables of the slots grow only with the
number of threads that exist at the same time. Every address space shares the
kernel half, so the stack is mapped in all of them.

The `Task` of the thread owns the `KernelStack`, which unmaps the stack and frees its frames when
it is dropped.

A stack overflow faults on the guard page. The CPU can't push the page fault's
frame onto the full stack, so the fault usually becomes a double fault, which
has its own stack. Both handlers report a fault on a guard page as
`kernel stack overflow`, and panic.

The first kernel thread runs on the boot stack (`boot.s`). Double faults, NMIs
and machine checks have their own stacks (`arch/x86_64/gdt.rs`). These stacks
are in the kernel image, and each has a guard page below it too.

## Process memory

Each process has an `AddressSpace` (`kernel/src/mem/address_space.rs`). It owns
the page tables of the process (a `VmSpace`, in `ostd/src/mem/vm_space.rs`) and
its virtual memory areas (VMAs, in `kernel/src/mem/vma.rs`), and changes them
together under one lock:

- `new` makes page tables that share the kernel half of the kernel's page
  tables, so any address space can be loaded.
- `map_frame` maps a `Frame` (`ostd/src/mem/frame.rs`), which owns a zeroed
  physical frame until the page owns it. The page frees the frame when it is
  unmapped.
- `mmap` adds a VMA at a free address, or with `MAP_FIXED` in place of the
  mappings that were there.
- `fault` maps the page of an address from the VMA that covers it.
- `unmap` removes the VMAs and the pages of a range, and flushes the pages
  from the TLB if the address space is loaded.

The process and its thread hold the same address space. `execve` replaces it
for both under the PCB lock, and exit unmaps all of it.

Each mapped user page is in a VMA, so `mmap` never places a mapping over a
page that is in use.

The ELF loader (`user_program/loader.rs`) fills the frames of the program's
segments, and maps them in a new address space with a stack. The pages of the
segments are in `Program` VMAs. The other pages are mapped on the first
access, according to the VMA that covers them:

| VMA | Contents of a new page |
| --- | --- |
| `Stack` | The [arguments](./process-model.md#arguments-and-environment) at the top, and zeroes. The stack is 16 MiB and ends at `USER_STACK_TOP_VIRT`. |
| `Guard` | None: an access is an error. One guard page is below the stack, and `mmap` with `PROT_NONE` adds others. |
| `Anonymous` | Zeroes. `mmap` with `MAP_ANONYMOUS` adds it. |
| `Program` | None: the loader maps all of its pages. |
| `MMap` | The bytes of the mapped file, and zeroes after its end. Each mapping has its own copy, so writes don't change the file. |

A page fault in user mode outside these areas kills the process. The kernel
maps missing pages in the same way when a
[system call uses them](./syscalls.md#pointers-to-user-memory).
