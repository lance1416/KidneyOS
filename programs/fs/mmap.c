#include <kidneyos.h>

// Maps a file of PAGES pages, from its start and from its second page, and
// checks the contents of the mappings. Exits with 0 on success, and with a
// different code for each failure.

#define PAGE_SIZE 4096
#define PAGES 4

static uint8_t page[PAGE_SIZE];

// The byte at `index` of page `number`. No two pages have the same bytes.
static uint8_t expected(uintptr_t number, uintptr_t index) {
    return (uint8_t)(number * 37 + index * 13 + 1);
}

// Exits with `code` if the page at `addr` is not page `number` of the file.
static void check_page(const volatile uint8_t *addr, uintptr_t number, int code) {
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (addr[i] != expected(number, i)) exit(code);
    }
}

int main(void) {
    int fd = open("/mmap", O_CREAT | O_WRONLY, 0666);
    if (fd < 0) return 1;
    for (uintptr_t number = 0; number < PAGES; number++) {
        for (uintptr_t i = 0; i < PAGE_SIZE; i++) page[i] = expected(number, i);
        if (write(fd, page, PAGE_SIZE) != PAGE_SIZE) return 2;
    }
    if (close(fd) != 0) return 3;

    fd = open("/mmap", O_RDONLY, 0);
    if (fd < 0) return 4;
    uint8_t *addr = (uint8_t *)0x12345000;
    uint8_t *result = mmap(addr, PAGES * PAGE_SIZE, PROT_READ, MAP_PRIVATE, fd, 0);
    if (result != addr) return 5;
    for (uintptr_t number = 0; number < PAGES; number++) {
        check_page(result + number * PAGE_SIZE, number, 10 + (int)number);
    }

    // The same file from its second page.
    uint8_t *second = (uint8_t *)0x22345000;
    result = mmap(second, (PAGES - 1) * PAGE_SIZE, PROT_READ, MAP_PRIVATE, fd, PAGE_SIZE);
    if (result != second) return 6;
    for (uintptr_t number = 1; number < PAGES; number++) {
        check_page(result + (number - 1) * PAGE_SIZE, number, 20 + (int)number);
    }

    return 0;
}
