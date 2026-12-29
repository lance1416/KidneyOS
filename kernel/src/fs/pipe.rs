//! Pipes: a bounded byte buffer with a read end and a write end.
//!
//! A reader blocks while the pipe is empty and a write end is open; it reads
//! 0 (end of file) once the pipe is empty and no write end is left. A writer
//! blocks while the pipe is full and a read end is open; it gets
//! [`Error::PipeClosed`] (`EPIPE`) once no read end is left.
//!
//! [`PipeBuffer`] holds the state and never blocks. [`Pipe`] adds the lock and
//! the wait queues.

use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::mem::frame::can_grow;
use crate::sync::wait_queue::WaitQueue;
use crate::vfs::{Error, Result};
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::fmt::{Debug, Formatter};

/// The most bytes that a pipe holds (as on Linux).
pub const PIPE_CAPACITY: usize = 64 * 1024;
/// A write of at most this many bytes is atomic (POSIX `PIPE_BUF`).
pub const PIPE_BUF: usize = 4096;

/// The state of a pipe: its contents and how many ends are open.
#[derive(Debug, Default)]
pub struct PipeBuffer {
    data: VecDeque<u8>,
    read_ends: usize,
    write_ends: usize,
}

impl PipeBuffer {
    /// Reads into `buf` without blocking. `None` means that the reader must
    /// wait: the pipe is empty and a write end is open. `Some(0)` is the end
    /// of the file (or an empty `buf`).
    pub fn try_read(&mut self, buf: &mut [u8]) -> Option<usize> {
        if buf.is_empty() {
            return Some(0);
        }
        if self.data.is_empty() {
            return (self.write_ends == 0).then_some(0);
        }
        let count = self.data.len().min(buf.len());
        for (to, from) in buf.iter_mut().zip(self.data.drain(..count)) {
            *to = from;
        }
        Some(count)
    }

    /// Writes from `buf` without blocking, and returns how many bytes it
    /// wrote (at least one, for a `buf` that isn't empty). `None` means that
    /// the writer must wait for room: all of `buf` if it is at most
    /// [`PIPE_BUF`] bytes, else at least one byte.
    pub fn try_write(&mut self, buf: &[u8]) -> Option<Result<usize>> {
        if self.read_ends == 0 {
            return Some(Err(Error::PipeClosed));
        }
        let room = PIPE_CAPACITY - self.data.len();
        let needed = if buf.len() <= PIPE_BUF { buf.len() } else { 1 };
        if room < needed {
            return None;
        }
        let count = room.min(buf.len());
        // A `VecDeque` at least doubles its buffer when it grows.
        let len = self.data.len() + count;
        let growth = len.max(2 * self.data.capacity());
        if len > self.data.capacity()
            && (!can_grow(growth) || self.data.try_reserve(count).is_err())
        {
            return Some(Err(Error::OutOfMemory));
        }
        self.data.extend(&buf[..count]);
        Some(Ok(count))
    }

    /// The number of bytes in the pipe.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

/// A pipe, shared by its ends.
#[derive(Default)]
pub struct Pipe {
    /// A spin lock, because the condition of a wait queue must not sleep.
    state: SpinLockIrq<PipeBuffer>,
    /// Readers that wait for data or for the last write end to close.
    readable: WaitQueue,
    /// Writers that wait for room or for the last read end to close.
    writable: WaitQueue,
}

/// The read end of a pipe. Each clone is an open read end.
pub struct PipeReadEnd(Arc<Pipe>);
/// The write end of a pipe. Each clone is an open write end.
pub struct PipeWriteEnd(Arc<Pipe>);

/// Makes a new, empty pipe, and returns its read end and its write end.
pub fn pipe() -> (PipeReadEnd, PipeWriteEnd) {
    let pipe = Arc::new(Pipe::default());
    {
        let mut state = pipe.state.lock();
        state.read_ends = 1;
        state.write_ends = 1;
    }
    (PipeReadEnd(pipe.clone()), PipeWriteEnd(pipe))
}

impl PipeReadEnd {
    /// Reads at most `buf.len()` bytes. Blocks while the pipe is empty and a
    /// write end is open; returns 0 at the end of the file.
    pub fn read(&self, buf: &mut [u8]) -> Result<usize> {
        let pipe = &self.0;
        let mut count = 0;
        pipe.readable
            .wait_until(|| match pipe.state.lock().try_read(buf) {
                Some(n) => {
                    count = n;
                    true
                }
                None => false,
            });
        if count > 0 {
            pipe.writable.wake_all();
        }
        Ok(count)
    }
}

impl PipeWriteEnd {
    /// Writes all of `buf`, and blocks while the pipe is full. If no read end is
    /// open or there is no memory, returns the number of bytes that it wrote, or
    /// the error if it wrote none.
    pub fn write(&self, buf: &[u8]) -> Result<usize> {
        let pipe = &self.0;
        let mut written = 0;
        while written < buf.len() {
            let mut result = Ok(0);
            pipe.writable
                .wait_until(|| match pipe.state.lock().try_write(&buf[written..]) {
                    Some(r) => {
                        result = r;
                        true
                    }
                    None => false,
                });
            match result {
                Ok(n) => {
                    written += n;
                    pipe.readable.wake_all();
                }
                Err(_) if written > 0 => break,
                Err(e) => return Err(e),
            }
        }
        Ok(written)
    }
}

impl Clone for PipeReadEnd {
    fn clone(&self) -> Self {
        self.0.state.lock().read_ends += 1;
        Self(self.0.clone())
    }
}

impl Clone for PipeWriteEnd {
    fn clone(&self) -> Self {
        self.0.state.lock().write_ends += 1;
        Self(self.0.clone())
    }
}

impl Drop for PipeReadEnd {
    fn drop(&mut self) {
        let last = {
            let mut state = self.0.state.lock();
            state.read_ends -= 1;
            state.read_ends == 0
        };
        if last {
            // The writers that wait get `EPIPE`.
            self.0.writable.wake_all();
        }
    }
}

impl Drop for PipeWriteEnd {
    fn drop(&mut self) {
        let last = {
            let mut state = self.0.state.lock();
            state.write_ends -= 1;
            state.write_ends == 0
        };
        if last {
            // The readers that wait get the end of the file.
            self.0.readable.wake_all();
        }
    }
}

impl Debug for PipeReadEnd {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "PipeReadEnd")
    }
}

