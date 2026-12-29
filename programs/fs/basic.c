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
    int fd = check(open("/foo", O_CREAT | O_WRONLY, 0666));
    check(write(fd, test_data, 9));
    check(close(fd));
    fd = check(open("/foo", O_RDONLY, 0));
    if (check(lseek(fd, 1, SEEK_SET)) != 1) return __LINE__;
    if (check(read(fd, buf, 10)) != 8) return __LINE__;
    for (int i = 0; i < 8; i++) {
        if (buf[i] != test_data[i + 1])
            return ~(i << 8 | (uint8_t)buf[i]);
    }
    check(close(fd));
    check(mkdir("/d", 0777));
    check(mount("", "/d", "tmpfs", 0, 0));
    check(chdir("/d"));
    if (unlink("/d/askdfjh") != -ENOENT) return __LINE__;
    if (unlink("/e/askdfjh") != -ENOENT) return __LINE__;
    // The size includes the NUL byte.
    if (getcwd(buf, 2) != -ERANGE) return __LINE__;
    if (check(getcwd(buf, 3)) != 3) return __LINE__;
    if (buf[0] != '/' || buf[1] != 'd' || buf[2] != 0) return __LINE__;
    fd = check(open("file", O_CREAT | O_WRONLY, 0666));
    check(link("file", "hardlink"));
    check(symlink("file", "symlink"));
    struct stat file_info = {0};
    check(write(fd, "hello", 5));
    check(ftruncate(fd, 4));
    check(fstat(fd, &file_info));
    check(close(fd));
    if (file_info.st_size != 4) return __LINE__;
    if ((file_info.st_mode & S_IFMT) != S_IFREG) return __LINE__;
    struct stat hardlink_info = {0}, symlink_info = {0};
    int hardlink_fd = check(open("hardlink", O_RDONLY, 0));
    check(fstat(hardlink_fd, &hardlink_info));
    check(close(hardlink_fd));
    int symlink_fd = check(open("symlink", O_RDONLY, 0));
    check(fstat(symlink_fd, &symlink_info));
    check(close(symlink_fd));
    if (hardlink_info.st_size != 4) return __LINE__;
    if ((hardlink_info.st_mode & S_IFMT) != S_IFREG) return __LINE__;
    if (hardlink_info.st_ino != file_info.st_ino) return __LINE__;
    if (symlink_info.st_size != 4) return __LINE__;
    if ((symlink_info.st_mode & S_IFMT) != S_IFREG) return __LINE__;
    if (symlink_info.st_ino != file_info.st_ino) return __LINE__;


    check(unlink("/d/hardlink"));
    check(unlink("/d/symlink"));
    check(unlink("/d/file"));
    // The working directory is in /d.
    if (umount("/d") != -EBUSY) return __LINE__;
    check(chdir(".."));
    check(umount("d"));
    check(rmdir("d"));
    if (open("file", O_RDONLY, 0) != -ENOENT) return __LINE__;
    check(mkdir("/e", 0777));
    // rename moves a directory, and replaces a file.
    check(mkdir("/e/sub", 0777));
    check(chdir("/e/sub"));
    check(rename("/e", "/g"));
    if (check(getcwd(buf, sizeof buf)) != 7) return __LINE__;
    if (buf[1] != 'g' || buf[3] != 's') return __LINE__;
    if (rename("/g", "/g/sub/x") != -EINVAL) return __LINE__;
    check(rmdir("/g/sub"));
    if (getcwd(buf, sizeof buf) != -ENOENT) return __LINE__;
    check(chdir("/"));
    check(rmdir("/g"));
    check(close(check(open("/new", O_CREAT | O_EXCL | O_RDWR, 0666))));
    if (open("/new", O_CREAT | O_EXCL | O_RDWR, 0666) != -EEXIST) return __LINE__;
    check(rename("/new", "/foo"));
    fd = check(open("/foo", O_RDONLY, 0));
    check(fstat(fd, &file_info));
    if (file_info.st_size != 0 || file_info.st_nlink != 1) return __LINE__;
    check(close(fd));
    if (open("/e/new", O_CREAT | O_WRONLY, 0666) != -ENOENT) return __LINE__;
    check(sync());
    print("success!\n");
    return 0;
}
