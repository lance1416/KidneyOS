# Testing

This page describes the kinds of tests, the checks that each branch must pass,
and how to add a test. Each test checks behaviour through a result that the
test itself sets (an assertion, an exit code or an explicit marker), not
through the kernel's debug output.

| Kind | Runs | Use it for | Run with |
| --- | --- | --- | --- |
| Host test | as a Linux program, on the host | pure logic: parsers, data structures, policies | `make test` |
| Kernel test (ktest) | in a kernel thread, in QEMU | code that needs the hardware: context switches, paging, interrupts, drivers | `make ktest` |
| Boot-time test | a whole boot, in QEMU | behaviour that needs a special boot: other init programs, an extra disk, something before the threads start | `make KIDNEYOS_TEST=<name> smoke-test` |
| Program test | a user program as init, in QEMU | system calls and processes, as user programs see them | `make smoke-programs` |

Prefer the first kind that can check what you want: a host test is the fastest
and the easiest to debug, and a ktest needs one boot for all of them.

## The full gate

Every commit must pass `make check-fmt clippy test iso`. The tip of every
branch must pass the full gate, which CI also runs
(`.github/workflows/ci.yaml`):

```sh
make check
git diff --exit-code   # the build changed no committed file
make docs
make smoke-test smoke-programs
make KIDNEYOS_TEST=<name> smoke-test      # for each boot-time test below
make PROFILE=release KIDNEYOS_TEST=smep smoke-test
make PROFILE=release KIDNEYOS_TEST=smap smoke-test
make SYSCALL_INSN=int smoke-programs      # the programs with `int 0x80`
make ktest
make PROFILE=release smoke-test
make PROFILE=release ktest
```

`make smoke-test` boots the default kernel. It checks that the kernel reads
the disk, mounts the root file system, preempts threads, runs its init program
and shows the shell prompt. The release builds matter because the optimizer
relies on the kernel having no undefined behaviour.

The build generates some committed files, for example the C header of the
system calls (`syscalls/include/kidneyos.h`). `git diff --exit-code` fails if
one of them is out of date: commit the new version.

QEMU without hardware acceleration is slow. If a smoke test times out on a
busy machine, run it again before you treat it as a failure, or set a longer
`SMOKE_TIMEOUT` (in seconds; the default is 120). The serial output of each
boot is in `build/smoke-test.log` (or `build/smoke-<program test>.log`).

## Host tests

