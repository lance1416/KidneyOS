// Checks the arguments that its parent, `args`, gives it, and the auxiliary
// vector. Exits with 0 if they
// are correct, with 100 if there are none, and otherwise with the line of the
// check that failed.

#include <kidneyos.h>

static int equal(const char *a, const char *b) {
    while (*a != 0 && *a == *b) a++, b++;
    return *a == *b;
}

extern const char _start[];
// The linker defines it.
extern const char __ehdr_start[];

// Checks the auxiliary vector, which follows the null of `envp`. Returns 0, or
// the line of the check that failed.
static int check_vector(char **envp) {
    while (*envp != 0) envp++;
    const uint64_t *entry = (const uint64_t *)(envp + 1);
    uint64_t values[AT_EXECFN + 1];
    for (int i = 0; i <= AT_EXECFN; i++) values[i] = 1;
    for (; entry[0] != AT_NULL; entry += 2) {
        if (entry[0] > AT_EXECFN) return __LINE__;
        values[entry[0]] = entry[1];
    }

    if (values[AT_PAGESZ] != 4096) return __LINE__;
    if (values[AT_ENTRY] != (uint64_t)_start) return __LINE__;
    // The program headers follow the ELF header, which has 64 bytes.
    if (values[AT_PHDR] != (uint64_t)__ehdr_start + 64) return __LINE__;
    if (values[AT_PHENT] != 56) return __LINE__;
    if (values[AT_PHNUM] != *(const uint16_t *)(__ehdr_start + 56)) return __LINE__;
    if (values[AT_UID] != 0 || values[AT_EUID] != 0) return __LINE__;
    if (values[AT_GID] != 0 || values[AT_EGID] != 0) return __LINE__;
    if (values[AT_SECURE] != 0) return __LINE__;
    if (!equal((const char *)values[AT_EXECFN], "/args_child")) return __LINE__;
    const uint8_t *random = (const uint8_t *)values[AT_RANDOM];
    int bits = 0;
    for (int i = 0; i < 16; i++) bits |= random[i];
    if (bits == 0) return __LINE__;
    return 0;
}

int main(int argc, char **argv, char **envp) {
    if (argc == 0) return argv[0] == 0 && envp[0] == 0 ? 100 : __LINE__;
    if (argv[argc] != 0) return __LINE__;
    int failed_line = check_vector(envp);
    if (failed_line != 0) return failed_line;

    if (argc == 2 && equal(argv[1], "exec")) {
        const char *new_argv[] = {argv[0], "one", "two words", "", 0};
        execve(argv[0], new_argv, (const char *const *)envp);
        return __LINE__;
    }

    // An argument that is longer than a page.
    if (argc == 3 && equal(argv[1], "long")) {
        int length = 0;
        while (argv[2][length] == 'a') length++;
        return argv[2][length] == 0 && length == 100000 ? 0 : __LINE__;
    }

    if (argc != 4) return __LINE__;
    if (!equal(argv[0], "/args_child")) return __LINE__;
    if (!equal(argv[1], "one")) return __LINE__;
    if (!equal(argv[2], "two words")) return __LINE__;
    if (!equal(argv[3], "")) return __LINE__;
    if (envp[0] == 0 || !equal(envp[0], "KEY=value")) return __LINE__;
    if (envp[1] == 0 || !equal(envp[1], "EMPTY=")) return __LINE__;
    if (envp[2] != 0) return __LINE__;
    return 0;
}
