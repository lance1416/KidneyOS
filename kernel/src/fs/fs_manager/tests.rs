//! Host tests of the root file system, on TempFS.

use super::*;
use crate::user_program::syscall::{self, Dirent64};
use crate::vfs::tempfs::TempFS;
use crate::vfs::{DirEntries, FileInfo, INodeNum, SimpleFileSystem};
use alloc::vec;
use kidneyos_syscalls::defs::Errno;
use std::ffi::CStr;
use zerocopy::IntoBytes;

/// A root file system with a TempFS at `/`, and its root (the working
/// directory of the tests).
fn setup() -> (RootFileSystem, FsLocation) {
    let root = RootFileSystem::new();
    let wd = root.mount_root(TempFS::new()).unwrap();
    root.release_cwd(wd);
    let cwd = root.get_root().unwrap();
    (root, cwd)
}

/// Creates the file `path` with `contents`, and returns it open.
fn create(root: &RootFileSystem, path: &str, mut contents: &[u8]) -> OpenFile {
    let cwd = root.get_root().unwrap();
    let file = root.open(cwd, path, OpenOptions::CREATE).unwrap();
    while !contents.is_empty() {
        let n = root.write(&file, contents).unwrap();
        assert!(n > 0);
        contents = &contents[n..];
    }
    file
}

/// Creates the file `path` with `contents`, and closes it.
fn make_file(root: &RootFileSystem, path: &str, contents: &[u8]) {
    let file = create(root, path, contents);
    root.close(file).unwrap();
}

/// The contents of the file `path`.
fn contents(root: &RootFileSystem, cwd: FsLocation, path: &str) -> Result<Vec<u8>> {
    let file = root.open(cwd, path, OpenOptions::READ)?;
    let mut data = vec![0; 64];
    let n = root.read(&file, &mut data);
    root.close(file)?;
    data.truncate(n?);
    Ok(data)
}

/// The records that `getdents` wrote into `bytes`: each name with its
/// header.
fn parse_dirents(bytes: &[u8]) -> Vec<(String, Dirent64)> {
    let mut entries = vec![];
    let mut offset = 0;
    while offset < bytes.len() {
        // SAFETY: getdents writes whole records, each one a `Dirent64` header
        // and then its name.
        let header: Dirent64 =
            unsafe { core::ptr::read_unaligned(bytes[offset..].as_ptr().cast::<Dirent64>()) };
        let name = &bytes[offset + core::mem::offset_of!(Dirent64, d_name)..];
        let name = CStr::from_bytes_until_nul(name).unwrap();
        entries.push((name.to_str().unwrap().into(), header));
        offset += usize::from(header.d_reclen);
    }
    entries
}

/// The names in the directory `path` without `.` and `..`, sorted.
fn list(root: &RootFileSystem, cwd: FsLocation, path: &str) -> Vec<String> {
    let dir = root.open(cwd, path, OpenOptions::READ).unwrap();
    let mut buffer = vec![0u64; 512];
    let n = root.getdents(&dir, buffer.as_mut_bytes()).unwrap();
    root.close(dir).unwrap();
    let mut names: Vec<String> = parse_dirents(&buffer.as_bytes()[..n])
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| name != "." && name != "..")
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
    let (root, cwd) = setup();
    let file = create(&root, "/foo", b"test data");
    root.close(file).unwrap();
    assert_eq!(contents(&root, cwd, "/foo").unwrap(), b"test data");
}

#[test]
fn several_file_systems() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/2").unwrap();
    root.mount(cwd, "/2", TempFS::new()).unwrap();
    root.mkdir(cwd, "/2/3").unwrap();
    root.mount(cwd, "/2/3", TempFS::new()).unwrap();
    for (path, dir) in [("/foo", "/"), ("/2/foo", "/2"), ("/2/3/foo", "/2/3")] {
        let file = create(&root, path, b"test data");
        // A file system with an open file can't be unmounted.
        assert_eq!(root.unmount(cwd, dir), Err(Error::FileSystemInUse));
        root.close(file).unwrap();
        assert_eq!(contents(&root, cwd, path).unwrap(), b"test data");
    }
    assert_eq!(root.unmount(cwd, "/2"), Err(Error::FileSystemInUse));
    root.unmount(cwd, "/2/3").unwrap();
    root.unmount(cwd, "/2").unwrap();
    assert_eq!(list(&root, cwd, "/2"), Vec::<String>::new());
}

