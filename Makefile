# Run `make help` for a list of targets.

PROJECT_DIR := $(patsubst %/,%,$(dir $(realpath $(lastword $(MAKEFILE_LIST)))))

.DEFAULT_GOAL := iso

-include local.mk

CARGO_TARGET_DIR ?= $(PROJECT_DIR)/build/target
PROFILE ?= dev
# Prefix of the x86_64 binutils and gcc that build the C and assembly user
# programs: none on x86_64 hosts, where they're the native ones. Override it in
# local.mk if yours are different (e.g. x86_64-elf- for Homebrew's on macOS).
CROSS_PREFIX ?= $(if $(filter x86_64,$(shell uname -m)),,x86_64-unknown-linux-gnu-)
# Override in local.mk if your grub-mkrescue has a different name (e.g. Homebrew's
# i686-elf-grub-mkrescue on macOS).
GRUB_MKRESCUE ?= grub-mkrescue

export CARGO_TARGET_DIR

# The user programs the kernel starts when booting (a comma-separated list),
# each as its own process; see kernel/build.rs.
KIDNEYOS_INIT ?= pipes
# Set to run a test while booting; see kmain.rs. With KIDNEYOS_TEST=pagefault,
# the kernel writes to an unmapped address, and the page fault handler maps it.
# The others boot with user programs that misbehave: usergp and protfault are
# killed for general protection and protection faults, and badsyscall makes
# system calls with bad arguments. A program started after them shows that the
# kernel kept going.
KIDNEYOS_TEST ?=
# With KIDNEYOS_TEST=ktest, the kernel runs its kernel tests (see
# kernel/src/ktest): only the ones whose name contains this, if it is set.
KIDNEYOS_KTEST_FILTER ?=
# Set to 1 to make the kernel print each system call and its result.
KIDNEYOS_TRACE_SYSCALLS ?=

# What the smoke test waits for on the serial port (a list of quoted strings;
# see build-support/qemu-smoke.bash): the IDE driver having read the disk, the
# root file system, both preemption test threads (one of which only gets to run
# if the timer preempts the other), init (pipes, by default) making a system
# call (pipe) and exiting successfully, and the shell prompt.
# In the tests where a process being killed is the point, what ends them early
# (see build-support/qemu-smoke.bash) is a panic or a process getting away with
# it, which exits with a nonzero code (a killed one has -1).
# A KIDNEYOS_TEST branch can set SMOKE_QEMU_FLAGS for QEMU flags that only its
# smoke test needs (e.g. another disk).
# With SMOKE_EXIT=pass, a test passes only when the kernel ends QEMU with the
# success exit code; with SMOKE_EXIT=fail, only when it ends QEMU with the
# failure exit code (see build-support/qemu-smoke.bash).
# A kernel built with a KIDNEYOS_TEST ends QEMU with the failure exit code when
# it panics (see kernel/src/ktest).
SMOKE_FATAL_USER := panicked at|boot error|exited with code [1-9]
ifeq ($(KIDNEYOS_TEST),)
SMOKE_EXPECT := 'IDE subsystem initialized' 'Root filesystem mounted' \
	'was preempted while spinning' 'started after thread' \
	'exited with code 0' 'kidney:/$$'
else ifeq ($(KIDNEYOS_TEST),pagefault)
SMOKE_EXPECT := 'page fault: cr2=0x00000BADBEEF0128' 'KIDNEYOS_TEST=pagefault: passed'
else ifeq ($(KIDNEYOS_TEST),usergp)
override KIDNEYOS_INIT := user_gp,user_gp,user_gp,user_gp,bss
SMOKE_EXPECT := '4*killed: general protection fault' 'exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),protfault)
override KIDNEYOS_INIT := prot_fault,prot_fault,bss
SMOKE_EXPECT := '2*killed: page fault' 'exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),badsyscall)
override KIDNEYOS_INIT := bad_syscalls,bss
SMOKE_EXPECT := '2*exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),sleep)
# Two kernel threads sleep for different times and must wake in order.
SMOKE_EXPECT := 'KIDNEYOS_TEST=sleep: passed'
SMOKE_FATAL := panicked at|boot error|KIDNEYOS_TEST=sleep: failed
# printstorm: a kernel thread prints while interrupt and exception handlers
# print (see kmain.rs); it passes when it ends without a fault or a hang.
else ifeq ($(KIDNEYOS_TEST),printstorm)
SMOKE_EXPECT := 'printstorm: the page fault fixup mapped' \
	'printstorm: returned from the page fault' 'printstorm: passed'
