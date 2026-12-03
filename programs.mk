# User programs (programs/*). Included by the Makefile, but also usable on its
# own from the repository root: `make -f programs.mk`.

PROJECT_DIR ?= $(patsubst %/,%,$(dir $(realpath $(lastword $(MAKEFILE_LIST)))))
# Prefix of the x86_64 binutils and gcc: none on x86_64 hosts, where they're
# the native ones.
CROSS_PREFIX ?= $(if $(filter x86_64,$(shell uname -m)),,x86_64-unknown-linux-gnu-)

# Rust programs use the standard target (with SSE, which the kernel saves).
PROGRAMS_TRIPLE := x86_64-unknown-linux-gnu

# Only when used on its own; the Makefile sets its own default goal first.
ifeq ($(.DEFAULT_GOAL),)
.DEFAULT_GOAL := programs
endif

include $(PROJECT_DIR)/syscalls.mk

# SYSCALL_INSN=syscall (see syscalls.mk) for the Rust programs too.
PROGRAMS_FEATURES := $(if $(filter syscall,$(SYSCALL_INSN)),--features kidneyos-syscalls/syscall-insn)

# $(call cargo-deps,FILE.d): the prerequisites listed in the cargo dep-info file
# FILE.d that still exist. Cargo's .d files keep listing source files that have
# since been deleted or moved, which would make make fail with "No rule to make
# target"; dropping them is safe, since removing a source file always changes
# another one that is still listed (the one with the `mod` declaration).
cargo-deps = $(wildcard $(filter-out %:,$(shell cat $(1) 2>/dev/null)))

# Rust programs: one cargo workspace (programs/Cargo.toml) built for
# x86_64-unknown-linux-gnu. The kernel and execve include_bytes!() binaries from
# here, so this location deliberately ignores CARGO_TARGET_DIR.
PROGRAMS_TARGET_DIR := $(PROJECT_DIR)/build/programs
RUST_PROGRAMS_DIR := $(PROGRAMS_TARGET_DIR)/$(PROGRAMS_TRIPLE)/release
RUST_PROGRAMS := bad_syscalls bss example_rust execve pipes prot_fault sse user_gp waitpid
# Cargo reads programs/.cargo/config.toml only when it is run from programs/.
PROGRAMS_CARGO := cd $(PROJECT_DIR)/programs && CARGO_TARGET_DIR=$(PROGRAMS_TARGET_DIR) cargo
PROGRAMS_CARGO_INPUTS := $(addprefix $(PROJECT_DIR)/programs/,Cargo.toml Cargo.lock .cargo/config.toml) \
	$(SYSCALL_SOURCES)

# C and assembly programs, built without cargo.
NATIVE_PROGRAMS_DIR := $(PROGRAMS_TARGET_DIR)/bin
C_PROGRAMS := example_c basic mmap lazy_copy
ASM_PROGRAMS := exit syscall_abi
# Static, non-PIE executables like the Rust ones. The kernel starts programs
# with the stack 16-byte aligned (as the ABI specifies for the entry point),
# but the C programs' `_start` is a function, which expects a return address
# on the stack: -mstackrealign realigns it.
# The stub library is linked without `core`, so the linker must drop its unused
# functions: in a debug build, they can refer to core's panic functions.
C_FLAGS := -ffreestanding -fno-stack-protector -nostdlib -nostartfiles -e _start \
	-static -no-pie -Wl,--gc-sections -mstackrealign -I $(SYSCALL_INCLUDE)

PROGRAMS := $(addprefix $(RUST_PROGRAMS_DIR)/,$(RUST_PROGRAMS)) \
	$(addprefix $(NATIVE_PROGRAMS_DIR)/,$(C_PROGRAMS) $(ASM_PROGRAMS))

.PHONY: programs
programs: $(PROGRAMS) ## Build every user program into build/programs