Host tests are ordinary Rust `#[test]` functions, in a
`#[cfg(test)] mod tests` next to the code. `make test` runs them for every
crate of the root workspace (except the system call stubs) as x86-64 Linux
programs. They need an x86-64 Linux host, or the Nix devshell on
`aarch64-linux`, which runs them with QEMU's user-mode emulation.
`make report-coverage` writes a
[coverage report](./useful-tools.md#code-coverage).

To make code testable on the host, keep the logic apart from the hardware
access: for example, the timer's `SleepQueue` decides which threads wake, and
only the timer interrupt handler that uses it touches the hardware. Modules
that only make sense on the hardware are built with
`#[cfg(target_os = "none")]`, so host tests can't use them.

## Kernel tests

A kernel test is a function that `kernel_test!` registers, in any module of
the kernel crate:

```rust,ignore
kernel_test! {
    /// What it checks.
    fn timer_wakes_sleeper() {
        let start = timer::ticks();
        timer::sleep(timer::TIMER_INTERRUPT_INTERVAL * 3);
        assert!(timer::ticks() - start >= 3);
    }
}
```

- No import is needed: the `ktest` module is declared first in `main.rs`, with
  `#[macro_use]`.
- Host builds leave the test out, so it can use kernel-only items. It is built
  into every kernel for the x86_64 target, so clippy checks it, but only a
  kernel built with `KIDNEYOS_TEST=ktest` runs it.
- `make ktest` boots a kernel whose test runner (a kernel thread) runs every
  test in name order, in thread context with interrupts enabled. Then it ends
  QEMU with the success exit code.
- A test fails by panicking. The panic ends QEMU at once with the failure exit
  code, so the first failure ends the run. The log shows the name of the test
  that was running (`ktest: <name> ...`).
- `make KIDNEYOS_TEST=ktest KIDNEYOS_KTEST_FILTER=<text> smoke-test` runs only
  the tests whose name (`kidneyos::module::path::name`) contains `<text>`. A
  filter that matches no test fails the run.
- Each test must leave the kernel usable for the tests after it: release what
  it takes, and use addresses and names that no other test uses.
- A test that needs a second thread can have one started with the runner: add
  it to the `ktest` arm of the kernel thread list in
  `kernel/src/arch/x86_64/kmain.rs`. See `context_switch_ping_pong` and
  `context_switch_partner` in `kernel/src/arch/x86_64/ktests.rs`.

The runner and the macro are in `kernel/src/ktest/mod.rs`. The linker script
(`build-support/x86_64.ld`) collects the registered tests into one array.

## Boot-time tests

A boot-time test is a kernel built with `make KIDNEYOS_TEST=<name>`:

| Name | What it checks |
| --- | --- |
| `pagefault` | The handler reports a page fault in the kernel, and recovers from it. |
| `usergp` | A general protection fault in user mode kills only its process. |
| `protfault` | So does a protection fault on a present page. |
| `badsyscall` | System calls with bad arguments fail with the correct errors. |
| `sleep` | Sleeping threads wake in the correct order. |
| `printstorm` | A thread, interrupt handlers and exception handlers can print at the same time. |
| `ata` | The disk driver reads and writes a second disk. |
| `sleeplock` | A thread that sleeps while it holds a spinlock panics (only in debug builds). |
| `masklock` | A thread that waits for a `Mutex` with interrupts masked panics. |
| `stackoverflow` | A kernel thread that overflows its stack panics with `kernel stack overflow`. |
| `smep` | The kernel can't execute a user page. |
| `smap` | The kernel can't read a user page outside the user-copy functions. |

To add one:

1. Add a branch for it to the `KIDNEYOS_TEST` chain in the `Makefile`, before
   the final `else`, and add its name to the error and help text. In the
   branch, set what the smoke test checks:
   - `SMOKE_EXPECT`: strings that must be in the serial output. `N*text` means
     at least `N` lines with `text`.
   - `SMOKE_EXIT := pass`, so that the test passes only when the kernel ends
     QEMU with the success exit code (see below). New tests should use it. A
     test that checks that the kernel panics uses `SMOKE_EXIT := fail`: it
     passes only on the failure exit code with all `SMOKE_EXPECT` strings.
   - `SMOKE_FATAL`: an extended regular expression that fails the test as soon
     as the output matches it. The default is a panic, a boot error or a
     killed process.
   - `SMOKE_QEMU_FLAGS`: QEMU flags that only this test needs.
   - `override KIDNEYOS_INIT := ...`: the init programs, if the default
     (`pipes`) doesn't suit the test.
2. Add one arm for it to the `match TEST` in `kmain`
   (`kernel/src/arch/x86_64/kmain.rs`), and if it needs kernel threads, to the
   kernel thread list there.
3. Add it to the table in this section and to the `smoke` job in
   `.github/workflows/ci.yaml`.

A kernel built with any `KIDNEYOS_TEST` ends QEMU with the failure exit code
when it panics.

### Exit codes

QEMU has an `isa-debug-exit` device at I/O port `0xF4` (see `QEMU_FLAGS` in
the `Makefile`). A test ends QEMU with
`crate::ktest::exit_qemu(QemuExitCode::Success)` or `QemuExitCode::Failure`,
and `build-support/qemu-smoke.bash` reads the exit code:

| Exit code | Meaning |
| --- | --- |
| 33 | the kernel reported success |
| 35 | the kernel reported a failure, or panicked |
| other | QEMU stopped for another reason (for example a triple fault) |

## Program tests

A program test boots the kernel with user programs as init, and checks the
serial output for their exit codes and for what they print. To add one:

1. Write the program:
   - Rust: a new package in `programs/<name>`, a member in
     `programs/Cargo.toml`, `[lints] workspace = true` in its `Cargo.toml`,
     and a block in `programs.mk` that adds it (see the `pipe_eof` block).
   - C: a source file and a `c-program` line in `programs.mk`.
   - Assembly: `programs/<name>/<name>.S` and its name in `ASM_PROGRAMS`.
2. Make it exit with 0 when everything works, and with a different nonzero
   code for each check that fails, so that the log shows which one failed.
3. Add a block to the `Makefile`, after the other `PROGRAM_TESTS` blocks:

   ```make
   # What the test shows.
   PROGRAM_TESTS += name
   PROGRAM_TEST_INIT_name := name
   PROGRAM_TEST_EXPECT_name := 'exited with code 0'
   ```

   `PROGRAM_TEST_INIT_name` is a comma-separated list of init programs, each
   started as its own process. `PROGRAM_TEST_QEMU_FLAGS_name` adds QEMU flags
   (for example `-m 64M`). `PROGRAM_TEST_FATAL_name` replaces the pattern
   that fails the test, which by default includes a killed process.
   `PROGRAM_TEST_KEYS_name` lists keys to press, with the names of the
   `sendkey` command of QEMU. The test presses them when the output contains
   `PROGRAM_TEST_KEYS_AFTER_name`.

Every program that `programs.mk` builds must run in some test. Delete a
program that no test runs.

To try a program by hand, boot with it as init:
`make run-qemu-ng KIDNEYOS_INIT=name`.
