//! Path resolution in the mounted file systems: the root file system is the
//! [`Namespace`] of the iterative resolver in [`crate::vfs::path`].

use super::RootFileSystem;
use super::mount::{FileSystemID, FsLocation};
use crate::vfs::path::{self, FollowLast, Namespace};
use crate::vfs::{Error, INodeNum, Path, Result};
use alloc::string::String;

impl Namespace for RootFileSystem {
    type FsId = FileSystemID;

    fn root(&self) -> Result<FsLocation> {
        self.get_root()
    }

    fn fs_root(&self, fs: FileSystemID) -> INodeNum {
        self.file_systems.get(fs).root()
    }

    fn mount_point(&self, fs: FileSystemID) -> Option<FsLocation> {
        self.file_systems.get(fs).mount_point()
    }

    fn mounted_at(&self, fs: FileSystemID, dir: INodeNum) -> Option<FileSystemID> {
        self.file_systems.get(fs).mount_point_at(dir)
    }

    fn lookup(&mut self, fs: FileSystemID, dir: INodeNum, name: &Path) -> Result<INodeNum> {
        self.file_systems.get_mut(fs).lookup(dir, name)
    }

    fn read_link(
        &mut self,
        fs: FileSystemID,
        inode: INodeNum,
        target: &mut String,
    ) -> Result<bool> {
        self.file_systems.get_mut(fs).read_link(inode, target)
    }

    fn is_directory(&mut self, fs: FileSystemID, inode: INodeNum) -> Result<bool> {
        Ok(self.file_systems.get(fs).is_directory(inode))
    }
}

/// The last component of a path, sorted by what it can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LastName<'a> {
    /// The path is `/` (or only slashes).
    Root,
    /// `.` or `..`.
    Dot(&'a Path),
    /// An entry name. `dir_only` is true if the path ends with `/`, so the
    /// entry must be a directory.
    Entry { name: &'a Path, dir_only: bool },
}

impl RootFileSystem {
    /// Resolves `path`, relative to `cwd` unless it starts with `/`.
    pub(super) fn resolve(
        &mut self,
        cwd: FsLocation,
        path: &Path,
        follow_last: FollowLast,
    ) -> Result<FsLocation> {
        path::resolve(self, cwd, path, follow_last)
    }

    /// Resolves the directory that contains the last component of `path`,
    /// and returns it with that component.
    pub(super) fn resolve_parent<'a>(
        &mut self,
        cwd: FsLocation,
        path: &'a Path,
    ) -> Result<(FsLocation, LastName<'a>)> {
        if path.is_empty() {
            return Err(Error::NotFound);
        }
        let (dir, name) = path::split_last(path);
        let parent = self.resolve(cwd, dir, FollowLast::Yes)?;
        if !self.file_systems.get(parent.0).is_directory(parent.1) {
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
