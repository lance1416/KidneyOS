//! Open files: what a file descriptor refers to, and the operations on an
//! open regular file or directory.

use super::RootFileSystem;
use super::mount::{FileSystemID, FsLocation};
use crate::fs::pipe::{self, PipeReadEnd, PipeWriteEnd};
use crate::mem::vma::{VMA, VMAInfo, VMAList};
use crate::vfs::{Error, FileInfo, OwnedPath, Result};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, Ordering};
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

/// Where [`RootFileSystem::lseek`] counts from.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum SeekFrom {
    Start,
    Current,
    End,
}

/// How [`RootFileSystem::open`] opens a file.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub enum Mode {
    /// Open an existing file for reading and writing.
    ReadWrite,
    /// Open a file for reading and writing, and create it if it doesn't
    /// exist.
    CreateReadWrite,
}

/// Identifies an open regular file (or directory) in its file system's
/// manager, which keeps the file system's handle for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct OpenFileId(pub(super) u64);

/// The working directory of a process. It holds a reference to its inode
/// (see [`RootFileSystem::release_cwd`]).
#[derive(Clone, Debug)]
pub struct Cwd {
    pub dir: FsLocation,
    /// The absolute path to `dir` (for getcwd).
    pub path: OwnedPath,
}

/// An open file description: what a file descriptor refers to. Descriptors
/// made by `dup` share one (an `Arc<OpenFile>`), and so its offset.
///
/// A regular file must be given to [`RootFileSystem::close`] when the last
/// reference goes (see [`crate::fs::put_file`]); the other kinds can just be
/// dropped.
#[derive(Debug)]
pub enum OpenFile {
    /// A regular file or a directory.
    Regular {
        fs: FileSystemID,
        id: OpenFileId,
        /// Only changed with the root file system lock held.
        offset: AtomicU64,
        is_dir: bool,
    },
    /// The console.
    StdOut,
    /// `/dev/null`: reads give the end of the file, writes are discarded.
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

    /// The standard input, output and error of a new process with nothing
    /// to inherit: no input, and output to the console.
    pub fn standard_files() -> [Arc<Self>; 3] {
        let stdout = Arc::new(Self::StdOut);
        [Arc::new(Self::Null), stdout.clone(), stdout]
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        // A regular file must go to `RootFileSystem::close` (through
        // `fs::put_file`), which doesn't drop it. A drop instead would leak
        // the file system's handle. (A drop never closes the file itself:
        // that needs the root file system lock, a sleep lock, and the drop
        // may come under a spinlock.)
        debug_assert!(
            !matches!(self, Self::Regular { .. }),
            "a regular file was dropped without fs::put_file"
        );
    }
}

/// The parts of an open regular file (not a directory).
fn regular_file(file: &OpenFile) -> Result<(FileSystemID, OpenFileId, &AtomicU64)> {
    match file {
        OpenFile::Regular { is_dir: true, .. } => Err(Error::IsDirectory),
        OpenFile::Regular { fs, id, offset, .. } => Ok((*fs, *id, offset)),
        _ => Err(Error::BadFd),
    }
}

impl RootFileSystem {
    /// Closes an open file description (the last reference to it).
    ///
    /// If this returns an error, the file is still closed (as on Linux).
    pub fn close(&mut self, file: OpenFile) -> Result<()> {
        let OpenFile::Regular { fs, id, .. } = file else {
            // Pipe ends are released when they are dropped.
            return Ok(());
        };
        // Closed here: not dropped (see `Drop for OpenFile`). Its fields
        // need no drop.
        core::mem::forget(file);
        self.file_systems.get_mut(fs).close(id)
    }

    /// Reads from a regular file at its offset, and moves the offset. Other
    /// kinds of open files are read with [`crate::fs::read`], without this
    /// lock.
    pub fn read(&mut self, file: &OpenFile, buf: &mut [u8]) -> Result<usize> {
        let (fs, id, offset) = regular_file(file)?;
        let count = self
            .file_systems
            .get_mut(fs)
            .read(id, offset.load(Ordering::Relaxed), buf)?;
        offset.fetch_add(count as u64, Ordering::Relaxed);
        Ok(count)
    }

    /// Writes to a regular file at its offset, and moves the offset. Other
    /// kinds of open files are written with [`crate::fs::write`], without
    /// this lock.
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
    /// can only seek from its start (to an offset that `getdents` gave).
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

    /// Reads the entries of an open directory into `output` (see
    /// [`super::dcache::Entries::getdents`] for the format), from its
    /// offset on. Returns the number of bytes written.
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
    ///
    /// Returns `Ok(false)` if the requested address range is unavailable.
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
        // The mapping keeps the file data even if the file is unlinked and
        // all descriptors are closed. (Only now: a failed `add_vma` takes no
        // reference.)
        self.file_systems.get_mut(fs).inc_ref(inode);
        Ok(true)
    }

    /// Gives up the references that the memory-mapped files in `vmas` hold
    /// (when a process exits or replaces its image).
    pub fn release_vmas(&mut self, vmas: &VMAList) {
        for (_addr, vma) in vmas.iter() {
            if let VMAInfo::MMap { fs, inode, .. } = vma.info() {
                self.file_systems.get_mut(*fs).dec_ref(*inode);
            }
        }
    }
}
