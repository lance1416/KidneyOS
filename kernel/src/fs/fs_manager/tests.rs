//! Host tests of the root file system, on TempFS.

use super::*;
use crate::user_program::syscall::{self, Dirent};
use crate::vfs::tempfs::TempFS;
use alloc::vec;
use kidneyos_syscalls::defs::Errno;
use std::ffi::CStr;
use zerocopy::IntoBytes;

/// A root file system with a TempFS at `/`, and its root (the working
/// directory of the tests).
fn setup() -> (RootFileSystem, FsLocation) {
    let mut root = RootFileSystem::new();
    root.mount_root(TempFS::new()).unwrap();
    let cwd = root.get_root().unwrap();
    (root, cwd)
}

/// Creates the file `path` with `contents`, and returns it open.
fn create(root: &mut RootFileSystem, path: &str, mut contents: &[u8]) -> OpenFile {
    let cwd = root.get_root().unwrap();
    let file = root.open(cwd, path, Mode::CreateReadWrite).unwrap();
    while !contents.is_empty() {
        let n = root.write(&file, contents).unwrap();
        assert!(n > 0);
        contents = &contents[n..];
    }
    file
}

/// Creates the file `path` with `contents`, and closes it.
fn make_file(root: &mut RootFileSystem, path: &str, contents: &[u8]) {
    let file = create(root, path, contents);
    root.close(file).unwrap();
}

/// The contents of the file `path`.
fn contents(root: &mut RootFileSystem, cwd: FsLocation, path: &str) -> Result<Vec<u8>> {
    let file = root.open(cwd, path, Mode::ReadWrite)?;
    let mut data = vec![0; 64];
    let n = root.read(&file, &mut data);
    root.close(file)?;
    data.truncate(n?);
    Ok(data)
}

/// The records that `getdents` wrote into `bytes`: each name with its
/// header.
fn parse_dirents(bytes: &[u8]) -> Vec<(String, Dirent)> {
    let mut entries = vec![];
    let mut offset = 0;
    while offset < bytes.len() {
        // SAFETY: getdents writes whole records, each one a `Dirent` header
        // and then its name.
        let header: Dirent =
            unsafe { core::ptr::read_unaligned(bytes[offset..].as_ptr().cast::<Dirent>()) };
        let name = &bytes[offset + core::mem::offset_of!(Dirent, name)..];
        let name = CStr::from_bytes_until_nul(name).unwrap();
        entries.push((name.to_str().unwrap().into(), header));
        offset += usize::from(header.reclen);
    }
    entries
}

/// The names in the directory `path`, sorted.
fn list(root: &mut RootFileSystem, cwd: FsLocation, path: &str) -> Vec<String> {
    let dir = root.open(cwd, path, Mode::ReadWrite).unwrap();
    let mut buffer = vec![0u64; 512];
    let n = root.getdents(&dir, buffer.as_mut_bytes()).unwrap();
    root.close(dir).unwrap();
    let mut names: Vec<String> = parse_dirents(&buffer.as_bytes()[..n])
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
}

/// The errno a system call returns for `result`.
fn errno<T: core::fmt::Debug>(result: Result<T>) -> Errno {
    Errno::from(result.unwrap_err())
}

#[test]
fn one_file_system() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/foo", b"test data");
    root.close(file).unwrap();
    assert_eq!(contents(&mut root, cwd, "/foo").unwrap(), b"test data");
}

#[test]
fn several_file_systems() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/2").unwrap();
    root.mount(cwd, "/2", TempFS::new()).unwrap();
    root.mkdir(cwd, "/2/3").unwrap();
    root.mount(cwd, "/2/3", TempFS::new()).unwrap();
    for (path, dir) in [("/foo", "/"), ("/2/foo", "/2"), ("/2/3/foo", "/2/3")] {
        let file = create(&mut root, path, b"test data");
        // A file system with an open file can't be unmounted.
        assert_eq!(root.unmount(cwd, dir), Err(Error::FileSystemInUse));
        root.close(file).unwrap();
        assert_eq!(contents(&mut root, cwd, path).unwrap(), b"test data");
    }
    assert_eq!(root.unmount(cwd, "/2"), Err(Error::FileSystemInUse));
    root.unmount(cwd, "/2/3").unwrap();
    root.unmount(cwd, "/2").unwrap();
    assert_eq!(list(&mut root, cwd, "/2"), Vec::<String>::new());
}

