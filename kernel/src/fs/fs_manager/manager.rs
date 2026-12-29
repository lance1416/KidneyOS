//! The manager of one mounted file system: its open files, the references
//! to its inodes and its dentry cache.
//!
//! The manager makes the checks that [`FileSystem`] requires before it calls
//! the file system. It changes the cache only after the file system has done
//! the operation.

use super::dcache::{Directory, Entries};
use super::mount::{FileSystemID, FsLocation};
use super::open_file::OpenFileId;
use crate::vfs::{
    Error, FileHandle, FileInfo, FileSystem, INodeNum, INodeType, Path, Result, SYMLINK_MAX,
    check_name,
};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use core::num::NonZeroUsize;

/// A [`FileSystemManager`] for any type of file system.
///
/// Names are single components. The methods that add or remove an entry return
/// an error for a name that [`check_name`] rejects.
pub(super) trait ManagedFileSystem: 'static + Send + Sync {
    /// The root directory.
    fn root(&self) -> INodeNum;
    /// The directory this file system is mounted on, or `None` for `/`.
    fn mount_point(&self) -> Option<FsLocation>;
    /// The file system mounted on the directory `dir`, if any.
    fn mount_point_at(&self, dir: INodeNum) -> Option<FileSystemID>;
    /// Whether nothing refers to this file system.
    fn can_be_safely_unmounted(&self) -> bool;
    /// Mounts the file system `fs` on the empty directory `dir`.
    fn mount(&mut self, dir: INodeNum, fs: FileSystemID) -> Result<()>;
    /// Undoes [`Self::mount`].
    fn unmount(&mut self, dir: INodeNum) -> Result<()>;

    /// The entry `name` of the directory `dir` (`..` gives the parent).
    fn lookup(&mut self, dir: INodeNum, name: &Path) -> Result<INodeNum>;
    /// The parent of the directory `dir`, and the name of `dir` in it. `None` if
    /// `dir` is the root or was removed.
    fn parent_entry(&self, dir: INodeNum) -> Option<(INodeNum, &Path)>;
    /// Whether `inode` is a directory.
    fn is_directory(&self, inode: INodeNum) -> bool;
    /// If `inode` is a symbolic link, appends its target to `target` and
    /// returns `true`.
    fn read_link(&mut self, inode: INodeNum, target: &mut String) -> Result<bool>;

    /// Opens `inode` as the open file `fd`.
    fn open(&mut self, inode: INodeNum, fd: OpenFileId) -> Result<()>;
    /// Creates the regular file `name` in `parent`, and opens it as `fd`.
    fn create(&mut self, parent: INodeNum, name: &Path, fd: OpenFileId) -> Result<()>;
    /// Closes the open file `fd`.
    fn close(&mut self, fd: OpenFileId) -> Result<()>;
    /// The inode of the open file `fd`.
    fn inode_of(&self, fd: OpenFileId) -> Result<INodeNum>;
    fn read(&mut self, fd: OpenFileId, offset: u64, buf: &mut [u8]) -> Result<usize>;
    fn write(&mut self, fd: OpenFileId, offset: u64, buf: &[u8]) -> Result<usize>;
    fn fstat(&mut self, fd: OpenFileId) -> Result<FileInfo>;
    fn ftruncate(&mut self, fd: OpenFileId, size: u64) -> Result<()>;
    /// Writes the entries of the open directory `fd` from `offset` on (see
    /// [`Entries::getdents`]).
    fn getdents(&mut self, fd: OpenFileId, offset: &mut u64, output: &mut [u8]) -> Result<usize>;
    /// Reads from `inode` at `offset` until `buf` is full or the file ends.
    fn read_direct(&mut self, inode: INodeNum, offset: u64, buf: &mut [u8]) -> Result<usize>;
    fn sync(&mut self) -> Result<()>;

    fn mkdir(&mut self, parent: INodeNum, name: &Path) -> Result<()>;
    fn unlink(&mut self, parent: INodeNum, name: &Path) -> Result<()>;
    fn rmdir(&mut self, parent: INodeNum, name: &Path) -> Result<()>;
    /// Makes `name` in `parent` a hard link to `source`, which must not be a
    /// directory ([`Error::NotPermitted`]).
    fn link(&mut self, source: INodeNum, parent: INodeNum, name: &Path) -> Result<()>;
    /// Makes `name` in `parent` a symbolic link to `target`.
    fn symlink(&mut self, target: &Path, parent: INodeNum, name: &Path) -> Result<()>;
    /// Moves an entry, and replaces the destination if it exists. A directory can
    /// replace only an empty directory, and can't move into itself
    /// ([`Error::InvalidArgument`]).
    fn rename(
        &mut self,
        source_parent: INodeNum,
        source_name: &Path,
        dest_parent: INodeNum,
        dest_name: &Path,
    ) -> Result<()>;

    /// Adds a reference to `inode`, which keeps it from being released.
    fn inc_ref(&mut self, inode: INodeNum);
    /// Drops a reference to `inode`, and releases it after the last one.
    fn dec_ref(&mut self, inode: INodeNum);
}

