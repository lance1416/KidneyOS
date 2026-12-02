//! The tree of mounted file systems, and the file system calls on it.
//!
//! - [`mount`]: the mount table (the mounted file systems, by id).
//! - [`manager`]: one mounted file system: its open files, the references to
//!   its inodes, and the checks before each VFS call.
//! - [`dcache`]: the dentry cache, the directory entries that the kernel has
//!   read.
//! - [`resolve`]: path resolution, with the iterative resolver of
//!   [`crate::vfs::path`].
//! - [`open_file`]: open files and the operations on them.
//!
//! [`RootFileSystem`] ties them together. It sits behind the root file system
//! lock (see `docs/kernel-locking.md`).

mod dcache;
mod manager;
mod mount;
mod open_file;
mod resolve;
#[cfg(test)]
mod tests;

pub use self::mount::{FileSystemID, FsLocation, MAX_MOUNT_POINTS};
pub use self::open_file::{Cwd, Mode, OpenFile, OpenFileId, SeekFrom};

use self::mount::MountTable;
use self::resolve::LastName;
use crate::vfs::path::FollowLast;
use crate::vfs::{Error, FileSystem, INodeNum, Path, Result};
use core::sync::atomic::AtomicU64;

/// All mounted file systems, as one tree.
pub struct RootFileSystem {
    file_systems: MountTable,
    /// The id of the next regular file opened.
    next_open_file_id: u64,
}

impl RootFileSystem {
    pub const fn new() -> Self {
        Self {
            file_systems: MountTable::new(),
            next_open_file_id: 0,
        }
    }

    /// The root directory, `/`.
    pub fn get_root(&self) -> Result<FsLocation> {
        let fs = self.file_systems.root()?;
        Ok((fs, self.file_systems.get(fs).root()))
    }

    /// The working directory of the first process: `/`, with a reference
    /// (see [`Self::release_cwd`]).
    pub fn root_cwd(&mut self) -> Result<Cwd> {
        let dir = self.get_root()?;
        self.increment_inode_ref_count(dir.0, dir.1);
        Ok(Cwd {
            dir,
            path: "/".into(),
        })
    }

    /// A copy of `cwd`, for a new process, with its own reference.
    pub fn share_cwd(&mut self, cwd: &Cwd) -> Cwd {
        self.increment_inode_ref_count(cwd.dir.0, cwd.dir.1);
        cwd.clone()
    }

    /// Gives up the reference a process holds on its working directory.
    pub fn release_cwd(&mut self, cwd: Cwd) {
        self.decrement_inode_ref_count(cwd.dir.0, cwd.dir.1);
    }

    fn new_open_file_id(&mut self) -> OpenFileId {
        let id = OpenFileId(self.next_open_file_id);
        self.next_open_file_id += 1;
        id
    }

