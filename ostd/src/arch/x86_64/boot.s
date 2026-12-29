# x86_64 boot stub: the kernel's entry point (`_start`), in AT&T syntax.
#
# GRUB jumps to `_start` in 32-bit protected mode with paging off (see "Machine
# state" in the multiboot2 specification). The stub checks that the CPU supports
# long mode and NX, enables long mode, and calls `kmain` in the higher half:
#
#     extern "C" fn kmain(magic: u32, multiboot2_info_phys: usize) -> !
#
# Up to the jump to the higher half, the code runs at its physical address, so
# it is in the `.boot.*` sections, which build-support/x86_64.ld links below
# 4GiB. The temporary page tables map physical 0..1GiB three times, with 2MiB
# pages:
#
#   - at 0, for this stub and its GDT;
#   - at PHYS_MAP_OFFSET (0xFFFF800000000000), the direct map;
#   - at KERNEL_BASE (0xFFFFFFFF80000000), where the kernel is linked.
#
# paging.rs and gdt.rs replace these page tables and this GDT.

.set MULTIBOOT2_HEADER_MAGIC, 0xE85250D6
.set MULTIBOOT2_ARCH_I386, 0
# The magic that the bootloader leaves in eax (shared::multiboot2::EXPECTED_MAGIC).
.set MULTIBOOT2_BOOTLOADER_MAGIC, 0x36D76289

# The size of kmain's stack.
.set KERNEL_STACK_SIZE, 0x10000

.set PAGE_SIZE, 0x1000
.set HUGE_PAGE_SIZE, 0x200000
# Page table entry flags.
.set PTE_PRESENT, 1 << 0
.set PTE_WRITABLE, 1 << 1
.set PTE_HUGE, 1 << 7

.set CR0_WP, 1 << 16
.set CR0_PG, 1 << 31
.set CR4_PAE, 1 << 5
.set MSR_EFER, 0xC0000080
.set EFER_LME, 1 << 8
.set EFER_NXE, 1 << 11
.set CPUID_EXT_LM, 1 << 29
.set CPUID_EXT_NX, 1 << 20
.set EFLAGS_ID, 1 << 21

# Selectors in boot_gdt.
.set BOOT_CODE_SELECTOR, 0x08
.set BOOT_DATA_SELECTOR, 0x10

.set COM1, 0x3F8
.set VGA_TEXT, 0xB8000

# ---------------------------------------------------------------------------
# Multiboot2 header. The specification requires it in the first 32KiB of the
# image; x86_64.ld puts it there.

.section .multiboot2_header, "a"
.balign 8
multiboot2_header:
    .long MULTIBOOT2_HEADER_MAGIC
    .long MULTIBOOT2_ARCH_I386
    .long multiboot2_header_end - multiboot2_header
    .long 0x100000000 - (MULTIBOOT2_HEADER_MAGIC + MULTIBOOT2_ARCH_I386 + (multiboot2_header_end - multiboot2_header))
    # End tag.
    .balign 8
    .short 0
    .short 0
    .long 8
multiboot2_header_end:

# ---------------------------------------------------------------------------
# 32-bit entry.

.section .boot.text, "ax"
.code32
.global _start
_start:
    cli
    cld
    mov $boot_stack32_top, %esp
    # cpuid clobbers eax, ebx, ecx and edx, so keep the magic in ebp and the
    # boot information pointer in esi.
    mov %eax, %ebp
    mov %ebx, %esi

    mov $msg_no_multiboot2, %ebx
    cmp $MULTIBOOT2_BOOTLOADER_MAGIC, %ebp
    jne boot_error

    # The cpuid instruction is available iff the ID flag can be changed.
    mov $msg_no_long_mode, %ebx
    pushfl
    pop %eax
    mov %eax, %ecx
    xor $EFLAGS_ID, %eax
    push %eax
    popfl
    pushfl
    pop %eax
    push %ecx
    popfl
    cmp %eax, %ecx
    je boot_error

    # The extended function 0x80000001 reports long mode and NX. cpuid
    # overwrites ebx, so load the message after it.
    mov $0x80000000, %eax
    cpuid
    mov $msg_no_long_mode, %ebx
    cmp $0x80000001, %eax
    jb boot_error
    mov $0x80000001, %eax
    cpuid
    mov $msg_no_long_mode, %ebx
    test $CPUID_EXT_LM, %edx
    jz boot_error
    mov $msg_no_nx, %ebx
    test $CPUID_EXT_NX, %edx
    jz boot_error

    # Clear the page tables.
    mov $boot_page_tables, %edi
    xor %eax, %eax
    mov $((boot_page_tables_end - boot_page_tables) / 4), %ecx
    rep stosl

    # PML4[0] (0..512GiB) and PML4[256] (PHYS_MAP_OFFSET..+512GiB) ->
    # boot_pdpt_low, PML4[511] (-512GiB..0) -> boot_pdpt_high.
    mov $(boot_pdpt_low + PTE_PRESENT + PTE_WRITABLE), %eax
    mov %eax, boot_pml4
    mov %eax, boot_pml4 + 256 * 8
    mov $(boot_pdpt_high + PTE_PRESENT + PTE_WRITABLE), %eax
    mov %eax, boot_pml4 + 511 * 8
    # PDPT_low[0] (0..1GiB, and PHYS_MAP_OFFSET..+1GiB) and PDPT_high[510]
    # (-2GiB..-1GiB) -> boot_pd.
    mov $(boot_pd + PTE_PRESENT + PTE_WRITABLE), %eax
    mov %eax, boot_pdpt_low
    mov %eax, boot_pdpt_high + 510 * 8
    # boot_pd maps physical 0..1GiB with 512 2MiB pages.
    mov $boot_pd, %edi
    mov $(PTE_PRESENT + PTE_WRITABLE + PTE_HUGE), %eax
    mov $512, %ecx
