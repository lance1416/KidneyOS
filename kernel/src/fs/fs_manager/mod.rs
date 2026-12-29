//! The tree of mounted file systems, and the operations on it.
//!
//! [`RootFileSystem`] has one lock for the mount table and one for each mounted
//! file system (see `docs/kernel-locking.md`).

mod dcache;
mod manager;
mod mount;
mod open_file;
mod resolve;
#[cfg(test)]
mod tests;

pub use self::mount::{FileSystemID, FsLocation, MAX_MOUNT_POINTS};
pub use self::open_file::{Create, Cwd, FileAccess, OpenFile, OpenFileId, OpenOptions, SeekFrom};

use self::manager::ManagedFileSystem;
use self::mount::MountTable;
use self::resolve::{LastName, Walk};
use crate::sync::rwlock::sleep::RwLock;
use crate::vfs::path::{FollowLast, MAX_SYMLINKS};
use crate::vfs::{Error, FileSystem, INodeNum, OwnedPath, Path, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::{format, vec};
use core::sync::atomic::AtomicU64;

/// All mounted file systems, as one tree.
///
/// An operation on a path holds the mount table for reading, so it can't meet a
/// new mount or an unmount. An operation on an open file locks only its file
/// system.
pub struct RootFileSystem {
    mounts: RwLock<MountTable>,
    /// The number of [`OpenFileId`]s so far.
    open_file_ids: AtomicU64,
}

impl RootFileSystem {
    pub const fn new() -> Self {
        Self {
            mounts: RwLock::new(MountTable::new()),
            open_file_ids: AtomicU64::new(0),
        }
    }

    /// Runs `f` on the file system `id`, which something refers to.
    fn with_fs<R>(&self, id: FileSystemID, f: impl FnOnce(&mut dyn ManagedFileSystem) -> R) -> R {
        // Release the mount table first: `f` may wait for a disk.
        let fs = Arc::clone(self.mounts.read().get(id));
        let mut fs = fs.lock();
        f(fs.as_mut())
    }

    /// The root directory, `/`.
    pub fn get_root(&self) -> Result<FsLocation> {
        self.mounts.read().root()
    }

    /// The working directory `/`, with a reference (see [`Self::release_cwd`]).
    pub fn root_cwd(&self) -> Result<Cwd> {
        let mounts = self.mounts.read();
        let dir = mounts.root()?;
        mounts.get(dir.0).lock().inc_ref(dir.1);
        Ok(Cwd { dir })
    }

    /// A copy of `cwd`, with its own reference.
    pub fn share_cwd(&self, cwd: &Cwd) -> Cwd {
        self.increment_inode_ref_count(cwd.dir.0, cwd.dir.1);
        cwd.clone()
    }

    /// Drops `cwd` and its reference.
    pub fn release_cwd(&self, cwd: Cwd) {
        self.decrement_inode_ref_count(cwd.dir.0, cwd.dir.1);
    }

    /// Mounts `fs` at `/`. Returns the working directory `/`, with a reference
    /// (see [`Self::release_cwd`]).
    pub fn mount_root<F: FileSystem + 'static>(&self, fs: F) -> Result<Cwd> {
        let dir = self.mounts.write().add_root(fs)?;
        Ok(Cwd { dir })
    }

    /// Mounts `fs` on the empty directory `path`.
    pub fn mount<F: FileSystem + 'static>(
        &self,
        cwd: FsLocation,
        path: &Path,
        fs: F,
    ) -> Result<()> {
        let mut mounts = self.mounts.write();
        let mut walk = Walk::new(&mounts);
        let (parent_fs, dir) = walk.resolve(cwd, path, FollowLast::Yes)?;
        if !walk.fs(parent_fs).is_directory(dir) {
            return Err(Error::NotDirectory);
        }
        drop(walk);
        let new_fs = mounts.add(fs, (parent_fs, dir))?;
        let result = mounts.get(parent_fs).lock().mount(dir, new_fs);
        if result.is_err() {
            mounts.remove(new_fs);
        }
        result
    }

    /// Unmounts the file system at `path`. Returns [`Error::FileSystemInUse`] if
    /// anything refers to it.
    pub fn unmount(&self, cwd: FsLocation, path: &Path) -> Result<()> {
        let mut mounts = self.mounts.write();
        let (fs_id, inode) = Walk::new(&mounts).resolve(cwd, path, FollowLast::Yes)?;
        let fs = mounts.get(fs_id);
        if inode != fs.root {
            return Err(Error::NotMounted);
        }
        let Some((parent_fs, mount_point)) = fs.mount_point else {
            // `/` can't be unmounted.
            return Err(Error::FileSystemInUse);
        };
        let mut fs = fs.lock();
        if !fs.can_be_safely_unmounted() {
            return Err(Error::FileSystemInUse);
        }
        fs.sync()?;
        drop(fs);
        mounts.get(parent_fs).lock().unmount(mount_point)?;
        mounts.remove(fs_id);
        Ok(())
    }

    /// Opens the file at `path`, relative to `cwd`. The caller must give it to
    /// [`Self::close`].
    pub fn open(&self, cwd: FsLocation, path: &Path, options: OpenOptions) -> Result<OpenFile> {
        // `O_EXCL` doesn't follow a symbolic link.
        let follow_last = match options.create {
            Create::New => FollowLast::No,
            Create::Never | Create::IfMissing => FollowLast::Yes,
        };
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let (fs, inode) = loop {
            match walk.resolve(cwd, path, follow_last) {
                Err(Error::NotFound) if options.create != Create::Never => {}
                result => break result?,
            }
            if let Some(file) = self.create(&mut walk, cwd, path, options.access)? {
                return Ok(file);
            }
            // Another thread has created it.
        };
        if options.create == Create::New {
            return Err(Error::Exists);
        }
        let manager = walk.fs(fs);
        let is_dir = manager.is_directory(inode);
        if options.directory && !is_dir {
            return Err(Error::NotDirectory);
        }
        let changes = options.access.write || options.truncate || options.create != Create::Never;
        if is_dir && changes {
            return Err(Error::IsDirectory);
        }
        let id = OpenFileId::next(&self.open_file_ids);
        manager.open(inode, id)?;
        if options.truncate
            && let Err(e) = manager.ftruncate(id, 0)
        {
            // The first error is the result.
            let _ = manager.close(id);
            return Err(e);
        }
        Ok(OpenFile::Regular {
            fs,
            id,
            offset: AtomicU64::new(0),
            is_dir,
            access: options.access,
        })
    }

    /// Creates and opens the regular file `path`. If it is a symbolic link,
    /// creates the target. Returns `None` if the file exists.
    fn create(
        &self,
        walk: &mut Walk<'_>,
        cwd: FsLocation,
        path: &Path,
        access: FileAccess,
    ) -> Result<Option<OpenFile>> {
        let mut dir = cwd;
        let mut path = OwnedPath::from(path);
        for _ in 0..=MAX_SYMLINKS {
            let (parent, last) = walk.resolve_parent(dir, &path)?;
            let LastName::Entry {
                name,
                dir_only: false,
            } = last
            else {
                // As on Linux, `open("new/", O_CREAT)` gives `EISDIR`.
                return Err(Error::IsDirectory);
            };
            let fs = walk.fs(parent.0);
            match fs.lookup(parent.1, name) {
                Ok(link) => {
                    let mut target = OwnedPath::new();
                    if !fs.read_link(link, &mut target)? {
                        return Ok(None);
                    }
                    (dir, path) = (parent, target);
                }
                Err(Error::NotFound) => {
                    let id = OpenFileId::next(&self.open_file_ids);
                    fs.create(parent.1, name, id)?;
                    return Ok(Some(OpenFile::Regular {
                        fs: parent.0,
                        id,
                        offset: AtomicU64::new(0),
                        is_dir: false,
                        access,
                    }));
                }
                Err(e) => return Err(e),
            }
        }
        Err(Error::TooManyLevelsOfLinks)
    }

    /// Changes the working directory `cwd` to `path`. An error leaves `cwd`
    /// unchanged.
    pub fn chdir(&self, cwd: &mut Cwd, path: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let dir = walk.resolve(cwd.dir, path, FollowLast::Yes)?;
        let fs = walk.fs(dir.0);
        if !fs.is_directory(dir.1) {
            return Err(Error::NotDirectory);
        }
        fs.inc_ref(dir.1);
        let previous = core::mem::replace(cwd, Cwd { dir });
        walk.fs(previous.dir.0).dec_ref(previous.dir.1);
        Ok(())
    }

    /// The absolute path to the directory `dir`, without symbolic links. Returns
    /// [`Error::NotFound`] if the directory was removed.
    pub fn path_of(&self, dir: FsLocation) -> Result<OwnedPath> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let (mut fs_id, mut inode) = dir;
        let mut names = vec![];
        loop {
            let fs = mounts.get(fs_id);
            if inode != fs.root {
                let (parent, name) = walk.fs(fs_id).parent_entry(inode).ok_or(Error::NotFound)?;
                names.push(OwnedPath::from(name));
                inode = parent;
            } else if let Some(mount_point) = fs.mount_point {
                (fs_id, inode) = mount_point;
            } else {
                break;
            }
        }
        names.reverse();
        Ok(format!("/{}", names.join("/")))
    }

    pub fn mkdir(&self, cwd: FsLocation, path: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let ((fs, parent), last) = walk.resolve_parent(cwd, path)?;
        let LastName::Entry { name, .. } = last else {
            return Err(Error::Exists);
        };
        walk.fs(fs).mkdir(parent, name)
    }

    pub fn unlink(&self, cwd: FsLocation, path: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let ((fs, parent), last) = walk.resolve_parent(cwd, path)?;
        let name = match last {
            LastName::Entry {
                name,
                dir_only: false,
            } => name,
            LastName::Entry { dir_only: true, .. } => {
                // `path` ends with `/`: an error if it is not a directory.
                walk.resolve(cwd, path, FollowLast::No)?;
                return Err(Error::IsDirectory);
            }
            LastName::Root | LastName::Dot(_) => return Err(Error::IsDirectory),
        };
        walk.fs(fs).unlink(parent, name)
    }

    pub fn rmdir(&self, cwd: FsLocation, path: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let ((fs, parent), last) = walk.resolve_parent(cwd, path)?;
        let name = match last {
            LastName::Entry { name, .. } => name,
            LastName::Root => return Err(Error::FileSystemInUse),
            LastName::Dot(".") => return Err(Error::InvalidArgument),
            LastName::Dot(_) => return Err(Error::NotEmpty),
        };
        walk.fs(fs).rmdir(parent, name)
    }

    /// Makes `dest` a hard link to `source`. As on Linux, if `source` is a
    /// symbolic link, the link itself gets the new name.
    pub fn link(&self, cwd: FsLocation, source: &Path, dest: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let source = walk.resolve(cwd, source, FollowLast::No)?;
        walk.with_reference(source, |walk| {
            let ((dest_fs, parent), last) = walk.resolve_parent(cwd, dest)?;
            let name = new_entry_name(last)?;
            if walk.fs(source.0).is_directory(source.1) {
                return Err(Error::NotPermitted);
            }
            if dest_fs != source.0 {
                return Err(Error::HardLinkBetweenFileSystems);
            }
            walk.fs(dest_fs).link(source.1, parent, name)
        })
    }

    /// Makes `dest` a symbolic link to `target`.
    pub fn symlink(&self, cwd: FsLocation, target: &Path, dest: &Path) -> Result<()> {
        if target.is_empty() {
            return Err(Error::NotFound);
        }
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let ((fs, parent), last) = walk.resolve_parent(cwd, dest)?;
        let name = new_entry_name(last)?;
        walk.fs(fs).symlink(target, parent, name)
    }

    /// Moves `source` to `dest`, and replaces `dest` if it exists. A directory can
    /// replace only an empty directory.
    pub fn rename(&self, cwd: FsLocation, source: &Path, dest: &Path) -> Result<()> {
        let mounts = self.mounts.read();
        let mut walk = Walk::new(&mounts);
        let (source_dir, source_last) = walk.resolve_parent(cwd, source)?;
        walk.with_reference(source_dir, |walk| {
            let (dest_dir, dest_last) = walk.resolve_parent(cwd, dest)?;
            if source_dir.0 != dest_dir.0 {
                return Err(Error::HardLinkBetweenFileSystems);
            }
            let (
                LastName::Entry {
                    name: source_name,
                    dir_only: source_is_dir,
                },
                LastName::Entry {
                    name: dest_name,
                    dir_only: dest_is_dir,
                },
            ) = (source_last, dest_last)
            else {
                return Err(Error::FileSystemInUse);
            };
            let fs = walk.fs(source_dir.0);
            if source_is_dir || dest_is_dir {
                // Only a directory can have a trailing `/`.
                let inode = fs.lookup(source_dir.1, source_name)?;
                if !fs.is_directory(inode) {
                    return Err(Error::NotDirectory);
                }
            }
            fs.rename(source_dir.1, source_name, dest_dir.1, dest_name)
        })
    }

    /// Syncs every file system, and returns the first error.
    pub fn sync(&self) -> Result<()> {
        // Release the mount table first: a sync may wait for a disk.
        let file_systems: Vec<_> = self.mounts.read().iter().cloned().collect();
        let mut result = Ok(());
        for fs in file_systems {
            result = result.and(fs.lock().sync());
        }
        result
    }

    /// Adds a reference to an inode, which keeps it from being released.
    pub fn increment_inode_ref_count(&self, fs: FileSystemID, inode: INodeNum) {
        self.with_fs(fs, |fs| fs.inc_ref(inode));
    }

    /// Drops a reference to an inode, and releases it after the last one.
    pub fn decrement_inode_ref_count(&self, fs: FileSystemID, inode: INodeNum) {
        self.with_fs(fs, |fs| fs.dec_ref(inode));
    }

    /// Reads from `inode` of `fs` at `offset`, until `buffer` is full or the
    /// file ends.
    pub fn read_direct(
        &self,
        fs: FileSystemID,
        inode: INodeNum,
        offset: u64,
        buffer: &mut [u8],
    ) -> Result<usize> {
        self.with_fs(fs, |fs| fs.read_direct(inode, offset, buffer))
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
