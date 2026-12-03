# Useful Tools

This page describes tools for debugging and measuring KidneyOS.

## GDB

Start KidneyOS in QEMU, paused until GDB attaches:

```sh
make run-qemu-gdb
```

Then start GDB in a second terminal, from the root of the repository:

```sh
rust-gdb
```

`rust-gdb` is GDB with pretty printers for Rust types. Plain `gdb` works too.

The `.gdbinit` file in the repository attaches to QEMU and continues to
`kmain`. GDB reads the file only if your own `~/.config/gdb/gdbinit` allows
it:

```gdbinit
set auto-load safe-path /path/to/KidneyOS
```

To stop before `kmain`, use hardware breakpoints (`hbreak`), because GRUB
loads the kernel after GDB attaches. The `.gdbinit` file explains how to step
through the 32-bit boot stub.

## Bochs

[Bochs](https://bochs.sourceforge.io) is an x86 emulator with a graphical
debugger. It shows the CPU mode, the descriptor tables and the page tables,
and it dumps memory by physical or linear address.

```sh
make run-bochs
```

Bochs must support x86-64 (`./configure --enable-x86-64`). The `bochs_break!`
macro (`shared/src/macros.rs`) stops the emulator at that point in the code.

## Code coverage

```sh
make test report-coverage
```

This runs the host tests and writes an HTML report to
`build/coverage/index.html`.