#[test]
fn unmount_needs_the_mount_point() {
    let (root, cwd) = setup();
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
    let (root, cwd) = setup();
    make_file(&root, "/file", b"");
    root.mkdir(cwd, "/full").unwrap();
    make_file(&root, "/full/x", b"");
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
    let (root, cwd) = setup();
    make_file(&root, "/top", b"top");
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    root.mkdir(cwd, "/m/sub").unwrap();
    make_file(&root, "/m/sub/inner", b"inner");
    assert_eq!(contents(&root, cwd, "/m/sub/../../top").unwrap(), b"top");
    assert_eq!(contents(&root, cwd, "/m/../m/sub/inner").unwrap(), b"inner");
    // `..` of `/` is `/`.
    assert_eq!(contents(&root, cwd, "/../../top").unwrap(), b"top");
    // From a working directory in the mounted file system.
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/m/sub").unwrap();
    assert_eq!(contents(&root, wd.dir, "../../top").unwrap(), b"top");
    root.chdir(&mut wd, "../..").unwrap();
    assert_eq!(root.path_of(wd.dir).unwrap(), "/");
    assert_eq!(wd.dir, cwd);
    root.release_cwd(wd);
}

#[test]
fn symlink_loop_is_eloop() {
    let (root, cwd) = setup();
    root.symlink(cwd, "/b", "/a").unwrap();
    root.symlink(cwd, "/a", "/b").unwrap();
    root.symlink(cwd, "self", "/self").unwrap();
    for path in ["/a", "/b", "/self", "/a/x"] {
        assert_eq!(
            errno(root.open(cwd, path, OpenOptions::READ)),
            Errno::ELOOP,
            "{path}"
        );
    }
    assert_eq!(
        errno(root.open(cwd, "/a", OpenOptions::CREATE)),
        Errno::ELOOP
    );
    // A chain within the limit works.
    make_file(&root, "/target", b"end");
    root.symlink(cwd, "/target", "/l0").unwrap();
    for i in 1..40 {
        root.symlink(cwd, &format!("/l{}", i - 1), &format!("/l{i}"))
            .unwrap();
    }
    assert_eq!(contents(&root, cwd, "/l39").unwrap(), b"end");
    root.symlink(cwd, "/l39", "/l40").unwrap();
    assert_eq!(
        errno(root.open(cwd, "/l40", OpenOptions::READ)),
        Errno::ELOOP
    );
}

#[test]
fn unlink() {
    let (root, cwd) = setup();
    let file = create(&root, "/file", b"");
    root.unlink(cwd, "/file").unwrap();
    // An open file can still be written...
    root.write(&file, b"hello").unwrap();
    // ...but not opened.
    assert_eq!(
        root.open(cwd, "/file", OpenOptions::READ).unwrap_err(),
        Error::NotFound
    );
    root.close(file).unwrap();
    assert_eq!(errno(root.unlink(cwd, "/file")), Errno::ENOENT);
}

#[test]
fn failed_unlink_and_rmdir_keep_the_entry() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&root, "/dir/file", b"data");
    make_file(&root, "/file", b"");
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
    assert_eq!(list(&root, cwd, "/"), ["dir", "file"]);
    assert_eq!(list(&root, cwd, "/dir"), ["file"]);
    assert_eq!(contents(&root, cwd, "/dir/file").unwrap(), b"data");
    root.unlink(cwd, "/dir/file").unwrap();
    root.rmdir(cwd, "/dir/").unwrap();
    assert_eq!(list(&root, cwd, "/"), ["file"]);
    assert_eq!(
        errno(root.open(cwd, "/dir", OpenOptions::READ)),
        Errno::ENOENT
    );
}