# ata: the IDE driver reads and writes a second disk, the slave of the
# secondary channel (see ATA_TEST_DISK below and drivers/ata/ata_core.rs).
else ifeq ($(KIDNEYOS_TEST),ata)
SMOKE_EXPECT := 'KIDNEYOS_TEST=ata: passed'
SMOKE_FATAL := panicked at|boot error|KIDNEYOS_TEST=ata: failed
# ktest: the kernel tests (kernel/src/ktest). Init is the smallest program, so
# that little else runs at the same time.
else ifeq ($(KIDNEYOS_TEST),ktest)
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'ktest: passed'
SMOKE_EXIT := pass
# sleeplock: a kernel thread sleeps while it holds a spinlock, and the debug
# assert in the sleep path must panic (see kernel/src/sync/held_spinlocks.rs).
# The assert is only in debug builds, so a release build can't run it.
else ifeq ($(KIDNEYOS_TEST),sleeplock)
ifeq ($(PROFILE),release)
$(error KIDNEYOS_TEST=sleeplock needs a debug build: its assert is a debug assert)
endif
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=sleeplock: sleeping with a spinlock held' \
	'sleeping while holding a spinlock (1 held)'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=sleeplock: failed
SMOKE_EXIT := fail
# smep: the kernel calls code in a user page, and with SMEP the instruction
# fetch must be a page fault that panics (see kernel/src/arch/x86_64/kmain.rs).
else ifeq ($(KIDNEYOS_TEST),smep)
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=smep: calling user code' \
	'page fault: cr2=0x0000000005EE0000 error code=0x11 (protection violation, instruction fetch, kernel mode)' \
	'unhandled page fault'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=smep: failed
SMOKE_EXIT := fail
# smap: the kernel reads a user page without the user copies, and with SMAP
# the read must be a page fault that panics (see
# kernel/src/arch/x86_64/kmain.rs).
else ifeq ($(KIDNEYOS_TEST),smap)
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=smap: reading user memory' \
	'page fault: cr2=0x0000000005AA0000 error code=0x1 (protection violation, read, kernel mode)' \
	'unhandled page fault'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=smap: failed
SMOKE_EXIT := fail
else
$(error Unknown KIDNEYOS_TEST: $(KIDNEYOS_TEST) (expected pagefault, usergp, protfault, badsyscall, sleep, printstorm, ata, ktest, sleeplock, smep or smap))
endif

KERNEL_TARGET := x86_64-unknown-none
QEMU := qemu-system-x86_64
# The llvm-objcopy of the llvm-tools component, which handles ELF64 on any host.
OBJCOPY = $(shell rustc --print sysroot)/lib/rustlib/$(shell rustc --print host-tuple)/bin/llvm-objcopy

ifeq ($(PROFILE),dev)
ARTIFACT_DIR := $(CARGO_TARGET_DIR)/$(KERNEL_TARGET)/debug
else ifeq ($(PROFILE),release)
ARTIFACT_DIR := $(CARGO_TARGET_DIR)/$(KERNEL_TARGET)/release
else
$(error Unhandled profile: $(PROFILE))
endif

RAW_KERNEL := $(ARTIFACT_DIR)/kidneyos
ISOFILES := build/isofiles
KERNEL_SYM := build/kernel.sym
ISO := build/kidneyos.iso
# The disk QEMU and Bochs attach. It is unpacked from the compressed copy in
# build-support/ on first use, and then kept, so that changes made to it by
# KidneyOS persist across runs. `make reset-disk` restores the original.
DISK := build/disk.img
DISK_GZ := build-support/disk.img.gz

include programs.mk

