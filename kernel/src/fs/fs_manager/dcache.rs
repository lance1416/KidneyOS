//! The dentry cache: the entries of the directories that the kernel has read,
//! kept for each file system by its [`FileSystemManager`].
//!
//! Each entry gets an id, and ids only grow. The offset of an open directory
//! is the id of the next entry to read, so `getdents` never skips or repeats
//! an entry that stays while other entries are added or removed.
//!
//! [`FileSystemManager`]: super::manager::FileSystemManager

use super::mount::FileSystemID;
use crate::user_program::abi::{DIRENT_NAME_OFFSET, UserDirentHeader};
use crate::user_program::syscall::Dirent;
use crate::vfs::{Error, INodeNum, INodeType, OwnedDirEntry, OwnedPath, Path, Result};
use alloc::borrow::Cow;
use alloc::collections::BTreeMap;
use core::mem::{align_of, size_of};
use zerocopy::IntoBytes;

/// A directory that the kernel knows of. Every directory that a lookup can
/// reach has one: it is made when the entries of its parent are read.
pub(super) struct Directory {
    /// The parent directory (the directory itself for the root of its file
    /// system), for `..`.
    pub parent: INodeNum,
    /// The file system mounted on this directory, if any.
    pub mount: Option<FileSystemID>,
    /// The entries, or `None` until they are read from the file system.
    pub entries: Option<Entries>,
    /// The directory was removed, but something (a working directory, an
    /// open file) still refers to it. It has no entries and gets none.
    pub removed: bool,
}

impl Directory {
    /// A directory whose entries are not read yet.
    pub fn new(parent: INodeNum) -> Self {
        Self {
            parent,
            mount: None,
            entries: None,
            removed: false,
        }
    }

    /// A new, empty directory (made by `mkdir`).
    pub fn empty(parent: INodeNum) -> Self {
        Self {
            entries: Some(Entries::default()),
            ..Self::new(parent)
        }
    }

    /// Marks the directory as removed (see [`Self::removed`]).
    pub fn remove(&mut self) {
        self.removed = true;
        self.entries = Some(Entries::default());
    }
}

/// The entries of one directory.
#[derive(Default)]
pub(super) struct Entries {
    /// The entries by id.
    by_id: BTreeMap<u64, OwnedDirEntry>,
    /// The id of each entry, by name.
    by_name: BTreeMap<OwnedPath, u64>,
    /// The id of the next entry added.
    next_id: u64,
}

impl Entries {
    /// Adds an entry, or replaces the entry with the same name.
    pub fn add(&mut self, inode: INodeNum, r#type: INodeType, name: &Path) {
        self.remove(name);
        let id = self.next_id;
        self.next_id += 1;
        self.by_id.insert(
            id,
            OwnedDirEntry {
                r#type,
                inode,
                name: Cow::Owned(name.into()),
            },
        );
        self.by_name.insert(name.into(), id);
    }

    /// Removes the entry `name`, and returns it.
    pub fn remove(&mut self, name: &Path) -> Option<OwnedDirEntry> {
        let id = self.by_name.remove(name)?;
        self.by_id.remove(&id)
    }

    /// The entry `name`.
    pub fn get(&self, name: &Path) -> Option<&OwnedDirEntry> {
        self.by_id.get(self.by_name.get(name)?)
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// Writes the entries from id `offset` on into `output`, each one as a
    /// [`Dirent`] followed by its NUL-terminated name and padded to the
    /// alignment of a `Dirent`. Moves `offset` past the entries written, and
    /// returns the number of bytes written.
    ///
    /// Returns [`Error::BufferTooSmall`] if not even one entry fits.
    pub fn getdents(&self, offset: &mut u64, output: &mut [u8]) -> Result<usize> {
        let mut bytes_written = 0;
        for (&id, entry) in self.by_id.range(*offset..) {
            let name = entry.name.as_bytes();
            let length = (size_of::<Dirent>().max(DIRENT_NAME_OFFSET) + name.len() + 1)
                .next_multiple_of(align_of::<Dirent>());
            if output.len() - bytes_written < length {
                if bytes_written == 0 {
                    return Err(Error::BufferTooSmall);
                }
                break;
            }
            let reclen = u16::try_from(length).map_err(|_| Error::NameTooLong)?;
            let header = UserDirentHeader {
                offset: id.cast_signed(),
                inode: entry.inode,
                reclen,
                r#type: entry.r#type.to_u8(),
            };
            let record = &mut output[bytes_written..bytes_written + length];
            let (head, rest) = record.split_at_mut(DIRENT_NAME_OFFSET);
            head.copy_from_slice(header.as_bytes());
            rest[..name.len()].copy_from_slice(name);
            // The NUL terminator and the padding.
            rest[name.len()..].fill(0);
            bytes_written += length;
            *offset = id + 1;
        }
        Ok(bytes_written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn names(entries: &Entries) -> alloc::vec::Vec<(u64, &str)> {
        entries
            .by_id
            .iter()
            .map(|(&id, entry)| (id, entry.name.as_ref()))
            .collect()
    }

    #[test]
    fn ids_only_grow() {
        let mut entries = Entries::default();
        entries.add(1, INodeType::File, "a");
        entries.add(2, INodeType::File, "b");
        assert_eq!(entries.remove("a").map(|entry| entry.inode), Some(1));
        entries.add(3, INodeType::Directory, "a");
        assert_eq!(names(&entries), [(1, "b"), (2, "a")]);
        assert_eq!(
            entries.get("a").map(|entry| entry.r#type),
            Some(INodeType::Directory)
        );
        assert!(entries.get("c").is_none());
        assert!(entries.remove("c").is_none());
    }

    #[test]
    fn add_replaces_an_entry_of_the_same_name() {
        let mut entries = Entries::default();
        entries.add(1, INodeType::File, "a");
        entries.add(2, INodeType::Link, "a");
        assert_eq!(names(&entries), [(1, "a")]);
        assert_eq!(entries.get("a").map(|entry| entry.inode), Some(2));
    }

    #[test]
    fn getdents_resumes_at_the_offset() {
        let mut entries = Entries::default();
        for (inode, name) in [(1, "a"), (2, "b"), (3, "c")] {
            entries.add(inode, INodeType::File, name);
        }
        let mut output = vec![0; 4096];
        let mut offset = 0;
        let one = entries.getdents(&mut offset, &mut output).unwrap() / 3;
        assert_eq!(offset, 3);
        // An entry removed and added behind the offset is not read again.
        entries.remove("a");
        entries.add(4, INodeType::File, "d");
        offset = 1;
        assert_eq!(entries.getdents(&mut offset, &mut output).unwrap(), 3 * one);
        assert_eq!(offset, 4);
        assert_eq!(entries.getdents(&mut offset, &mut output).unwrap(), 0);
        let mut small = vec![0; one - 1];
        offset = 0;
        assert_eq!(
            entries.getdents(&mut offset, &mut small),
            Err(Error::BufferTooSmall)
        );
    }

    #[test]
    fn removed_directory_is_empty() {
        let mut directory = Directory::new(1);
        assert!(directory.entries.is_none());
        directory.remove();
        assert!(directory.removed);
        assert!(directory.entries.as_ref().is_some_and(Entries::is_empty));
    }
}