#[test]
fn link_and_symlink() {
    let (root, cwd) = setup();
    let file = create(&root, "/file", b"hello");
    for method in [RootFileSystem::link, RootFileSystem::symlink] {
        method(&root, cwd, "/file", "/file2").unwrap();
        let file2 = root.open(cwd, "/file2", OpenOptions::READ).unwrap();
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
    assert_eq!(contents(&root, cwd, "/mount/file").unwrap(), b"hello");
}

#[test]
fn link_does_not_follow_the_last_symlink() {
    let (root, cwd) = setup();
    make_file(&root, "/file", b"x");
    root.symlink(cwd, "/file", "/sym").unwrap();
    root.link(cwd, "/sym", "/hard").unwrap();
    root.unlink(cwd, "/file").unwrap();
    // `/hard` is a second name of the link, which now leads nowhere.
    assert_eq!(
        errno(root.open(cwd, "/hard", OpenOptions::READ)),
        Errno::ENOENT
    );
}

#[test]
fn link_of_a_directory_is_eperm() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    assert_eq!(errno(root.link(cwd, "/dir", "/dir2")), Errno::EPERM);
    assert_eq!(errno(root.link(cwd, "/", "/root2")), Errno::EPERM);
    assert_eq!(errno(root.link(cwd, "/m", "/m2")), Errno::EPERM);
    assert_eq!(list(&root, cwd, "/"), ["dir", "m"]);
}

#[test]
fn rename() {
    let (root, cwd) = setup();
    let file = create(&root, "/file", b"hello");
    root.rename(cwd, "/file", "/file2").unwrap();
    root.close(file).unwrap();
    assert_eq!(contents(&root, cwd, "/file2").unwrap(), b"hello");
    assert_eq!(list(&root, cwd, "/"), ["file2"]);
    // Onto itself: nothing happens.
    root.rename(cwd, "/file2", "/file2").unwrap();
    assert_eq!(errno(root.rename(cwd, "/missing", "/x")), Errno::ENOENT);
    assert_eq!(errno(root.rename(cwd, "/file2/", "/x")), Errno::ENOTDIR);
    for (source, dest) in [("/", "/x"), ("/file2", "/."), ("/file2", "/")] {
        assert_eq!(errno(root.rename(cwd, source, dest)), Errno::EBUSY);
    }
    assert_eq!(list(&root, cwd, "/"), ["file2"]);
}

#[test]
fn rename_replaces_a_file() {
    let (root, cwd) = setup();
    make_file(&root, "/new", b"new");
    let old = create(&root, "/old", b"old");
    let (fs, inode) = root.inode_of(&old).unwrap();
    root.rename(cwd, "/new", "/old").unwrap();
    assert_eq!(list(&root, cwd, "/"), ["old"]);
    assert_eq!(contents(&root, cwd, "/old").unwrap(), b"new");
    // The replaced file is freed when it is closed.
    assert_eq!(root.read_direct(fs, inode, 0, &mut [0; 3]), Ok(3));
    root.close(old).unwrap();
    assert_eq!(
        errno(root.read_direct(fs, inode, 0, &mut [0; 3])),
        Errno::ENOENT
    );
    // Two names of one file: nothing happens.
    root.link(cwd, "/old", "/link").unwrap();
    root.rename(cwd, "/old", "/link").unwrap();
    assert_eq!(list(&root, cwd, "/"), ["link", "old"]);
}

#[test]
fn rename_moves_a_directory() {
    let (root, cwd) = setup();
    for dir in ["/a", "/a/dir", "/a/dir/sub", "/b", "/b/empty"] {
        root.mkdir(cwd, dir).unwrap();
    }
    make_file(&root, "/a/dir/file", b"x");
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/a/dir/sub").unwrap();
    // The new parent and the paths follow the move.
    root.rename(cwd, "/a/dir/", "/b/empty").unwrap();
    assert_eq!(root.path_of(wd.dir).unwrap(), "/b/empty/sub");
    assert_eq!(contents(&root, wd.dir, "../file").unwrap(), b"x");
    assert_eq!(list(&root, wd.dir, "../.."), ["empty"]);
    assert_eq!(list(&root, cwd, "/a"), Vec::<String>::new());
    root.release_cwd(wd);

    // Not into itself, and only onto an empty directory.
    for dest in ["/b/x", "/b/empty/x", "/b/empty/sub/x"] {
        assert_eq!(errno(root.rename(cwd, "/b", dest)), Errno::EINVAL);
    }
    assert_eq!(errno(root.rename(cwd, "/a", "/b")), Errno::ENOTEMPTY);
    make_file(&root, "/file", b"");
    assert_eq!(errno(root.rename(cwd, "/a", "/file")), Errno::ENOTDIR);
    assert_eq!(errno(root.rename(cwd, "/file", "/a")), Errno::EISDIR);
    assert_eq!(list(&root, cwd, "/"), ["a", "b", "file"]);
    // Not a mount point.
    root.mount(cwd, "/a", TempFS::new()).unwrap();
    assert_eq!(errno(root.rename(cwd, "/a", "/c")), Errno::EBUSY);
    assert_eq!(errno(root.rename(cwd, "/file", "/a/f")), Errno::EXDEV);
}

