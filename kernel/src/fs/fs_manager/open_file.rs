//! Open files, and the operations on open regular files and directories.

use super::RootFileSystem;
use super::mount::{FileSystemID, FsLocation};
use crate::fs::pipe::{self, PipeReadEnd, PipeWriteEnd};
use crate::mem::vma::{FileRefs, VMAInfo};
use crate::vfs::{Error, FileInfo, Result};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};

/// The base of an offset for [`RootFileSystem::lseek`].
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SeekFrom {
    Start,
    Current,
    End,
}

/// What an open file allows.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct FileAccess {
    pub read: bool,
    pub write: bool,
    /// Whether each write goes to the end of the file.
    pub append: bool,
}

/// What [`RootFileSystem::open`] does if the file exists, or doesn't.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub enum Create {
    /// The file must exist.
    #[default]
    Never,
    /// Creates a regular file if there is none.
    IfMissing,
    /// Creates a regular file, and fails if `path` exists.
    New,
}

/// How [`RootFileSystem::open`] opens a file.
#[derive(Debug, Copy, Clone, Default, PartialEq, Eq)]
pub struct OpenOptions {
    pub access: FileAccess,
    pub create: Create,
    /// Whether to remove the contents.
    pub truncate: bool,
    /// Whether the file must be a directory.
    pub directory: bool,
}

impl OpenOptions {
    /// Opens a file or a directory for reading.
    pub const READ: Self = Self {
        access: FileAccess {
            read: true,
            write: false,
            append: false,
        },
        create: Create::Never,
        truncate: false,
        directory: false,
    };
    /// Opens a file for reading and writing.
    #[cfg(test)]
    pub const READ_WRITE: Self = Self {
        access: FileAccess {
            read: true,
            write: true,
            append: false,
        },
        ..Self::READ
    };
    /// Opens a file for reading and writing, and creates it if it doesn't exist.
    #[cfg(test)]
    pub const CREATE: Self = Self {
        create: Create::IfMissing,
        ..Self::READ_WRITE
    };
}

/// Identifies an open regular file or directory in the manager of its file
/// system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenFileId(u64);

impl OpenFileId {
    /// A new id. `counter` is the number of ids so far.
    pub(super) fn next(counter: &mut u64) -> Self {
        *counter += 1;
        Self(*counter)
    }
}

/// The working directory of a process. It holds a reference to its inode, which
/// [`RootFileSystem::release_cwd`] drops.
#[derive(Clone, Debug)]
pub struct Cwd {
    pub dir: FsLocation,
}

/// An open file description, which file descriptors refer to.
///
/// A regular file or directory must go to [`RootFileSystem::close`], usually
/// through [`crate::fs::put_file`]. The other kinds can be dropped.
#[derive(Debug)]
pub enum OpenFile {
    /// A regular file or a directory.
    Regular {
        fs: FileSystemID,
        id: OpenFileId,
        /// Changes only with the root file system lock held.
        offset: AtomicU64,
        is_dir: bool,
        access: FileAccess,
    },
    /// The console: reads come from the keyboard, and writes go to the screen
    /// and the serial port.
    Console,
    /// The read end of a pipe.
    PipeRead(PipeReadEnd),
    /// The write end of a pipe.
    PipeWrite(PipeWriteEnd),
}

impl OpenFile {
    /// A new pipe: its read end and its write end.
    pub fn pipe() -> (Self, Self) {
        let (read_end, write_end) = pipe::pipe();
        (Self::PipeRead(read_end), Self::PipeWrite(write_end))
    }

    /// The standard input, output and error of a process that inherits no files.
    pub fn standard_files() -> [Arc<Self>; 3] {
        let console = Arc::new(Self::Console);
        [console.clone(), console.clone(), console]
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        // A drop can't close the file: that takes a sleep lock, and the caller
        // can hold a spin lock.
        debug_assert!(
            !matches!(self, Self::Regular { .. }),
            "a regular file was dropped without fs::put_file"
        );
    }
}

/// The parts of an open regular file. An error for a directory.
fn regular_file(file: &OpenFile) -> Result<(FileSystemID, OpenFileId, &AtomicU64, FileAccess)> {
    match file {
        OpenFile::Regular { is_dir: true, .. } => Err(Error::IsDirectory),
        OpenFile::Regular {
            fs,
            id,
            offset,
            access,
            ..
        } => Ok((*fs, *id, offset, *access)),
        _ => Err(Error::BadFd),
    }
}

impl RootFileSystem {
    /// Closes an open file. The file is closed even if this returns an error.
    pub fn close(&mut self, file: OpenFile) -> Result<()> {
        let OpenFile::Regular { fs, id, .. } = file else {
            // The drop is enough for the other kinds.
            return Ok(());
        };
        // `Drop` panics for a regular file, and its fields need no drop.
        core::mem::forget(file);
        self.file_systems.get_mut(fs).close(id)
    }

