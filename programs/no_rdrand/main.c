// Checks getrandom on a CPU without RDRAND: it fails with ENOSYS. Exits with 0
// if it does, and with 1 otherwise.

#include <kidneyos.h>

int main(void) {
    int8_t buf[4];
    return getrandom(buf, sizeof(buf), 0) == -ENOSYS ? 0 : 1;
}
