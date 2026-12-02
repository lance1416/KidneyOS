# The File System Layer

The kernel joins the mounted file systems into one tree. The code is in
`kernel/src/fs/fs_manager/`:

- `mount.rs`: the mount table, the mounted file systems by id.
- `manager.rs`: one mounted file system. It keeps the open files, the
  references to inodes (open files, working directories, memory mappings),
  and it checks the inode types before it calls the file system.
- `dcache.rs`: the dentry cache, the directory entries that the kernel has
  read. It changes only after the file system call succeeds.
- `resolve.rs`: path resolution, with the resolver in `kernel/src/vfs/path.rs`.
  It follows at most 40 symbolic links (then `ELOOP`), and `..` goes up out
  of a mounted file system.
- `open_file.rs`: open files and the operations on them.

All of it is behind the `root_filesystem` sleep lock (see
[Kernel Locking](./kernel-locking.md)). Pipes (`kernel/src/fs/pipe.rs`) take
no file system lock.

## Differences from Linux

These system calls do less than on Linux, or give a different error:

| Call | KidneyOS | Linux |
| --- | --- | --- |
| `rename` of a directory | Fails with `EPERM`. | Moves the directory. |
| `rename` onto an existing name | Fails with `EEXIST`, unless both names are the same file. | Replaces the destination. |
| `open` with `O_CREAT` of a symbolic link that leads nowhere | Fails with `EEXIST`. | Creates the target of the link. |

Other errors follow Linux. For example, `link` of a directory gives `EPERM`,
`open` of a directory with `O_CREAT` gives `EISDIR`, `symlink` with an empty
target gives `ENOENT`, and `rmdir` of a mount point gives `EBUSY`.

A file that is unlinked while it is open (or memory-mapped) stays readable
until the last reference goes.
