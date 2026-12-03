# Memory

This page describes how the kernel manages physical memory, its heap, and the
memory of processes. The code is in `kernel/src/mem/`. For what is at which
address, see the [memory map](./architecture.md#memory-map).

## Physical memory

Physical memory is divided into frames of 4 KiB. Two allocators hand them out:

| Allocator | Frames from | Used for |
| --- | --- | --- |
| `KernelAllocator` (`mem/kernel_allocator.rs`) | The largest free region | The kernel heap, kernel stacks, user pages and the page tables of processes |
| `FrameAllocator` (`arch/x86_64/paging.rs`) | The other free regions | The kernel's own page tables. It never frees a frame. |

`KernelAllocator` gets its frames from `FrameAllocatorSolution`
(`mem/frame_allocator.rs`), which keeps a core map with one entry for each
frame. A `PlacementAlgorithm` chooses which free frames to use:

```rust,ignore
pub trait PlacementAlgorithm: Default {
    fn place(
        &mut self,
        core_map: &[CoreMapEntry],
        frames_requested: usize,
    ) -> Result<Range<usize>, AllocError>;
}
```

`mem/frame_allocator/placement_algorithms.rs` has `NextFit`, `FirstFit` and
`BestFit`. The kernel uses `NextFit`; to change it, replace the type in
`mem/kernel_allocator.rs`.

## The kernel heap

`KernelAllocator` is the global allocator, so `Box`, `Vec` and the other types
of `alloc` use it. `mem/subblock_allocator.rs` splits frames into subblocks of
16 to 2048 bytes, with one free list for each size. A larger allocation gets
whole frames. The largest supported alignment is 4096 bytes.

The allocator masks interrupts while it works, so any context can allocate.

## Process memory

Each process has its own page tables (`AddressSpace`) and a list of virtual
memory areas (`VMAList`, in `mem/vma.rs`). `spawn` and `execve` map the
segments of the program when they load it. The other pages are mapped on the
first access, according to the VMA that covers them:

| VMA | Contents of a new page |
| --- | --- |
| `Stack` | Zeroes. The stack is 16 MiB and ends at `USER_STACK_TOP_VIRT`. |
| `Guard` | None: an access is an error. One guard page is below the stack. |
| `MMap` | The bytes of the mapped file, and zeroes after its end. Each mapping has its own copy, so writes don't change the file. |

A page fault in user mode outside these areas kills the process. The kernel
maps missing pages in the same way when a
[system call uses them](./syscalls.md#pointers-to-user-memory).