#[test]
fn unmount_needs_the_mount_point() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    root.mkdir(cwd, "/m/sub").unwrap();
    // `/m/sub` is in the mounted file system, but is not its root.
    assert_eq!(errno(root.unmount(cwd, "/m/sub")), Errno::EINVAL);
    assert_eq!(errno(root.unmount(cwd, "/")), Errno::EBUSY);
    // A mount point can't be removed, or mounted on again.
    assert_eq!(errno(root.rmdir(cwd, "/m")), Errno::EBUSY);
    root.rmdir(cwd, "/m/sub").unwrap();
    root.unmount(cwd, "/m").unwrap();
    root.rmdir(cwd, "/m").unwrap();
}

#[test]
fn mount_needs_an_empty_directory() {
    let (mut root, cwd) = setup();
    make_file(&mut root, "/file", b"");
    root.mkdir(cwd, "/full").unwrap();
    make_file(&mut root, "/full/x", b"");
    assert_eq!(
        errno(root.mount(cwd, "/file", TempFS::new())),
        Errno::ENOTDIR
    );
    assert_eq!(
        errno(root.mount(cwd, "/full", TempFS::new())),
        Errno::ENOTEMPTY
    );
    assert_eq!(errno(root.mount(cwd, "/", TempFS::new())), Errno::EBUSY);
}

#[test]
fn dot_dot_crosses_mount_points() {
    let (mut root, cwd) = setup();
    make_file(&mut root, "/top", b"top");
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    root.mkdir(cwd, "/m/sub").unwrap();
    make_file(&mut root, "/m/sub/inner", b"inner");
    assert_eq!(
        contents(&mut root, cwd, "/m/sub/../../top").unwrap(),
        b"top"
    );
    assert_eq!(
        contents(&mut root, cwd, "/m/../m/sub/inner").unwrap(),
        b"inner"
    );
    // `..` of `/` is `/`.
    assert_eq!(contents(&mut root, cwd, "/../../top").unwrap(), b"top");
    // From a working directory in the mounted file system.
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/m/sub").unwrap();
    assert_eq!(contents(&mut root, wd.dir, "../../top").unwrap(), b"top");
    root.chdir(&mut wd, "../..").unwrap();
    assert_eq!(wd.path, "/");
    assert_eq!(wd.dir, cwd);
    root.release_cwd(wd);
}

#[test]
fn symlink_loop_is_eloop() {
    let (mut root, cwd) = setup();
    root.symlink(cwd, "/b", "/a").unwrap();
    root.symlink(cwd, "/a", "/b").unwrap();
    root.symlink(cwd, "self", "/self").unwrap();
    for path in ["/a", "/b", "/self", "/a/x"] {
        assert_eq!(
            errno(root.open(cwd, path, Mode::ReadWrite)),
            Errno::ELOOP,
            "{path}"
        );
    }
    assert_eq!(
        errno(root.open(cwd, "/a", Mode::CreateReadWrite)),
        Errno::ELOOP
    );
    // A chain within the limit works.
    make_file(&mut root, "/target", b"end");
    root.symlink(cwd, "/target", "/l0").unwrap();
    for i in 1..40 {
        root.symlink(cwd, &format!("/l{}", i - 1), &format!("/l{i}"))
            .unwrap();
    }
    assert_eq!(contents(&mut root, cwd, "/l39").unwrap(), b"end");
    root.symlink(cwd, "/l39", "/l40").unwrap();
    assert_eq!(errno(root.open(cwd, "/l40", Mode::ReadWrite)), Errno::ELOOP);
}

#[test]
fn unlink() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/file", b"");
    root.unlink(cwd, "/file").unwrap();
    // An open file can still be written...
    root.write(&file, b"hello").unwrap();
    // ...but not opened.
    assert_eq!(
        root.open(cwd, "/file", Mode::ReadWrite).unwrap_err(),
        Error::NotFound
    );
    root.close(file).unwrap();
    assert_eq!(errno(root.unlink(cwd, "/file")), Errno::ENOENT);
}