.PHONY: help
help: ## Show this help
	@echo 'Usage: make [target] [VARIABLE=value ...]'
	@echo
	@awk 'BEGIN { FS = ":.*## " } /^[a-zA-Z0-9_.-]+:.*## / { printf "  %-18s %s\n", $$1, $$2 }' \
	    $(MAKEFILE_LIST)
	@echo
	@echo 'Variables: PROFILE=dev|release, QEMU_DEBUG=<qemu -d items>,'
	@echo '           BOCHS_DISPLAY=<bochs display_library>, KIDNEYOS_INIT=<program>[,<program>...],'
	@echo '           KIDNEYOS_TEST=pagefault|usergp|protfault|badsyscall|sleep|printstorm|ata|ktest|sleeplock|smep|smap,'
	@echo '           KIDNEYOS_KTEST_FILTER=<text>, KIDNEYOS_TRACE_SYSCALLS=1'

.PHONY: iso
iso: $(ISO) ## Build the bootable ISO (build/kidneyos.iso); the default target

# Rust Builds

# Records the settings that the kernel is built with (but cargo can't see
# changing), so that the kernel is rebuilt when they change. PROFILE is here
# because each profile's kernel is a different file: switching back to one
# that is already built must still put it in the ISO.
KERNEL_CONFIG := PROFILE=$(PROFILE) KIDNEYOS_TEST=$(KIDNEYOS_TEST) KIDNEYOS_INIT=$(KIDNEYOS_INIT) \
	KIDNEYOS_KTEST_FILTER=$(KIDNEYOS_KTEST_FILTER) KIDNEYOS_TRACE_SYSCALLS=$(KIDNEYOS_TRACE_SYSCALLS)
KERNEL_CONFIG_STAMP := build/kernel-config

.PHONY: FORCE
$(KERNEL_CONFIG_STAMP): FORCE
	@mkdir -p $(dir $@)
	@echo '$(KERNEL_CONFIG)' | cmp -s - $@ || echo '$(KERNEL_CONFIG)' > $@

# The built-in target is already freestanding, soft-float, without a red zone and
# uses the kernel code model, and core and alloc come prebuilt for it; the
# rustflags in .cargo/config.toml link it at a fixed address rather than as a
# static PIE. The kernel embeds the init programs (see kernel/build.rs).
$(RAW_KERNEL): kernel/Cargo.toml Cargo.lock build-support/x86_64.ld $(PROGRAMS) \
		$(KERNEL_CONFIG_STAMP) $(call cargo-deps,$(ARTIFACT_DIR)/kidneyos.d)
	KIDNEYOS_TEST='$(KIDNEYOS_TEST)' KIDNEYOS_INIT='$(KIDNEYOS_INIT)' \
	  KIDNEYOS_KTEST_FILTER='$(KIDNEYOS_KTEST_FILTER)' \
	  KIDNEYOS_TRACE_SYSCALLS='$(KIDNEYOS_TRACE_SYSCALLS)' cargo rustc \
	  --bin kidneyos \
	  --manifest-path $< \
	  --profile $(PROFILE) \
	  --target $(KERNEL_TARGET) \
	  -- \
	  -C link-arg=-T -C link-arg=build-support/x86_64.ld \
	  -C link-arg=-z -C link-arg=max-page-size=0x1000 \
	  -C link-arg=-n
	@touch $@

# Kernel Post-Build

$(ISOFILES)/boot/kernel.bin: $(RAW_KERNEL)
	mkdir -p $(dir $@)
	$(OBJCOPY) --strip-debug $< $@

$(KERNEL_SYM): $(RAW_KERNEL)
	mkdir -p $(dir $@)
	$(OBJCOPY) --only-keep-debug $< $@

$(ISOFILES)/boot/grub/grub.cfg: build-support/grub.cfg
	mkdir -p $(dir $@)
	cp $< $@

$(ISO): $(ISOFILES)/boot/kernel.bin $(ISOFILES)/boot/grub/grub.cfg
	$(GRUB_MKRESCUE) -o $@ $(ISOFILES)

# Disk Image

