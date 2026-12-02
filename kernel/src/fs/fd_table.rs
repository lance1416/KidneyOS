//! The file descriptor table of a process.
//!
//! A descriptor refers to an open file description (an `Arc`), which
//! descriptors made by `dup`, `dup2` and `spawn` share, with its offset. The
//! table itself only maps numbers to descriptions; it never closes a file. A
//! description that leaves a table is given back to the caller, which closes
//! it (with [`crate::fs::put_file`]) once no lock is held, because closing a
//! regular file needs the root file system lock (see
//! `docs/kernel-locking.md`).

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::fs::FileDescriptor;
use alloc::sync::Arc;
use alloc::vec::Vec;
use kidneyos_syscalls::defs::Errno;

/// The most descriptors that a process can have open (Linux's default).
pub const MAX_OPEN_FILES: usize = 1024;

/// Maps the file descriptors `0..MAX_OPEN_FILES` of a process to the files
/// they refer to.
pub struct FdTable<T> {
    /// Indexed by descriptor. Trailing `None`s are trimmed.
    files: Vec<Option<Arc<T>>>,
}

impl<T> FdTable<T> {
    pub const fn new() -> Self {
        Self { files: Vec::new() }
    }

    /// The index of `fd`, if it is in range.
    fn index(fd: FileDescriptor) -> Result<usize, Errno> {
        usize::try_from(fd)
            .ok()
            .filter(|&index| index < MAX_OPEN_FILES)
            .ok_or(Errno::EBADF)
    }

    /// The file that `fd` refers to.
    pub fn get(&self, fd: FileDescriptor) -> Result<Arc<T>, Errno> {
        let index = Self::index(fd)?;
        self.files
            .get(index)
            .and_then(Option::clone)
            .ok_or(Errno::EBADF)
    }

    /// Puts `file` at the lowest free descriptor, and returns it.
    pub fn insert(&mut self, file: Arc<T>) -> Result<FileDescriptor, Errno> {
        let index = match self.files.iter().position(Option::is_none) {
            Some(index) => index,
            None if self.files.len() < MAX_OPEN_FILES => {
                self.files.push(None);
                self.files.len() - 1
            }
            None => return Err(Errno::EMFILE),
        };
        self.files[index] = Some(file);
        Ok(FileDescriptor::try_from(index).expect("MAX_OPEN_FILES fits in a descriptor"))
    }

    /// Makes `fd` refer to `file`, and returns what it referred to before.
    pub fn insert_at(&mut self, fd: FileDescriptor, file: Arc<T>) -> Result<Option<Arc<T>>, Errno> {
        let index = Self::index(fd)?;
        if self.files.len() <= index {
            self.files.resize_with(index + 1, || None);
        }
        Ok(self.files[index].replace(file))
    }

    /// Removes `fd`, and returns the file it referred to.
    pub fn remove(&mut self, fd: FileDescriptor) -> Result<Arc<T>, Errno> {
        let index = Self::index(fd)?;
        let file = self
            .files
            .get_mut(index)
            .and_then(Option::take)
            .ok_or(Errno::EBADF)?;
        while self.files.last().is_some_and(Option::is_none) {
            self.files.pop();
        }
        Ok(file)
    }

    /// Removes every descriptor, and returns their files.
    pub fn take_all(&mut self) -> Vec<Arc<T>> {
        core::mem::take(&mut self.files)
            .into_iter()
            .flatten()
            .collect()
    }

    /// A copy of the table, for a new process: each descriptor refers to the
    /// same file as here.
    pub fn duplicate(&self) -> Self {
        Self {
            files: self.files.clone(),
        }
    }

    /// The number of open descriptors.
    pub fn len(&self) -> usize {
        self.files.iter().flatten().count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl<T> Default for FdTable<T> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(n: u32) -> Arc<u32> {
        Arc::new(n)
    }

    #[test]
    fn insert_takes_the_lowest_free_descriptor() {
        let mut table = FdTable::new();
        assert_eq!(table.insert(file(0)), Ok(0));
        assert_eq!(table.insert(file(1)), Ok(1));
        assert_eq!(table.insert(file(2)), Ok(2));
        assert_eq!(*table.remove(1).unwrap(), 1);
        assert_eq!(table.insert(file(3)), Ok(1));
        assert_eq!(*table.get(1).unwrap(), 3);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn bad_descriptors() {
        let mut table = FdTable::new();
        table.insert(file(0)).unwrap();
        for fd in [-1, 1, 1023, 1024, FileDescriptor::MAX] {
            assert_eq!(table.get(fd), Err(Errno::EBADF), "{fd}");
            assert_eq!(table.remove(fd), Err(Errno::EBADF), "{fd}");
        }
        assert_eq!(table.insert_at(-1, file(1)), Err(Errno::EBADF));
        assert_eq!(table.insert_at(1024, file(1)), Err(Errno::EBADF));
    }

    #[test]
    fn insert_at_replaces_and_returns_the_old_file() {
        let mut table = FdTable::new();
        assert_eq!(table.insert_at(5, file(5)), Ok(None));
        assert_eq!(table.insert(file(0)), Ok(0));
        let old = table.insert_at(5, file(6)).unwrap();
        assert_eq!(old.as_deref(), Some(&5));
        assert_eq!(*table.get(5).unwrap(), 6);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn the_table_is_full_at_the_limit() {
        let mut table = FdTable::new();
        for fd in 0..MAX_OPEN_FILES {
            assert_eq!(table.insert(file(0)), Ok(fd as FileDescriptor));
        }
        assert_eq!(table.insert(file(0)), Err(Errno::EMFILE));
        table.remove(7).unwrap();
        assert_eq!(table.insert(file(0)), Ok(7));
    }

    #[test]
    fn duplicate_shares_the_files() {
        let mut table = FdTable::new();
        let shared = file(9);
        table.insert(shared.clone()).unwrap();
        let copy = table.duplicate();
        assert!(Arc::ptr_eq(&copy.get(0).unwrap(), &shared));
        assert_eq!(Arc::strong_count(&shared), 3);
    }

    #[test]
    fn take_all_empties_the_table() {
        let mut table = FdTable::new();
        table.insert(file(1)).unwrap();
        table.insert_at(9, file(2)).unwrap();
        let files: Vec<u32> = table.take_all().iter().map(|file| **file).collect();
        assert_eq!(files, [1, 2]);
        assert!(table.is_empty());
        assert_eq!(table.insert(file(3)), Ok(0));
    }
}
