# Processes

A process is a running program: one thread, an
[address space](./memory.md#process-memory) with its memory areas (VMAs), a
table of open files and a working directory. This page explains how
processes start, end and are reaped. The code is in
`kernel/src/threading/process.rs` (the process tree) and
`kernel/src/threading/process_functions.rs`.

## The process tree and pid 1

Every process has a pid and a parent. Pid 1 (`INIT_PID`) is the kernel
process: the kernel threads belong to it, and it has no program of its own.

At boot, the kernel starts the init programs as children of pid 1, with pids
2, 3 and so on. They are built into the kernel, and the
[build option `KIDNEYOS_INIT`](./building.md#build-options) chooses them.
Each one gets its name as `argv[0]`, and an empty environment. Their standard
input, output and error are the [console](#the-console).

The kernel shell starts when no user process is left.

## Starting a program: `spawn`

There is no `fork`. A process starts a program with `spawn(path, argv, envp)`:

- `path` is relative to the caller's working directory. The kernel reads the
  file and loads it as an ELF program into a new address space.
- The child gets a copy of the caller's file descriptor table (the same open
  files, at the same numbers, without those that have `O_CLOEXEC`) and the
  same working directory.
- `spawn` returns the child's pid. It fails with `-ENOENT` if there is no such
  file, `-ENOEXEC` if it is not a program that KidneyOS can load, `-ENOMEM` if
  there is no memory for the program or the child's kernel stack, and
  `-EAGAIN` if there is no free pid or tid.
- The child gets a copy of the strings in `argv` and `envp` (see
  [Arguments and environment](#arguments-and-environment)).

`execve(path, argv, envp)` replaces the program of the running process with
the one at `path`. The process keeps its pid, its working directory, and its
open files without those that have `O_CLOEXEC`. Its floating-point registers
get their initial values. `execve` loads the new program into a new address
space, and replaces the old one only when the load succeeds. So it returns, on
failure, to the old program with its memory unchanged.

The ELF loader (`user_program/loader.rs`) runs static x86-64 programs:

- An executable (`ET_EXEC`) is loaded at the addresses that it is linked at.
- A static position-independent executable (`ET_DYN`) is loaded at `PIE_BASE`.
  The kernel doesn't relocate it: its entry point must do that, as `static-pie`
  start files do.
- A program that asks for an interpreter (`PT_INTERP`), such as a dynamically
  linked one, gives `-ENOEXEC`. So does a segment below `MMAP_MIN_ADDR`
  (`0x10000`).

## Arguments and environment

`argv` and `envp` are arrays of pointers to strings, and each array ends with a
null pointer. A null array is an empty one. The strings with their NUL bytes,
and 8 bytes for each pointer, can take 128 KiB. More gives `-E2BIG`, and a bad
pointer gives `-EFAULT`.

The kernel copies them to the top of the new stack (`user_program/args.rs`),
as the System V ABI defines it. From the initial stack pointer up:

| Contents | Size |
| --- | --- |
| `argc` | 8 bytes |
| `argv[0]` to `argv[argc - 1]`, and a null pointer | 8 bytes each |
| The pointers of `envp`, and a null pointer | 8 bytes each |
| The auxiliary vector (see below), which ends with `AT_NULL` | 16 bytes for each entry |
| Padding, the random bytes, and the strings | |

The auxiliary vector is a list of pairs of a type and a value. The types are in
`syscalls/src/defs.rs`, with the numbers of Linux:

| Type | Value |
| --- | --- |
| `AT_PHDR`, `AT_PHENT`, `AT_PHNUM` | The address, the entry size and the number of the program headers |
| `AT_PAGESZ` | The page size, 4096 |
| `AT_ENTRY` | The entry point |
| `AT_UID`, `AT_EUID`, `AT_GID`, `AT_EGID`, `AT_SECURE` | 0: there are no users |
| `AT_RANDOM` | The address of 16 random bytes. On a CPU without RDRAND, they come from the time stamp counter and aren't secure. |
| `AT_EXECFN` | The address of the path that started the program |

The initial stack pointer is a multiple of 16. The entry point passes the
arguments to the program's main function:

- C programs define `int main(int argc, char **argv, char **envp)`. The entry
  point is in `programs/crt0.S`, and exits with the result of `main`.
- Rust programs use `kidneyos_syscalls::entry_point!(main)`, where `main` has
  the same parameters and never returns.

## The console

A write to the console goes to the screen and the serial port. A read takes
the input of the PS/2 keyboard, one line at a time
(`drivers/input/terminal.rs`):

- The read blocks until the user presses Enter. It returns at most one line,
  with its newline. If the buffer is too small, the next read returns the rest.
- The terminal shows the characters, and Backspace removes the last one. A tab
  goes to the next multiple of 8 columns.
- Ctrl-D at the start of a line is the end of the file: the read returns 0.
- If more than one process reads, each line goes to one of them.

In QEMU, type in its window. The keyboard doesn't work without a display
(`make run-qemu-ng`), because the serial port has no input.

## Ending: `exit`

A process ends when it calls `exit(code)`, or when the kernel kills it for a
fault in user mode (a page fault outside its memory, a general protection
fault, and so on). The kernel logs `Process N exited with code C`, or
`Process N killed: reason`.

At exit the process:

1. closes its files (so the reader of a pipe that only it could write to gets
   end of file),
2. unmaps all of its address space, which frees its frames,
3. becomes a zombie: only its pid and exit status stay in the process tree,
4. wakes its parent if the parent waits in `waitpid`.

A process ends only from its own thread, and no system call ends another
process (there is no `kill`). See [Kernel Locking](./kernel-locking.md) for
the lock rules of exit.

## Reaping: `waitpid`

`waitpid(pid, status, options)` waits until a child exits, reaps it (its pid
can be used again) and returns its pid:

- `pid` is a child's pid, or `-1` or `0` for any child.
- If `status` is not null, the kernel stores the status there as Linux does:
  `(code & 0xff) << 8` after `exit`, or the number of a signal if the kernel
  killed the process. KidneyOS has no signals: the number only tells the
  parent the reason, for example 11 (`SIGSEGV`) for a bad memory access.
- It fails with `-ECHILD` if the caller has no such child (also for a child
  that was reaped already, and for a process that isn't its child).
- With `WNOHANG` in `options`, it doesn't wait: it returns 0 if no child has
  exited. `WUNTRACED` and `WCONTINUED` have no effect, and other options give
  `-EINVAL`.

A child is reaped once. A zombie stays until its parent reaps it or exits.

## Orphans

When a process exits, its children get pid 1 as their parent. Pid 1 reaps its
children as soon as they exit, so orphans, and the init programs, never stay
zombies.

## One thread for each process

Each process has one thread. The user copies rely on this: they check that
each page of a range is mapped, and then copy. A second thread could unmap a
page between the check and the copy, so support for user threads needs a
change to the user copies (`kernel/src/mem/user.rs`).

## Tests

The `process_model`, `waitpid`, `execve`, `args` and `keyboard`
[program tests](./testing.md#program-tests) check the rules on this page.
