//! The mount table.

use super::manager::{FileSystemManager, ManagedFileSystem};
use crate::sync::mutex::sleep::{SleepMutex, SleepMutexGuard};
use crate::vfs::{Error, FileSystem, INodeNum, Result};
use alloc::boxed::Box;
use alloc::sync::Arc;

/// Identifies a mounted file system.
pub type FileSystemID = u16;

/// A file system and an inode in it.
pub type FsLocation = (FileSystemID, INodeNum);

/// The most file systems that can be mounted at the same time.
pub const MAX_MOUNT_POINTS: u16 = 256;

/// A mounted file system and its lock.
pub(super) struct Mounted {
    /// The root directory.
    pub root: INodeNum,
    /// The directory this file system is mounted on, or `None` for `/`.
    pub mount_point: Option<FsLocation>,
    manager: SleepMutex<Box<dyn ManagedFileSystem>>,
}

/// Access to a mounted file system.
pub(super) type MountedGuard<'a> = SleepMutexGuard<'a, Box<dyn ManagedFileSystem>>;

impl Mounted {
    pub fn lock(&self) -> MountedGuard<'_> {
        self.manager.lock()
    }
}

/// The mounted file systems, by id.
///
/// An id stays valid while anything refers to its file system, because a file
/// system with references can't be unmounted.
pub(super) struct MountTable {
    slots: [Option<Arc<Mounted>>; MAX_MOUNT_POINTS as usize],
    /// The file system mounted at `/`.
    root: Option<FileSystemID>,
}

impl MountTable {
    pub const fn new() -> Self {
        Self {
            slots: [const { None }; MAX_MOUNT_POINTS as usize],
            root: None,
        }
    }

    /// The root directory, `/`.
    pub fn root(&self) -> Result<FsLocation> {
        let fs = self.root.ok_or(Error::NotFound)?;
        Ok((fs, self.get(fs).root))
    }

    /// The file system `id`. Panics if it is not mounted.
    pub fn get(&self, id: FileSystemID) -> &Arc<Mounted> {
        match self.slots.get(usize::from(id)).and_then(Option::as_ref) {
            Some(fs) => fs,
            None => panic!("bad file system id: {id}"),
        }
    }

    /// Adds `fs`, mounted on `mount_point`, and returns its id.
    pub fn add<F: FileSystem + 'static>(
        &mut self,
        fs: F,
        mount_point: FsLocation,
    ) -> Result<FileSystemID> {
        let root = fs.root();
        self.insert(root, Some(mount_point), FileSystemManager::new(fs))
    }

    /// Adds `fs`, mounted at `/`, and a reference to its root directory. It
    /// doesn't lock `fs`, so it can run before the first thread exists.
    pub fn add_root<F: FileSystem + 'static>(&mut self, fs: F) -> Result<FsLocation> {
        let root = fs.root();
        let mut manager = FileSystemManager::new(fs);
        manager.inc_ref(root);
        Ok((self.insert(root, None, manager)?, root))
    }

    fn insert(
        &mut self,
        root: INodeNum,
        mount_point: Option<FsLocation>,
        manager: impl ManagedFileSystem + 'static,
    ) -> Result<FileSystemID> {
        if mount_point.is_none() && self.root.is_some() {
            return Err(Error::NotEmpty);
        }
        let index = self
            .slots
            .iter()
            .position(Option::is_none)
            .ok_or(Error::NoSpace)?;
        let id = FileSystemID::try_from(index).map_err(|_| Error::NoSpace)?;
        self.slots[index] = Some(Arc::new(Mounted {
            root,
            mount_point,
            manager: SleepMutex::new(Box::new(manager)),
        }));
        if mount_point.is_none() {
            self.root = Some(id);
        }
        Ok(id)
    }

    /// Removes the file system `id`.
    pub fn remove(&mut self, id: FileSystemID) {
        if let Some(slot) = self.slots.get_mut(usize::from(id)) {
            *slot = None;
        }
        if self.root == Some(id) {
            self.root = None;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Arc<Mounted>> {
        self.slots.iter().flatten()
    }
}
