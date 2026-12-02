# Processes

A process is a running program: one thread, an address space, its memory
areas (VMAs), a table of open files and a working directory. This page tells
how processes start, end and are reaped. The code is in
`kernel/src/threading/process.rs` (the process tree) and
`kernel/src/threading/process_functions.rs`.

## The process tree and pid 1

Every process has a pid and a parent. Pid 1 (`INIT_PID`) is the kernel
process: the kernel threads belong to it, and it has no program of its own.

At boot, the kernel starts the init programs as children of pid 1, with pids
2, 3 and so on. They are built into the kernel: `make KIDNEYOS_INIT=a,b`
chooses them (the default is `pipes`; see `kernel/build.rs`).

## Starting a program: `spawn`

There is no `fork`. A process starts a program with `spawn(path, argv,
envp)` (KidneyOS's own call `0x200`, see [System Calls](./syscalls.md)):

- `path` is relative to the caller's working directory. The kernel reads
  the file and loads it as an ELF program into a new address space.
- The child gets a copy of the caller's file descriptor table (the same open
  files, at the same numbers) and the same working directory.
- `spawn` returns the child's pid. It fails with `-ENOENT` if there is no
  such file, `-ENOEXEC` if it is not a program that KidneyOS can load,
  `-ENOMEM` if there is no memory, and `-EAGAIN` if there is no free pid.
- The kernel doesn't pass `argv` and `envp` to the program yet.

`execve(path)` replaces the program of the running process with the one at
`path`. The process keeps its pid, its open files and its working directory.
It returns only on failure.

## Ending: `exit`

A process ends when it calls `exit(code)`, or when the kernel kills it for a
fault in user mode (a page fault outside its memory, a general protection
fault, and so on) with exit code -1. The kernel logs both:
`Process N exited with code C`, after `Process N killed: reason` for a kill.

At exit the process:

1. closes its files (so the reader of a pipe that only it could write to
   gets end of file),
2. gives back its memory,
3. becomes a zombie: only its pid and exit code stay in the process tree,
4. wakes its parent if the parent waits in `waitpid`.

A process ends only from its own thread, and no system call ends another
process (there is no `kill`). See [Kernel Locking](./kernel-locking.md) for
the lock rules of exit.

## Reaping: `waitpid`

`waitpid(pid, status, options)` waits until a child exits, reaps it (its pid
can be used again) and returns its pid:

- `pid` is a child's pid, or `-1` or `0` for any child.
- If `status` is not null, the exit code is stored there as Linux does:
  `(code & 0xff) << 8`.
- It fails with `-ECHILD` if the caller has no such child (also for a child
  that was reaped already, and for a process that isn't its child).
- `options` is ignored.

A child is reaped once. A zombie stays until its parent reaps it or exits.

## Orphans

When a process exits, its children get pid 1 as their parent. Pid 1 reaps
its children as soon as they exit, so orphans, and the init programs, never
stay zombies.

## One thread for each process

Each process has one thread. The kernel relies on this when it copies from
and to user memory (see [System Calls](./syscalls.md)): `check_range` first
makes sure that each page of the range is mapped, and then the copy uses the
pages. No other thread of the process can unmap a page between the check and
the copy, so the copy can't fault.

If user threads are added, this is no longer true. Then the user copies must
handle a page fault during the copy (with a fixup that makes the call give
`-EFAULT`), or hold the address space for the whole check and copy.

## Tests

The `process_model` user program (`make smoke-programs`) checks these rules:
`waitpid` only on children, files closed at exit, `execve` keeps the pid,
and no frames leak over 200 processes. `waitpid` and `execve` have their own
programs too.
