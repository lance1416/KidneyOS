# File System

In this assignment, you make VSFS writable. VSFS is a simple file system for a
disk, and the kernel can only read it. Read
[The File System Layer](../file-system.md) first.

## Background

`kernel/src/fs/vsfs/mod.rs` implements `SimpleFileSystem`
(`kernel/src/vfs/mod.rs`). `VSFS::new` reads the metadata of a disk into
memory. A disk has these blocks of 4096 bytes:

| Blocks | Contents |
| --- | --- |
| 0 | The superblock (`RawSuperBlock`), with the numbers of free inodes and free blocks |
| 1 | The inode bitmap: bit `n % 8` of byte `n / 8` is 1 if inode `n` is in use |
| 2 | The data bitmap, with one bit for each block of the disk. The bits of blocks 0 to `data_start - 1` are always 1. |
| 3 to `data_start - 1` | The inode table |
| `data_start` to the end | The contents of files and directories, and indirect blocks |

An inode (`Inode`) has five direct block numbers and one indirect block, which
contains more block numbers.

A directory is an array of entries of 256 bytes: an inode number (4 bytes,
little-endian) and a name that ends with a NUL byte. The inode number
`VSFS_INO_MAX` marks a free entry. The size of a directory is a multiple of
4096 bytes, and its first two entries are `.` and `..`.

## Tasks

1. Allocate and free data blocks and inodes. Update the bitmap and the
   superblock on the disk. Return `Error::NoSpace` when the disk is full.
2. Implement `write` and `truncate`. New bytes that nobody has written are 0.
   Return `Error::NoSpace` for a file that is too large for an indirect block.
3. Implement `create`, `mkdir`, `unlink` and `rmdir`. Reuse free directory
   entries.
4. Implement `release`: free the inode and its blocks if the inode has no
   links left. `unlink` and `rmdir` must not free them, because a process can
   still have the file open.

The comments of `FileSystem` and `SimpleFileSystem` give the contract of each
method. `VSFS` can write each change to the disk at once, or keep changes in
memory until `sync`. `umount` calls `sync`. At the end, `sync` must call
`Block::flush`, because the disk has a cache too.

`link` and `symlink` stay read only.

## Tests

`writable_test` (`kernel/src/vfs/writable_test.rs`) changes files and
directories, and opens the disk again to check that the changes are there. In
the `test` module of `vsfs/mod.rs`, delete the test `changes_fail`, import
`crate::vfs::writable_test::writable_test`, and add this test:

```rust,ignore
    #[test]
    fn passes_the_writable_test() {
        let image = Cursor::new(image_bytes("vsfs-empty"));
        let block = Arc::new(block_from_file(image));
        let open = || VSFS::new(block.clone()).unwrap();
        writable_test(open(), |_| open());
        assert_eq!(open().superblock().free_inodes, 63);
    }
```

Run it with the filter `vsfs`.

Then write files from a user program. The program test `mount_disk`
(`programs/fs/mount_disk.c`) mounts a VSFS disk: after that, create a file,
unmount the disk, mount it again and read the file. The disk is
`build/vsfs-test.img`, and it keeps the changes. Delete the file before you
run the test again.

## Extensions

- Implement `link`. The inode has a link count.
- Write a host test that checks a disk after `writable_test`: each block in
  use has one owner and a 1 in the data bitmap, and the free counts are
  correct.
- Order the writes so that a crash between two of them never leaves an entry
  that refers to a free inode.
