// Checks getrandom on a CPU without RDRAND: it fails with ENOSYS. Exits with 0
// if it does, and with 1 otherwise.

#include <kidneyos.h>

void _start() {
    int8_t buf[4];
    exit(getrandom(buf, sizeof(buf), 0) == -ENOSYS ? 0 : 1);
}
