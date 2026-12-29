# The File System Layer

The kernel joins the mounted file systems into one tree. This page describes
the layer that does so, the file systems, and the interface for a new one.

## Structure

The code of the layer is in `kernel/src/fs/fs_manager/`:

| File | Contents |
| --- | --- |
| `mount.rs` | The mount table |
| `manager.rs` | One mounted file system: its open files and the references to its inodes |
| `dcache.rs` | The directory entries that the kernel has read |
| `resolve.rs` | Path resolution, with the resolver in `kernel/src/vfs/path.rs` |
| `open_file.rs` | Open files and the operations on them |

The mount table and each mounted file system have their own sleep lock (see
[Kernel Locking](./kernel-locking.md#file-systems)). A pipe
(`kernel/src/fs/pipe.rs`) has its own spinlock.

A file that is unlinked while it is open or memory-mapped stays readable until
the last reference to it is gone.

## File systems

The paths are relative to `kernel/src/`.

| File system | Path | Type for `mount` | Access |
| --- | --- | --- | --- |
| TempFS | `vfs/tempfs.rs` | `tmpfs` | Read and write, in memory |
| FAT-16 and FAT-32 | `fs/fat/` | `fat` | Read only |
| VSFS | `fs/vsfs/` | `vsfs` | Read only |

The root file system is a TempFS. FAT and VSFS read a
[block device](./block-devices.md), for example `hda1`. The disk driver
registers the block devices after the first programs start, so `mount` can
give `ENODEV` early in a boot.

`mount` needs an empty directory as its target. `umount` gives `EBUSY` while
a process uses the file system.

## Adding a file system

Implement one of the traits in `kernel/src/vfs/mod.rs`:

- `SimpleFileSystem` identifies files by inode number. Most methods have a
  default that returns `Error::Unsupported`, so you can implement them one at
  a time.
- `FileSystem` has a file handle type, for a file system that keeps state for
  each open file. Every `SimpleFileSystem` is also a `FileSystem`.

To mount it from a user program, add its type to `mount` in
`fs/syscalls.rs`.

Methods return a `vfs::Error`, which the kernel converts to an `Errno`. For
data on the disk that is not valid, use `BadFileSystem` when the file system is
opened, and `Corrupt` after that.
Two files have host tests for any file system: `vfs/read_only_test.rs`
compares it with a directory on the host, and `vfs/writable_test.rs` changes
its files and directories.

## Limits

| Limit | Value |
| --- | --- |
| Mounted file systems | 256 |
| Length of a file name | 255 bytes |
| Length of the target of a symbolic link | 4095 bytes |
| Symbolic links in one path | 40 (then `ELOOP`) |
| Open files of one process | 1024 |
| Contents of a pipe | 64 KiB. Writes of up to 4096 bytes are atomic. |

A new file, directory, link or pipe buffer must leave the kernel's
[reserve of frames](./memory.md#the-kernels-reserve). Otherwise, the call gives `ENOSPC`, or
`ENOMEM` for a pipe.

## Differences from Linux

- There are no permissions, owners or file times.
- `rename` of a directory, or to an existing name, needs
  `SimpleFileSystem::rename`. Without it, the call gives `EPERM`.