impl Debug for PipeWriteEnd {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "PipeWriteEnd")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn open() -> PipeBuffer {
        PipeBuffer {
            read_ends: 1,
            write_ends: 1,
            ..PipeBuffer::default()
        }
    }

    #[test]
    fn empty_pipe_blocks_the_reader_while_a_writer_is_open() {
        let mut pipe = open();
        assert_eq!(pipe.try_read(&mut [0; 4]), None);
        pipe.write_ends = 0;
        assert_eq!(pipe.try_read(&mut [0; 4]), Some(0));
    }

    #[test]
    fn reader_gets_the_data_before_the_end_of_file() {
        let mut pipe = open();
        assert_eq!(pipe.try_write(b"hello"), Some(Ok(5)));
        pipe.write_ends = 0;
        let mut buf = [0; 3];
        assert_eq!(pipe.try_read(&mut buf), Some(3));
        assert_eq!(&buf, b"hel");
        assert_eq!(pipe.try_read(&mut buf), Some(2));
        assert_eq!(&buf[..2], b"lo");
        assert_eq!(pipe.try_read(&mut buf), Some(0));
    }

    #[test]
    fn empty_read_does_not_block() {
        let mut pipe = open();
        assert_eq!(pipe.try_read(&mut []), Some(0));
    }

    #[test]
    fn write_without_a_reader_is_epipe() {
        let mut pipe = open();
        pipe.read_ends = 0;
        assert_eq!(pipe.try_write(b"x"), Some(Err(Error::PipeClosed)));
        assert!(pipe.is_empty());
    }

    #[test]
    fn full_pipe_blocks_the_writer() {
        let mut pipe = open();
        let big = vec![7; PIPE_CAPACITY + 10];
        assert_eq!(pipe.try_write(&big), Some(Ok(PIPE_CAPACITY)));
        assert_eq!(pipe.len(), PIPE_CAPACITY);
        assert_eq!(pipe.try_write(b"x"), None);
        // A full pipe also gives `EPIPE` without a reader.
        pipe.read_ends = 0;
        assert_eq!(pipe.try_write(b"x"), Some(Err(Error::PipeClosed)));
    }

    #[test]
    fn small_writes_are_atomic() {
        let mut pipe = open();
        let fill = vec![0; PIPE_CAPACITY - 2];
        assert_eq!(pipe.try_write(&fill), Some(Ok(PIPE_CAPACITY - 2)));
        // A write of at most `PIPE_BUF` bytes waits for room for all of them.
        assert_eq!(pipe.try_write(b"abc"), None);
        // A large write takes what fits.
        let large = vec![1; PIPE_BUF + 1];
        assert_eq!(pipe.try_write(&large), Some(Ok(2)));
    }
}

kernel_test! {
    /// Data written to a pipe comes out of the read end in order, and the
    /// read end sees the end of the file once the write end is closed.
    fn pipe_end_of_file_after_the_writer_closes() {
        let (reader, writer) = pipe();
        assert_eq!(writer.write(b"abcde"), Ok(5));
        drop(writer);
        let mut buf = [0; 3];
        assert_eq!(reader.read(&mut buf), Ok(3));
        assert_eq!(&buf, b"abc");
        assert_eq!(reader.read(&mut buf), Ok(2));
        assert_eq!(&buf[..2], b"de");
        assert_eq!(reader.read(&mut buf), Ok(0));
        assert_eq!(reader.read(&mut buf), Ok(0));
    }
}

kernel_test! {
    /// A clone of the write end keeps the pipe open: the end of the file
    /// comes only when the last write end closes.
    fn pipe_end_of_file_waits_for_the_last_writer() {
        let (reader, writer) = pipe();
        let other = writer.clone();
        drop(writer);
        assert_eq!(other.write(b"x"), Ok(1));
        let mut buf = [0; 4];
        assert_eq!(reader.read(&mut buf), Ok(1));
        drop(other);
        assert_eq!(reader.read(&mut buf), Ok(0));
    }
}

kernel_test! {
    /// A write to a pipe with no read end fails with EPIPE, also once the
    /// last of several read ends is closed.
    fn pipe_write_without_a_reader_is_epipe() {
        let (reader, writer) = pipe();
        let other = reader.clone();
        drop(reader);
        assert_eq!(writer.write(b"still read"), Ok(10));
        drop(other);
        assert_eq!(writer.write(b"x"), Err(Error::PipeClosed));
        assert_eq!(writer.write(b""), Ok(0));
    }
}
