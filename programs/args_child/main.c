// Checks the arguments that its parent, `args`, gives it. Exits with 0 if they
// are correct, with 100 if there are none, and otherwise with the line of the
// check that failed.

#include <kidneyos.h>

static int equal(const char *a, const char *b) {
    while (*a != 0 && *a == *b) a++, b++;
    return *a == *b;
}

int main(int argc, char **argv, char **envp) {
    if (argc == 0) return argv[0] == 0 && envp[0] == 0 ? 100 : __LINE__;
    if (argv[argc] != 0) return __LINE__;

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
