//! The mount table: the mounted file systems, by id.

use super::manager::{FileSystemManager, ManagedFileSystem};
use crate::vfs::{Error, FileSystem, INodeNum, Result};
use alloc::boxed::Box;

/// Names one mounted file system.
pub type FileSystemID = u16;

/// A file system and an inode in it.
pub type FsLocation = (FileSystemID, INodeNum);

/// The most file systems that can be mounted at the same time.
pub const MAX_MOUNT_POINTS: u16 = 256;

/// The mounted file systems.
///
/// An id stays valid while anything refers to its file system: an open file,
/// a working directory or a memory mapping holds a reference, and a file
/// system with references can't be unmounted. So a bad id is a kernel bug,
/// and [`Self::get`] panics on one.
pub(super) struct MountTable {
    slots: [Option<Box<dyn ManagedFileSystem>>; MAX_MOUNT_POINTS as usize],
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

    /// The file system mounted at `/`.
    pub fn root(&self) -> Result<FileSystemID> {
        self.root.ok_or(Error::NotFound)
    }

    /// The file system `id`. Panics if it isn't mounted (see the type's
    /// documentation).
    pub fn get(&self, id: FileSystemID) -> &dyn ManagedFileSystem {
        match self.slots.get(usize::from(id)).and_then(Option::as_ref) {
            Some(fs) => fs.as_ref(),
            None => panic!("bad file system id: {id}"),
        }
    }

    /// The file system `id`. Panics if it isn't mounted (see the type's
    /// documentation).
    pub fn get_mut(&mut self, id: FileSystemID) -> &mut dyn ManagedFileSystem {
        match self.slots.get_mut(usize::from(id)).and_then(Option::as_mut) {
            Some(fs) => fs.as_mut(),
            None => panic!("bad file system id: {id}"),
        }
    }

    /// Adds `fs`, mounted on `mount_point` (or at `/` for `None`), and
    /// returns its id.
    pub fn add<F: FileSystem + 'static>(
        &mut self,
        fs: F,
        mount_point: Option<FsLocation>,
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
        self.slots[index] = Some(Box::new(FileSystemManager::new(fs, mount_point)));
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

    pub fn iter_mut(&mut self) -> impl Iterator<Item = &mut (dyn 'static + ManagedFileSystem)> {
        self.slots
            .iter_mut()
            .filter_map(|fs| Some(fs.as_mut()?.as_mut()))
    }
}