/// A tmpfs without [`SimpleFileSystem::rename`].
struct NoRename(TempFS);

impl SimpleFileSystem for NoRename {
    fn root(&self) -> INodeNum {
        SimpleFileSystem::root(&self.0)
    }
    fn create(&mut self, parent: INodeNum, name: &Path) -> Result<INodeNum> {
        SimpleFileSystem::create(&mut self.0, parent, name)
    }
    fn mkdir(&mut self, parent: INodeNum, name: &Path) -> Result<INodeNum> {
        SimpleFileSystem::mkdir(&mut self.0, parent, name)
    }
    fn readdir(&mut self, dir: INodeNum) -> Result<DirEntries> {
        SimpleFileSystem::readdir(&mut self.0, dir)
    }
    fn stat(&mut self, file: INodeNum) -> Result<FileInfo> {
        SimpleFileSystem::stat(&mut self.0, file)
    }
    fn link(&mut self, source: INodeNum, parent: INodeNum, name: &Path) -> Result<()> {
        SimpleFileSystem::link(&mut self.0, source, parent, name)
    }
    fn unlink(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        SimpleFileSystem::unlink(&mut self.0, parent, name)
    }
}

#[test]
fn rename_without_support_of_the_file_system() {
    let root = RootFileSystem::new();
    let wd = root.mount_root(NoRename(TempFS::new())).unwrap();
    root.release_cwd(wd);
    let cwd = root.get_root().unwrap();
    for file in ["/a", "/b"] {
        make_file(&root, file, b"");
    }
    root.mkdir(cwd, "/dir").unwrap();
    root.rename(cwd, "/a", "/dir/c").unwrap();
    assert_eq!(list(&root, cwd, "/dir"), ["c"]);
    assert_eq!(errno(root.rename(cwd, "/b", "/dir/c")), Errno::EPERM);
    assert_eq!(errno(root.rename(cwd, "/dir", "/dir2")), Errno::EPERM);
    assert_eq!(list(&root, cwd, "/"), ["b", "dir"]);
}

#[test]
fn regular_file_as_a_parent_is_enotdir() {
    let (root, cwd) = setup();
    make_file(&root, "/file", b"");
    assert_eq!(errno(root.mkdir(cwd, "/file/dir")), Errno::ENOTDIR);
    assert_eq!(
        errno(root.open(cwd, "/file/new", OpenOptions::CREATE)),
        Errno::ENOTDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/file/new", OpenOptions::READ)),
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
    let (root, cwd) = setup();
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
    // It leads nowhere.
    assert_eq!(
        errno(root.open(cwd, "/link", OpenOptions::READ)),
        Errno::ENOENT
    );
    assert_eq!(list(&root, cwd, "/"), ["link"]);
}

#[test]
fn open_create_makes_the_target_of_a_symlink() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    // Relative to the directory of the link.
    root.symlink(cwd, "target", "/dir/link").unwrap();
    root.symlink(cwd, "/dir/link", "/link").unwrap();
    make_file(&root, "/link", b"x");
    assert_eq!(list(&root, cwd, "/dir"), ["link", "target"]);
    assert_eq!(contents(&root, cwd, "/dir/target").unwrap(), b"x");
    // `O_EXCL` doesn't follow it.
    root.symlink(cwd, "missing", "/new").unwrap();
    let exclusive = OpenOptions {
        create: Create::New,
        ..OpenOptions::CREATE
    };
    assert_eq!(errno(root.open(cwd, "/new", exclusive)), Errno::EEXIST);
    let file = root.open(cwd, "/missing", exclusive).unwrap();
    root.close(file).unwrap();
}