/// The manager of a file system of type `F`.
pub(super) struct FileSystemManager<F: FileSystem> {
    fs: F,
    /// The directory this file system is mounted on, or `None` for `/`.
    mount_point: Option<FsLocation>,
    /// The number of references to each inode from open files, working
    /// directories and memory mappings.
    references: BTreeMap<INodeNum, NonZeroUsize>,
    /// The handles of the open files.
    open_files: BTreeMap<OpenFileId, F::FileHandle>,
    /// The dentry cache.
    directories: BTreeMap<INodeNum, Directory>,
    /// The number of file systems mounted on directories of this one.
    mount_count: u32,
}

/// Runs `f` with `inode` open, and then releases the inode if nothing refers to
/// it.
fn with_handle<F: FileSystem, R>(
    fs: &mut F,
    references: &BTreeMap<INodeNum, NonZeroUsize>,
    inode: INodeNum,
    f: impl FnOnce(&mut F, &mut F::FileHandle) -> Result<R>,
) -> Result<R> {
    let mut handle = fs.open(inode)?;
    let result = f(fs, &mut handle);
    drop(handle);
    if !references.contains_key(&inode) {
        fs.release(inode);
    }
    result
}

impl<F: FileSystem + 'static> FileSystemManager<F> {
    pub fn new(fs: F, mount_point: Option<FsLocation>) -> Self {
        let root = fs.root();
        let mut directories = BTreeMap::new();
        directories.insert(root, Directory::new(root));
        Self {
            fs,
            mount_point,
            references: BTreeMap::new(),
            open_files: BTreeMap::new(),
            directories,
            mount_count: 0,
        }
    }

    /// Runs `f` with `inode` open (see [`with_handle`]).
    fn with_handle<R>(
        &mut self,
        inode: INodeNum,
        f: impl FnOnce(&mut F, &mut F::FileHandle) -> Result<R>,
    ) -> Result<R> {
        with_handle(&mut self.fs, &self.references, inode, f)
    }

    /// Releases `inode` if nothing refers to it.
    fn release_if_unused(&mut self, inode: INodeNum) {
        if !self.references.contains_key(&inode) {
            self.fs.release(inode);
        }
    }

    /// The entries of the directory `dir`, which the first call reads from the
    /// file system. Returns [`Error::NotDirectory`] if `dir` is not a directory.
    fn entries(&mut self, dir: INodeNum) -> Result<&mut Entries> {
        let directory = self.directories.get(&dir).ok_or(Error::NotDirectory)?;
        if directory.entries.is_none() {
            let list = self.with_handle(dir, |fs, handle| fs.readdir(handle))?;
            let mut entries = Entries::default();
            for entry in &list {
                entries.add(entry.inode, entry.r#type, &entry.name);
                if entry.r#type == INodeType::Directory {
                    self.directories
                        .entry(entry.inode)
                        .or_insert_with(|| Directory::new(dir));
                }
            }
            if let Some(directory) = self.directories.get_mut(&dir) {
                directory.entries = Some(entries);
            }
        }
        self.directories
            .get_mut(&dir)
            .and_then(|directory| directory.entries.as_mut())
            .ok_or(Error::NotDirectory)
    }

    /// The entries of `dir`, if they were read.
    fn cached_entries(&mut self, dir: INodeNum) -> Option<&mut Entries> {
        self.directories.get_mut(&dir)?.entries.as_mut()
    }

    /// Checks that `name` is valid and not in `dir`, and that `dir` is a
    /// directory that was not removed.
    fn check_new_entry(&mut self, dir: INodeNum, name: &Path) -> Result<()> {
        check_name(name)?;
        if self
            .directories
            .get(&dir)
            .is_some_and(|directory| directory.removed)
        {
            return Err(Error::NotFound);
        }
        if self.entries(dir)?.get(name).is_some() {
            return Err(Error::Exists);
        }
        Ok(())
    }

    /// The inode and type of the entry `name` in `dir`.
    fn entry(&mut self, dir: INodeNum, name: &Path) -> Result<(INodeNum, INodeType)> {
        check_name(name)?;
        let entry = self.entries(dir)?.get(name).ok_or(Error::NotFound)?;
        Ok((entry.inode, entry.r#type))
    }

    /// Removes the directory `inode`, which has no entry left, from the cache, and
    /// releases it if nothing refers to it.
    fn forget_directory(&mut self, inode: INodeNum) {
        if self.references.contains_key(&inode) {
            // `dec_ref` removes it from the cache with the last reference.
            if let Some(directory) = self.directories.get_mut(&inode) {
                directory.remove();
            }
        } else {
            self.directories.remove(&inode);
            self.fs.release(inode);
        }
    }

    /// Whether the directory `dir` is `ancestor` or is below it.
    fn is_below(&self, mut dir: INodeNum, ancestor: INodeNum) -> bool {
        while dir != ancestor {
            match self.directories.get(&dir) {
                // The root is its own parent.
                Some(directory) if directory.parent != dir => dir = directory.parent,
                _ => return false,
            }
        }
        true
    }

    fn add_open_file(&mut self, fd: OpenFileId, handle: F::FileHandle) {
        self.inc_ref(handle.inode());
        let previous = self.open_files.insert(fd, handle);
        debug_assert!(previous.is_none(), "open file ids are unique");
    }

    fn open_file(&mut self, fd: OpenFileId) -> Result<&mut F::FileHandle> {
        self.open_files.get_mut(&fd).ok_or(Error::BadFd)
    }
}

impl<F: 'static + FileSystem> ManagedFileSystem for FileSystemManager<F> {
    fn root(&self) -> INodeNum {
        self.fs.root()
    }

    fn mount_point(&self) -> Option<FsLocation> {
        self.mount_point
    }

    fn mount_point_at(&self, dir: INodeNum) -> Option<FileSystemID> {
        self.directories.get(&dir)?.mount
    }

    fn can_be_safely_unmounted(&self) -> bool {
        self.references.is_empty() && self.mount_count == 0
    }

    fn mount(&mut self, dir: INodeNum, fs: FileSystemID) -> Result<()> {
        if dir == self.fs.root() {
            // The resolver does not look for a mount on a root.
            return Err(Error::FileSystemInUse);
        }
        if !self.entries(dir)?.is_empty() {
            return Err(Error::NotEmpty);
        }
        let directory = self.directories.get_mut(&dir).ok_or(Error::NotDirectory)?;
        if directory.removed {
            return Err(Error::NotFound);
        }
        if directory.mount.is_some() {
            return Err(Error::FileSystemInUse);
        }
        directory.mount = Some(fs);
        self.mount_count += 1;
        Ok(())
    }

    fn unmount(&mut self, dir: INodeNum) -> Result<()> {
        let directory = self.directories.get_mut(&dir).ok_or(Error::NotMounted)?;
        if directory.mount.take().is_none() {
            return Err(Error::NotMounted);
        }
        self.mount_count -= 1;
        Ok(())
    }

    fn lookup(&mut self, dir: INodeNum, name: &Path) -> Result<INodeNum> {
        match name {
            "" | "." => Ok(dir),
            ".." => Ok(self
                .directories
                .get(&dir)
                .ok_or(Error::NotDirectory)?
                .parent),
            _ => Ok(self.entry(dir, name)?.0),
        }
    }

    fn parent_entry(&self, dir: INodeNum) -> Option<(INodeNum, &Path)> {
        let parent = self.directories.get(&dir)?.parent;
        let entries = self.directories.get(&parent)?.entries.as_ref()?;
        Some((parent, entries.name_of(dir)?))
    }

    fn is_directory(&self, inode: INodeNum) -> bool {
        self.directories.contains_key(&inode)
    }

    fn read_link(&mut self, inode: INodeNum, target: &mut String) -> Result<bool> {
        if self.is_directory(inode) {
            return Ok(false);
        }
        self.with_handle(inode, |fs, handle| {
            let info = fs.stat(handle)?;
            if info.r#type != INodeType::Link {
                return Ok(false);
            }
            let size = usize::try_from(info.size)
                .ok()
                .filter(|&size| size <= SYMLINK_MAX)
                .ok_or(Error::Corrupt("symbolic link too long"))?;
            let mut buf = vec![0; size];
            let link = fs
                .readlink(handle, &mut buf)?
                .ok_or(Error::Corrupt("symbolic link longer than its size"))?;
            target.push_str(link);
            Ok(true)
        })
    }

    fn open(&mut self, inode: INodeNum, fd: OpenFileId) -> Result<()> {
        let handle = self.fs.open(inode)?;
        self.add_open_file(fd, handle);
        Ok(())
    }

    fn create(&mut self, parent: INodeNum, name: &Path, fd: OpenFileId) -> Result<()> {
        self.check_new_entry(parent, name)?;
        let handle = self.with_handle(parent, |fs, dir| fs.create(dir, name))?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.add(handle.inode(), INodeType::File, name);
        }
        self.add_open_file(fd, handle);
        Ok(())
    }

    fn close(&mut self, fd: OpenFileId) -> Result<()> {
        let handle = self.open_files.remove(&fd).ok_or(Error::BadFd)?;
        let inode = handle.inode();
        drop(handle);
        self.dec_ref(inode);
        Ok(())
    }

    fn inode_of(&self, fd: OpenFileId) -> Result<INodeNum> {
        Ok(self.open_files.get(&fd).ok_or(Error::BadFd)?.inode())
    }

    fn read(&mut self, fd: OpenFileId, offset: u64, buf: &mut [u8]) -> Result<usize> {
        let handle = self.open_files.get_mut(&fd).ok_or(Error::BadFd)?;
        self.fs.read(handle, offset, buf)
    }

    fn write(&mut self, fd: OpenFileId, offset: u64, buf: &[u8]) -> Result<usize> {
        let handle = self.open_files.get_mut(&fd).ok_or(Error::BadFd)?;
        self.fs.write(handle, offset, buf)
    }

    fn fstat(&mut self, fd: OpenFileId) -> Result<FileInfo> {
        let handle = self.open_files.get(&fd).ok_or(Error::BadFd)?;
        self.fs.stat(handle)
    }

    fn ftruncate(&mut self, fd: OpenFileId, size: u64) -> Result<()> {
        let handle = self.open_files.get_mut(&fd).ok_or(Error::BadFd)?;
        self.fs.truncate(handle, size)
    }

    fn getdents(&mut self, fd: OpenFileId, offset: &mut u64, output: &mut [u8]) -> Result<usize> {
        let inode = self.open_file(fd)?.inode();
        let directory = self.directories.get(&inode).ok_or(Error::NotDirectory)?;
        if directory.removed {
            return Err(Error::NotFound);
        }
        let parent = directory.parent;
        self.entries(inode)?.getdents(inode, parent, offset, output)
    }

    fn read_direct(&mut self, inode: INodeNum, mut offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.with_handle(inode, |fs, handle| {
            let mut bytes_read = 0;
            while bytes_read < buf.len() {
                match fs.read(handle, offset, &mut buf[bytes_read..])? {
                    0 => break,
                    n => {
                        bytes_read += n;
                        offset += n as u64;
                    }
                }
            }
            Ok(bytes_read)
        })
    }

    fn sync(&mut self) -> Result<()> {
        self.fs.sync()
    }

    fn mkdir(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        self.check_new_entry(parent, name)?;
        let inode = self.with_handle(parent, |fs, dir| fs.mkdir(dir, name))?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.add(inode, INodeType::Directory, name);
        }
        self.directories.insert(inode, Directory::empty(parent));
        Ok(())
    }

    fn unlink(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        let (inode, r#type) = self.entry(parent, name)?;
        if r#type == INodeType::Directory {
            return Err(Error::IsDirectory);
        }
        self.with_handle(parent, |fs, dir| fs.unlink(dir, name))?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.remove(name);
        }
        // The file system frees the file now if it has no link left.
        self.release_if_unused(inode);
        Ok(())
    }

    fn rmdir(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        let (inode, r#type) = self.entry(parent, name)?;
        if r#type != INodeType::Directory {
            return Err(Error::NotDirectory);
        }
        if self.mount_point_at(inode).is_some() {
            return Err(Error::FileSystemInUse);
        }
        self.with_handle(parent, |fs, dir| fs.rmdir(dir, name))?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.remove(name);
        }
        self.forget_directory(inode);
        Ok(())
    }

    fn link(&mut self, source: INodeNum, parent: INodeNum, name: &Path) -> Result<()> {
        if self.is_directory(source) {
            return Err(Error::NotPermitted);
        }
        self.check_new_entry(parent, name)?;
        let references = &self.references;
        let r#type = with_handle(&mut self.fs, references, source, |fs, source| {
            let r#type = fs.stat(source)?.r#type;
            with_handle(fs, references, parent, |fs, dir| fs.link(source, dir, name))?;
            Ok(r#type)
        })?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.add(source, r#type, name);
        }
        Ok(())
    }

    fn symlink(&mut self, target: &Path, parent: INodeNum, name: &Path) -> Result<()> {
        if target.is_empty() {
            return Err(Error::NotFound);
        }
        if target.len() > SYMLINK_MAX {
            return Err(Error::NameTooLong);
        }
        self.check_new_entry(parent, name)?;
        let inode = self.with_handle(parent, |fs, dir| fs.symlink(target, dir, name))?;
        if let Some(entries) = self.cached_entries(parent) {
            entries.add(inode, INodeType::Link, name);
        }
        Ok(())
    }

    fn rename(
        &mut self,
        source_parent: INodeNum,
        source_name: &Path,
        dest_parent: INodeNum,
        dest_name: &Path,
    ) -> Result<()> {
        let (source, r#type) = self.entry(source_parent, source_name)?;
        let is_dir = r#type == INodeType::Directory;
        if is_dir && self.is_below(dest_parent, source) {
            return Err(Error::InvalidArgument);
        }
        let replaced = match self.check_new_entry(dest_parent, dest_name) {
            Ok(()) => None,
            Err(Error::Exists) => Some(self.entry(dest_parent, dest_name)?),
            Err(e) => return Err(e),
        };
        if let Some((dest, dest_type)) = replaced {
            if dest == source {
                return Ok(());
            }
            match (is_dir, dest_type == INodeType::Directory) {
                (true, false) => return Err(Error::NotDirectory),
                (false, true) => return Err(Error::IsDirectory),
                (true, true) if !self.entries(dest)?.is_empty() => return Err(Error::NotEmpty),
                _ => {}
            }
        }
        for inode in [Some(source), replaced.map(|(dest, _)| dest)] {
            if inode.is_some_and(|inode| self.mount_point_at(inode).is_some()) {
                return Err(Error::FileSystemInUse);
            }
        }

        let references = &self.references;
        let result = with_handle(&mut self.fs, references, source_parent, |fs, from| {
            with_handle(fs, references, dest_parent, |fs, to| {
                fs.rename(from, source_name, to, dest_name)
            })
        });
        match result {
            Err(Error::Unsupported) if !is_dir && replaced.is_none() => {
                // If the unlink fails, both names stay.
                self.link(source, dest_parent, dest_name)?;
                return self.unlink(source_parent, source_name);
            }
            Err(Error::Unsupported) => return Err(Error::NotPermitted),
            result => result?,
        }

        if let Some(entries) = self.cached_entries(source_parent) {
            entries.remove(source_name);
        }
        if let Some(entries) = self.cached_entries(dest_parent) {
            entries.add(source, r#type, dest_name);
        }
        if let Some(directory) = self.directories.get_mut(&source) {
            directory.parent = dest_parent;
        }
        match replaced {
            Some((dest, INodeType::Directory)) => self.forget_directory(dest),
            Some((dest, _)) => self.release_if_unused(dest),
            None => {}
        }
        Ok(())
    }

    fn inc_ref(&mut self, inode: INodeNum) {
        self.references
            .entry(inode)
            .and_modify(|count| *count = count.saturating_add(1))
            .or_insert(NonZeroUsize::MIN);
    }

    fn dec_ref(&mut self, inode: INodeNum) {
        let Some(count) = self.references.get_mut(&inode) else {
            return;
        };
        if let Some(less) = NonZeroUsize::new(count.get() - 1) {
            *count = less;
            return;
        }
        self.references.remove(&inode);
        if self
            .directories
            .get(&inode)
            .is_some_and(|directory| directory.removed)
        {
            self.directories.remove(&inode);
        }
        self.fs.release(inode);
    }
}
