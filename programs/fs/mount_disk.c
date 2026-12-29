#include <kidneyos.h>

// Mounts a VSFS disk (hdb) and a FAT-16 disk (hdd), and reads their files.
// Exits with 0 on success, and otherwise with the line of the check that
// failed.

#define PAGE_SIZE 4096
#define DISK_TIMEOUT_SECONDS 60

static int64_t seconds(void) {
    struct timespec now;
    if (clock_gettime(CLOCK_MONOTONIC, &now) != 0) exit(__LINE__);
    return now.tv_sec;
}

// Mounts `device`, after the disk driver has registered it.
static int mount_when_ready(const char *device, const char *target, const char *type) {
    int64_t end = seconds() + DISK_TIMEOUT_SECONDS;
    int status;
    while ((status = mount(device, target, type, 0, 0)) == -ENODEV && seconds() < end) {
        sched_yield();
    }
    return status;
}

// Whether the `size` bytes at `data` are the string `expected`.
static int equal(const char *data, int size, const char *expected) {
    for (int i = 0; i < size; i++) {
        if (expected[i] == 0 || data[i] != expected[i]) return 0;
    }
    return expected[size] == 0;
}

static int file_contains(const char *path, const char *expected) {
    char data[100];
    int fd = open(path, O_RDONLY, 0);
    if (fd < 0) return 0;
    int size = read(fd, data, sizeof data);
    return close(fd) == 0 && size >= 0 && equal(data, size, expected);
}

int main(void) {
    const char *text = "Congratulations - you read a file!\n";

    if (mkdir("/vsfs", 0777) != 0 || mkdir("/fat", 0777) != 0) return __LINE__;
    if (mount_when_ready("hdd", "/fat", "fat") != 0) return __LINE__;
    if (mount_when_ready("hdb", "/vsfs", "vsfs") != 0) return __LINE__;

    if (!file_contains("/fat/a", "file a\n")) return __LINE__;
    if (!file_contains("/fat/d/f", "inner file\n")) return __LINE__;
    if (!file_contains("/vsfs/onefile.txt", text)) return __LINE__;

    // A page fault reads the file from the disk.
    int fd = open("/vsfs/onefile.txt", O_RDONLY, 0);
    if (fd < 0) return __LINE__;
    char *map = mmap(0, PAGE_SIZE, PROT_READ, MAP_PRIVATE, fd, 0);
    if ((intptr_t)map < 0) return __LINE__;
    if (!equal(map, 35, text)) return __LINE__;
    if (munmap(map, PAGE_SIZE) != 0 || close(fd) != 0) return __LINE__;

    // FAT is read only.
    if (open("/fat/new", O_CREAT | O_WRONLY, 0666) != -EROFS) return __LINE__;

    if (umount("/fat") != 0 || umount("/vsfs") != 0) return __LINE__;
    if (open("/fat/a", O_RDONLY, 0) != -ENOENT) return __LINE__;

    if (mount("hdz", "/fat", "fat", 0, 0) != -ENODEV) return __LINE__;
    if (mount("hdb", "/fat", "ext2", 0, 0) != -ENODEV) return __LINE__;
    // The disk has a different file system.
    if (mount("hdd", "/vsfs", "vsfs", 0, 0) != -EINVAL) return __LINE__;
    // The disk can be mounted again.
    if (mount("hdb", "/vsfs", "vsfs", 0, 0) != 0) return __LINE__;
    if (!file_contains("/vsfs/onefile.txt", text)) return __LINE__;

    return 0;
}