#[test]
fn open_checks_the_access() {
    let (root, cwd) = setup();
    make_file(&root, "/file", b"hello");
    let read = root.open(cwd, "/file", OpenOptions::READ).unwrap();
    assert_eq!(errno(root.write(&read, b"x")), Errno::EBADF);
    assert_eq!(errno(root.ftruncate(&read, 0)), Errno::EINVAL);
    root.close(read).unwrap();

    let write_only = |append, truncate| OpenOptions {
        access: FileAccess {
            read: false,
            write: true,
            append,
        },
        truncate,
        ..OpenOptions::READ
    };
    let append = root.open(cwd, "/file", write_only(true, false)).unwrap();
    assert_eq!(errno(root.read(&append, &mut [0; 1])), Errno::EBADF);
    assert_eq!(errno(root.file_mapping(&append, 0)), Errno::EACCES);
    assert_eq!(root.write(&append, b" wor"), Ok(4));
    root.lseek(&append, SeekFrom::Start, 0).unwrap();
    assert_eq!(root.write(&append, b"ld"), Ok(2));
    assert_eq!(root.lseek(&append, SeekFrom::Current, 0), Ok(11));
    root.close(append).unwrap();
    assert_eq!(contents(&root, cwd, "/file").unwrap(), b"hello world");

    let truncated = root.open(cwd, "/file", write_only(false, true)).unwrap();
    assert_eq!(root.fstat(&truncated).unwrap().size, 0);
    root.close(truncated).unwrap();

    let directory = OpenOptions {
        directory: true,
        ..OpenOptions::READ
    };
    assert_eq!(errno(root.open(cwd, "/file", directory)), Errno::ENOTDIR);
    let dir = root.open(cwd, "/", directory).unwrap();
    // The offset of a directory can be read.
    assert_eq!(root.lseek(&dir, SeekFrom::Current, 0), Ok(0));
    assert_eq!(errno(root.lseek(&dir, SeekFrom::End, 0)), Errno::EINVAL);
    root.close(dir).unwrap();
}

#[test]
fn open_create_of_a_directory_is_eisdir() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    assert_eq!(
        errno(root.open(cwd, "/dir", OpenOptions::CREATE)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/", OpenOptions::CREATE)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/new/", OpenOptions::CREATE)),
        Errno::EISDIR
    );
    assert_eq!(
        errno(root.open(cwd, "/dir/.", OpenOptions::CREATE)),
        Errno::EISDIR
    );
    // Nor can a directory be opened for writing.
    assert_eq!(
        errno(root.open(cwd, "/dir", OpenOptions::READ_WRITE)),
        Errno::EISDIR
    );
    // A directory can't be read as a file.
    let dir = root.open(cwd, "/dir", OpenOptions::READ).unwrap();
    assert_eq!(errno(root.read(&dir, &mut [0; 4])), Errno::EISDIR);
    assert_eq!(errno(root.ftruncate(&dir, 0)), Errno::EINVAL);
    root.close(dir).unwrap();
    assert_eq!(list(&root, cwd, "/"), ["dir"]);
}

#[test]
fn mkdir_of_an_existing_name_is_eexist() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&root, "/file", b"");
    for path in ["/", "/dir", "/dir/", "/dir/.", "/dir/..", "/file"] {
        assert_eq!(errno(root.mkdir(cwd, path)), Errno::EEXIST, "{path}");
    }
    assert_eq!(errno(root.mkdir(cwd, "")), Errno::ENOENT);
    assert_eq!(errno(root.mkdir(cwd, "/missing/dir")), Errno::ENOENT);
}

#[test]
fn chdir_errors_keep_the_working_directory() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/dir").unwrap();
    let before = wd.dir;
    assert_eq!(errno(root.chdir(&mut wd, "missing")), Errno::ENOENT);
    assert_eq!(errno(root.chdir(&mut wd, "")), Errno::ENOENT);
    assert_eq!(wd.dir, before);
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
    let (root, cwd) = setup();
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
        assert_eq!(root.path_of(wd.dir).unwrap(), expected, "{path}");
    }
    root.release_cwd(wd);
}

