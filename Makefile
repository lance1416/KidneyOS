# Run `make help` for a list of targets.

PROJECT_DIR := $(patsubst %/,%,$(dir $(realpath $(lastword $(MAKEFILE_LIST)))))

.DEFAULT_GOAL := iso

-include local.mk

CARGO_TARGET_DIR ?= $(PROJECT_DIR)/build/target
PROFILE ?= dev
# Prefix of the x86_64 binutils and gcc that build the C and assembly user
# programs. Override it in local.mk if yours is different (e.g. x86_64-elf- for
# Homebrew on macOS).
CROSS_PREFIX ?= $(if $(filter x86_64,$(shell uname -m)),,x86_64-unknown-linux-gnu-)
# Override it in local.mk if yours has a different name (e.g.
# i686-elf-grub-mkrescue for Homebrew on macOS).
GRUB_MKRESCUE ?= grub-mkrescue

export CARGO_TARGET_DIR

# The user programs that the kernel starts at boot (a comma-separated list),
# each as its own process.
KIDNEYOS_INIT ?= pipes
# The boot-time test to run (see docs/testing.md).
KIDNEYOS_TEST ?=
# With KIDNEYOS_TEST=ktest, run only the kernel tests whose name contains this.
KIDNEYOS_KTEST_FILTER ?=
# Set to 1 to make the kernel print each system call and its result.
KIDNEYOS_TRACE_SYSCALLS ?=

# The settings of the smoke test for each KIDNEYOS_TEST (see docs/testing.md).

# SMOKE_FATAL for tests whose processes must be killed. An exit code that isn't
# 0 means that a process survived its fault.
SMOKE_FATAL_USER := panicked at|boot error|exited with code [1-9]
ifeq ($(KIDNEYOS_TEST),)
# A normal boot. The two preemption test threads both print only if the timer
# preempts them.
SMOKE_EXPECT := 'IDE subsystem initialized' 'Root filesystem mounted' \
	'was preempted while spinning' 'started after thread' \
	'exited with code 0' 'kidney:/$$'
else ifeq ($(KIDNEYOS_TEST),pagefault)
# The kernel writes to an unmapped address, and the page fault handler maps it.
SMOKE_EXPECT := 'page fault: cr2=0x00000BADBEEF0128' 'KIDNEYOS_TEST=pagefault: passed'
else ifeq ($(KIDNEYOS_TEST),usergp)
# Processes that cause exceptions are killed, and another process still runs.
override KIDNEYOS_INIT := user_gp,user_gp,user_gp,user_gp,user_gp,bss
SMOKE_EXPECT := '4*killed: general protection fault' 'killed: breakpoint' \
	'exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),protfault)
# The same for page faults that are protection violations.
override KIDNEYOS_INIT := prot_fault,prot_fault,prot_fault,bss
SMOKE_EXPECT := '3*killed: page fault' 'exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),badsyscall)
# System calls with bad arguments return errors, and another process still runs.
override KIDNEYOS_INIT := bad_syscalls,bss
SMOKE_EXPECT := '2*exited with code 0'
SMOKE_FATAL := $(SMOKE_FATAL_USER)
else ifeq ($(KIDNEYOS_TEST),sleep)
# Two kernel threads sleep for different times and must wake in order.
SMOKE_EXPECT := 'KIDNEYOS_TEST=sleep: passed'
SMOKE_FATAL := panicked at|boot error|KIDNEYOS_TEST=sleep: failed
else ifeq ($(KIDNEYOS_TEST),printstorm)
# A kernel thread prints while interrupt and exception handlers print.
SMOKE_EXPECT := 'printstorm: the page fault fixup mapped' \
	'printstorm: returned from the page fault' 'printstorm: passed'
else ifeq ($(KIDNEYOS_TEST),ata)
# The IDE driver reads and writes a second disk (ATA_TEST_DISK).
SMOKE_EXPECT := 'KIDNEYOS_TEST=ata: passed'
SMOKE_FATAL := panicked at|boot error|KIDNEYOS_TEST=ata: failed
else ifeq ($(KIDNEYOS_TEST),ktest)
# The kernel runs its kernel tests.
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'ktest: passed'
SMOKE_EXIT := pass
else ifeq ($(KIDNEYOS_TEST),sleeplock)
# A kernel thread sleeps while it holds a spinlock, and a debug assert panics.
ifeq ($(PROFILE),release)
$(error KIDNEYOS_TEST=sleeplock needs a debug build: its assert is a debug assert)
endif
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=sleeplock: sleeping with a spinlock held' \
	'sleeping while holding a spinlock (1 held)'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=sleeplock: failed
