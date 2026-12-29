# The user programs (programs/*). Included by the Makefile, and also usable on
# its own from the repository root: `make -f programs.mk`.

PROJECT_DIR ?= $(patsubst %/,%,$(dir $(realpath $(lastword $(MAKEFILE_LIST)))))
# Prefix of the x86_64 binutils and gcc.
CROSS_PREFIX ?= $(if $(filter x86_64,$(shell uname -m)),,x86_64-unknown-linux-gnu-)

PROGRAMS_TRIPLE := x86_64-unknown-linux-gnu

# When used on its own. The Makefile sets its default goal first.
ifeq ($(.DEFAULT_GOAL),)
.DEFAULT_GOAL := programs
endif

include $(PROJECT_DIR)/syscalls.mk

# The Rust programs use SYSCALL_INSN (see syscalls.mk) too.
PROGRAMS_FEATURES := $(if $(filter int,$(SYSCALL_INSN)),--features kidneyos-syscalls/int80)

# $(call cargo-deps,FILE.d): the prerequisites in the cargo dep-info file FILE.d
# that exist. A deleted source file stays in FILE.d until the next build.
cargo-deps = $(wildcard $(filter-out %:,$(shell cat $(1) 2>/dev/null)))

# The Rust programs are one cargo workspace (programs/Cargo.toml). Other code
# embeds binaries from this directory, so it doesn't follow CARGO_TARGET_DIR.
PROGRAMS_TARGET_DIR := $(PROJECT_DIR)/build/programs
RUST_PROGRAMS_DIR := $(PROGRAMS_TARGET_DIR)/$(PROGRAMS_TRIPLE)/release
RUST_PROGRAMS := bad_syscalls bss example_rust execve pipes prot_fault sse user_gp waitpid
# Cargo reads programs/.cargo/config.toml only when it runs in programs/.
PROGRAMS_CARGO := cd $(PROJECT_DIR)/programs && CARGO_TARGET_DIR=$(PROGRAMS_TARGET_DIR) cargo
PROGRAMS_CARGO_INPUTS := $(addprefix $(PROJECT_DIR)/programs/,Cargo.toml Cargo.lock .cargo/config.toml) \
	$(SYSCALL_SOURCES)

# The C and assembly programs.
NATIVE_PROGRAMS_DIR := $(PROGRAMS_TARGET_DIR)/bin
C_PROGRAMS := example_c basic mmap lazy_copy mount_disk no_rdrand keyboard
ASM_PROGRAMS := exit syscall_abi
# --gc-sections: the stub library is linked without `core`, and its unused
# functions can refer to `core`.
C_FLAGS := -ffreestanding -fno-stack-protector -nostdlib -nostartfiles -e _start \
	-static -no-pie -Wl,--gc-sections -I $(SYSCALL_INCLUDE)

PROGRAMS := $(addprefix $(RUST_PROGRAMS_DIR)/,$(RUST_PROGRAMS)) \
	$(addprefix $(NATIVE_PROGRAMS_DIR)/,$(C_PROGRAMS) $(ASM_PROGRAMS))

.PHONY: programs
programs: $(PROGRAMS) ## Build every user program into build/programs

