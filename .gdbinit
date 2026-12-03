set disassembly-flavor intel
# For a split source and assembly view, uncomment the next line.
# layout split

# QEMU always sends the registers of an x86-64 CPU, also in 32-bit mode.
set architecture i386:x86-64
symbol-file build/kernel.sym
target remote localhost:1234

# A hardware breakpoint, because GRUB loads the kernel over a software one.
#
# To debug the 32-bit boot stub (kernel/src/arch/x86_64/boot.s), use `hbreak
# _start` and `set architecture i386`. At `long_mode_entry`, change back to
# `set architecture i386:x86-64`.
hbreak kmain
continue