SMOKE_EXIT := fail
else ifeq ($(KIDNEYOS_TEST),masklock)
# A kernel thread waits for a held spinlock with interrupts masked, and panics.
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=masklock: waiting for a held lock' \
	'waiting for a spinlock with interrupts masked'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=masklock: failed
SMOKE_EXIT := fail
else ifeq ($(KIDNEYOS_TEST),stackoverflow)
# A kernel thread overflows its stack, and the fault on the guard page panics.
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=stackoverflow: recursing' 'kernel stack overflow'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=stackoverflow: failed
SMOKE_EXIT := fail
else ifeq ($(KIDNEYOS_TEST),smep)
# The kernel calls code in a user page, and the page fault panics.
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=smep: calling user code' \
	'page fault: cr2=0x0000000005EE0000 error code=0x11 (protection violation, instruction fetch, kernel mode)' \
	'unhandled page fault'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=smep: failed
SMOKE_EXIT := fail
else ifeq ($(KIDNEYOS_TEST),smap)
# The kernel reads a user page without the user copies, and the page fault
# panics.
override KIDNEYOS_INIT := exit
SMOKE_EXPECT := 'KIDNEYOS_TEST=smap: reading user memory' \
	'page fault: cr2=0x0000000005AA0000 error code=0x1 (protection violation, read, kernel mode)' \
	'unhandled page fault'
SMOKE_FATAL := boot error|KIDNEYOS_TEST=smap: failed
SMOKE_EXIT := fail
else
$(error Unknown KIDNEYOS_TEST: $(KIDNEYOS_TEST) (expected pagefault, usergp, protfault, badsyscall, sleep, printstorm, ata, ktest, sleeplock, masklock, stackoverflow, smep or smap))
endif

KERNEL_TARGET := x86_64-unknown-none
QEMU := qemu-system-x86_64
# The llvm-objcopy of the llvm-tools component handles ELF64 on any host.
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
# The disk that QEMU and Bochs attach. It is unpacked from DISK_GZ on first use
# and keeps the changes that KidneyOS makes, until `make reset-disk`.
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
	@echo '           KIDNEYOS_TEST=pagefault|usergp|protfault|badsyscall|sleep|printstorm|ata|ktest|sleeplock|masklock|stackoverflow|smep|smap,'
	@echo '           KIDNEYOS_KTEST_FILTER=<text>, KIDNEYOS_TRACE_SYSCALLS=1'

.PHONY: iso
iso: $(ISO) ## Build the bootable ISO (build/kidneyos.iso); the default target

# Rust Builds

# Records the settings that the kernel is built with, so that the kernel and the
# ISO are rebuilt when they change.
KERNEL_CONFIG := PROFILE=$(PROFILE) KIDNEYOS_TEST=$(KIDNEYOS_TEST) KIDNEYOS_INIT=$(KIDNEYOS_INIT) \
	KIDNEYOS_KTEST_FILTER=$(KIDNEYOS_KTEST_FILTER) KIDNEYOS_TRACE_SYSCALLS=$(KIDNEYOS_TRACE_SYSCALLS)
KERNEL_CONFIG_STAMP := build/kernel-config

.PHONY: FORCE
$(KERNEL_CONFIG_STAMP): FORCE
	@mkdir -p $(dir $@)
	@echo '$(KERNEL_CONFIG)' | cmp -s - $@ || echo '$(KERNEL_CONFIG)' > $@

# The kernel embeds the init programs (see kernel/build.rs), so it depends on
# PROGRAMS. Its rustflags are in .cargo/config.toml.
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

# The items that QEMU logs, e.g. int,mmu,pcall,cpu_reset,guest_errors (see
# `qemu-system-x86_64 -d help`).
QEMU_DEBUG ?=
# isa-debug-exit lets a test kernel end QEMU with an exit code (see
# docs/testing.md). With -no-shutdown, QEMU would pause instead.
QEMU_FLAGS := -no-reboot -m 4G -cdrom $(ISO) \
	-device isa-debug-exit,iobase=0xf4,iosize=0x04 \
	-drive format=raw,file=$(DISK),if=ide \
	-boot d \
	-cpu Haswell,+rdrand,+smap,+umip \
	$(if $(QEMU_DEBUG),-d $(QEMU_DEBUG))
