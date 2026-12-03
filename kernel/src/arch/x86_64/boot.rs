//! The multiboot2 header and the entry point `_start` (see `boot.s`).

core::arch::global_asm!(include_str!("boot.s"), options(att_syntax));