    /// Mounts `fs` at `/`.
    pub fn mount_root<F: FileSystem + 'static>(&mut self, fs: F) -> Result<()> {
        self.file_systems.add(fs, None).map(drop)
    }

    /// Mounts `fs` on the empty directory `path`.
    pub fn mount<F: FileSystem + 'static>(
        &mut self,
        cwd: FsLocation,
        path: &Path,
        fs: F,
    ) -> Result<()> {
        let (parent_fs, dir) = self.resolve(cwd, path, FollowLast::Yes)?;
        if !self.file_systems.get(parent_fs).is_directory(dir) {
            return Err(Error::NotDirectory);
        }
        let new_fs = self.file_systems.add(fs, Some((parent_fs, dir)))?;
        let result = self.file_systems.get_mut(parent_fs).mount(dir, new_fs);
        if result.is_err() {
            self.file_systems.remove(new_fs);
        }
        result
    }

    /// Unmounts the file system mounted at `path`. Fails with
    /// [`Error::FileSystemInUse`] while anything refers to it.
    pub fn unmount(&mut self, cwd: FsLocation, path: &Path) -> Result<()> {
        let (fs_id, inode) = self.resolve(cwd, path, FollowLast::Yes)?;
        let fs = self.file_systems.get(fs_id);
        if inode != fs.root() {
            return Err(Error::NotMounted);
        }
        let Some((parent_fs, mount_point)) = fs.mount_point() else {
            // `/` stays.
            return Err(Error::FileSystemInUse);
        };
        let fs = self.file_systems.get_mut(fs_id);
        if !fs.can_be_safely_unmounted() {
            return Err(Error::FileSystemInUse);
        }
        fs.sync()?;
        self.file_systems.get_mut(parent_fs).unmount(mount_point)?;
        self.file_systems.remove(fs_id);
        Ok(())
    }

    /// Opens the file at `path` (relative to `cwd`). Give it to
    /// [`Self::close`] when it isn't needed any more.
    ///
    /// [`Mode::CreateReadWrite`] creates a regular file if `path` names
    /// nothing. It fails with [`Error::IsDirectory`] for a directory, and
    /// with [`Error::Exists`] for a symbolic link that leads nowhere.
    pub fn open(&mut self, cwd: FsLocation, path: &Path, mode: Mode) -> Result<OpenFile> {
        let (fs, inode) = match self.resolve(cwd, path, FollowLast::Yes) {
            Err(Error::NotFound) if mode == Mode::CreateReadWrite => {
                return self.create(cwd, path);
            }
            result => result?,
        };
        let is_dir = self.file_systems.get(fs).is_directory(inode);
        if is_dir && mode == Mode::CreateReadWrite {
            return Err(Error::IsDirectory);
        }
        let id = self.new_open_file_id();
        self.file_systems.get_mut(fs).open(inode, id)?;
        Ok(OpenFile::Regular {
            fs,
            id,
            offset: AtomicU64::new(0),
            is_dir,
        })
    }

    /// Creates and opens the regular file `path`.
    fn create(&mut self, cwd: FsLocation, path: &Path) -> Result<OpenFile> {
        let ((fs, parent), last) = self.resolve_parent(cwd, path)?;
        let name = match last {
            LastName::Entry {
                name,
                dir_only: false,
            } => name,
            // As on Linux: `open("new/", O_CREAT)` is EISDIR.
            _ => return Err(Error::IsDirectory),
        };
        let id = self.new_open_file_id();
        self.file_systems.get_mut(fs).create(parent, name, id)?;
        Ok(OpenFile::Regular {
            fs,
            id,
            offset: AtomicU64::new(0),
            is_dir: false,
        })
    }

    /// Changes the working directory `cwd` to `path`. On an error, `cwd`
    /// doesn't change.
    pub fn chdir(&mut self, cwd: &mut Cwd, path: &Path) -> Result<()> {
        let (fs_id, inode) = self.resolve(cwd.dir, path, FollowLast::Yes)?;
        if !self.file_systems.get(fs_id).is_directory(inode) {
            return Err(Error::NotDirectory);
        }
        // The working directory holds a reference (e.g. this prevents it from being unmounted).
        self.increment_inode_ref_count(fs_id, inode);
        let (prev_fs, prev_inode) = core::mem::replace(&mut cwd.dir, (fs_id, inode));
        self.decrement_inode_ref_count(prev_fs, prev_inode);

        if path.starts_with('/') {
            cwd.path.clear();
        }
        for component in path.split('/') {
            match component {
                "" | "." => {}
                ".." => match cwd.path.rfind('/') {
                    Some(0) | None => cwd.path.truncate(1),
                    Some(last_slash) => cwd.path.truncate(last_slash),
                },
                _ => {
                    if !cwd.path.ends_with('/') {
                        cwd.path.push('/');
                    }
                    cwd.path.push_str(component);
                }
            }
        }
        if cwd.path.is_empty() {
            cwd.path.push('/');
        }
        Ok(())
    }

    pub fn mkdir(&mut self, cwd: FsLocation, path: &Path) -> Result<()> {
        let ((fs, parent), last) = self.resolve_parent(cwd, path)?;
        let LastName::Entry { name, .. } = last else {
            return Err(Error::Exists);
        };
        self.file_systems.get_mut(fs).mkdir(parent, name)
    }

    pub fn unlink(&mut self, cwd: FsLocation, path: &Path) -> Result<()> {
        let ((fs, parent), last) = self.resolve_parent(cwd, path)?;
        let name = match last {
            LastName::Entry {
                name,
                dir_only: false,
            } => name,
            LastName::Entry { dir_only: true, .. } => {
                // `unlink("x/")`: EISDIR for a directory, as for "x".
                self.resolve(cwd, path, FollowLast::No)?;
                return Err(Error::IsDirectory);
            }
            LastName::Root | LastName::Dot(_) => return Err(Error::IsDirectory),
        };
        self.file_systems.get_mut(fs).unlink(parent, name)
    }

    pub fn rmdir(&mut self, cwd: FsLocation, path: &Path) -> Result<()> {
        let ((fs, parent), last) = self.resolve_parent(cwd, path)?;
        let name = match last {
            LastName::Entry { name, .. } => name,
            LastName::Root => return Err(Error::FileSystemInUse),
            LastName::Dot(".") => return Err(Error::InvalidArgument),
            LastName::Dot(_) => return Err(Error::NotEmpty),
        };
        self.file_systems.get_mut(fs).rmdir(parent, name)
    }

    /// Makes `dest` a hard link to `source`. A symbolic link in the last
    /// component of `source` is not followed (as on Linux).
    pub fn link(&mut self, cwd: FsLocation, source: &Path, dest: &Path) -> Result<()> {
        let (source_fs, inode) = self.resolve(cwd, source, FollowLast::No)?;
        let ((dest_fs, parent), last) = self.resolve_parent(cwd, dest)?;
        let name = new_entry_name(last)?;
        if self.file_systems.get(source_fs).is_directory(inode) {
            return Err(Error::NotPermitted);
        }
        if dest_fs != source_fs {
            return Err(Error::HardLinkBetweenFileSystems);
        }
        self.file_systems.get_mut(dest_fs).link(inode, parent, name)
    }

    /// Makes `dest` a symbolic link to `target`.
    pub fn symlink(&mut self, cwd: FsLocation, target: &Path, dest: &Path) -> Result<()> {
        if target.is_empty() {
            return Err(Error::NotFound);
        }
        let ((fs, parent), last) = self.resolve_parent(cwd, dest)?;
        let name = new_entry_name(last)?;
        self.file_systems.get_mut(fs).symlink(target, parent, name)
    }

    /// Renames a file or a symbolic link (a directory can't be renamed:
    /// [`Error::NotPermitted`]). An existing `dest` is not replaced
    /// ([`Error::Exists`]).
    pub fn rename(&mut self, cwd: FsLocation, source: &Path, dest: &Path) -> Result<()> {
        let ((source_fs, source_parent), source_last) = self.resolve_parent(cwd, source)?;
        let ((dest_fs, dest_parent), dest_last) = self.resolve_parent(cwd, dest)?;
        let source_name = match source_last {
            LastName::Entry { name, .. } => name,
            LastName::Root => return Err(Error::FileSystemInUse),
            LastName::Dot(_) => return Err(Error::InvalidArgument),
        };
        let dest_name = match dest_last {
            LastName::Entry { name, .. } => name,
            LastName::Root => return Err(Error::FileSystemInUse),
            LastName::Dot(_) => return Err(Error::InvalidArgument),
        };
        if path_names_directory(source) || path_names_directory(dest) {
            // Only a directory can be named with a trailing `/`, and
            // directories can't be renamed.
            let (fs, inode) = self.resolve(cwd, source, FollowLast::No)?;
            if !self.file_systems.get(fs).is_directory(inode) {
                return Err(Error::NotDirectory);
            }
            return Err(Error::NotPermitted);
        }
        if source_fs != dest_fs {
            return Err(Error::HardLinkBetweenFileSystems);
        }
        self.file_systems.get_mut(source_fs).rename(
            source_parent,
            source_name,
            dest_parent,
            dest_name,
        )
    }

    /// Syncs all file systems to disk. It goes on after a failure, and
    /// returns the first error.
    pub fn sync(&mut self) -> Result<()> {
        let mut result = Ok(());
        for fs in self.file_systems.iter_mut() {
            result = result.and(fs.sync());
        }
        result
    }

    /// Adds a reference to an inode (see
    /// [`manager::ManagedFileSystem::inc_ref`]).
    pub fn increment_inode_ref_count(&mut self, fs: FileSystemID, inode: INodeNum) {
        self.file_systems.get_mut(fs).inc_ref(inode);
    }

    /// Drops a reference to an inode.
    pub fn decrement_inode_ref_count(&mut self, fs: FileSystemID, inode: INodeNum) {
        self.file_systems.get_mut(fs).dec_ref(inode);
    }

    /// Reads from `inode` of `fs` at `offset`, until `buffer` is full or the
    /// file ends (for the page fault handler).
    pub fn read_direct(
        &mut self,
        fs: FileSystemID,
        inode: INodeNum,
        offset: u64,
        buffer: &mut [u8],
    ) -> Result<usize> {
        self.file_systems
            .get_mut(fs)
            .read_direct(inode, offset, buffer)
    }
}

impl Default for RootFileSystem {
    fn default() -> Self {
        Self::new()
    }
}

/// The name of a new entry (made by `link` or `symlink`).
fn new_entry_name(last: LastName<'_>) -> Result<&Path> {
    match last {
        LastName::Entry {
            name,
            dir_only: false,
        } => Ok(name),
        // The new entry would not be a directory.
        LastName::Entry { dir_only: true, .. } => Err(Error::NotDirectory),
        LastName::Root | LastName::Dot(_) => Err(Error::Exists),
    }
}

/// Whether `path` ends with `/`, so that it can only name a directory.
fn path_names_directory(path: &Path) -> bool {
    path.len() > 1 && path.ends_with('/')
}
