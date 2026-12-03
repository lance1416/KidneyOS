//! The tree of mounted file systems, and the operations on it.
//!
//! [`RootFileSystem`] is behind the root file system lock (see
//! `docs/kernel-locking.md`).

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
use crate::vfs::{Error, FileSystem, INodeNum, OwnedPath, Path, Result};
use alloc::{format, vec};
use core::sync::atomic::AtomicU64;

/// All mounted file systems, as one tree.
pub struct RootFileSystem {
    file_systems: MountTable,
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

    /// The working directory `/`, with a reference (see [`Self::release_cwd`]).
    pub fn root_cwd(&mut self) -> Result<Cwd> {
        let dir = self.get_root()?;
        self.increment_inode_ref_count(dir.0, dir.1);
        Ok(Cwd {
            dir,
            path: "/".into(),
        })
    }

    /// A copy of `cwd`, with its own reference.
    pub fn share_cwd(&mut self, cwd: &Cwd) -> Cwd {
        self.increment_inode_ref_count(cwd.dir.0, cwd.dir.1);
        cwd.clone()
    }

    /// Drops `cwd` and its reference.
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

    /// Unmounts the file system at `path`. Returns [`Error::FileSystemInUse`] if
    /// anything refers to it.
    pub fn unmount(&mut self, cwd: FsLocation, path: &Path) -> Result<()> {
        let (fs_id, inode) = self.resolve(cwd, path, FollowLast::Yes)?;
        let fs = self.file_systems.get(fs_id);
        if inode != fs.root() {
            return Err(Error::NotMounted);
        }
        let Some((parent_fs, mount_point)) = fs.mount_point() else {
            // `/` can't be unmounted.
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

    /// Opens the file at `path`, relative to `cwd`. The caller must give it to
    /// [`Self::close`].
    ///
    /// [`Mode::CreateReadWrite`] returns [`Error::IsDirectory`] for a directory,
    /// and [`Error::Exists`] for a symbolic link whose target does not exist.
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
            // As on Linux, `open("new/", O_CREAT)` gives `EISDIR`.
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

    /// Changes the working directory `cwd` to `path`. An error leaves `cwd`
    /// unchanged.
    pub fn chdir(&mut self, cwd: &mut Cwd, path: &Path) -> Result<()> {
        let dir = self.resolve(cwd.dir, path, FollowLast::Yes)?;
        if !self.file_systems.get(dir.0).is_directory(dir.1) {
            return Err(Error::NotDirectory);
        }
        if dir == cwd.dir {
            // A removed working directory has no path, but stays usable.
            return Ok(());
        }
        let path = self.path_of(dir)?;
        self.increment_inode_ref_count(dir.0, dir.1);
        let previous = core::mem::replace(cwd, Cwd { dir, path });
        self.release_cwd(previous);
        Ok(())
    }

    /// The absolute path to the directory `dir`, without symbolic links. Returns
    /// [`Error::NotFound`] if the directory was removed.
    fn path_of(&self, dir: FsLocation) -> Result<OwnedPath> {
        let (mut fs_id, mut inode) = dir;
        let mut names = vec![];
        loop {
            let fs = self.file_systems.get(fs_id);
            if inode != fs.root() {
                let (parent, name) = fs.parent_entry(inode).ok_or(Error::NotFound)?;
                names.push(name);
                inode = parent;
            } else if let Some(mount_point) = fs.mount_point() {
                (fs_id, inode) = mount_point;
            } else {
                break;
            }
        }
        names.reverse();
        Ok(format!("/{}", names.join("/")))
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
                // `path` ends with `/`: an error if it is not a directory.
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

    /// Makes `dest` a hard link to `source`. As on Linux, if `source` is a
    /// symbolic link, the link itself gets the new name.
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

    /// Renames a file or a symbolic link. Returns [`Error::NotPermitted`] for a
    /// directory, and [`Error::Exists`] if `dest` exists.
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
            // Only a directory can have a trailing `/`.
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

    /// Syncs every file system, and returns the first error.
    pub fn sync(&mut self) -> Result<()> {
        let mut result = Ok(());
        for fs in self.file_systems.iter_mut() {
            result = result.and(fs.sync());
        }
        result
    }

    /// Adds a reference to an inode, which keeps it from being released.
    pub fn increment_inode_ref_count(&mut self, fs: FileSystemID, inode: INodeNum) {
        self.file_systems.get_mut(fs).inc_ref(inode);
    }

    /// Drops a reference to an inode, and releases it after the last one.
    pub fn decrement_inode_ref_count(&mut self, fs: FileSystemID, inode: INodeNum) {
        self.file_systems.get_mut(fs).dec_ref(inode);
    }

    /// Reads from `inode` of `fs` at `offset`, until `buffer` is full or the
    /// file ends.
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

/// The name for a new entry that is not a directory.
fn new_entry_name(last: LastName<'_>) -> Result<&Path> {
    match last {
        LastName::Entry {
            name,
            dir_only: false,
        } => Ok(name),
        LastName::Entry { dir_only: true, .. } => Err(Error::NotDirectory),
        LastName::Root | LastName::Dot(_) => Err(Error::Exists),
    }
}

/// Whether `path` ends with `/`, and so must name a directory.
fn path_names_directory(path: &Path) -> bool {
    path.len() > 1 && path.ends_with('/')
}
