//! The keyboard input buffer, from the keyboard interrupt handler to the
//! [terminal](super::terminal).

use core::fmt::{self, Display};

const BUFFER_SIZE: usize = 256;

/// A ring buffer of input bytes. A full buffer drops new bytes.
pub struct InputBuffer {
    buf: [u8; BUFFER_SIZE],
    /// The index for the next byte.
    head: usize,
    /// The index of the oldest byte. The buffer is empty if `head == tail`.
    tail: usize,
}

impl InputBuffer {
    /// The most bytes that the buffer holds.
    pub const CAPACITY: usize = BUFFER_SIZE - 1;

    pub const fn new() -> InputBuffer {
        InputBuffer {
            buf: [0; BUFFER_SIZE],
            head: 0,
            tail: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.head == self.tail
    }

    pub fn len(&self) -> usize {
        (self.head + BUFFER_SIZE - self.tail) % BUFFER_SIZE
    }

    pub fn is_full(&self) -> bool {
        self.len() == Self::CAPACITY
    }

    /// Adds a byte. Returns false if the buffer is full.
    pub fn putc(&mut self, c: u8) -> bool {
        if self.is_full() {
            return false;
        }
        self.buf[self.head] = c;
        self.head = (self.head + 1) % BUFFER_SIZE;
        true
    }

    /// Takes the oldest byte.
    pub fn getc(&mut self) -> Option<u8> {
        if self.is_empty() {
            return None;
        }
        let c = self.buf[self.tail];
        self.tail = (self.tail + 1) % BUFFER_SIZE;
        Some(c)
    }

    /// The bytes, with the oldest first.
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
        // Move the indices to the end of the array.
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
        // The buffer keeps the oldest bytes.
        assert_eq!(buffer.getc(), Some(0));
        assert_eq!(buffer.getc(), Some(1));
        // Now there is room.
        assert!(buffer.putc(b'!'));
        assert_eq!(buffer.iter().last(), Some(b'!'));
    }
}