# For the run-qemu targets: QEMU stays open after a shutdown or a triple fault.
# Expanded when used, because QEMU_FLAGS can still change below.
QEMU_RUN_FLAGS = -no-shutdown $(QEMU_FLAGS)

# KIDNEYOS_TEST=ata attaches a second disk as the slave of the secondary
# channel. The CD-ROM is the master.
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
run-qemu-gdb: $(ISO) $(DISK) $(KERNEL_SYM) ## Like run-qemu, but paused until GDB attaches on :1234
	$(QEMU) -s -S $(QEMU_RUN_FLAGS)

.PHONY: run-qemu-ng
run-qemu-ng: $(ISO) $(DISK) ## Run KidneyOS in QEMU without a display (serial on the terminal)
	# NOTE: You can quit with Ctrl-A X
	$(QEMU) -nographic $(QEMU_RUN_FLAGS)

.PHONY: run-qemu-ng-gdb
run-qemu-ng-gdb: $(ISO) $(DISK) $(KERNEL_SYM) ## Like run-qemu-ng, but paused until GDB attaches on :1234
	# NOTE: You can quit with Ctrl-A X
	$(QEMU) -nographic -s -S $(QEMU_RUN_FLAGS)

SMOKE_TIMEOUT ?= 120

SMOKE_TEST := $(if $(SMOKE_FATAL),SMOKE_FATAL='$(SMOKE_FATAL)') \
	$(if $(SMOKE_EXIT),SMOKE_EXIT='$(SMOKE_EXIT)') build-support/qemu-smoke.bash $(QEMU) $(SMOKE_TIMEOUT) build/smoke-test.log \
	$(SMOKE_EXPECT) -- $(QEMU_FLAGS) $(SMOKE_QEMU_FLAGS)

.PHONY: smoke-test
smoke-test: $(ISO) $(DISK) ## Boot KidneyOS in QEMU and check its serial output
	$(SMOKE_TEST)

# The program tests (see docs/testing.md).
PROGRAM_TESTS := bss execve waitpid syscall_abi
PROGRAM_TEST_INIT_bss := bss
PROGRAM_TEST_EXPECT_bss := 'exited with code 0'
# execve runs example_rust, which exits with 1.
PROGRAM_TEST_INIT_execve := execve
PROGRAM_TEST_EXPECT_execve := 'exited with code 1'
# waitpid starts example_rust as its child and waits for it.
PROGRAM_TEST_INIT_waitpid := waitpid
PROGRAM_TEST_EXPECT_waitpid := 'exited with code 1' 'exited with code 0'
PROGRAM_TEST_INIT_syscall_abi := syscall_abi
PROGRAM_TEST_EXPECT_syscall_abi := 'exited with code 0'
# The C example, which exits with 1.
PROGRAM_TESTS += example_c
PROGRAM_TEST_INIT_example_c := example_c
PROGRAM_TEST_EXPECT_example_c := 'exited with code 1'
# Two processes that use SSE at the same time: the kernel must switch its state.
PROGRAM_TESTS += sse
PROGRAM_TEST_INIT_sse := sse,sse
PROGRAM_TEST_EXPECT_sse := '2*exited with code 0'
# Many processes in a row in little memory: the kernel must free their frames.
PROGRAM_TESTS += frame_leak
PROGRAM_TEST_INIT_frame_leak := frame_leak
PROGRAM_TEST_EXPECT_frame_leak := 'exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_frame_leak := -m 64M
# The C file system tests.
PROGRAM_TESTS += basic mmap
PROGRAM_TEST_INIT_basic := basic
PROGRAM_TEST_EXPECT_basic := 'exited with code 0'
PROGRAM_TEST_INIT_mmap := mmap
PROGRAM_TEST_EXPECT_mmap := 'exited with code 0'
# read() and write() on pages of a memory-mapped file that are not loaded yet.
PROGRAM_TESTS += lazy_copy
PROGRAM_TEST_INIT_lazy_copy := lazy_copy
PROGRAM_TEST_EXPECT_lazy_copy := 'exited with code 0'
# Where mmap places mappings.
PROGRAM_TESTS += mmap_rules
PROGRAM_TEST_INIT_mmap_rules := mmap_rules
PROGRAM_TEST_EXPECT_mmap_rules := 'exited with code 0'
# Anonymous mappings and munmap.
PROGRAM_TESTS += mmap_anon
PROGRAM_TEST_INIT_mmap_anon := mmap_anon
PROGRAM_TEST_EXPECT_mmap_anon := 'exited with code 0'
# Running out of memory fails a system call or kills the process, and leaves
# the kernel's reserve of frames.
PROGRAM_TESTS += mmap_oom
PROGRAM_TEST_INIT_mmap_oom := mmap_oom
PROGRAM_TEST_EXPECT_mmap_oom := 'killed: page fault' 'Process 2 exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_mmap_oom := -m 64M
PROGRAM_TEST_FATAL_mmap_oom := $(SMOKE_FATAL_USER)
# The timer preempts a long system call.
PROGRAM_TESTS += syscall_preempt
PROGRAM_TEST_INIT_syscall_preempt := syscall_preempt
PROGRAM_TEST_EXPECT_syscall_preempt := 'Process 2 exited with code 0'
# A read from a pipe with no write end returns end of file.
PROGRAM_TESTS += pipe_eof
PROGRAM_TEST_INIT_pipe_eof := pipe_eof
PROGRAM_TEST_EXPECT_pipe_eof := 'exited with code 0'

