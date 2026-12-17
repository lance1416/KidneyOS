pub mod fat;
pub mod fd_table;
pub mod fs_manager;
pub mod pipe;
pub mod syscalls;
pub mod vsfs;

use crate::fs::fs_manager::{FsLocation, Mode, OpenFile};
use crate::system::root_filesystem;
use crate::user_program::syscall::Errno;
use crate::vfs::{Error, Path, Result};
use alloc::sync::Arc;
use alloc::vec::Vec;

pub type FileDescriptor = i16;

/// Reads the whole file at `path`, relative to `cwd`. Gives `ENOMEM` if it
/// doesn't fit in kernel memory.
pub fn read_file(cwd: FsLocation, path: &Path) -> core::result::Result<Vec<u8>, Errno> {
    let file = root_filesystem().lock().open(cwd, path, Mode::ReadWrite)?;
    let data = read_all(&file);
    // Close the file even if the read failed.
    let closed = root_filesystem().lock().close(file);
    let data = data?;
    closed?;
    Ok(data)
}

/// Reads `file` to its end.
fn read_all(file: &OpenFile) -> core::result::Result<Vec<u8>, Errno> {
    let mut data = Vec::new();
    loop {
        let bytes_read = data.len();
        data.try_reserve(4096).map_err(|_| Errno::ENOMEM)?;
        data.resize(bytes_read + 4096, 0);
        let n = read(file, &mut data[bytes_read..])?;
        data.truncate(bytes_read + n);
        if n == 0 {
            break;
        }
    }
    Ok(data)
}

/// Drops a reference to an open file, and closes the file if it was the last
/// one.
///
/// Every `Arc<OpenFile>` that leaves a file descriptor table, or that is cloned
/// from one, must go here: a plain drop of the last one leaks a regular file.
///
/// This takes the root file system lock, so the caller must not hold it or a
/// lock below it (for example, a PCB lock).
pub fn put_file(file: Arc<OpenFile>) -> Result<()> {
    match Arc::into_inner(file) {
        Some(file @ OpenFile::Regular { .. }) => root_filesystem().lock().close(file),
        // The drop is enough for the other kinds.
        Some(_) | None => Ok(()),
    }
}

/// Reads from `file` at its offset. Takes the root file system lock for a
/// regular file; a pipe blocks without it.
pub fn read(file: &OpenFile, buf: &mut [u8]) -> Result<usize> {
    match file {
        OpenFile::Regular { .. } => root_filesystem().lock().read(file, buf),
        OpenFile::PipeRead(pipe) => pipe.read(buf),
        OpenFile::Null => Ok(0),
        OpenFile::StdOut | OpenFile::PipeWrite(_) => Err(Error::BadFd),
    }
}

/// Writes to `file` at its offset. Takes the root file system lock for a
/// regular file; a pipe blocks without it.
pub fn write(file: &OpenFile, buf: &[u8]) -> Result<usize> {
    match file {
        OpenFile::Regular { .. } => root_filesystem().lock().write(file, buf),
        OpenFile::PipeWrite(pipe) => pipe.write(buf),
        OpenFile::StdOut => {
            use core::fmt::Write;
            let string = alloc::string::String::from_utf8_lossy(buf);
            kidneyos_shared::video_memory::video_memory_writer()
                .write_str(&string)
                .map_err(|_| Error::Io)?;
            Ok(buf.len())
        }
        OpenFile::Null => Ok(buf.len()),
        OpenFile::PipeRead(_) => Err(Error::BadFd),
    }
}
