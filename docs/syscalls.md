# System Calls

This page gives the calling convention, the list of system calls, the errors,
and the rules for pointers to user memory.

## Calling convention

A program makes a system call with the instruction `syscall` or the
instruction `int 0x80`. Both use the numbers and registers of x86_64 Linux:

| Register | Contents |
| --- | --- |
| `rax` | The system call number (in), the result (out) |
| `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9` | Arguments 1 to 6 |

The kernel keeps every other register, but the `syscall` instruction itself
overwrites `rcx` and `r11`. An argument of type `int` is sign-extended to 64
bits.

### Choosing the instruction

The stubs in `syscalls/src/lib.rs` use `syscall`. `make SYSCALL_INSN=int`
builds the stubs with `int 0x80`.

## Results and errors

The result is zero or more if the call succeeded, and `-errno` if it failed.
The stubs return it unchanged: there is no global `errno`. A number that the
kernel doesn't know gives `-ENOSYS`.

The values of the errors are those of Linux, and are in the `Errno` enum in
`syscalls/src/defs.rs`.

## The calls

The numbers, arguments and structures are those of x86_64 Linux, except for
`spawn` and `frames_in_use`, which only KidneyOS has. The constants (`SYS_*`)
are in `syscalls/src/defs.rs`, and the kernel's table is `syscalls!` in
`kernel/src/user_program/syscall.rs`. Unless a note says otherwise, a call
works as on Linux. An unknown flag gives `EINVAL`.

### Processes and time