#[test]
fn failed_unlink_and_rmdir_keep_the_entry() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&mut root, "/dir/file", b"data");
    make_file(&mut root, "/file", b"");
    assert_eq!(errno(root.unlink(cwd, "/dir")), Errno::EISDIR);
    assert_eq!(errno(root.unlink(cwd, "/dir/")), Errno::EISDIR);
    assert_eq!(errno(root.unlink(cwd, "/file/")), Errno::ENOTDIR);
    assert_eq!(errno(root.unlink(cwd, "/")), Errno::EISDIR);
    assert_eq!(errno(root.unlink(cwd, "/dir/.")), Errno::EISDIR);
    assert_eq!(errno(root.rmdir(cwd, "/dir")), Errno::ENOTEMPTY);
    assert_eq!(errno(root.rmdir(cwd, "/file")), Errno::ENOTDIR);
    assert_eq!(errno(root.rmdir(cwd, "/")), Errno::EBUSY);
    assert_eq!(errno(root.rmdir(cwd, "/dir/.")), Errno::EINVAL);
    assert_eq!(errno(root.rmdir(cwd, "/dir/..")), Errno::ENOTEMPTY);
    assert_eq!(list(&mut root, cwd, "/"), ["dir", "file"]);
    assert_eq!(list(&mut root, cwd, "/dir"), ["file"]);
    assert_eq!(contents(&mut root, cwd, "/dir/file").unwrap(), b"data");
    root.unlink(cwd, "/dir/file").unwrap();
    root.rmdir(cwd, "/dir/").unwrap();
    assert_eq!(list(&mut root, cwd, "/"), ["file"]);
    assert_eq!(
        errno(root.open(cwd, "/dir", Mode::ReadWrite)),
        Errno::ENOENT
    );
}

#[test]
fn link_and_symlink() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/file", b"hello");
    for method in [RootFileSystem::link, RootFileSystem::symlink] {
        method(&mut root, cwd, "/file", "/file2").unwrap();
        let file2 = root.open(cwd, "/file2", Mode::ReadWrite).unwrap();
        let info1 = root.fstat(&file).unwrap();
        let info2 = root.fstat(&file2).unwrap();
        assert_eq!(info1.inode, info2.inode);
        assert_eq!(info1.size, 5);
        assert_eq!(info1.nlink, info2.nlink);
        root.unlink(cwd, "/file2").unwrap();
        root.close(file2).unwrap();
    }
    root.close(file).unwrap();
    root.mkdir(cwd, "/mount").unwrap();
    root.mount(cwd, "/mount", TempFS::new()).unwrap();
    // No hard links across file systems...
    assert_eq!(errno(root.link(cwd, "/file", "/mount/file")), Errno::EXDEV);
    // ...but symbolic links are fine.
    root.symlink(cwd, "/file", "/mount/file").unwrap();
    assert_eq!(contents(&mut root, cwd, "/mount/file").unwrap(), b"hello");
}

#[test]
fn link_does_not_follow_the_last_symlink() {
    let (mut root, cwd) = setup();
    make_file(&mut root, "/file", b"x");
    root.symlink(cwd, "/file", "/sym").unwrap();
    root.link(cwd, "/sym", "/hard").unwrap();
    root.unlink(cwd, "/file").unwrap();
    // `/hard` is a second name of the link, which now leads nowhere.
    assert_eq!(
        errno(root.open(cwd, "/hard", Mode::ReadWrite)),
        Errno::ENOENT
    );
}

#[test]
fn link_of_a_directory_is_eperm() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    assert_eq!(errno(root.link(cwd, "/dir", "/dir2")), Errno::EPERM);
    assert_eq!(errno(root.link(cwd, "/", "/root2")), Errno::EPERM);
    assert_eq!(errno(root.link(cwd, "/m", "/m2")), Errno::EPERM);
    assert_eq!(list(&mut root, cwd, "/"), ["dir", "m"]);
}