# Each binary depends on its own manifest and sources; once it has been built,
# cargo's dep-info file also lists everything else it was built from (the
# syscalls crate, include_bytes!() inputs, ...).
define rust-program
$(RUST_PROGRAMS_DIR)/$(1): $(PROGRAMS_CARGO_INPUTS) $(PROJECT_DIR)/programs/$(1)/Cargo.toml \
		$(wildcard $(PROJECT_DIR)/programs/$(1)/build.rs $(PROJECT_DIR)/programs/$(1)/src/*.rs) \
		$(call cargo-deps,$(RUST_PROGRAMS_DIR)/$(1).d)
	$$(PROGRAMS_CARGO) build --release --package $(1) $$(PROGRAMS_FEATURES)
endef
$(foreach p,$(RUST_PROGRAMS),$(eval $(call rust-program,$(p))))

# execve embeds example_rust's binary, so it has to be built after it.
$(RUST_PROGRAMS_DIR)/execve: $(RUST_PROGRAMS_DIR)/example_rust

# $(call c-program,NAME,SOURCE)
define c-program
$(NATIVE_PROGRAMS_DIR)/$(1): $(PROJECT_DIR)/programs/$(2) $(SYSCALL_LIB)
	mkdir -p $$(dir $$@)
	$$(CROSS_PREFIX)gcc $$< -o $$@ $$(SYSCALL_LIB) $$(C_FLAGS)
endef
$(eval $(call c-program,example_c,example_c/main.c))
$(eval $(call c-program,basic,fs/basic.c))
$(eval $(call c-program,mmap,fs/mmap.c))
$(eval $(call c-program,lazy_copy,fs/lazy_copy.c))

define asm-program
$(NATIVE_PROGRAMS_DIR)/$(1): $(PROJECT_DIR)/programs/$(1)/$(1).S
	mkdir -p $$(dir $$@)
	$$(CROSS_PREFIX)as -o $$@.o $$<
	$$(CROSS_PREFIX)ld -o $$@ $$@.o
endef
$(foreach p,$(ASM_PROGRAMS),$(eval $(call asm-program,$(p))))

.PHONY: clean-programs
clean-programs: clean-syscall ## Remove all built user programs
	rm -rf $(PROGRAMS_TARGET_DIR)

.PHONY: clean
clean:: clean-programs
	@:

# frame_leak (WS-M) embeds frame_leak_round's binary, so it has to be built
# after it.
RUST_PROGRAMS += frame_leak_round frame_leak
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,frame_leak_round frame_leak)
$(foreach p,frame_leak_round frame_leak,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,frame_leak_round frame_leak)
$(RUST_PROGRAMS_DIR)/frame_leak: $(RUST_PROGRAMS_DIR)/frame_leak_round

# pipe_eof (WS-F): a read from a pipe with no write end returns end of file.
RUST_PROGRAMS += pipe_eof
PROGRAMS += $(RUST_PROGRAMS_DIR)/pipe_eof
$(eval $(call rust-program,pipe_eof))
programs: $(RUST_PROGRAMS_DIR)/pipe_eof

# process_model (WS-E) embeds process_child's binary, and waitpid embeds
# example_rust's, so they have to be built after them.
RUST_PROGRAMS += process_child process_model
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,process_child process_model)
$(foreach p,process_child process_model,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,process_child process_model)
$(RUST_PROGRAMS_DIR)/process_model: $(RUST_PROGRAMS_DIR)/process_child
$(RUST_PROGRAMS_DIR)/waitpid: $(RUST_PROGRAMS_DIR)/example_rust

# syscall_preempt (WS-S2) embeds syscall_preempt_child's binary, so it has to
# be built after it.
RUST_PROGRAMS += syscall_preempt_child syscall_preempt
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,syscall_preempt_child syscall_preempt)
$(foreach p,syscall_preempt_child syscall_preempt,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,syscall_preempt_child syscall_preempt)
$(RUST_PROGRAMS_DIR)/syscall_preempt: $(RUST_PROGRAMS_DIR)/syscall_preempt_child

# syscall_insn (WS-X) enters the kernel with the `syscall` instruction, and
# embeds example_rust's binary to start as its child.
RUST_PROGRAMS += syscall_insn
PROGRAMS += $(RUST_PROGRAMS_DIR)/syscall_insn
$(eval $(call rust-program,syscall_insn))
programs: $(RUST_PROGRAMS_DIR)/syscall_insn
$(RUST_PROGRAMS_DIR)/syscall_insn: $(RUST_PROGRAMS_DIR)/example_rust
