// Checks the file system calls. Exits with 0 on success.

#include <kidneyos.h>
#include <stddef.h>

static void print(const char *s) {
    size_t len;
    for (len = 0; s[len]; len++);
    write(1, s, len);
}

int check(int status) {
    if (status < 0) exit(status);
    return status;
}

int main(void) {
    const char *test_data = "test data";
    char buf[10] = {0};
    int status;
    int fd = check(open("/foo", O_CREATE));
    check(write(fd, test_data, 9));
    check(close(fd));
    fd = check(open("/foo", 0));
    if (check(lseek(fd, 1, SEEK_SET)) != 1) return __LINE__;
    if (check(read(fd, buf, 10)) != 8) return __LINE__;
    for (int i = 0; i < 8; i++) {
        if (buf[i] != test_data[i + 1])
            return ~(i << 8 | (uint8_t)buf[i]);
    }
    check(close(fd));
    check(mkdir("/d"));
    check(mount("", "/d", "tmpfs"));
    check(chdir("/d"));
    if (unlink("/d/askdfjh") != -ENOENT) return __LINE__;
    if (unlink("/e/askdfjh") != -ENOENT) return __LINE__;
    check(getcwd(buf, 3));
    if (buf[0] != '/' || buf[1] != 'd' || buf[2] != 0) return __LINE__;
    fd = check(open("file", O_CREATE));
    check(link("file", "hardlink"));
    check(symlink("file", "symlink"));
    struct Stat file_info = {0};
    check(write(fd, "hello", 5));
    check(ftruncate(fd, 4));
    check(fstat(fd, &file_info));
    check(close(fd));
    if (file_info.size != 4) return __LINE__;
    if (file_info.type != S_REGULAR_FILE) return __LINE__;
    struct Stat hardlink_info = {0}, symlink_info = {0};
    int hardlink_fd = check(open("hardlink", 0));
    check(fstat(hardlink_fd, &hardlink_info));
    check(close(hardlink_fd));
    int symlink_fd = check(open("symlink", 0));
    check(fstat(symlink_fd, &symlink_info));
    check(close(symlink_fd));
    if (hardlink_info.size != 4) return __LINE__;
    if (hardlink_info.type != S_REGULAR_FILE) return __LINE__;
    if (hardlink_info.inode != file_info.inode) return __LINE__;
    if (symlink_info.size != 4) return __LINE__;
    if (symlink_info.type != S_REGULAR_FILE) return __LINE__;
    if (symlink_info.inode != file_info.inode) return __LINE__;


    check(unlink("/d/hardlink"));
    check(unlink("/d/symlink"));
    check(unlink("/d/file"));
    // The working directory is in /d.
    if (unmount("/d") != -EBUSY) return __LINE__;
    check(chdir(".."));
    check(unmount("d"));
    check(rmdir("d"));
    if (open("file", 0) != -ENOENT) return __LINE__;
    check(mkdir("/e"));
    check(rmdir("/e"));
    if (open("/e/new", O_CREATE) != -ENOENT) return __LINE__;
    check(sync());
    print("success!\n");
    return 0;
}