# The process model. One child gets killed. Its children print "exited with code 0" too, so the test
# waits for process 2, the first init program.
PROGRAM_TESTS += process_model
PROGRAM_TEST_INIT_process_model := process_model
PROGRAM_TEST_EXPECT_process_model := 'killed: invalid opcode' 'Process 2 exited with code 0'
PROGRAM_TEST_FATAL_process_model := panicked at|boot error|Process 2 exited with code [1-9]
PROGRAM_TEST_QEMU_FLAGS_process_model := -m 64M

# The `syscall` instruction keeps every register but rax, rcx and r11.
PROGRAM_TESTS += syscall_insn
PROGRAM_TEST_INIT_syscall_insn := syscall_insn
PROGRAM_TEST_EXPECT_syscall_insn := 'Process 2 exited with code 0'

# getrandom fails on a CPU without RDRAND.
PROGRAM_TESTS += no_rdrand
PROGRAM_TEST_INIT_no_rdrand := no_rdrand
PROGRAM_TEST_EXPECT_no_rdrand := 'exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_no_rdrand := -cpu Haswell,-rdrand,+smap,+umip

# The arguments and environment of a program.
PROGRAM_TESTS += args
PROGRAM_TEST_INIT_args := args
PROGRAM_TEST_EXPECT_args := 'Process 2 exited with code 0'

# A static position-independent executable.
PROGRAM_TESTS += pie
PROGRAM_TEST_INIT_pie := pie
PROGRAM_TEST_EXPECT_pie := 'exited with code 0'

# A program writes a raw byte and reads lines from the keyboard. Then the shell
# gets the keys.
# "2*meow" is the command and its output.
PROGRAM_TESTS += keyboard
PROGRAM_TEST_INIT_keyboard := keyboard
PROGRAM_TEST_KEYS_AFTER_keyboard := Type lines
PROGRAM_TEST_KEYS_keyboard := shift-h e l x backspace l o spc 1 ret ret t w o ret \
	a kp_divide x delete kp_7 kp_subtract kp_decimal tab backspace kp_enter ctrl_r-d p w d ret \
	ret e c h o spc m e o w ret
PROGRAM_TEST_EXPECT_keyboard := "$$(printf 'Raw byte: \377.')" 'line: Hello 1' 'line: two' 'line: a/7-.' 'Process 2 exited with code 0' 'kidney:/$$ pwd' '2*meow'

# mount() of file systems on disks. The disks are the slaves of the two
# channels: hdb has a VSFS, and hdd has a FAT-16.
VSFS_TEST_DISK := build/vsfs-test.img
FAT_TEST_DISK := build/fat-test.img
$(VSFS_TEST_DISK): kernel/tests/vsfs/vsfs-1file.disk.gz
$(FAT_TEST_DISK): kernel/tests/fat/simple_fat16.img.gz
$(VSFS_TEST_DISK) $(FAT_TEST_DISK):
	mkdir -p $(dir $@)
	gzip -dc $< > $@.tmp
	mv $@.tmp $@
