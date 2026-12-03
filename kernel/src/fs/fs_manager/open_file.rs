//! Open files, and the operations on open regular files and directories.

use super::RootFileSystem;
use super::mount::{FileSystemID, FsLocation};
use crate::fs::pipe::{self, PipeReadEnd, PipeWriteEnd};
use crate::mem::vma::{VMA, VMAInfo, VMAList};
use crate::vfs::{Error, FileInfo, OwnedPath, Result};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

/// The base of an offset for [`RootFileSystem::lseek`].
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SeekFrom {
    Start,
    Current,
    End,
}

/// How [`RootFileSystem::open`] opens a file.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Opens an existing file for reading and writing.
    ReadWrite,
    /// Opens a file for reading and writing, and creates it if it doesn't
    /// exist.
    CreateReadWrite,
}

/// Identifies an open regular file or directory in the manager of its file
/// system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenFileId(pub(super) u64);

/// The working directory of a process. It holds a reference to its inode, which
/// [`RootFileSystem::release_cwd`] drops.
#[derive(Clone, Debug)]
pub struct Cwd {
    pub dir: FsLocation,
    /// The absolute path to `dir`.
    pub path: OwnedPath,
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
    },
    /// The console.
    StdOut,
    /// Reads give the end of the file, and writes are discarded.
    Null,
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
        let stdout = Arc::new(Self::StdOut);
        [Arc::new(Self::Null), stdout.clone(), stdout]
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
fn regular_file(file: &OpenFile) -> Result<(FileSystemID, OpenFileId, &AtomicU64)> {
    match file {
        OpenFile::Regular { is_dir: true, .. } => Err(Error::IsDirectory),
        OpenFile::Regular { fs, id, offset, .. } => Ok((*fs, *id, offset)),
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
        let (fs, id, offset) = regular_file(file)?;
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
        let (fs, id, offset) = regular_file(file)?;
        let count = self
            .file_systems
            .get_mut(fs)
            .write(id, offset.load(Ordering::Relaxed), buf)?;
        offset.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Moves the offset of `file`, and returns the new offset. A directory
    /// allows only [`SeekFrom::Start`].
    pub fn lseek(&mut self, file: &OpenFile, whence: SeekFrom, offset: i64) -> Result<i64> {
        let OpenFile::Regular {
            fs,
            id,
            offset: file_offset,
            is_dir,
        } = file
        else {
            return Err(Error::IllegalSeek);
        };
        let base = match whence {
            SeekFrom::Start => 0,
            SeekFrom::Current | SeekFrom::End if *is_dir => return Err(Error::IsDirectory),
            SeekFrom::Current => file_offset.load(Ordering::Relaxed).cast_signed(),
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

    pub fn ftruncate(&mut self, file: &OpenFile, size: u64) -> Result<()> {
        let (fs, id, offset) = match regular_file(file) {
            Err(Error::BadFd) => return Err(Error::InvalidArgument),
            result => result?,
        };
        offset.fetch_min(size, Ordering::Relaxed);
        self.file_systems.get_mut(fs).ftruncate(id, size)
    }

    /// The file system and inode of an open regular file or directory.
    pub fn inode_of(&self, file: &OpenFile) -> Result<FsLocation> {
        let OpenFile::Regular { fs, id, .. } = file else {
            return Err(Error::InvalidArgument);
        };
        Ok((*fs, self.file_systems.get(*fs).inode_of(*id)?))
    }

    /// Maps `length` bytes of `file`, from `offset` on, at `addr` in `vmas`.
    /// Returns `false` if the address range is not free.
    pub fn mmap_file(
        &mut self,
        vmas: &mut VMAList,
        addr: usize,
        file: &OpenFile,
        length: usize,
        offset: i64,
        writeable: bool,
    ) -> Result<bool> {
        let (fs, _, _) = regular_file(file).map_err(|_| Error::InvalidArgument)?;
        let offset = u64::try_from(offset).map_err(|_| Error::BadOffset)?;
        let (_, inode) = self.inode_of(file)?;
        let offset_in_pages: u32 = (offset / PAGE_FRAME_SIZE as u64)
            .try_into()
            .map_err(|_| Error::BadOffset)?;
        let vma = VMA::new(
            VMAInfo::MMap {
                fs,
                inode,
                offset: offset_in_pages,
            },
            length,
            writeable,
        );
        if !vmas.add_vma(vma, addr) {
            return Ok(false);
        }
        // The mapping keeps the file until `release_vmas`.
        self.file_systems.get_mut(fs).inc_ref(inode);
        Ok(true)
    }

    /// Drops the references that the file mappings in `vmas` hold.
    pub fn release_vmas(&mut self, vmas: &VMAList) {
        for (_addr, vma) in vmas.iter() {
            if let VMAInfo::MMap { fs, inode, .. } = vma.info() {
                self.file_systems.get_mut(*fs).dec_ref(*inode);
            }
        }
    }
}