#[test]
fn rename() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/file", b"hello");
    root.rename(cwd, "/file", "/file2").unwrap();
    root.close(file).unwrap();
    assert_eq!(contents(&mut root, cwd, "/file2").unwrap(), b"hello");
    assert_eq!(list(&mut root, cwd, "/"), ["file2"]);
    // Onto itself: nothing happens.
    root.rename(cwd, "/file2", "/file2").unwrap();
    make_file(&mut root, "/other", b"");
    assert_eq!(errno(root.rename(cwd, "/file2", "/other")), Errno::EEXIST);
    assert_eq!(errno(root.rename(cwd, "/missing", "/x")), Errno::ENOENT);
    assert_eq!(errno(root.rename(cwd, "/file2/", "/x")), Errno::ENOTDIR);
    assert_eq!(errno(root.rename(cwd, "/", "/x")), Errno::EBUSY);
    assert_eq!(errno(root.rename(cwd, "/file2", "/.")), Errno::EINVAL);
    assert_eq!(list(&mut root, cwd, "/"), ["file2", "other"]);
}

#[test]
fn rename_of_a_directory_is_eperm() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    assert_eq!(errno(root.rename(cwd, "/dir", "/dir2")), Errno::EPERM);
    assert_eq!(errno(root.rename(cwd, "/dir/", "/dir2")), Errno::EPERM);
    assert_eq!(list(&mut root, cwd, "/"), ["dir"]);
}

#[test]
fn regular_file_as_a_parent_is_enotdir() {
    let (mut root, cwd) = setup();
    make_file(&mut root, "/file", b"");
    assert_eq!(errno(root.mkdir(cwd, "/file/dir")), Errno::ENOTDIR);
    assert_eq!(
        errno(root.open(cwd, "/file/new", Mode::CreateReadWrite)),
        Errno::ENOTDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/file/new", Mode::ReadWrite)),
        Errno::ENOTDIR
    );
    assert_eq!(errno(root.symlink(cwd, "/x", "/file/link")), Errno::ENOTDIR);
    assert_eq!(errno(root.link(cwd, "/file", "/file/link")), Errno::ENOTDIR);
    assert_eq!(errno(root.unlink(cwd, "/file/x")), Errno::ENOTDIR);
    assert_eq!(errno(root.rmdir(cwd, "/file/x")), Errno::ENOTDIR);
    assert_eq!(errno(root.rename(cwd, "/file", "/file/x")), Errno::ENOTDIR);
    let mut wd = root.root_cwd().unwrap();
    assert_eq!(errno(root.chdir(&mut wd, "/file")), Errno::ENOTDIR);
    root.release_cwd(wd);
}

#[test]
fn bad_symlinks() {
    let (mut root, cwd) = setup();
    assert_eq!(errno(root.symlink(cwd, "", "/link")), Errno::ENOENT);
    let long = "x".repeat(crate::vfs::SYMLINK_MAX + 1);
    assert_eq!(
        errno(root.symlink(cwd, &long, "/link")),
        Errno::ENAMETOOLONG
    );
    assert_eq!(errno(root.symlink(cwd, "/x", "/")), Errno::EEXIST);
    assert_eq!(errno(root.symlink(cwd, "/x", "/new/")), Errno::ENOTDIR);
    root.symlink(cwd, "/x", "/link").unwrap();
    assert_eq!(errno(root.symlink(cwd, "/y", "/link")), Errno::EEXIST);
    // It leads nowhere, and O_CREAT does not make its target.
    assert_eq!(
        errno(root.open(cwd, "/link", Mode::ReadWrite)),
        Errno::ENOENT
    );
    assert_eq!(
        errno(root.open(cwd, "/link", Mode::CreateReadWrite)),
        Errno::EEXIST
    );
    assert_eq!(list(&mut root, cwd, "/"), ["link"]);
}

#[test]
fn open_create_of_a_directory_is_eisdir() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    assert_eq!(
        errno(root.open(cwd, "/dir", Mode::CreateReadWrite)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/", Mode::CreateReadWrite)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/new/", Mode::CreateReadWrite)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/dir/.", Mode::CreateReadWrite)),
        Errno::EISDIR
    );
    // A directory opened for reading can't be read or written as a file.
    let dir = root.open(cwd, "/dir", Mode::ReadWrite).unwrap();
    assert_eq!(errno(root.read(&dir, &mut [0; 4])), Errno::EISDIR);
    assert_eq!(errno(root.write(&dir, b"x")), Errno::EISDIR);
    assert_eq!(errno(root.ftruncate(&dir, 0)), Errno::EISDIR);
    root.close(dir).unwrap();
    assert_eq!(list(&mut root, cwd, "/"), ["dir"]);
}