1:
    mov %eax, (%edi)
    add $HUGE_PAGE_SIZE, %eax
    add $8, %edi
    loop 1b

    mov $boot_pml4, %eax
    mov %eax, %cr3
    mov %cr4, %eax
    or $CR4_PAE, %eax
    mov %eax, %cr4
    mov $MSR_EFER, %ecx
    rdmsr
    or $(EFER_LME | EFER_NXE), %eax
    wrmsr
    # Enabling paging with EFER.LME set activates long mode (in compatibility
    # mode until a 64-bit code segment is loaded).
    mov %cr0, %eax
    or $(CR0_PG | CR0_WP), %eax
    mov %eax, %cr0

    lgdt boot_gdt_pointer
    ljmp $BOOT_CODE_SELECTOR, $long_mode_entry

# Prints the NUL-terminated message at ebx on the VGA text screen and COM1, and
# halts.
boot_error:
    mov $msg_boot_error, %esi
    mov $VGA_TEXT, %edi
    call boot_print
    mov %ebx, %esi
    call boot_print
2:
    cli
    hlt
    jmp 2b

# Prints the NUL-terminated message at esi, with VGA cells from edi on.
boot_print:
    lodsb
    test %al, %al
    jz 4f
    mov %al, %cl
    mov $0x4F, %ah # white on red
    stosw
    mov $(COM1 + 5), %dx # line status register
3:
    in %dx, %al
    test $0x20, %al # transmitter holding register empty
    jz 3b
    mov $COM1, %dx
    mov %cl, %al
    out %al, %dx
    jmp boot_print
4:
    ret

# ---------------------------------------------------------------------------
# 64-bit code, still running at its physical address.

.code64
long_mode_entry:
    mov $BOOT_DATA_SELECTOR, %ax
    mov %ax, %ds
    mov %ax, %es
    mov %ax, %ss
    xor %eax, %eax
    mov %ax, %fs
    mov %ax, %gs
    movabs $higher_half_entry, %rax
    jmp *%rax

# ---------------------------------------------------------------------------
# Read-only data for the code before the jump to the higher half.

.section .boot.rodata, "a"
.balign 8
# Flat 64-bit kernel code and data segments.
boot_gdt:
    .quad 0
    .quad 0x00AF9A000000FFFF # 0x08: code, DPL 0, long mode
    .quad 0x00CF92000000FFFF # 0x10: data, DPL 0
boot_gdt_end:

boot_gdt_pointer:
    .short boot_gdt_end - boot_gdt - 1
    # lgdt in 32-bit mode only reads the low 4 bytes.
    .quad boot_gdt

msg_boot_error:
    .asciz "KidneyOS x86_64 boot error: "
msg_no_multiboot2:
    .asciz "not loaded by a multiboot2 bootloader"
msg_no_long_mode:
    .asciz "this CPU doesn't support long mode (64-bit)"
msg_no_nx:
    .asciz "this CPU doesn't support the NX bit"

# ---------------------------------------------------------------------------
# Memory for the code before the jump to the higher half. It is part of the
# image, so the bootloader doesn't put its boot information there.

.section .boot.bss, "aw", @nobits
.balign PAGE_SIZE
boot_page_tables:
boot_pml4:
    .skip PAGE_SIZE
boot_pdpt_low:
    .skip PAGE_SIZE
boot_pdpt_high:
    .skip PAGE_SIZE
boot_pd:
    .skip PAGE_SIZE
boot_page_tables_end:

.balign 16
    .skip 4096
boot_stack32_top:

# ---------------------------------------------------------------------------
# 64-bit code in the higher half.

.section .text.boot, "ax"
higher_half_entry:
    mov $kernel_stack_top, %rsp
    # The upper halves of the registers are undefined after the switch to
    # long mode; 32-bit moves zero them.
    mov %ebp, %edi # magic
    mov %esi, %esi # multiboot2 information (physical address)
    xor %ebp, %ebp # end of the frame pointer chain
    call kmain
5:
    cli
    hlt
    jmp 5b

.section .bss.kernel_stack, "aw", @nobits
.balign PAGE_SIZE
# The kernel's page tables don't map the guard page (paging.rs).
.global kernel_stack_guard
kernel_stack_guard:
    .skip PAGE_SIZE
# The TSS also uses this stack for interrupts from user mode (rsp0), until
# there are threads.
.global kernel_stack_top
kernel_stack_bottom:
    .skip KERNEL_STACK_SIZE
kernel_stack_top:
