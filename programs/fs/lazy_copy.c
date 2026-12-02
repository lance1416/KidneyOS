#include <kidneyos.h>

// Passes user pages that are mapped but not touched yet to read() and
// write(): the pages of a memory-mapped file, which are faulted in on their
// first access. The kernel must fault them in, as a page fault in user mode
// does, and not fail with EFAULT. That includes a buffer that starts in a
// mapped page and ends in an untouched one. Exits with 0 if all is well, and otherwise
// with the line of the check that failed.

#define PAGE_SIZE 4096
#define PAGES 4

static uint8_t page[PAGE_SIZE];

// The byte at `index` of the file's pages.
static uint8_t expected(uintptr_t index) {
    return (uint8_t)(index * 7 + 3);
}

void _start() {
    int fd = open("/lazy", O_CREATE);
    if (fd < 0) exit(__LINE__);
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) page[i] = expected(i);
    for (int copy = 0; copy < PAGES; copy++) {
        if (write(fd, page, PAGE_SIZE) != PAGE_SIZE) exit(__LINE__);
    }
    if (close(fd) != 0) exit(__LINE__);

    fd = open("/lazy", 0);
    if (fd < 0) exit(__LINE__);
    uint8_t *addr = (uint8_t *)0x13579000;
    uint8_t *map = mmap(addr, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE, 0, fd, 0);
    if (map != addr) exit(__LINE__);

    // write() from the first page, untouched: the kernel reads it.
    int out = open("/lazy_out", O_CREATE);
    if (out < 0) exit(__LINE__);
    if (write(out, map, PAGE_SIZE) != PAGE_SIZE) exit(__LINE__);

    // read() into the second page, untouched: the kernel writes it.
    if (lseek(fd, 0, SEEK_SET) != 0) exit(__LINE__);
    if (read(fd, map + PAGE_SIZE, PAGE_SIZE) != PAGE_SIZE) exit(__LINE__);
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (map[PAGE_SIZE + i] != expected(i)) exit(__LINE__);
    }

    // read() into a buffer that starts at the end of the third page (mapped
    // by the access here) and ends in the fourth (untouched).
    if (((volatile uint8_t *)map)[2 * PAGE_SIZE] != expected(0)) exit(__LINE__);
    uint8_t *across = map + 3 * PAGE_SIZE - 100;
    if (lseek(fd, 0, SEEK_SET) != 0) exit(__LINE__);
    if (read(fd, across, 200) != 200) exit(__LINE__);
    for (uintptr_t i = 0; i < 200; i++) {
        if (across[i] != expected(i)) exit(__LINE__);
    }

    // What write() took from the first page.
    if (close(out) != 0) exit(__LINE__);
    out = open("/lazy_out", 0);
    if (out < 0) exit(__LINE__);
    if (read(out, page, PAGE_SIZE) != PAGE_SIZE) exit(__LINE__);
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (page[i] != expected(i)) exit(__LINE__);
    }

    // A page that no mapping covers still gives EFAULT.
    if (read(fd, (uint8_t *)0x23579000, 1) != -EFAULT) exit(__LINE__);
    if (write(out, (const uint8_t *)0x23579000, 1) != -EFAULT) exit(__LINE__);

    exit(0);
}