# $(call rust-program,NAME): the dep-info file adds the dependencies outside the
# package after the first build.
define rust-program
$(RUST_PROGRAMS_DIR)/$(1): $(PROGRAMS_CARGO_INPUTS) $(PROJECT_DIR)/programs/$(1)/Cargo.toml \
		$(wildcard $(PROJECT_DIR)/programs/$(1)/build.rs $(PROJECT_DIR)/programs/$(1)/src/*.rs) \
		$(call cargo-deps,$(RUST_PROGRAMS_DIR)/$(1).d)
	$$(PROGRAMS_CARGO) build --release --package $(1) $$(PROGRAMS_FEATURES)
endef
$(foreach p,$(RUST_PROGRAMS),$(eval $(call rust-program,$(p))))

# A program that embeds the binary of another program is built after it.
$(RUST_PROGRAMS_DIR)/execve: $(RUST_PROGRAMS_DIR)/example_rust

# The entry point of the C programs, which calls main().
CRT0 := $(NATIVE_PROGRAMS_DIR)/crt0.o
$(CRT0): $(PROJECT_DIR)/programs/crt0.S
	mkdir -p $(dir $@)
	$(CROSS_PREFIX)as -o $@ $<

# $(call c-program,NAME,SOURCE[,FLAGS]): FLAGS replace C_FLAGS.
define c-program
$(NATIVE_PROGRAMS_DIR)/$(1): $(PROJECT_DIR)/programs/$(2) $(CRT0) $(SYSCALL_LIB)
	mkdir -p $$(dir $$@)
	$$(CROSS_PREFIX)gcc $$(CRT0) $$< -o $$@ $$(SYSCALL_LIB) $(or $(3),$(C_FLAGS))
endef
$(eval $(call c-program,example_c,example_c/main.c))
$(eval $(call c-program,basic,fs/basic.c))
$(eval $(call c-program,mmap,fs/mmap.c))
$(eval $(call c-program,lazy_copy,fs/lazy_copy.c))
$(eval $(call c-program,mount_disk,fs/mount_disk.c))
$(eval $(call c-program,no_rdrand,no_rdrand/main.c))
$(eval $(call c-program,keyboard,keyboard/main.c))

# $(call asm-program,NAME)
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

# frame_leak embeds frame_leak_round.
RUST_PROGRAMS += frame_leak_round frame_leak
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,frame_leak_round frame_leak)
$(foreach p,frame_leak_round frame_leak,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,frame_leak_round frame_leak)
$(RUST_PROGRAMS_DIR)/frame_leak: $(RUST_PROGRAMS_DIR)/frame_leak_round

RUST_PROGRAMS += pipe_eof
PROGRAMS += $(RUST_PROGRAMS_DIR)/pipe_eof
$(eval $(call rust-program,pipe_eof))
programs: $(RUST_PROGRAMS_DIR)/pipe_eof

RUST_PROGRAMS += mmap_anon mmap_rules
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,mmap_anon mmap_rules)
$(foreach p,mmap_anon mmap_rules,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,mmap_anon mmap_rules)

# mmap_oom embeds mmap_oom_child.
RUST_PROGRAMS += mmap_oom_child mmap_oom
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,mmap_oom_child mmap_oom)
$(foreach p,mmap_oom_child mmap_oom,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,mmap_oom_child mmap_oom)
$(RUST_PROGRAMS_DIR)/mmap_oom: $(RUST_PROGRAMS_DIR)/mmap_oom_child

# process_model embeds process_child, and waitpid embeds example_rust.
RUST_PROGRAMS += process_child process_model
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,process_child process_model)
$(foreach p,process_child process_model,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,process_child process_model)
$(RUST_PROGRAMS_DIR)/process_model: $(RUST_PROGRAMS_DIR)/process_child
$(RUST_PROGRAMS_DIR)/waitpid: $(RUST_PROGRAMS_DIR)/example_rust

# syscall_preempt embeds syscall_preempt_child.
RUST_PROGRAMS += syscall_preempt_child syscall_preempt
PROGRAMS += $(addprefix $(RUST_PROGRAMS_DIR)/,syscall_preempt_child syscall_preempt)
$(foreach p,syscall_preempt_child syscall_preempt,$(eval $(call rust-program,$(p))))
programs: $(addprefix $(RUST_PROGRAMS_DIR)/,syscall_preempt_child syscall_preempt)
$(RUST_PROGRAMS_DIR)/syscall_preempt: $(RUST_PROGRAMS_DIR)/syscall_preempt_child

# syscall_insn embeds example_rust.
RUST_PROGRAMS += syscall_insn
PROGRAMS += $(RUST_PROGRAMS_DIR)/syscall_insn
$(eval $(call rust-program,syscall_insn))
programs: $(RUST_PROGRAMS_DIR)/syscall_insn
$(RUST_PROGRAMS_DIR)/syscall_insn: $(RUST_PROGRAMS_DIR)/example_rust

# args embeds args_child, a C program.
C_PROGRAMS += args_child
RUST_PROGRAMS += args
PROGRAMS += $(NATIVE_PROGRAMS_DIR)/args_child $(RUST_PROGRAMS_DIR)/args
$(eval $(call c-program,args_child,args_child/main.c))
$(eval $(call rust-program,args))
programs: $(NATIVE_PROGRAMS_DIR)/args_child $(RUST_PROGRAMS_DIR)/args
$(RUST_PROGRAMS_DIR)/args: $(NATIVE_PROGRAMS_DIR)/args_child

# pie is a static position-independent executable.
C_PROGRAMS += pie
PROGRAMS += $(NATIVE_PROGRAMS_DIR)/pie
$(eval $(call c-program,pie,pie/main.c,$(filter-out -static -no-pie,$(C_FLAGS)) -fPIE -static-pie))
programs: $(NATIVE_PROGRAMS_DIR)/pie