#[test]
fn removed_working_directory() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/dir").unwrap();
    let mut wd = root.root_cwd().unwrap();
    root.chdir(&mut wd, "/dir").unwrap();
    root.rmdir(cwd, "/dir").unwrap();
    // Nothing can be made in it, and it can't be listed.
    assert_eq!(
        errno(root.open(wd.dir, "new", OpenOptions::CREATE)),
        Errno::ENOENT
    );
    assert_eq!(errno(root.mkdir(wd.dir, "new")), Errno::ENOENT);
    let dir = root.open(wd.dir, ".", OpenOptions::READ).unwrap();
    assert_eq!(errno(root.getdents(&dir, &mut [0; 64])), Errno::ENOENT);
    root.close(dir).unwrap();
    // It has no path.
    assert_eq!(errno(root.path_of(wd.dir)), Errno::ENOENT);
    // `..` still leads out.
    root.chdir(&mut wd, "..").unwrap();
    assert_eq!(wd.dir, cwd);
    // A new directory may get the old inode number: it is a new, empty
    // directory.
    root.mkdir(cwd, "/dir").unwrap();
    make_file(&root, "/dir/file", b"x");
    assert_eq!(list(&root, cwd, "/dir"), ["file"]);
    root.release_cwd(wd);
}

#[test]
fn dirents() {
    let (root, cwd) = setup();
    make_file(&root, "/file", b"test");
    make_file(&root, "/file2", b"test");
    root.mkdir(cwd, "/dir").unwrap();
    let mut dirents = vec![0u64; 1024];
    let dir = root.open(cwd, "/", OpenOptions::READ).unwrap();
    let n = root.getdents(&dir, dirents.as_mut_bytes()).unwrap();
    let mut entries = parse_dirents(&dirents.as_bytes()[..n]);
    // `.`, `..` and three entries. The offset of the fourth one leads to the
    // last one.
    assert_eq!(entries.len(), 5);
    root.lseek(&dir, SeekFrom::Start, entries[3].1.d_off)
        .unwrap();
    let n = root.getdents(&dir, dirents.as_mut_bytes()).unwrap();
    let rest = parse_dirents(&dirents.as_bytes()[..n]);
    assert_eq!(rest.len(), 1);
    let header = rest[0].1;
    assert_eq!(header.d_ino, entries[4].1.d_ino);
    assert_eq!(usize::from(header.d_reclen), n);
    // The offset of the last entry leads to the end.
    root.lseek(&dir, SeekFrom::Start, header.d_off).unwrap();
    assert_eq!(root.getdents(&dir, dirents.as_mut_bytes()), Ok(0));
    root.close(dir).unwrap();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let names: Vec<_> = entries
        .iter()
        .map(|(name, h)| (name.as_str(), h.d_type))
        .collect();
    assert_eq!(
        names,
        [
            (".", syscall::DT_DIR),
            ("..", syscall::DT_DIR),
            ("dir", syscall::DT_DIR),
            ("file", syscall::DT_REG),
            ("file2", syscall::DT_REG)
        ]
    );
    // A regular file is not a directory.
    let file = root.open(cwd, "/file", OpenOptions::READ).unwrap();
    assert_eq!(
        errno(root.getdents(&file, dirents.as_mut_bytes())),
        Errno::ENOTDIR
    );
    root.close(file).unwrap();
}

#[test]
fn dirents_small_buffer() {
    let (root, cwd) = setup();
    make_file(&root, "/a", b"");
    let dir = root.open(cwd, "/", OpenOptions::READ).unwrap();
    // `.`, `..` and `a` have records of the same size.
    let reclen = size_of::<Dirent64>();
    // Too small for one record: an error, and nothing is written.
    let mut buffer = vec![0xAAu8; reclen - 1];
    assert_eq!(root.getdents(&dir, &mut buffer), Err(Error::BufferTooSmall));
    assert!(buffer.iter().all(|&byte| byte == 0xAA));
    // Room for one and a half records: one record, and the rest of the
    // buffer is untouched.
    let mut buffer = vec![0xAAu8; reclen + reclen / 2];
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), reclen);
    assert!(buffer[reclen..].iter().all(|&byte| byte == 0xAA));
    // The other two records come next, then the end.
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), reclen);
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), reclen);
    assert_eq!(root.getdents(&dir, &mut buffer).unwrap(), 0);
    root.close(dir).unwrap();
}

