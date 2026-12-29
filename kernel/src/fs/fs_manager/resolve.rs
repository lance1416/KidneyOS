//! Path resolution in the mounted file systems, with [`crate::vfs::path`].

use super::manager::ManagedFileSystem;
use super::mount::{FileSystemID, FsLocation, MountTable, MountedGuard};
use crate::vfs::path::{self, FollowLast, Namespace};
use crate::vfs::{Error, INodeNum, Path, Result};
use alloc::string::String;

/// One operation on paths. It locks one file system at a time: the one that
/// was used last.
///
/// The inode that a method returns stays valid until the operation uses another
/// file system. After that, only these stay valid:
///
/// - The root of a file system, and a directory with a mount. The caller keeps
///   the mount table locked, so there are no new mounts and no unmounts.
/// - An inode with a reference, such as a working directory.
pub(super) struct Walk<'a> {
    mounts: &'a MountTable,
    locked: Option<(FileSystemID, MountedGuard<'a>)>,
}

impl<'a> Walk<'a> {
    pub fn new(mounts: &'a MountTable) -> Self {
        Self {
            mounts,
            locked: None,
        }
    }

    /// Locks the file system `id`, and unlocks the previous one.
    pub fn fs(&mut self, id: FileSystemID) -> &mut dyn ManagedFileSystem {
        // Unlock before the new lock, so that no thread holds two.
        self.locked.take_if(|(locked, _)| *locked != id);
        let (_, fs) = self
            .locked
            .get_or_insert_with(|| (id, self.mounts.get(id).lock()));
        fs.as_mut()
    }

    /// Runs `f` with a reference to `at`, so that `f` can use other file systems.
    pub fn with_reference<R>(&mut self, at: FsLocation, f: impl FnOnce(&mut Self) -> R) -> R {
        self.fs(at.0).inc_ref(at.1);
        let result = f(self);
        self.fs(at.0).dec_ref(at.1);
        result
    }
}

impl Namespace for Walk<'_> {
    type FsId = FileSystemID;

    fn root(&self) -> Result<FsLocation> {
        self.mounts.root()
    }

    fn fs_root(&self, fs: FileSystemID) -> INodeNum {
        self.mounts.get(fs).root
    }

    fn mount_point(&self, fs: FileSystemID) -> Option<FsLocation> {
        self.mounts.get(fs).mount_point
    }

    fn mounted_at(&mut self, fs: FileSystemID, dir: INodeNum) -> Option<FileSystemID> {
        self.fs(fs).mount_point_at(dir)
    }

    fn lookup(&mut self, fs: FileSystemID, dir: INodeNum, name: &Path) -> Result<INodeNum> {
        self.fs(fs).lookup(dir, name)
    }

    fn read_link(
        &mut self,
        fs: FileSystemID,
        inode: INodeNum,
        target: &mut String,
    ) -> Result<bool> {
        self.fs(fs).read_link(inode, target)
    }

    fn is_directory(&mut self, fs: FileSystemID, inode: INodeNum) -> Result<bool> {
        Ok(self.fs(fs).is_directory(inode))
    }
}

/// The last component of a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LastName<'a> {
    /// The path has only slashes.
    Root,
    /// `.` or `..`.
    Dot(&'a Path),
    /// An entry name. With `dir_only`, the path ends with `/`, so the entry must
    /// be a directory.
    Entry { name: &'a Path, dir_only: bool },
}

impl Walk<'_> {
    /// Resolves `path`, relative to `cwd` unless it starts with `/`.
    pub fn resolve(
        &mut self,
        cwd: FsLocation,
        path: &Path,
        follow_last: FollowLast,
    ) -> Result<FsLocation> {
        path::resolve(self, cwd, path, follow_last)
    }

    /// Resolves the directory that contains the last component of `path`,
    /// and returns it with that component.
    pub fn resolve_parent<'a>(
        &mut self,
        cwd: FsLocation,
        path: &'a Path,
    ) -> Result<(FsLocation, LastName<'a>)> {
        if path.is_empty() {
            return Err(Error::NotFound);
        }
        let (dir, name) = path::split_last(path);
        let parent = self.resolve(cwd, dir, FollowLast::Yes)?;
        if !self.fs(parent.0).is_directory(parent.1) {
            return Err(Error::NotDirectory);
        }
        let last = match name {
            "" => LastName::Root,
            "." | ".." => LastName::Dot(name),
            _ => LastName::Entry {
                name,
                dir_only: path.ends_with('/'),
            },
        };
        Ok((parent, last))
    }
}
