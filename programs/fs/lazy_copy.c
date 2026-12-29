#include <kidneyos.h>

// Checks that read() and write() accept buffers in pages of a file mapping
// that are not mapped yet. Exits with 0 on success, and otherwise with the line
// of the check that failed.

#define PAGE_SIZE 4096
#define PAGES 4

static uint8_t page[PAGE_SIZE];

// The byte at `index` of the file's pages.
static uint8_t expected(uintptr_t index) {
    return (uint8_t)(index * 7 + 3);
}

int main(void) {
    int fd = open("/lazy", O_CREAT | O_WRONLY, 0666);
    if (fd < 0) return __LINE__;
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) page[i] = expected(i);
    for (int copy = 0; copy < PAGES; copy++) {
        if (write(fd, page, PAGE_SIZE) != PAGE_SIZE) return __LINE__;
    }
    if (close(fd) != 0) return __LINE__;

    fd = open("/lazy", O_RDONLY, 0);
    if (fd < 0) return __LINE__;
    uint8_t *addr = (uint8_t *)0x13579000;
    uint8_t *map = mmap(addr, PAGES * PAGE_SIZE, PROT_READ | PROT_WRITE, MAP_PRIVATE, fd, 0);
    if (map != addr) return __LINE__;

    // write() from the first page, which is not mapped yet.
    int out = open("/lazy_out", O_CREAT | O_WRONLY, 0666);
    if (out < 0) return __LINE__;
    if (write(out, map, PAGE_SIZE) != PAGE_SIZE) return __LINE__;

    // read() into the second page, which is not mapped yet.
    if (lseek(fd, 0, SEEK_SET) != 0) return __LINE__;
    if (read(fd, map + PAGE_SIZE, PAGE_SIZE) != PAGE_SIZE) return __LINE__;
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (map[PAGE_SIZE + i] != expected(i)) return __LINE__;
    }

    // read() into a buffer that starts in the third page, which the access here
    // maps, and ends in the fourth, which is not mapped yet.
    if (((volatile uint8_t *)map)[2 * PAGE_SIZE] != expected(0)) return __LINE__;
    uint8_t *across = map + 3 * PAGE_SIZE - 100;
    if (lseek(fd, 0, SEEK_SET) != 0) return __LINE__;
    if (read(fd, across, 200) != 200) return __LINE__;
    for (uintptr_t i = 0; i < 200; i++) {
        if (across[i] != expected(i)) return __LINE__;
    }

    // The data that write() took from the first page.
    if (close(out) != 0) return __LINE__;
    out = open("/lazy_out", O_RDONLY, 0);
    if (out < 0) return __LINE__;
    if (read(out, page, PAGE_SIZE) != PAGE_SIZE) return __LINE__;
    for (uintptr_t i = 0; i < PAGE_SIZE; i++) {
        if (page[i] != expected(i)) return __LINE__;
    }

    // A page outside every mapping gives EFAULT.
    if (read(fd, (uint8_t *)0x23579000, 1) != -EFAULT) return __LINE__;
    if (write(out, (const uint8_t *)0x23579000, 1) != -EFAULT) return __LINE__;

    return 0;
}
