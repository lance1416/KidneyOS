# From Bootloader to `main`

This page follows the boot of KidneyOS, from the bootloader to the kernel
shell.

## GRUB

KidneyOS boots from the BIOS with GRUB 2. GRUB reads `build-support/grub.cfg`
from the ISO, loads the kernel into memory, and jumps to its entry point.

The kernel is a 64-bit ELF file with a
[Multiboot2](https://www.gnu.org/software/grub/manual/multiboot2/multiboot.html)
header. GRUB starts it in the
[machine state](https://www.gnu.org/software/grub/manual/multiboot2/multiboot.html#Machine-state)
that Multiboot2 specifies:

- The CPU is in 32-bit protected mode, with paging off.
- `eax` holds the magic value `0x36D76289`.
- `ebx` holds the physical address of the boot information, which includes the
  map of physical memory.

The linker script, `build-support/x86_64.ld`, links the Multiboot2 header and
the boot stub (the `.boot.*` sections) at their physical addresses, from 1
MiB, because they run with paging off. It links the rest of the kernel at
`KERNEL_BASE` plus its physical address (see the
[memory map](./architecture.md#memory-map)).

## The boot stub

The entry point, `_start`, is in `ostd/src/arch/x86_64/boot.s`. It:

1. checks the magic value, and that the CPU supports long mode and the NX bit.
   If not, it prints an error and halts.
2. builds temporary page tables, which map the first 1 GiB of physical memory
   at address 0, at `PHYS_MAP_OFFSET` and at `KERNEL_BASE`.
3. enables PAE, long mode, NX and paging.
4. loads a temporary GDT and jumps to 64-bit code.
5. jumps to the higher half, switches to the kernel's stack, and calls `kmain`
   with the magic value and the address of the boot information.

## `kmain`

`kmain` (`ostd/src/arch/x86_64/kmain.rs`) is the first Rust function. It
sets up, in this order:

1. the console (the serial port and the screen)
2. the GDT, the TSS, the IDT and the `syscall` entry, and machine-check
   exceptions
3. SSE, for the user programs
4. the frames for page tables, from the Multiboot2 memory map without the
   kernel image and the boot information
5. the kernel's page tables, which replace the temporary ones
6. SMEP, SMAP and UMIP, if the CPU has them, and global pages
7. the [kernel heap](./memory.md#the-kernel-heap), which gets all free physical
   memory
8. the interrupt controller (PIC) and the timer (PIT)

Then it calls `Kernel::main` (`kernel/src/entry.rs`), which calls
`start_kernel`.

## `start_kernel`

`start_kernel` (`kernel/src/main.rs`):

1. makes the thread and process state, and mounts a TempFS as the root file
   system
2. makes the kernel process (pid 1) and its threads, one of which starts the
   IDE driver
3. turns the boot code into a thread
4. starts the init programs (see [Processes](./process-model.md))
5. enables interrupts
6. runs the kernel shell, rush, which shows the `kidney:/$` prompt
