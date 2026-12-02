use crate::sync::mutex::sleep::SleepMutex;
use crate::sync::semaphore::Semaphore;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use core::fmt::{Debug, Formatter};
use core::sync::atomic::{AtomicUsize, Ordering};

/// The shared state of a pipe.
///
/// `semaphore` counts wakeups for readers: a write posts it, and so does the
/// drop of the last write end, so that a blocked reader returns 0 (end of
/// file) once no writer is left.
pub struct PipeInner {
    pub read_ends: AtomicUsize,
    pub write_ends: AtomicUsize,

    pub semaphore: Semaphore,
    pub contents: SleepMutex<VecDeque<u8>>,
}

pub struct PipeReadEnd(pub Arc<PipeInner>);
pub struct PipeWriteEnd(pub Arc<PipeInner>);

impl Default for PipeInner {
    fn default() -> Self {
        Self {
            read_ends: AtomicUsize::new(0),
            write_ends: AtomicUsize::new(0),

            semaphore: Semaphore::new(0),
            contents: SleepMutex::new(VecDeque::new()),
        }
    }
}

impl PipeInner {
    pub fn read_end(inner: Arc<PipeInner>) -> PipeReadEnd {
        inner.read_ends.fetch_add(1, Ordering::SeqCst);

        PipeReadEnd(inner)
    }

    pub fn write_end(inner: Arc<PipeInner>) -> PipeWriteEnd {
        inner.write_ends.fetch_add(1, Ordering::SeqCst);

        PipeWriteEnd(inner)
    }
}

impl Clone for PipeReadEnd {
    fn clone(&self) -> Self {
        self.0.read_ends.fetch_add(1, Ordering::SeqCst);

        Self(self.0.clone())
    }
}

impl Clone for PipeWriteEnd {
    fn clone(&self) -> Self {
        self.0.write_ends.fetch_add(1, Ordering::SeqCst);

        Self(self.0.clone())
    }
}

impl Drop for PipeReadEnd {
    fn drop(&mut self) {
        self.0.read_ends.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for PipeWriteEnd {
    fn drop(&mut self) {
        if self.0.write_ends.fetch_sub(1, Ordering::SeqCst) == 1 {
            // That was the last write end: a reader that waits for data must
            // wake up and see the end of the file. The woken reader posts
            // again for the next one, so every reader gets the EOF.
            self.0.semaphore.post();
        }
    }
}

// Debug Implementations for OpenFile
impl Debug for PipeReadEnd {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Read Pipe End")
    }
}

impl Debug for PipeWriteEnd {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        write!(f, "Pipe Write End")
    }
}