#[test]
fn mkdir_of_an_existing_name_is_eexist() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&mut root, "/file", b"");
    for path in ["/", "/dir", "/dir/", "/dir/.", "/dir/..", "/file"] {
        assert_eq!(errno(root.mkdir(cwd, path)), Errno::EEXIST, "{path}");
    }
    assert_eq!(errno(root.mkdir(cwd, "")), Errno::ENOENT);
    assert_eq!(errno(root.mkdir(cwd, "/missing/dir")), Errno::ENOENT);
}

#[test]
fn chdir_errors_keep_the_working_directory() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/dir").unwrap();
    let before = wd.clone();
    assert_eq!(errno(root.chdir(&mut wd, "missing")), Errno::ENOENT);
    assert_eq!(errno(root.chdir(&mut wd, "")), Errno::ENOENT);
    assert_eq!(
        (wd.dir, wd.path.as_str()),
        (before.dir, before.path.as_str())
    );
    // The working directory still holds its reference: the file system
    // with it can't be unmounted.
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    root.chdir(&mut wd, "/m").unwrap();
    assert_eq!(errno(root.chdir(&mut wd, "/m/missing")), Errno::ENOENT);
    assert_eq!(errno(root.unmount(cwd, "/m")), Errno::EBUSY);
    root.chdir(&mut wd, "/").unwrap();
    root.unmount(cwd, "/m").unwrap();
    root.release_cwd(wd);
}

#[test]
fn working_directory_path_has_no_links() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/a").unwrap();
    root.mkdir(cwd, "/a/m").unwrap();
    root.mount(cwd, "/a/m", TempFS::new()).unwrap();
    root.mkdir(cwd, "/a/m/b").unwrap();
    root.symlink(cwd, "/a/m/b", "/link").unwrap();
    let mut wd = root.root_cwd().unwrap();
    for (path, expected) in [
        ("link", "/a/m/b"),
        (".", "/a/m/b"),
        ("..", "/a/m"),
        ("..", "/a"),
        ("/link/../b/", "/a/m/b"),
        ("/..", "/"),
    ] {
        root.chdir(&mut wd, path).unwrap();
        assert_eq!(wd.path, expected, "{path}");
    }
    root.release_cwd(wd);
}

#[test]
fn removed_working_directory() {
    let (mut root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/dir").unwrap();
    root.rmdir(cwd, "/dir").unwrap();
    // Nothing can be made in it, and it lists nothing.
    assert_eq!(
        errno(root.open(wd.dir, "new", Mode::CreateReadWrite)),
        Errno::ENOENT
    );
    assert_eq!(errno(root.mkdir(wd.dir, "new")), Errno::ENOENT);
    assert_eq!(list(&mut root, wd.dir, "."), Vec::<String>::new());
    // `..` still leads out.
    root.chdir(&mut wd, "..").unwrap();
    assert_eq!(wd.dir, cwd);
    // A new directory may get the old inode number: it is a new, empty
    // directory.
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&mut root, "/dir/file", b"x");
    assert_eq!(list(&mut root, cwd, "/dir"), ["file"]);
    root.release_cwd(wd);
}

