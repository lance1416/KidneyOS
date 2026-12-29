// Prints a byte that is not UTF-8, and then each line that the user types, until
// Ctrl-D. Exits with 0, or with the line of the check that failed.

#include <kidneyos.h>

#define PREFIX_SIZE 6

int main(void) {
    static const char message[] = "Raw byte: \xFF.\nType lines, and then Ctrl-D\n";
    char line[200] = "line: ";
    int length = PREFIX_SIZE;

    if (write(1, message, sizeof message - 1) < 0) return __LINE__;
    for (;;) {
        // Less than most lines: the next read gives the rest.
        char part[4];
        int size = read(0, part, sizeof part);
        if (size < 0) return __LINE__;
        if (size == 0) return length == PREFIX_SIZE ? 0 : __LINE__;
        for (int i = 0; i < size; i++) {
            if (length == sizeof line) return __LINE__;
            line[length++] = part[i];
        }
        if (line[length - 1] == '\n') {
            if (write(1, line, length) != length) return __LINE__;
            length = PREFIX_SIZE;
        }
    }
}