$(DISK): $(DISK_GZ)
	mkdir -p $(dir $@)
	gzip -dc $< > $@.tmp
	mv $@.tmp $@

.PHONY: reset-disk
reset-disk: ## Discard changes to build/disk.img by unpacking it again
	rm -f $(DISK)
	$(MAKE) $(DISK)

# Running

# Set to a comma-separated list of QEMU log items to have QEMU print them, e.g.
# `make run-qemu QEMU_DEBUG=int,mmu,pcall,cpu_reset,guest_errors`. See
# `$(QEMU) -d help` for the full list.
QEMU_DEBUG ?=
# isa-debug-exit lets a test kernel end QEMU with an exit code (see
# build-support/qemu-smoke.bash). QEMU treats that as a shutdown, so the smoke
# tests don't pass -no-shutdown, which would pause QEMU instead (nor do they
# want a triple fault to leave QEMU paused).
QEMU_FLAGS := -no-reboot -m 4G -cdrom $(ISO) \
	-device isa-debug-exit,iobase=0xf4,iosize=0x04 \
	-drive format=raw,file=$(DISK),if=ide \
	-boot d \
	-cpu Haswell,+rdrand,+smap \
	$(if $(QEMU_DEBUG),-d $(QEMU_DEBUG))
# For running it yourself: QEMU stays open after a shutdown or triple fault.
# Expanded when used, so that it has what blocks below add to QEMU_FLAGS.
QEMU_RUN_FLAGS = -no-shutdown $(QEMU_FLAGS)

# KIDNEYOS_TEST=ata attaches a second disk as the slave of the secondary
# channel (the CD-ROM is its master), made by a script.
ATA_TEST_DISK := build/ata-test.img
$(ATA_TEST_DISK): build-support/make-ata-test-disk.bash
	mkdir -p $(dir $@)
	$< $@
ifeq ($(KIDNEYOS_TEST),ata)
QEMU_FLAGS += -drive format=raw,file=$(ATA_TEST_DISK),if=ide,index=3
run-qemu run-qemu-gdb run-qemu-ng run-qemu-ng-gdb smoke-test smoke-test-iso: $(ATA_TEST_DISK)
endif

.PHONY: run-qemu
run-qemu: $(ISO) $(DISK) ## Run KidneyOS in QEMU
	$(QEMU) $(QEMU_RUN_FLAGS)

.PHONY: run-qemu-gdb
run-qemu-gdb: $(ISO) $(DISK) $(KERNEL_SYM) ## Run in QEMU, paused until GDB attaches on :1234
	$(QEMU) -s -S $(QEMU_RUN_FLAGS)

.PHONY: run-qemu-ng
run-qemu-ng: $(ISO) $(DISK) ## Run in QEMU without a display (serial on the terminal)
	# NOTE: You can quit with Ctrl-A X
	$(QEMU) -nographic $(QEMU_RUN_FLAGS)

.PHONY: run-qemu-ng-gdb
run-qemu-ng-gdb: $(ISO) $(DISK) $(KERNEL_SYM) ## run-qemu-ng, paused until GDB attaches on :1234
	# NOTE: You can quit with Ctrl-A X
	$(QEMU) -nographic -s -S $(QEMU_RUN_FLAGS)

SMOKE_TIMEOUT ?= 120

SMOKE_TEST := $(if $(SMOKE_FATAL),SMOKE_FATAL='$(SMOKE_FATAL)') \
	$(if $(SMOKE_EXIT),SMOKE_EXIT='$(SMOKE_EXIT)') build-support/qemu-smoke.bash $(QEMU) $(SMOKE_TIMEOUT) build/smoke-test.log \
	$(SMOKE_EXPECT) -- $(QEMU_FLAGS) $(SMOKE_QEMU_FLAGS)

.PHONY: smoke-test
smoke-test: $(ISO) $(DISK) ## Boot in QEMU, and wait for init to succeed and the shell prompt
	$(SMOKE_TEST)