#[test]
fn ftruncate() {
    let (root, cwd) = setup();
    let file = create(&root, "/file", b"test");
    root.ftruncate(&file, 2).unwrap();
    // The offset stays, and an empty write past the end changes nothing.
    assert_eq!(root.lseek(&file, SeekFrom::Current, 0), Ok(4));
    assert_eq!(root.write(&file, b""), Ok(0));
    assert_eq!(root.fstat(&file).unwrap().size, 2);
    root.ftruncate(&file, 10).unwrap();
    assert_eq!(root.fstat(&file).unwrap().size, 10);
    root.close(file).unwrap();
    assert_eq!(
        contents(&root, cwd, "/file").unwrap(),
        b"te\0\0\0\0\0\0\0\0"
    );
    assert_eq!(errno(root.ftruncate(&OpenFile::Console, 0)), Errno::EINVAL);
}

#[test]
fn special_files_have_no_inode() {
    let (root, _) = setup();
    // (Not a pipe: its lock can't run on the host.)
    let file = &OpenFile::Console;
    assert_eq!(errno(root.inode_of(file)), Errno::EINVAL);
    assert_eq!(errno(root.lseek(file, SeekFrom::Start, 0)), Errno::ESPIPE);
    assert_eq!(errno(root.read(file, &mut [0; 1])), Errno::EBADF);
}

#[test]
fn unlinked_file_is_freed_when_closed() {
    let (root, cwd) = setup();
    let file = create(&root, "/file", b"data");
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
    let (root, _) = setup();
    let file = create(&root, "/file", b"");
    drop(file);
}

/// Threads that work on two file systems at once, in both orders, don't deadlock
/// and leave no reference behind.
#[test]
fn threads_use_several_file_systems() {
    const ROUNDS: usize = 200;
    let (root, cwd) = setup();
    for dir in ["/a", "/b", "/c"] {
        root.mkdir(cwd, dir).unwrap();
    }
    root.mount(cwd, "/a", TempFS::new()).unwrap();
    root.mount(cwd, "/b", TempFS::new()).unwrap();
    std::thread::scope(|scope| {
        let root = &root;
        for (dir, other) in [("/a", "/b"), ("/b", "/a")] {
            // Paths that go through both file systems, in opposite orders.
            scope.spawn(move || {
                let path = format!("{other}/..{dir}/file");
                let moved = format!("{other}/..{dir}/moved");
                for _ in 0..ROUNDS {
                    make_file(root, &path, b"data");
                    root.rename(cwd, &path, &moved).unwrap();
                    assert_eq!(contents(root, cwd, &moved).unwrap(), b"data");
                    let result = root.rename(cwd, &moved, &format!("{other}/file"));
                    assert_eq!(errno(result), Errno::EXDEV);
                    root.unlink(cwd, &moved).unwrap();
                }
            });
        }
        scope.spawn(move || {
            for _ in 0..ROUNDS {
                root.mount(cwd, "/c", TempFS::new()).unwrap();
                root.unmount(cwd, "/c").unwrap();
                root.sync().unwrap();
            }
        });
    });
    root.unmount(cwd, "/a").unwrap();
    root.unmount(cwd, "/b").unwrap();
}

/// Threads that create the same file with `O_CREAT` all open it, and a removed
/// file gets no new link.
#[test]
fn threads_create_and_remove_the_same_file() {
    let (root, cwd) = setup();
    root.mkdir(cwd, "/m").unwrap();
    root.mount(cwd, "/m", TempFS::new()).unwrap();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                for _ in 0..200 {
                    let file = root.open(cwd, "/m/../m/file", OpenOptions::CREATE).unwrap();
                    root.close(file).unwrap();
                    for result in [
                        root.link(cwd, "/m/file", "/m/../m/link"),
                        root.unlink(cwd, "/m/file"),
                        root.unlink(cwd, "/m/link"),
                    ] {
                        assert!(matches!(
                            result,
                            Ok(()) | Err(Error::NotFound | Error::Exists)
                        ));
                    }
                }
            });
        }
    });
    assert_eq!(list(&root, cwd, "/m"), Vec::<String>::new());
    root.unmount(cwd, "/m").unwrap();
}