    /// Reads from a regular file at its offset, and moves the offset. See
    /// [`crate::fs::read`] for any kind of file.
    pub fn read(&mut self, file: &OpenFile, buf: &mut [u8]) -> Result<usize> {
        let (fs, id, offset, access) = regular_file(file)?;
        if !access.read {
            return Err(Error::BadFd);
        }
        let count = self
            .file_systems
            .get_mut(fs)
            .read(id, offset.load(Ordering::Relaxed), buf)?;
        offset.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Writes to a regular file at its offset, and moves the offset. See
    /// [`crate::fs::write`] for any kind of file.
    pub fn write(&mut self, file: &OpenFile, buf: &[u8]) -> Result<usize> {
        let (fs, id, offset, access) = regular_file(file)?;
        if !access.write {
            return Err(Error::BadFd);
        }
        if buf.is_empty() {
            // It changes neither the size nor the offset.
            return Ok(0);
        }
        let fs = self.file_systems.get_mut(fs);
        let start = if access.append {
            fs.fstat(id)?.size
        } else {
            offset.load(Ordering::Relaxed)
        };
        let count = fs.write(id, start, buf)?;
        offset.store(start + count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Moves the offset of `file`, and returns the new offset. A directory has no
    /// [`SeekFrom::End`].
    pub fn lseek(&mut self, file: &OpenFile, whence: SeekFrom, offset: i64) -> Result<i64> {
        let OpenFile::Regular {
            fs,
            id,
            offset: file_offset,
            is_dir,
            ..
        } = file
        else {
            return Err(Error::IllegalSeek);
        };
        let base = match whence {
            SeekFrom::Start => 0,
            SeekFrom::Current => file_offset.load(Ordering::Relaxed).cast_signed(),
            SeekFrom::End if *is_dir => return Err(Error::InvalidArgument),
            SeekFrom::End => self
                .file_systems
                .get_mut(*fs)
                .fstat(*id)?
                .size
                .cast_signed(),
        };
        let new_offset = offset.checked_add(base).ok_or(Error::BadOffset)?;
        let unsigned = u64::try_from(new_offset).map_err(|_| Error::BadOffset)?;
        file_offset.store(unsigned, Ordering::Relaxed);
        Ok(new_offset)
    }

    pub fn fstat(&mut self, file: &OpenFile) -> Result<FileInfo> {
        match file {
            OpenFile::Regular { fs, id, .. } => self.file_systems.get_mut(*fs).fstat(*id),
            _ => Err(Error::NotFound),
        }
    }

    /// Writes the entries of an open directory from its offset on into `output`
    /// (see [`super::dcache::Entries::getdents`]).
    pub fn getdents(&mut self, file: &OpenFile, output: &mut [u8]) -> Result<usize> {
        let OpenFile::Regular {
            fs,
            id,
            offset,
            is_dir: true,
            ..
        } = file
        else {
            return Err(Error::NotDirectory);
        };
        let mut dir_offset = offset.load(Ordering::Relaxed);
        let count = self
            .file_systems
            .get_mut(*fs)
            .getdents(*id, &mut dir_offset, output)?;
        offset.store(dir_offset, Ordering::Relaxed);
        Ok(count)
    }

    /// Sets the size of a regular file that is open for writing. The offset
    /// doesn't move.
    pub fn ftruncate(&mut self, file: &OpenFile, size: u64) -> Result<()> {
        match regular_file(file) {
            Ok((fs, id, _, access)) if access.write => {
                self.file_systems.get_mut(fs).ftruncate(id, size)
            }
            _ => Err(Error::InvalidArgument),
        }
    }

    /// The file system and inode of an open regular file or directory.
    pub fn inode_of(&self, file: &OpenFile) -> Result<FsLocation> {
        let OpenFile::Regular { fs, id, .. } = file else {
            return Err(Error::InvalidArgument);
        };
        Ok((*fs, self.file_systems.get(*fs).inode_of(*id)?))
    }

    /// The contents of a mapping of `file` from byte `offset` on, which must be
    /// a multiple of the page size. The mapping doesn't hold a reference to the
    /// file yet (see [`update_file_refs`](Self::update_file_refs)).
    pub fn file_mapping(&self, file: &OpenFile, offset: u64) -> Result<VMAInfo> {
        let (fs, _, _, access) = regular_file(file).map_err(|_| Error::InvalidArgument)?;
        if !access.read {
            return Err(Error::AccessDenied);
        }
        let (_, inode) = self.inode_of(file)?;
        Ok(VMAInfo::MMap { fs, inode, offset })
    }

    /// Takes the references to mapped files in `refs.added`, and drops those
    /// in `refs.dropped`. A mapping keeps its file until it is removed.
    pub fn update_file_refs(&mut self, refs: FileRefs) {
        for (fs, inode) in refs.added {
            self.file_systems.get_mut(fs).inc_ref(inode);
        }
        for (fs, inode) in refs.dropped {
            self.file_systems.get_mut(fs).dec_ref(inode);
        }
    }
}