# The user program tests: each boots the kernel with init programs
# (PROGRAM_TEST_INIT_name) and waits for what shows that they work
# (PROGRAM_TEST_EXPECT_name). "N*string" means at least N lines with string.
# Every program that programs.mk builds runs in some test: here, as the
# init of a KIDNEYOS_TEST above (pipes is the default init, exit is ktest's),
# or started by another program (example_rust by execve and waitpid,
# frame_leak_round by frame_leak, process_child by process_model). A new
# program needs a test too.
PROGRAM_TESTS := bss execve waitpid syscall_abi
PROGRAM_TEST_INIT_bss := bss
PROGRAM_TEST_EXPECT_bss := 'exited with code 0'
# execve runs example_rust, which exits with 1.
PROGRAM_TEST_INIT_execve := execve
PROGRAM_TEST_EXPECT_execve := 'exited with code 1'
# waitpid starts example_rust as its child and waits for it (see
# programs/waitpid).
PROGRAM_TEST_INIT_waitpid := waitpid
PROGRAM_TEST_EXPECT_waitpid := 'exited with code 1' 'exited with code 0'
PROGRAM_TEST_INIT_syscall_abi := syscall_abi
PROGRAM_TEST_EXPECT_syscall_abi := 'exited with code 0'
# The C example, built with the C system call library, exits with 1.
PROGRAM_TESTS += example_c
PROGRAM_TEST_INIT_example_c := example_c
PROGRAM_TEST_EXPECT_example_c := 'exited with code 1'
# Two processes using SSE at the same time (which the kernel must switch).
PROGRAM_TESTS += sse
PROGRAM_TEST_INIT_sse := sse,sse
PROGRAM_TEST_EXPECT_sse := '2*exited with code 0'
# Many processes in a row, each touching many pages, in little memory: the
# kernel must free the frames of each address space (see programs/frame_leak).
PROGRAM_TESTS += frame_leak
PROGRAM_TEST_INIT_frame_leak := frame_leak
PROGRAM_TEST_EXPECT_frame_leak := 'exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_frame_leak := -m 64M
# The C file system tests. mmap maps a file of several pages, each with its
# own content, and exits with 0 only if every page reads back what it wrote.
PROGRAM_TESTS += basic mmap
PROGRAM_TEST_INIT_basic := basic
PROGRAM_TEST_EXPECT_basic := 'exited with code 0'
PROGRAM_TEST_INIT_mmap := mmap
PROGRAM_TEST_EXPECT_mmap := 'exited with code 0'
# lazy_copy passes pages of a memory-mapped file that it hasn't touched yet
# to read() and write(): the kernel must fault them in (WS-S2).
PROGRAM_TESTS += lazy_copy
PROGRAM_TEST_INIT_lazy_copy := lazy_copy
PROGRAM_TEST_EXPECT_lazy_copy := 'exited with code 0'
# syscall_preempt checks that the timer preempts a long system call (WS-S2).
PROGRAM_TESTS += syscall_preempt
PROGRAM_TEST_INIT_syscall_preempt := syscall_preempt
PROGRAM_TEST_EXPECT_syscall_preempt := 'Process 2 exited with code 0'
# A read from a pipe with no write end returns end of file (WS-F).
PROGRAM_TESTS += pipe_eof
PROGRAM_TEST_INIT_pipe_eof := pipe_eof
PROGRAM_TEST_EXPECT_pipe_eof := 'exited with code 0'

# The process model (WS-E): waitpid only on children, files closed at exit,
# execve keeps the pid, and no frames leak over 200 processes (see
# programs/process_model). It is init's first child, pid 2; its children print
# "exited with code 0" too.
PROGRAM_TESTS += process_model
PROGRAM_TEST_INIT_process_model := process_model
PROGRAM_TEST_EXPECT_process_model := 'Process 2 exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_process_model := -m 64M

# syscall_insn makes system calls with the `syscall` instruction, and checks
# that they keep every register but rax, rcx and r11 (WS-X).
PROGRAM_TESTS += syscall_insn
PROGRAM_TEST_INIT_syscall_insn := syscall_insn
PROGRAM_TEST_EXPECT_syscall_insn := 'Process 2 exited with code 0'