PROGRAM_TESTS += mount_disk
PROGRAM_TEST_INIT_mount_disk := mount_disk
PROGRAM_TEST_EXPECT_mount_disk := 'exited with code 0'
PROGRAM_TEST_QEMU_FLAGS_mount_disk := \
	-drive format=raw,file=$(VSFS_TEST_DISK),if=ide,index=1 \
	-drive format=raw,file=$(FAT_TEST_DISK),if=ide,index=3

.PHONY: smoke-programs
smoke-programs: $(DISK) $(VSFS_TEST_DISK) $(FAT_TEST_DISK) $(RUST_PROGRAMS_DIR)/sse ## Run the program tests, each in its own boot
	@# The sse test only tests something if the compiler used SSE.
	$(CROSS_PREFIX)objdump -d $(RUST_PROGRAMS_DIR)/sse | grep -q xmm
	$(foreach test,$(PROGRAM_TESTS),\
	  $(MAKE) --no-print-directory KIDNEYOS_INIT=$(PROGRAM_TEST_INIT_$(test)) iso && \
	  $(if $(PROGRAM_TEST_FATAL_$(test)),SMOKE_FATAL='$(PROGRAM_TEST_FATAL_$(test))') \
	  $(if $(PROGRAM_TEST_KEYS_$(test)),SMOKE_KEYS='$(PROGRAM_TEST_KEYS_$(test))' \
	    SMOKE_KEYS_AFTER='$(PROGRAM_TEST_KEYS_AFTER_$(test))') \
	  build-support/qemu-smoke.bash $(QEMU) $(SMOKE_TIMEOUT) build/smoke-$(test).log \
	    $(PROGRAM_TEST_EXPECT_$(test)) -- $(QEMU_FLAGS) $(PROGRAM_TEST_QEMU_FLAGS_$(test)) && ) true
	@# Leave the default kernel built.
	$(MAKE) --no-print-directory iso

.PHONY: smoke
smoke: smoke-test ## Alias for smoke-test

# A second make, because KIDNEYOS_TEST chooses settings above.
.PHONY: ktest
ktest: ## Run the kernel tests in QEMU (KIDNEYOS_TEST=ktest smoke-test)
	$(MAKE) --no-print-directory KIDNEYOS_TEST=ktest smoke-test

# Has no dependency on the ISO: CI downloads it from another job.
.PHONY: smoke-test-iso
smoke-test-iso: $(DISK) ## Like smoke-test, but with the existing build/kidneyos.iso
	@test -f $(ISO) || { echo "$(ISO) does not exist; run 'make iso' first." >&2; exit 1; }
	$(SMOKE_TEST)

# The display library of Bochs. The X11 debugger GUI needs Linux; the empty value
# selects the default of Bochs.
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
docs: ## Build the documentation into build/docs
	mdbook build docs

.PHONY: docs-serve
docs-serve: ## Serve the documentation locally, rebuilding on changes
	mdbook serve docs

# Tests and Coverage

COVERAGE_DIR := $(PROJECT_DIR)/build/coverage
COVERAGE_STAMP := $(COVERAGE_DIR)/.tests-passed
TEST_BINARY_DIR := $(CARGO_TARGET_DIR)/x86_64-unknown-linux-gnu/debug

# The syscall stubs are excluded, because they would replace the functions of
# the C library with the same names. --config adds to the rustflags in
# .cargo/config.toml; RUSTFLAGS would replace them.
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
# warning if TOOL isn't installed, or fails if $CI is set.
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

# The output of mdsh depends on its version, so only the devShell's is used.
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
# The kernel is linted for its own target, where its hardware code is built. The
# rest of the workspace and the tests are linted for the host.
clippy: $(PROGRAMS) ## Run clippy on all Rust code, denying warnings
	cargo clippy --target $(KERNEL_TARGET) --package kidneyos --package kidneyos-shared -- -D warnings
	cargo clippy --target x86_64-unknown-linux-gnu --workspace --exclude kidneyos -- -D warnings
	cargo clippy --target x86_64-unknown-linux-gnu --workspace --exclude kidneyos-syscalls --tests -- -D warnings
	$(PROGRAMS_CARGO) clippy --workspace --all-targets -- -D warnings

.PHONY: check-fast
check-fast: check-fmt check-shellcheck check-mdsh check-actionlint ## Quick checks (run by the pre-commit hook)

.PHONY: check
check: check-fast programs clippy test iso ## Run check-fast, clippy and the tests, and build the ISO

# The commits to check. CI sets it to the commits of the pull request.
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
