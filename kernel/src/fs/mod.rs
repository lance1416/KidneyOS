pub mod fat;
pub mod fd_table;
pub mod fs_manager;
pub mod pipe;
pub mod syscalls;
pub mod vsfs;

use crate::fs::fs_manager::{FsLocation, Mode, OpenFile};
use crate::system::root_filesystem;
use crate::vfs::{Error, Path, Result};
use alloc::sync::Arc;
use alloc::{vec, vec::Vec};

pub type FileDescriptor = i16;

/// Read entire contents of file to kernel memory. `path` is relative to
/// `cwd`.
pub fn read_file(cwd: FsLocation, path: &Path) -> Result<Vec<u8>> {
    let file = root_filesystem().lock().open(cwd, path, Mode::ReadWrite)?;
    let data = read_all(&file);
    // Close the file even when the read failed.
    let closed = root_filesystem().lock().close(file);
    let data = data?;
    closed?;
    Ok(data)
}

/// Reads `file` to its end.
fn read_all(file: &OpenFile) -> Result<Vec<u8>> {
    let mut data = vec![];
    loop {
        let bytes_read = data.len();
        data.resize(bytes_read + 4096, 0);
        let n = read(file, &mut data[bytes_read..])?;
        data.truncate(bytes_read + n);
        if n == 0 {
            break;
        }
    }
    Ok(data)
}

/// Drops a reference to an open file, and closes the file if it was the
/// last one. Every `Arc<OpenFile>` that leaves a file descriptor table, or
/// that a system call cloned from one, goes here, so that a regular file is
/// closed exactly once.
///
/// It takes the root file system lock, so the caller must not hold it, or
/// any lock below it (a PCB lock, for example).
///
/// A plain drop of the last `Arc` of a regular file is a bug (a debug build
/// panics, see `Drop for OpenFile`), but it never sleeps.
pub fn put_file(file: Arc<OpenFile>) -> Result<()> {
    match Arc::into_inner(file) {
        Some(file @ OpenFile::Regular { .. }) => root_filesystem().lock().close(file),
        // Pipe ends are released when they are dropped.
        Some(_) | None => Ok(()),
    }
}

/// Reads from `file` at its offset. A regular file is read with the root file
/// system lock held; a pipe blocks without it.
pub fn read(file: &OpenFile, buf: &mut [u8]) -> Result<usize> {
    match file {
        OpenFile::Regular { .. } => root_filesystem().lock().read(file, buf),
        OpenFile::PipeRead(pipe) => pipe.read(buf),
        OpenFile::Null => Ok(0),
        OpenFile::StdOut | OpenFile::PipeWrite(_) => Err(Error::BadFd),
    }
}

/// Writes to `file` at its offset. A regular file is written with the root
/// file system lock held; a pipe blocks without it.
pub fn write(file: &OpenFile, buf: &[u8]) -> Result<usize> {
    match file {
        OpenFile::Regular { .. } => root_filesystem().lock().write(file, buf),
        OpenFile::PipeWrite(pipe) => pipe.write(buf),
        OpenFile::StdOut => {
            use core::fmt::Write;
            let string = alloc::string::String::from_utf8_lossy(buf);
            // SAFETY: Nothing else holds a reference to the video memory
            // writer here.
            unsafe { kidneyos_shared::video_memory::video_memory_writer().write_str(&string) }
                .map_err(|_| Error::Io)?;
            Ok(buf.len())
        }
        OpenFile::Null => Ok(buf.len()),
        OpenFile::PipeRead(_) => Err(Error::BadFd),
    }
}