.PHONY: smoke-programs
smoke-programs: $(DISK) $(RUST_PROGRAMS_DIR)/sse ## Boot with each user program test as init, and check its result
	@# The sse test only tests something if the compiler used SSE.
	$(CROSS_PREFIX)objdump -d $(RUST_PROGRAMS_DIR)/sse | grep -q xmm
	$(foreach test,$(PROGRAM_TESTS),\
	  $(MAKE) --no-print-directory KIDNEYOS_INIT=$(PROGRAM_TEST_INIT_$(test)) iso && \
	  build-support/qemu-smoke.bash $(QEMU) $(SMOKE_TIMEOUT) build/smoke-$(test).log \
	    $(PROGRAM_TEST_EXPECT_$(test)) -- $(QEMU_FLAGS) $(PROGRAM_TEST_QEMU_FLAGS_$(test)) && ) true
	@# Leave the default kernel built.
	$(MAKE) --no-print-directory iso

.PHONY: smoke
smoke: smoke-test ## Alias for smoke-test

# Make runs itself again, since KIDNEYOS_TEST chooses settings above.
.PHONY: ktest
ktest: ## Boot a kernel that runs the kernel tests (KIDNEYOS_TEST=ktest smoke-test)
	$(MAKE) --no-print-directory KIDNEYOS_TEST=ktest smoke-test

# For an ISO that was built elsewhere (CI downloads it from the build job), so
# make doesn't try to rebuild it.
.PHONY: smoke-test-iso
smoke-test-iso: $(DISK) ## Like smoke-test, but boot the existing build/kidneyos.iso as is
	@test -f $(ISO) || { echo "$(ISO) does not exist; run 'make iso' first." >&2; exit 1; }
	$(SMOKE_TEST)

# Bochs' display library. The X11 debugger GUI is only available on Linux;
# elsewhere Bochs' default is used.
ifeq ($(shell uname -s),Linux)
BOCHS_DISPLAY ?= x, options="gui_debug"
else
BOCHS_DISPLAY ?=
endif

.PHONY: run-bochs
run-bochs: $(ISO) $(DISK) ## Run KidneyOS in Bochs (which must support x86-64)
	bochs -q -f bochsrc.txt $(if $(BOCHS_DISPLAY),'display_library: $(BOCHS_DISPLAY)')

# Docs

.PHONY: docs
docs: ## Build the book into build/docs
	mdbook build docs

.PHONY: docs-serve
docs-serve: ## Serve the book locally, rebuilding on changes
	mdbook serve docs

# Tests and Coverage

COVERAGE_DIR := $(PROJECT_DIR)/build/coverage
COVERAGE_STAMP := $(COVERAGE_DIR)/.tests-passed
TEST_BINARY_DIR := $(CARGO_TARGET_DIR)/x86_64-unknown-linux-gnu/debug

# The tests are ordinary Linux programs (see .cargo/config.toml). The syscall
# stubs have no tests, and excluding them keeps them out of the test binaries
# (where they would replace the C library's functions of the same names).
# The rustflags are passed with --config rather than RUSTFLAGS so that they are
# added to the ones in .cargo/config.toml instead of replacing them.
.PHONY: test
test: ## Run the tests (with coverage instrumentation)
	rm -rf $(COVERAGE_DIR)
	mkdir -p $(COVERAGE_DIR)
	LLVM_PROFILE_FILE='$(COVERAGE_DIR)/%p-%m.profraw' cargo test \
	  --target x86_64-unknown-linux-gnu --workspace --exclude kidneyos-syscalls \
	  --config 'target.x86_64-unknown-linux-gnu.rustflags = ["-C", "instrument-coverage"]'
	touch $(COVERAGE_STAMP)

$(COVERAGE_STAMP):
	$(MAKE) test

.PHONY: report-coverage
report-coverage: $(COVERAGE_STAMP) ## Write an HTML coverage report to build/coverage/index.html
	grcov $(COVERAGE_DIR) --binary-path $(TEST_BINARY_DIR) \
	    --branch --output-path $(COVERAGE_DIR) --output-types html --source-dir .

$(COVERAGE_DIR)/coverage.md: $(COVERAGE_STAMP)
	grcov $(COVERAGE_DIR) --binary-path $(TEST_BINARY_DIR) \
	    --branch --output-path $@ --output-types markdown --source-dir .

