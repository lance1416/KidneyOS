#include <kidneyos.h>

// Maps a file of PAGES pages, each with its own content, and checks every
// page through the mapping. Then maps the file again from its second page.
// Exits with 0 if all is well, and otherwise with a number that tells which
// check failed.

#define PAGE_SIZE 4096
#define PAGES 4

static uint8_t page[PAGE_SIZE];

// The byte at `index` of page `number`. No two pages have the same bytes.
static uint8_t expected(uintptr_t number, uintptr_t index) {
    return (uint8_t)(number * 37 + index * 13 + 1);
}

// Checks the mapped page at `addr`, which must be file page `number`, by
// reading it directly through the mapping. Exits with `code` if it differs.
static void check_page(const volatile uint8_t *addr, uintptr_t number, int code) {
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (addr[i] != expected(number, i)) exit(code);
    }
}

void _start() {
    int fd = open("/mmap", O_CREATE);
    if (fd < 0) exit(1);
    for (uintptr_t number = 0; number < PAGES; number++) {
        for (uintptr_t i = 0; i < PAGE_SIZE; i++) page[i] = expected(number, i);
        if (write(fd, page, PAGE_SIZE) != PAGE_SIZE) exit(2);
    }
    if (close(fd) != 0) exit(3);

    fd = open("/mmap", 0);
    if (fd < 0) exit(4);
    uint8_t *addr = (uint8_t *)0x12345000;
    uint8_t *result = mmap(addr, PAGES * PAGE_SIZE, PROT_READ, 0, fd, 0);
    if (result != addr) exit(5);
    for (uintptr_t number = 0; number < PAGES; number++) {
        check_page(result + number * PAGE_SIZE, number, 10 + (int)number);
    }

    // The same file from its second page.
    uint8_t *second = (uint8_t *)0x22345000;
    result = mmap(second, (PAGES - 1) * PAGE_SIZE, PROT_READ, 0, fd, PAGE_SIZE);
    if (result != second) exit(6);
    for (uintptr_t number = 1; number < PAGES; number++) {
        check_page(result + (number - 1) * PAGE_SIZE, number, 20 + (int)number);
    }

    exit(0);
}
