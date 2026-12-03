# Building

This page explains how to build a KidneyOS ISO and run it.

## Get the source

Clone the repository. If your instructor gave you another URL, use that one.

```sh
git clone https://github.com/lance1416/KidneyOS
cd KidneyOS
```

Run all the commands in this book from the root of the repository.

## Set up a build environment

Choose **one** of these methods, complete its page, and then return here.

| Method | Hosts | Notes |
| --- | --- | --- |
| [Nix](./building/nix.md) | Linux (x86-64 and ARM), or Windows with WSL | Recommended. One command installs every tool. |
| [Docker](./building/docker.md) | Linux, macOS and Windows | QEMU runs on the host, so you install it separately. |
| [From source](./building/from-source.md) | Linux (x86-64 and ARM), [macOS (Apple Silicon)](./building/macos.md), or Windows with WSL | You install each tool yourself. |

## Build

```sh
make
```

This builds the kernel and the user programs, and writes the ISO to
`build/kidneyos.iso`. `make help` lists all the targets and variables.

## Run

```sh
make run-qemu      # in a window
make run-qemu-ng   # in the terminal; press Ctrl-A, then X, to quit
```

Both commands first rebuild the ISO if a source file has changed. If you build
with Docker, run `make` in the container and then `make run-qemu` on the host.

KidneyOS uses `build/disk.img` as its disk. `make reset-disk` restores the
original contents.

## Build options

Pass these variables to `make`, for example
`make run-qemu-ng KIDNEYOS_INIT=bss`.

| Variable | Effect |
| --- | --- |
| `PROFILE=release` | Builds the kernel with optimizations. The default is `dev`. |
| `KIDNEYOS_INIT=<name>,...` | Chooses the user programs that the kernel starts. The default is `pipes`. |
| `KIDNEYOS_TRACE_SYSCALLS=1` | Logs each system call with its arguments and its result. |
| `KIDNEYOS_TEST=<name>` | Builds a [boot-time test](./testing.md#boot-time-tests). |
| `SYSCALL_INSN=syscall` | Builds the user programs with the [`syscall` instruction](./syscalls.md#choosing-the-instruction). The default is `int`. |
| `QEMU_DEBUG=<items>` | Logs QEMU events, for example `int,cpu_reset`. `qemu-system-x86_64 -d help` lists the items. |
| `BOCHS_DISPLAY=<library>` | Chooses the display library of Bochs. |

Settings for your own machine, such as `CROSS_PREFIX` and `GRUB_MKRESCUE`, go
in a file named `local.mk` in the root of the repository. Git ignores it.

## Build this book

`make docs` writes the book to `build/docs`. `make docs-serve` serves it
locally and rebuilds it after each change.