.PHONY: print-coverage
print-coverage: $(COVERAGE_DIR)/coverage.md ## Print the total test coverage
	tail -n 1 $<

.PHONY: coverage-summary
coverage-summary: $(COVERAGE_DIR)/coverage.md ## Print a Markdown coverage summary (use with make -s)
	@echo '### Test coverage'
	@echo
	@tail -n 1 $<

# Checks

# $(call need,TOOL): a recipe prefix that skips the rest of the line with a
# warning if TOOL isn't installed. In CI (where $CI is set), it fails instead.
need = if ! command -v $(1) >/dev/null 2>&1; then \
	  echo "warning: $(1) is not installed, skipping this check" >&2; test -z "$$CI"; exit; \
	fi;

SHELL_SCRIPTS = $(shell find . \( -name .git -o -name .claude -o -name .direnv -o -name build \
	  -o -name target \) -prune -o -type f \( -name '*.sh' -o -name '*.bash' \) -print) \
	$(wildcard .githooks/*)

.PHONY: fmt
fmt: ## Format all Rust code
	cargo fmt --all
	cd programs && cargo fmt --all

.PHONY: check-fmt
check-fmt: ## Check formatting of all Rust code
	cargo fmt --all --check
	cd programs && cargo fmt --all --check

.PHONY: check-shellcheck
check-shellcheck: ## Run shellcheck on every shell script
	@$(call need,shellcheck) echo shellcheck $(SHELL_SCRIPTS) && shellcheck $(SHELL_SCRIPTS)

# mdsh versions disagree on details of their output (e.g. blank lines after an
# include), so only the devShell's mdsh is used, through `nix develop` when
# make isn't already running inside the devShell.
ifdef IN_NIX_SHELL
CHECK_MDSH := @$(call need,mdsh) scripts/check-mdsh.bash
else
CHECK_MDSH := @$(call need,nix) nix develop ./nix\#build -c scripts/check-mdsh.bash
endif

.PHONY: check-mdsh
check-mdsh: ## Check the mdsh-generated sections of the docs with the devShell's mdsh
	$(CHECK_MDSH)

.PHONY: check-actionlint
check-actionlint: ## Lint the GitHub Actions workflows
	@$(call need,actionlint) actionlint

.PHONY: clippy
# The kernel is linted for its own target (on the host, its interrupt handlers
# aren't built), the rest of its workspace for the host's. The tests are linted
# for the host, where they run (the kernel target has no test crate); the
# syscalls crate has none, and its C stubs clash with std's symbols there.
clippy: $(PROGRAMS) ## Run clippy on the kernel, its tests and the user programs, denying warnings
	cargo clippy --target $(KERNEL_TARGET) --package kidneyos --package kidneyos-shared -- -D warnings
	cargo clippy --target x86_64-unknown-linux-gnu --workspace --exclude kidneyos -- -D warnings
	cargo clippy --target x86_64-unknown-linux-gnu --workspace --exclude kidneyos-syscalls --tests -- -D warnings
	$(PROGRAMS_CARGO) clippy --workspace --all-targets -- -D warnings

.PHONY: check-fast
check-fast: check-fmt check-shellcheck check-mdsh check-actionlint ## Quick checks (run by the pre-commit hook)

.PHONY: check
check: check-fast programs clippy test iso ## Everything CI checks: check-fast, clippy, tests and the ISO

# The commits a pull request adds; CI sets this to the PR's base..head.
COMMIT_RANGE ?= origin/main..HEAD

.PHONY: check-commits
check-commits: ## Check the messages of the commits in COMMIT_RANGE (default origin/main..HEAD)
	build-support/check-commit-messages.bash '$(COMMIT_RANGE)'

.PHONY: hooks
hooks: ## Use the git hooks in .githooks (pre-commit and commit-msg)
	git config core.hooksPath .githooks
	@echo "Git hooks installed from .githooks"

# Misc

.PHONY: clean
clean:: ## Remove all build outputs
	cargo clean
	rm -rf build