| Number | Call | Notes |
| --- | --- | --- |
| 24 | `sched_yield()` | |
| 35 | `nanosleep(duration, remainder)` | Nothing interrupts it, so it never writes `remainder`. |
| 39 | `getpid()` | |
| 57 | `fork()` | Not implemented: gives `ENOSYS`. Use `spawn`. |
| 59 | `execve(filename, argv, envp)` | See [Processes](./process-model.md#starting-a-program-spawn). |
| 60 | `exit(code)` | See [Processes](./process-model.md#ending-exit). |
| 61 | `wait4(pid, status, options, rusage)` | `rusage` gets zeroes. The stub `waitpid` calls it. See [Processes](./process-model.md#reaping-waitpid). |
| 110 | `getppid()` | |
| 228 | `clock_gettime(clock_id, timespec)` | The clocks are `CLOCK_REALTIME`, `CLOCK_MONOTONIC`, `CLOCK_BOOTTIME`, and the `RAW` and `COARSE` clocks, which are not different from the others. |
| 318 | `getrandom(buf, size, flags)` | Never blocks, so the `GRND_*` flags have no effect. Fails with `ENOSYS` if the CPU has no RDRAND. |
| 1000 | `spawn(path, argv, envp)` | Starts a program as a child process and returns its pid. See [Processes](./process-model.md#starting-a-program-spawn). |
| 1001 | `frames_in_use()` | Returns the number of physical frames in use, for leak tests. |

### Files

| Number | Call | Notes |
| --- | --- | --- |
| 0 | `read(fd, buffer, count)` | On the [console](./process-model.md#the-console), waits for a line from the keyboard. |
| 1 | `write(fd, buffer, count)` | |
| 2 | `open(path, flags, mode)` | The flags are `O_RDONLY`, `O_WRONLY`, `O_RDWR`, `O_CREAT`, `O_EXCL`, `O_TRUNC`, `O_APPEND`, `O_DIRECTORY` and `O_CLOEXEC`. `mode` is ignored: there are no file permissions. |
| 3 | `close(fd)` | |
| 5 | `fstat(fd, statbuf)` | The owner and the times are zero. |
| 8 | `lseek(fd, offset, whence)` | |
| 9 | `mmap(addr, length, prot, flags, fd, offset)` | `flags` must include `MAP_PRIVATE`, and can include `MAP_FIXED` and `MAP_ANONYMOUS`. See [`mmap`](#mmap). |
| 11 | `munmap(addr, length)` | `addr` must be page-aligned, and `length` not zero. Succeeds if nothing is mapped in the range. |
| 22 | `pipe(fds)` | |
| 32 | `dup(fd)` | |
| 33 | `dup2(old_fd, new_fd)` | |
| 77 | `ftruncate(fd, size)` | |
| 292 | `dup3(old_fd, new_fd, flags)` | The only flag is `O_CLOEXEC`. |
| 293 | `pipe2(fds, flags)` | The only flag is `O_CLOEXEC`. |

### Directories and file systems

| Number | Call | Notes |
| --- | --- | --- |
| 79 | `getcwd(buf, size)` | Returns the size of the path with its NUL byte. |
| 80 | `chdir(path)` | |
| 82 | `rename(source, dest)` | |
| 83 | `mkdir(path, mode)` | `mode` is ignored. |
| 84 | `rmdir(path)` | |
| 86 | `link(source, dest)` | |
| 87 | `unlink(path)` | |
| 88 | `symlink(source, dest)` | |
| 162 | `sync()` | |
| 165 | `mount(source, target, type, flags, data)` | See [File systems](./file-system.md#file-systems) for the types. `source` is the name of a [block device](./block-devices.md), and is ignored for `tmpfs`. `flags` must be 0. An unknown type or device gives `ENODEV`, and a device with no valid file system of the type gives `EINVAL`. |
| 166 | `umount2(target, flags)` | `flags` must be 0. The stub `umount` calls it. |
| 217 | `getdents64(fd, output, size)` | |

### `mmap`

The kernel places a mapping as Linux does:

- Without `MAP_FIXED`, `addr` is a hint. The kernel uses `addr`, rounded up
  to a page, if that range is free. Otherwise, it uses the highest free range.
  It never maps below `MMAP_MIN_ADDR` (`0x10000`), so `mmap(NULL, ...)`
  doesn't map page 0.
- With `MAP_FIXED`, the mapping starts at `addr` and replaces the mappings
  that were there. `addr` must be page-aligned (else `EINVAL`), at or above
  `MMAP_MIN_ADDR` (else `EPERM`), and the mapping must end in the user half
  (else `ENOMEM`).

With `MAP_ANONYMOUS`, the mapping contains zeroes, and `mmap` ignores `fd`.
Without it, the mapping contains the file `fd` from `offset` on, which must be
a multiple of the page size. Each mapping is private: writes change only the
copy of this process.

`prot` sets what the process can do with the pages:

| `prot` | Access |
| --- | --- |
| `PROT_NONE` | None: an access faults, and a system call that uses the range gives `EFAULT`. |
| `PROT_READ` | Read |
| `PROT_WRITE`, with or without `PROT_READ` | Read and write |
| `PROT_EXEC`, with or without `PROT_READ` | Read and execute |
| `PROT_WRITE` and `PROT_EXEC` | `mmap` gives `EACCES`: a page is never both writable and executable. |

`munmap` removes the mappings in a range, also the pages of the program and
of the stack. The pages leave the TLB before the call returns. A later access
to the range faults, and a system call that uses it gives `EFAULT`.

A process can have at most `MAX_MAP_COUNT` (65530) mappings, as on Linux. At
the limit, and when no memory is left for the kernel, `mmap` gives `ENOMEM`. So
does a `munmap` that splits a mapping.

## Pointers to user memory

The kernel copies from and to user memory only with the functions in
`kernel/src/mem/user.rs`, such as `copy_from_user`, `copy_to_user` and
`read_cstr`. They check the range first:

- A transfer of zero bytes always succeeds, even with a null pointer.
- Any other range must be aligned for its type and must be inside user memory.
  It can't start at a null pointer.
- Each page must allow the access. If a VMA covers a page that is not mapped
  yet, the kernel [maps it](./memory.md#process-memory).

A failed check gives `EFAULT`. If the kernel can't map a page, the call gives
`ENOMEM` (no free memory) or `EIO` (the mapped file can't be read).

Only the thread of a process changes its mappings, and a process has one
thread. So no page goes away between the check and the copy.

A call transfers at most 128 KiB. `read`, `getdents64` and `getrandom` check the
whole buffer, up to that size, before they transfer anything. So a `count`
that is larger than the buffer can give `EFAULT`, where Linux gives a short
result.

The kernel copies the data through a buffer of its own. If it has no memory
for the buffer, the call gives `ENOMEM`. `spawn` and `execve` read the whole
program file into such a buffer.

A path ends with a NUL byte, and has at most 4096 bytes with it. A longer path
gives `ENAMETOOLONG`.

### SMAP and the AC rule

If the CPU has SMAP, a kernel access to a user page is a page fault, unless
the AC flag is set. These rules apply to kernel code:

- Only `read_bytes` and `write_bytes` of `CurrentUserMemory` (`mem/user.rs`)
  may set AC, with the `UserAccess` guard, for one copy.
- AC must be clear at a thread switch, because the switch doesn't save it.

The interrupt and system call entries clear AC. Code that prepares the memory
of a program, such as the ELF loader, writes to a `Frame` before it maps the
frame. It uses the direct map, to which SMAP doesn't apply.

## The kernel entries

- `int 0x80` goes through the IDT to `interrupt_common`
  (`arch/x86_64/idt.rs`), and returns with `iretq`.
- `syscall` goes to `syscall_entry` (`arch/x86_64/syscall_entry.rs`), which
  switches to the kernel stack and builds the same register frame. It returns
  with `sysretq`, or with `iretq` if the frame is not an ordinary user frame
  (`can_sysret`).

Both call `system_call`, which enables interrupts, so a system call can be
preempted and can sleep.

## The C header

C programs include `syscalls/include/kidneyos.h`. The build of the
`kidneyos-syscalls` crate generates it from the Rust definitions: change
`syscalls/src/`, build, and commit the new header. Rust programs use the crate
directly.
