// Checks that a static position-independent executable (PIE) runs. The kernel
// loads it at an address of its choice, and the program relocates itself. Exits
// with 0 on success, and otherwise with the line of the check that failed.

#include <kidneyos.h>

struct dynamic {
    int64_t tag;
    uint64_t value;
};

struct relocation {
    uint64_t offset;
    uint64_t info;
    uint64_t addend;
};

#define DT_NULL 0
#define DT_RELA 7
#define DT_RELASZ 8
#define R_X86_64_RELATIVE 8

// The linker defines both. The file is linked at address 0.
extern const char __ehdr_start[] __attribute__((visibility("hidden")));
extern const struct dynamic _DYNAMIC[] __attribute__((visibility("hidden")));

static int value = 7;
// Holds an address, so it needs a relocation.
static int *volatile pointer = &value;

int main(void) {
    uint64_t base = (uint64_t)__ehdr_start;
    if (base == 0) return __LINE__;
    if ((uint64_t)pointer != (uint64_t)&value - base) return __LINE__;

    uint64_t table = 0, size = 0;
    for (const struct dynamic *entry = _DYNAMIC; entry->tag != DT_NULL; entry++) {
        if (entry->tag == DT_RELA) table = entry->value;
        if (entry->tag == DT_RELASZ) size = entry->value;
    }
    if (size == 0) return __LINE__;
    const struct relocation *relocations = (const struct relocation *)(base + table);
    for (uint64_t i = 0; i < size / sizeof(*relocations); i++) {
        if (relocations[i].info != R_X86_64_RELATIVE) return __LINE__;
        *(uint64_t *)(base + relocations[i].offset) = base + relocations[i].addend;
    }

    if (pointer != &value || *pointer != 7) return __LINE__;
    return 0;
}
