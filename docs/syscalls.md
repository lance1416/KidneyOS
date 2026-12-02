# System Calls

A user program asks the kernel for a service with a system call. This page
gives the calling convention, the numbers, how errors come back, and the
rules for pointers to user memory.

## Calling convention

A system call is the instruction `int 0x80` (vector `0x80`, the only gate
that user mode may use) or the instruction `syscall`. Both take the same
registers:

| Register | Content |
|----------|---------|
| `rax` | The system call number (in), the result (out) |
| `rdi`, `rsi`, `rdx`, `r10`, `r8`, `r9` | Arguments 1 to 6 |

The argument registers are those of Linux's `syscall` instruction. The
kernel keeps every other register: it saves all of them on entry and
restores all but `rax` on return. With `syscall`, the CPU also overwrites
`rcx` (with the return address) and `r11` (with `rflags`), so a program must
expect both to change. An argument of type `int` is passed sign-extended to
64 bits.

### Choosing the instruction

`int 0x80` is the default, and the simpler one to follow. The stubs in
`syscalls/src/lib.rs` use `syscall` with the `syscall-insn` feature:
`make SYSCALL_INSN=syscall` builds the C stub library and the Rust programs
with it (`make SYSCALL_INSN=syscall smoke-programs` runs the program tests
that way). The assembly programs always use `int 0x80`, and the
`syscall_insn` program always uses `syscall`.

### The two entries in the kernel

- `int 0x80` goes through the IDT: the CPU switches to the kernel stack in
  the TSS and pushes the user frame, and `interrupt_common`
  (`arch/x86_64/idt.rs`) saves the registers and returns with `iretq`.
- `syscall` goes to `syscall_entry` (`arch/x86_64/syscall_entry.rs`). The
  CPU switches neither stacks nor frames: it puts the user `rip` in `rcx`
  and `rflags` in `r11`, and clears the `rflags` bits in the FMASK MSR (IF,
  TF, DF, AC and NT). The stub uses `swapgs` to reach a per-CPU area with
  the kernel stack, builds the same frame as `int 0x80`, and swaps GS back
  before it calls Rust code (the GS rule, see the file's documentation).
- Both call the same `system_call`. A `syscall` returns with `sysretq` when
  the frame is an ordinary user frame (`can_sysret`: the user selectors, a
  canonical `rip` below the top of user memory, IF set, and no RF, TF or
  VM), and with `iretq` otherwise.

The kernel runs the system call with interrupts enabled, so the timer can
preempt it, and the call can sleep (for example `read` on an empty pipe, or
`waitpid`). See [Kernel Locking](./kernel-locking.md).

## Results and errors

The result in `rax` is a value of zero or more if the call succeeded, or
`-errno` if it failed. The `errno` values are those of
Linux (`EFAULT` is 14, `ENOSYS` is 38, and so on); they are the `Errno` enum
in `syscalls/src/defs.rs`. A number that the kernel doesn't know gives
`-ENOSYS`.

The user-mode stubs (`syscalls/src/lib.rs`) return the result as it is: a
C program checks for `< 0` (or for `-EFAULT` and so on), and there is no
global `errno`.

A call returns what it returns on Linux. For example, `dup2(old, new)`
returns `new` (before December 2026 it returned 0).

## Numbers

The numbers are those of i386 Linux, so that tools and tables for Linux
apply. The constants are `SYS_*` in `syscalls/src/defs.rs`, and the kernel's
list is the `syscalls!` table in `kernel/src/user_program/syscall.rs`.

KidneyOS has two calls of its own. Their numbers are above i386 Linux's:

| Number | Call | What it does |
|--------|------|--------------|
| `0x200` | `spawn(path, argv, envp)` | Starts the program at `path` as a new child process, and returns its pid. There is no `fork`; see [Processes](./process-model.md). The kernel doesn't read `argv` and `envp` yet. |
| `0x201` | `frames_in_use()` | Returns the number of physical frames that the kernel uses, and logs it. For the leak tests. |

`fork` and `nanosleep` have numbers but are not implemented: they give
`-ENOSYS`.

## Pointers to user memory

The kernel never uses a user pointer directly. It copies from and to user
memory with the functions in `kernel/src/mem/user.rs` (`copy_from_user`,
`copy_to_user` and `read_cstr`), which check the range first:

- A transfer of zero bytes always succeeds, even with a null pointer.
- Otherwise the range must not be null, must be aligned for its type, must
  not wrap around, and must end at or below the top of user memory.
- Each page of the range must be mapped for user mode (and writable, for a
  write). A page that a memory area (VMA) of the process covers but that is
  not mapped yet (a page of a memory-mapped file, of the stack or of the
  heap that the program hasn't touched) is mapped first, as a page fault in
  user mode would do.

If a check fails, the call fails with `-EFAULT`. If the kernel can't map a
page, the call fails with `-ENOMEM` (no free memory) or `-EIO` (the mapped
file can't be read).

Some calls check the whole user buffer before they do anything that can't
be undone. For example, `read` checks that the whole buffer is writable
before it takes data from a pipe, so a short buffer gives `-EFAULT` and no
data is lost. A transfer is at most 128 KiB per call (`read`, `write` and
`getrandom` return less).

A string argument (a path) ends with a NUL byte. A path that is too long
gives `-ENAMETOOLONG`.

### SMAP and the AC rule

If the CPU has SMAP, the kernel turns it on at boot. Then a kernel access to
a user page is a page fault (and a kernel panic), unless the AC flag is set.
The AC rule:

- Only the two raw copies in `kernel/src/mem/user.rs` (`read_bytes` and
  `write_bytes` of `CurrentAddressSpace`) set AC, with the `UserAccess`
  guard: `stac` before the copy, and `clac` when the guard is dropped,
  right after it. `read_cstr` goes through `read_bytes`.
- Interrupts and exceptions clear AC at entry (`interrupt_common`), and
  `iretq` restores the interrupted code's AC. The `syscall` entry clears it
  with FMASK.
- A thread switch doesn't save RFLAGS, so AC must be clear there; a debug
  assertion checks this.

The other places where the kernel writes the memory of a user program
don't use user addresses, so SMAP doesn't apply to them:

- The ELF loader (`ThreadControlBlock::load_segment`) fills each segment
  page through the direct map of its frame.
- A page faulted in from a VMA (`fault_in_user_page`) is zeroed, or read
  from its file, in a new frame through the direct map, before it is mapped.
- The user stack is a VMA, so it is faulted in the same way. The kernel
  doesn't put `argv` or `envp` on it (`spawn` and `execve` only load the
  program, as above).
- The kernel tests use kernel addresses only, except `KIDNEYOS_TEST=smep`
  and `KIDNEYOS_TEST=smap`, which write their user page through the direct
  map and then touch it from the kernel on purpose.

## The C header

C programs include `kidneyos.h` (`syscalls/include/kidneyos.h`). The build of
the `kidneyos-syscalls` crate generates it with cbindgen from the Rust
definitions, so don't edit it by hand: change `syscalls/src/` and build.
The header is committed, and the full gate checks that a build doesn't
change it (`git diff --exit-code`). C programs link against the same crate's
stubs (`syscalls.mk`).

Rust programs use the `kidneyos-syscalls` crate directly.