#[test]
fn dirents() {
    let (mut root, cwd) = setup();
    make_file(&mut root, "/file", b"test");
    make_file(&mut root, "/file2", b"test");
    root.mkdir(cwd, "/dir").unwrap();
    let mut dirents = vec![0u64; 1024];
    let dir = root.open(cwd, "/", Mode::ReadWrite).unwrap();
    let n = root.getdents(&dir, dirents.as_mut_bytes()).unwrap();
    let mut entries = parse_dirents(&dirents.as_bytes()[..n]);
    // The offset of the second entry leads to the third one.
    root.lseek(&dir, SeekFrom::Start, entries[1].1.offset)
        .unwrap();
    let n = root.getdents(&dir, dirents.as_mut_bytes()).unwrap();
    let rest = parse_dirents(&dirents.as_bytes()[..n]);
    assert_eq!(rest.len(), 1);
    let header = rest[0].1;
    assert_eq!(header.inode, entries[2].1.inode);
    assert_eq!(usize::from(header.reclen), n);
    // The offset of the last entry leads to the end.
    root.lseek(&dir, SeekFrom::Start, header.offset).unwrap();
    assert_eq!(root.getdents(&dir, dirents.as_mut_bytes()), Ok(0));
    root.close(dir).unwrap();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let names: Vec<_> = entries
        .iter()
        .map(|(name, h)| (name.as_str(), h.r#type))
        .collect();
    assert_eq!(
        names,
        [
            ("dir", syscall::S_DIRECTORY),
            ("file", syscall::S_REGULAR_FILE),
            ("file2", syscall::S_REGULAR_FILE)
        ]
    );
    // A regular file is not a directory.
    let file = root.open(cwd, "/file", Mode::ReadWrite).unwrap();
    assert_eq!(
        errno(root.getdents(&file, dirents.as_mut_bytes())),
        Errno::ENOTDIR
    );
    root.close(file).unwrap();
}

#[test]
fn dirents_small_buffer() {
    let (mut root, cwd) = setup();
    for name in ["/a", "/b"] {
        make_file(&mut root, name, b"");
    }
    let dir = root.open(cwd, "/", Mode::ReadWrite).unwrap();
    // Each record is a Dirent header, a one-byte name and its NUL, rounded
    // up to the alignment of a Dirent.
    let reclen = (size_of::<Dirent>() + 2).next_multiple_of(align_of::<Dirent>());
    // Too small for one record: an error, and nothing is written.
    let mut buffer = vec![0xAAu8; reclen - 1];
    assert_eq!(root.getdents(&dir, &mut buffer), Err(Error::BufferTooSmall));
    assert!(buffer.iter().all(|&byte| byte == 0xAA));
    // Room for one and a half records: one record, and the rest of the
    // buffer is untouched.
    let mut buffer = vec![0xAAu8; reclen + reclen / 2];
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), reclen);
    assert!(buffer[reclen..].iter().all(|&byte| byte == 0xAA));
    // The second record comes next, then the end.
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), reclen);
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), 0);
    root.close(dir).unwrap();
}

#[test]
fn ftruncate() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/file", b"test");
    root.ftruncate(&file, 10).unwrap();
    assert_eq!(root.fstat(&file).unwrap().size, 10);
    root.close(file).unwrap();
    assert_eq!(
        contents(&mut root, cwd, "/file").unwrap(),
        b"test\0\0\0\0\0\0"
    );
    assert_eq!(errno(root.ftruncate(&OpenFile::Null, 0)), Errno::EINVAL);
}

#[test]
fn special_files_have_no_inode() {
    let (mut root, _) = setup();
    // (Not a pipe: its lock can't run on the host.)
    for file in [&OpenFile::StdOut, &OpenFile::Null] {
        assert_eq!(errno(root.inode_of(file)), Errno::EINVAL);
        assert_eq!(errno(root.lseek(file, SeekFrom::Start, 0)), Errno::ESPIPE);
        assert_eq!(errno(root.read(file, &mut [0; 1])), Errno::EBADF);
    }
}

#[test]
fn unlinked_file_is_freed_when_closed() {
    let (mut root, cwd) = setup();
    let file = create(&mut root, "/file", b"data");
    let (fs, inode) = root.inode_of(&file).unwrap();
    root.unlink(cwd, "/file").unwrap();
    // Still open: still readable.
    assert_eq!(root.read_direct(fs, inode, 0, &mut [0; 4]), Ok(4));
    root.close(file).unwrap();
    assert_eq!(
        errno(root.read_direct(fs, inode, 0, &mut [0; 4])),
        Errno::ENOENT
    );
}

#[test]
#[should_panic = "dropped without fs::put_file"]
fn dropped_regular_file_is_a_bug() {
    let (mut root, _) = setup();
    let file = create(&mut root, "/file", b"");
    drop(file);
}
