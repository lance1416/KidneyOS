/*
 * Linker script for the kernel.
 *
 * GRUB starts the kernel in 32-bit protected mode with paging off, so the boot
 * stub (the .boot.* sections) is linked at its physical address. The rest is
 * linked at KERNEL_BASE + physical address, in the top 2 GiB of the address
 * space, as the kernel code model requires.
 */
ENTRY(_start)
OUTPUT_FORMAT(elf64-x86-64)

/* The physical address that the image is loaded at. */
KERNEL_PHYS = 0x100000;
/* Must match KERNEL_BASE in shared/src/mem/mod.rs. */
KERNEL_BASE = 0xFFFFFFFF80000000;

SECTIONS {
    . = KERNEL_PHYS;

    . += SIZEOF_HEADERS;

    .multiboot2_header : {
        KEEP(*(.multiboot2_header))
    }

    ASSERT(. < KERNEL_PHYS + 32768, "multiboot2 header must be within the first 32768 bytes.")

    .boot.text ALIGN(4K) : {
        boot_start = .;
        *(.boot.text)
    }

    .boot.rodata : {
        *(.boot.rodata)
    }

    /* In a loaded segment, so that the bootloader zeroes it and keeps its own
       data out of it. */
    .boot.bss ALIGN(4K) : {
        *(.boot.bss)
        . = ALIGN(4K);
    }

    boot_end = .;
}

SECTIONS {
    . += KERNEL_BASE;

    .text ALIGN(4K) : AT(ADDR(.text) - KERNEL_BASE) {
        kernel_start = .;
        *(.text .text.*)
    }

    .rodata ALIGN(4K) : AT(ADDR(.rodata) - KERNEL_BASE) {
        kernel_rodata_start = .;
        *(.rodata .rodata.*)
        /* Constants with addresses, and the GOT of the prebuilt `core`, which
           is position independent. The linker fills in both. */
        *(.data.rel.ro .data.rel.ro.*)
        *(.got .got.*)
    }

    .data ALIGN(4K) : AT(ADDR(.data) - KERNEL_BASE) {
        kernel_data_start = .;
        *(.data .data.*)
        /* The kernel tests: an array of `KTest` (kernel/src/ktest). */
        . = ALIGN(8);
        ktests_start = .;
        KEEP(*(.ktests))
        ktests_end = .;
    }

    .bss ALIGN(4K) : AT(ADDR(.bss) - KERNEL_BASE) {
        *(.bss .bss.*)
        *(COMMON)
        . = ALIGN(4K);
    }

    kernel_end = .;

    /DISCARD/ : {
        *(.comment*)
        *(.eh_frame*)
        *(.gcc_except_table*)
        *(.note*)
        *(.rela.eh_frame*)
    }
}

/* Physical addresses. The kernel maps its sections with different permissions
   by these bounds: .text (executable), .rodata (read-only), then the rest
   (writable). The sections must stay in this order. */
image_start_phys = KERNEL_PHYS;
kernel_start_phys = kernel_start - KERNEL_BASE;
kernel_rodata_start_phys = kernel_rodata_start - KERNEL_BASE;
kernel_data_start_phys = kernel_data_start - KERNEL_BASE;
kernel_end_phys = kernel_end - KERNEL_BASE;

ASSERT(boot_end <= kernel_start_phys, "the boot stub overlaps the kernel image")
ASSERT(kernel_end_phys <= 0x40000000, "the kernel image must fit in the 1GiB mapped by the boot stub")
