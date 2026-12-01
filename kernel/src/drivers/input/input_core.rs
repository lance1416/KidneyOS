//! The keyboard input buffer.
//!
//! The keyboard interrupt handler puts bytes in, and the shell takes them out
//! in thread context. The buffer is plain data: the kernel keeps it in a lock
//! that masks interrupts (`SystemState::input_buffer`), so the interrupt
//! handler can never wait for a thread that holds it.

use core::fmt::{self, Display};

const BUFFER_SIZE: usize = 256;

/// A ring buffer of input bytes.
///
/// It holds at most `BUFFER_SIZE - 1` bytes; when it is full, new bytes are
/// dropped, as a keyboard controller does, so that what the reader gets is
/// always a prefix of what was typed.
pub struct InputBuffer {
    buf: [u8; BUFFER_SIZE],
    /// Where the next byte goes.
    head: usize,
    /// The oldest byte, if `head != tail`.
    tail: usize,
}

impl InputBuffer {
    /// The number of bytes the buffer can hold.
    pub const CAPACITY: usize = BUFFER_SIZE - 1;

    /// Creates a new, empty input buffer.
    pub const fn new() -> InputBuffer {
        InputBuffer {
            buf: [0; BUFFER_SIZE],
            head: 0,
            tail: 0,
        }
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    /// The number of bytes in the buffer.
    pub fn len(&self) -> usize {
        (self.head + BUFFER_SIZE - self.tail) % BUFFER_SIZE
    }

    /// Whether the buffer is full, so that [`putc`](Self::putc) drops bytes.
    pub fn is_full(&self) -> bool {
        self.len() == Self::CAPACITY
    }

    /// Adds a byte to the buffer. Returns false, and drops the byte, if the
    /// buffer is full.
    pub fn putc(&mut self, c: u8) -> bool {
        if self.is_full() {
            return false;
        }
        self.buf[self.head] = c;
        self.head = (self.head + 1) % BUFFER_SIZE;
        true
    }

    /// Takes the oldest byte from the buffer.
    pub fn getc(&mut self) -> Option<u8> {
        if self.is_empty() {
            return None;
        }
        let c = self.buf[self.tail];
        self.tail = (self.tail + 1) % BUFFER_SIZE;
        Some(c)
    }

    /// The bytes in the buffer, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = u8> + '_ {
        (0..self.len()).map(|i| self.buf[(self.tail + i) % BUFFER_SIZE])
    }
}

impl Default for InputBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl Display for InputBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for c in self.iter() {
            write!(f, "{}", char::from(c))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{BUFFER_SIZE, InputBuffer};
    use alloc::string::ToString;
    use alloc::vec::Vec;

    #[test]
    fn empty() {
        let mut buffer = InputBuffer::new();
        assert!(buffer.is_empty());
        assert_eq!(buffer.len(), 0);
        assert_eq!(buffer.getc(), None);
        assert_eq!(buffer.to_string(), "");
    }

    #[test]
    fn fifo_order() {
        let mut buffer = InputBuffer::new();
        for &c in b"abc" {
            assert!(buffer.putc(c));
        }
        assert_eq!(buffer.len(), 3);
        assert_eq!(buffer.getc(), Some(b'a'));
        assert_eq!(buffer.getc(), Some(b'b'));
        assert_eq!(buffer.getc(), Some(b'c'));
        assert_eq!(buffer.getc(), None);
    }

    #[test]
    fn wraps_around() {
        let mut buffer = InputBuffer::new();
        // Move the indices near the end of the array.
        for _ in 0..BUFFER_SIZE - 2 {
            buffer.putc(b'x');
            buffer.getc();
        }
        for &c in b"wrap" {
            assert!(buffer.putc(c));
        }
        assert!(buffer.head < buffer.tail, "the test must wrap");
        assert_eq!(buffer.len(), 4);
        assert_eq!(buffer.iter().collect::<Vec<_>>(), b"wrap");
        assert_eq!(buffer.getc(), Some(b'w'));
        assert_eq!(buffer.getc(), Some(b'r'));
        assert_eq!(buffer.getc(), Some(b'a'));
        assert_eq!(buffer.getc(), Some(b'p'));
        assert!(buffer.is_empty());
    }

    /// The old `Display` printed nothing once the indices had wrapped.
    #[test]
    fn display_after_wrap() {
        let mut buffer = InputBuffer::new();
        for _ in 0..BUFFER_SIZE - 1 {
            buffer.putc(b'x');
            buffer.getc();
        }
        for &c in b"hello" {
            buffer.putc(c);
        }
        assert!(buffer.head < buffer.tail, "the test must wrap");
        assert_eq!(buffer.to_string(), "hello");
    }

    #[test]
    fn overflow_drops_new_bytes() {
        let mut buffer = InputBuffer::new();
        for c in (0..=u8::MAX).take(InputBuffer::CAPACITY) {
            assert!(buffer.putc(c));
        }
        assert!(buffer.is_full());
        assert!(!buffer.putc(b'!'));
        assert!(!buffer.putc(b'?'));
        assert_eq!(buffer.len(), InputBuffer::CAPACITY);
        // The old bytes are all still there, in order.
        assert_eq!(buffer.getc(), Some(0));
        assert_eq!(buffer.getc(), Some(1));
        // Space again.
        assert!(buffer.putc(b'!'));
        assert_eq!(buffer.iter().last(), Some(b'!'));
    }
}
