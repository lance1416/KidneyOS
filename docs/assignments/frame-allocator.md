# Frame Allocator

In this assignment, you write a frame placement policy, use it in the kernel,
and measure its fragmentation. Read
[Physical memory](../memory.md#physical-memory) first.

## Background

The frame allocator keeps a core map with one entry for each frame. For each
allocation, a `PlacementAlgorithm` chooses a range of adjacent free frames.
The allocator does the rest: it marks the frames as allocated, and frees them
later.

`kernel/src/mem/frame_allocator/placement_algorithms.rs` has three policies:

| Policy | Range that it chooses |
| --- | --- |
| `NextFit` | The first that fits, from the end of the last allocation on |
| `FirstFit` | The first that fits |
| `BestFit` | The smallest that fits |

## Tasks

1. Add the policy `WorstFit` to `placement_algorithms.rs`. It allocates the
   first frames of the largest free range. If two ranges have the same size,
   it uses the one with the lower frame numbers.
2. Use it in the kernel: set `KernelPlacement` in
   `kernel/src/mem/kernel_allocator.rs`.
3. Write a host test that gives the same sequence of allocations and frees to
   each of the four policies. After each step, compare the number of free
   frames with the length of the longest free range. Explain which policy
   leaves the longest free ranges for your sequence, and find a sequence that
   gives a different result.

`place` returns exactly `frames_requested` frames, or `AllocError` if no free
range is long enough. It must not allocate memory, because the kernel heap
gets its memory from this allocator.

## Tests

Add these tests to the `tests` module of `placement_algorithms.rs`.
`placement_test` (`placement_test.rs`) allocates and frees frames in a random
order, and checks each range.

```rust,ignore
    #[test]
    fn worst_fit_passes_the_placement_test() {
        placement_test::<WorstFit>();
    }

    #[test]
    fn worst_fit_takes_the_largest_range() {
        let mut core_map = [CoreMapEntry::default(); 16];
        fill_coremap_range(&mut core_map, &(3..4));
        fill_coremap_range(&mut core_map, &(9..10));

        // The free ranges are 0..3, 4..9 and 10..16.
        let mut algorithm = WorstFit;
        assert_eq!(algorithm.place(&core_map, 1), Ok(10..11));
        fill_coremap_range(&mut core_map, &(10..11));

        // 4..9 and 11..16 have the same size.
        assert_eq!(algorithm.place(&core_map, 2), Ok(4..6));
        fill_coremap_range(&mut core_map, &(4..6));

        assert_eq!(algorithm.place(&core_map, 6), Err(AllocError));
    }
```

Run them with the filter `placement`. The program test `frame_leak` runs many
processes in 64 MiB of memory with your policy.

The allocator calls `place` with interrupts masked. A policy that reads the
whole core map delays the timer when the memory is large, so the program test
`syscall_preempt` can fail and other boots can time out. For such a policy,
run the program tests with less memory for that test and a longer timeout:

```sh
make smoke-programs SMOKE_TIMEOUT=300 PROGRAM_TEST_QEMU_FLAGS_syscall_preempt='-m 128M'
```

## Extensions

- Avoid the search through the whole core map for each allocation, so that
  `make smoke-programs` passes without these settings.
- Write a policy that places each allocation at a multiple of its size,
  rounded up to a power of two, as a buddy allocator does. It can fail when a
  free range is long enough but not aligned, so `placement_test` doesn't apply
  to it. Compare its fragmentation with that of the other policies.
