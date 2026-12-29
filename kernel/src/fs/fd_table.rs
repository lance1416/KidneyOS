//! The file descriptor table of a process.
//!
//! A descriptor refers to an open file description (an `Arc`). The descriptors
//! that `dup`, `dup2` and `spawn` make share it.
//!
//! The table never closes a file. The caller must give each description that
//! leaves the table to [`crate::fs::put_file`], with no lock held.

use crate::fs::FileDescriptor;
use alloc::sync::Arc;
use alloc::vec::Vec;
use kidneyos_syscalls::defs::Errno;

/// The most descriptors that a process can have open (as on Linux).
pub const MAX_OPEN_FILES: usize = 1024;

/// An open descriptor.
struct Descriptor<T> {
    file: Arc<T>,
    /// Whether a new program doesn't get the descriptor (`O_CLOEXEC`).
    close_on_exec: bool,
}

/// Maps the file descriptors `0..MAX_OPEN_FILES` of a process to files.
pub struct FdTable<T> {
    /// The open descriptors, by number.
    files: Vec<Option<Descriptor<T>>>,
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
            .and_then(Option::as_ref)
            .map(|descriptor| descriptor.file.clone())
            .ok_or(Errno::EBADF)
    }

    /// Puts `file` at the lowest free descriptor, and returns it.
    pub fn insert(&mut self, file: Arc<T>, close_on_exec: bool) -> Result<FileDescriptor, Errno> {
        let index = match self.files.iter().position(Option::is_none) {
            Some(index) => index,
            None if self.files.len() < MAX_OPEN_FILES => {
                self.files.push(None);
                self.files.len() - 1
            }
            None => return Err(Errno::EMFILE),
        };
        self.files[index] = Some(Descriptor {
            file,
            close_on_exec,
        });
        Ok(FileDescriptor::try_from(index).expect("MAX_OPEN_FILES fits in a descriptor"))
    }

    /// Makes `fd` refer to `file`, and returns the file it referred to before.
    pub fn insert_at(
        &mut self,
        fd: FileDescriptor,
        file: Arc<T>,
        close_on_exec: bool,
    ) -> Result<Option<Arc<T>>, Errno> {
        let index = Self::index(fd)?;
        if self.files.len() <= index {
            self.files.resize_with(index + 1, || None);
        }
        let old = self.files[index].replace(Descriptor {
            file,
            close_on_exec,
        });
        Ok(old.map(|descriptor| descriptor.file))
    }

    /// Removes `fd`, and returns the file it referred to.
    pub fn remove(&mut self, fd: FileDescriptor) -> Result<Arc<T>, Errno> {
        let index = Self::index(fd)?;
        let descriptor = self
            .files
            .get_mut(index)
            .and_then(Option::take)
            .ok_or(Errno::EBADF)?;
        while self.files.last().is_some_and(Option::is_none) {
            self.files.pop();
        }
        Ok(descriptor.file)
    }

    /// Removes every descriptor, and returns their files.
    pub fn take_all(&mut self) -> Vec<Arc<T>> {
        core::mem::take(&mut self.files)
            .into_iter()
            .flatten()
            .map(|descriptor| descriptor.file)
            .collect()
    }

    /// Removes the close-on-exec descriptors, and returns their files.
    pub fn take_close_on_exec(&mut self) -> Vec<Arc<T>> {
        self.files
            .iter_mut()
            .filter_map(|slot| slot.take_if(|descriptor| descriptor.close_on_exec))
            .map(|descriptor| descriptor.file)
            .collect()
    }

    /// The table of a new program: a copy without the close-on-exec descriptors,
    /// which refers to the same files.
    pub fn inherit(&self) -> Self {
        let inherited = |descriptor: &Descriptor<T>| {
            (!descriptor.close_on_exec).then(|| Descriptor {
                file: descriptor.file.clone(),
                close_on_exec: false,
            })
        };
        Self {
            files: self
                .files
                .iter()
                .map(|slot| slot.as_ref().and_then(inherited))
                .collect(),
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
        assert_eq!(table.insert(file(0), false), Ok(0));
        assert_eq!(table.insert(file(1), false), Ok(1));
        assert_eq!(table.insert(file(2), false), Ok(2));
        assert_eq!(*table.remove(1).unwrap(), 1);
        assert_eq!(table.insert(file(3), false), Ok(1));
        assert_eq!(*table.get(1).unwrap(), 3);
        assert_eq!(table.len(), 3);
    }

    #[test]
    fn bad_descriptors() {
        let mut table = FdTable::new();
        table.insert(file(0), false).unwrap();
        for fd in [-1, 1, 1023, 1024, FileDescriptor::MAX] {
            assert_eq!(table.get(fd), Err(Errno::EBADF), "{fd}");
            assert_eq!(table.remove(fd), Err(Errno::EBADF), "{fd}");
        }
        assert_eq!(table.insert_at(-1, file(1), false), Err(Errno::EBADF));
        assert_eq!(table.insert_at(1024, file(1), false), Err(Errno::EBADF));
    }

    #[test]
    fn insert_at_replaces_and_returns_the_old_file() {
        let mut table = FdTable::new();
        assert_eq!(table.insert_at(5, file(5), false), Ok(None));
        assert_eq!(table.insert(file(0), false), Ok(0));
        let old = table.insert_at(5, file(6), false).unwrap();
        assert_eq!(old.as_deref(), Some(&5));
        assert_eq!(*table.get(5).unwrap(), 6);
        assert_eq!(table.len(), 2);
    }

    #[test]
    fn the_table_is_full_at_the_limit() {
        let mut table = FdTable::new();
        for fd in 0..MAX_OPEN_FILES {
            assert_eq!(
                table.insert(file(0), false),
                Ok(FileDescriptor::try_from(fd).unwrap())
            );
        }
        assert_eq!(table.insert(file(0), false), Err(Errno::EMFILE));
        table.remove(7).unwrap();
        assert_eq!(table.insert(file(0), false), Ok(7));
    }

    #[test]
    fn a_new_program_gets_no_close_on_exec_descriptor() {
        let mut table = FdTable::new();
        let shared = file(9);
        table.insert(shared.clone(), false).unwrap();
        table.insert(file(1), true).unwrap();
        table.insert(file(2), false).unwrap();
        let copy = table.inherit();
        assert!(Arc::ptr_eq(&copy.get(0).unwrap(), &shared));
        assert_eq!(copy.get(1), Err(Errno::EBADF));
        assert_eq!(*copy.get(2).unwrap(), 2);
        assert_eq!(table.len(), 3);

        let closed: Vec<u32> = table.take_close_on_exec().iter().map(|f| **f).collect();
        assert_eq!(closed, [1]);
        assert_eq!(table.len(), 2);
        assert_eq!(table.insert(file(3), false), Ok(1));
    }

    #[test]
    fn take_all_empties_the_table() {
        let mut table = FdTable::new();
        table.insert(file(1), false).unwrap();
        table.insert_at(9, file(2), false).unwrap();
        let files: Vec<u32> = table.take_all().iter().map(|file| **file).collect();
        assert_eq!(files, [1, 2]);
        assert!(table.is_empty());
        assert_eq!(table.insert(file(3), false), Ok(0));
    }
}
