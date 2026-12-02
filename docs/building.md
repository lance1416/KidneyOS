# Building

In this section, we'll walk you through building a KidneyOS ISO from source on your computer.

## Creating a Build Environment

First, we need to prepare an environment with the necessary dependencies. There are multiple approaches you can take. (Your instructor may have provided guidance on which of these options to choose.) **After choosing _one_ of these methods and completing the steps, return to this page and proceed to the next section.**

- You can use a Nix devshell. This is the recommended approach. This method can only be used directly on `x86_64-linux` and `aarch64-linux` hosts (but you can still use it indirectly on other host systems via [WSL](https://learn.microsoft.com/en-us/windows/wsl) or a virtual machine). Once you've installed the [Nix package manager](https://nixos.org), we'll use it to create the build environment with a single command. Click [here](./building/nix.md) for instructions.
- You can run the build tools inside a Docker container. This method is likely the simplest if you're familiar with Docker, but it comes with some overhead on MacOS and Windows, and can be somewhat awkward as graphical development tools can't be run inside Docker, so you'll have to install them manually on your host system. Click [here](./building/docker.md) for instructions.
- You can install all the dependencies manually by using your package manager and building things from source when necessary. This method is not recommended as it is the most difficult and may result in build failures if you install different versions of tools than those used by KidneyOS maintainers. Click [here](./building/from-source.md) for instructions.

## Building KidneyOS

Once you have a build environment ready, simply run:

```sh
make
```

...from within your build environment, at the root of the KidneyOS repository. This will compile the various pieces of KidneyOS, and produce an ISO at `build/kidneyos.iso`.

## Running KidneyOS

To run the ISO you've just built, run:

```sh
make run-qemu
```

There are two things to note here:

1. If you're building KidneyOS with Docker, this command should be run on the host system, not in the container build environment.
2. If you're building KidneyOS with any of the other methods, you don't have to run `make` first after modifying the source code. `make run-qemu` will also automatically rebuild the ISO if any of the KidneyOS source files have changed.

## Testing

[Testing](./testing.md) describes every kind of test, the full set that each branch must pass, and how to add a test. In short:

`make test` runs the unit tests, as x86-64 Linux programs (so only on x86-64 Linux, natively, or with QEMU's user-mode emulation in the Nix devshell on `aarch64-linux`).

`make smoke-test` boots KidneyOS in QEMU and checks that it reads the disk, mounts the root file system, preempts threads, runs its init program (pipes) successfully, and gets to the shell prompt. `make smoke-programs` boots once for each of the other test programs, and checks their exit codes. `make ktest` boots a kernel that runs the kernel tests (tests of code that needs the hardware) and ends QEMU with their result. To boot with other programs, set `KIDNEYOS_INIT` to their names, separated by commas: for example, `make run-qemu-ng KIDNEYOS_INIT=bss`.

`make KIDNEYOS_TEST=pagefault smoke-test` builds a kernel that also makes a page fault on purpose, and checks that the page fault handler reports it (with the faulting address) and recovers.

`make KIDNEYOS_TEST=smep smoke-test` checks SMEP: the kernel turns it on at boot if the CPU has it, and then the kernel must not be able to run code from a user page. The test calls a `ret` in a user page, and passes only if that is a page fault (an instruction fetch) that panics.

`make KIDNEYOS_TEST=smap smoke-test` checks SMAP the same way: with it on, the kernel can read and write user pages only in the user copies (`kernel/src/mem/user.rs`). The test reads a user page directly, and passes only if that is a page fault (a protection violation) that panics. QEMU runs with `-cpu Haswell,+rdrand,+smap`, since Haswell has SMEP but not SMAP.

Three more tests boot with user programs that misbehave, and check that only they suffer: a program started after them must still run, and a kernel panic fails the test. `make KIDNEYOS_TEST=usergp smoke-test` raises general protection faults from user mode (`cli`, `hlt`, `int3` and a non-canonical address), `make KIDNEYOS_TEST=protfault smoke-test` makes protection faults on present pages (executing the stack and writing to a read-only mapping), and `make KIDNEYOS_TEST=badsyscall smoke-test` makes system calls with bad arguments and checks their results.

One difference from Linux remains: `read`, `getdents` and `getrandom` check the whole buffer (up to 128 KiB) before they transfer anything, so a large count into a short buffer gives `EFAULT` instead of a short result. Pages of a mapping that are not faulted in yet also give `EFAULT` in system calls. Both change when the kernel faults in user pages during copies.

`make PROFILE=release smoke-test` boots a kernel built with optimizations. The compiler relies on the kernel not having undefined behaviour (such as two `&mut` references to the same thing) much more when it optimizes, so this catches mistakes that a debug build still runs through.

To see each system call that user programs make, with its arguments and its result, build with `KIDNEYOS_TRACE_SYSCALLS=1`: for example, `make run-qemu-ng KIDNEYOS_TRACE_SYSCALLS=1`. The default build doesn't trace.
