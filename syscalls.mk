# The syscall stub library that the C user programs link against. Included by
# programs.mk, which sets PROJECT_DIR.

SYSCALL_LIB := $(PROJECT_DIR)/build/syscalls/libkidneyos_syscalls.rlib
SYSCALL_INCLUDE := $(PROJECT_DIR)/syscalls/include
SYSCALL_SOURCES := $(addprefix $(PROJECT_DIR)/syscalls/,Cargo.toml build.rs bindgen.toml) \
	$(wildcard $(PROJECT_DIR)/syscalls/src/*.rs)

# The instruction that the syscall stubs use: int (`int 0x80`) or syscall. The
# stamp file changes with it, so that the stubs and the programs are rebuilt.
SYSCALL_INSN ?= int
ifeq ($(filter int syscall,$(SYSCALL_INSN)),)
$(error Unknown SYSCALL_INSN: $(SYSCALL_INSN) (expected int or syscall))
endif
SYSCALL_INSN_STAMP := $(PROJECT_DIR)/build/syscall-insn
$(shell mkdir -p $(PROJECT_DIR)/build && \
	{ [ "$$(cat $(SYSCALL_INSN_STAMP) 2>/dev/null)" = $(SYSCALL_INSN) ] || \
	echo $(SYSCALL_INSN) > $(SYSCALL_INSN_STAMP); })
SYSCALL_SOURCES += $(SYSCALL_INSN_STAMP)
SYSCALL_FEATURES := $(if $(filter syscall,$(SYSCALL_INSN)),--features syscall-insn)

# The path of the rlib depends on the cargo version, so it is taken from cargo's
# JSON messages.
$(SYSCALL_LIB): $(SYSCALL_SOURCES)
	mkdir -p $(dir $@)
	cd $(PROJECT_DIR)/syscalls && cargo build $(SYSCALL_FEATURES) --message-format=json-render-diagnostics > $@.json
	cp "$$(grep -o '"[^"]*/libkidneyos_syscalls[-0-9a-f]*\.rlib"' $@.json | head -n 1 | tr -d '"')" $@
	rm -f $@.json

.PHONY: clean-syscall
clean-syscall: ## Remove the syscall stub library built for the C programs
	rm -rf $(dir $(SYSCALL_LIB))
