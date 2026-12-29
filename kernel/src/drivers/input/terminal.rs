//! The input side of the console: reads lines from the keyboard, and shows
//! what the user types.
//!
//! Enter ends a line, Backspace and Delete remove the last character, and
//! Ctrl-D ends the input.

use super::INPUT_WAITERS;
use crate::sync::mutex::sleep::SleepMutex;
use crate::system::input_buffer;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use kidneyos_shared::video_memory::TAB_WIDTH;
use kidneyos_shared::{console, print, println};

/// The most bytes in a line, with its newline (as on Linux). More bytes are
/// dropped.
pub const MAX_LINE: usize = 4096;

/// The byte that Ctrl-D gives.
const CTRL_D: u8 = 0x04;

/// The rest of the last line. A reader holds the lock while it waits for a
/// line, so each line goes to one reader.
static UNREAD: SleepMutex<VecDeque<u8>> = SleepMutex::new(VecDeque::new());

/// Reads at most `buf.len()` bytes of a line, which ends with a newline. Blocks
/// until the user has typed the line. Returns 0 at the end of the input: Ctrl-D
/// at the start of a line. After other text, Ctrl-D ends the line without a
/// newline.
pub fn read(buf: &mut [u8]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    let mut unread = UNREAD.lock();
    if unread.is_empty() {
        *unread = read_line().into();
    }
    let count = unread.len().min(buf.len());
    for (to, from) in buf.iter_mut().zip(unread.drain(..count)) {
        *to = from;
    }
    count
}

/// Blocks until the user has typed a line.
fn read_line() -> Vec<u8> {
    let mut editor = LineEditor {
        line: Vec::new(),
        start_column: console::lock().video.column(),
    };
    loop {
        match editor.key(wait_for_key()) {
            Edit::None => {}
            Edit::Added(byte) => print!("{}", char::from(byte)),
            Edit::Removed { columns } => console::lock().erase(columns),
            Edit::Newline => {
                println!();
                return editor.line;
            }
            Edit::End => return editor.line,
        }
    }
}

/// Takes the next byte from the keyboard.
fn wait_for_key() -> u8 {
    let mut key = None;
    INPUT_WAITERS.wait_until(|| {
        key = input_buffer().lock().getc();
        key.is_some()
    });
    key.expect("wait_until returns when there is a key")
}

/// What a key did to the line.
#[derive(Debug, PartialEq, Eq)]
enum Edit {
    None,
    Added(u8),
    /// The last character, which was `columns` wide on the screen.
    Removed {
        columns: usize,
    },
    /// The line is complete, with its newline.
    Newline,
    /// The line is complete, without a newline.
    End,
}

/// The line that the user types.
#[derive(Default)]
struct LineEditor {
    line: Vec<u8>,
    /// The screen column of the start of the line.
    start_column: usize,
}

impl LineEditor {
    /// The screen column of the end of the line, if the rows had no end.
    fn end_column(&self) -> usize {
        self.line
            .iter()
            .fold(self.start_column, |column, &byte| match byte {
                b'\t' => (column + 1).next_multiple_of(TAB_WIDTH),
                _ => column + 1,
            })
    }

    fn key(&mut self, key: u8) -> Edit {
        match key {
            // Backspace or Delete.
            0x08 | 0x7F => {
                let end_column = self.end_column();
                match self.line.pop() {
                    Some(_) => Edit::Removed {
                        columns: end_column - self.end_column(),
                    },
                    None => Edit::None,
                }
            }
            b'\r' => {
                self.line.push(b'\n');
                Edit::Newline
            }
            CTRL_D => Edit::End,
            // Leave room for the newline.
            b'\t' | b' '..=b'~' if self.line.len() < MAX_LINE - 1 => {
                self.line.push(key);
                Edit::Added(key)
            }
            _ => Edit::None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn type_keys(keys: &[u8]) -> (Vec<u8>, Option<Edit>) {
        let mut editor = LineEditor::default();
        let last = keys.iter().map(|&key| editor.key(key)).last();
        (editor.line, last)
    }

    #[test]
    fn enter_ends_the_line() {
        assert_eq!(
            type_keys(b"ls -l\r"),
            (b"ls -l\n".to_vec(), Some(Edit::Newline))
        );
    }

    #[test]
    fn backspace_and_delete_remove_a_character() {
        let removed = |columns| Some(Edit::Removed { columns });
        assert_eq!(type_keys(b"lx\x08"), (b"l".to_vec(), removed(1)));
        assert_eq!(type_keys(b"lx\x7F\x08"), (b"".to_vec(), removed(1)));
        assert_eq!(type_keys(b"\x08"), (b"".to_vec(), Some(Edit::None)));
    }

    #[test]
    fn a_tab_is_removed_as_a_whole() {
        for (start_column, columns) in [(0, 6), (5, 1), (6, 8)] {
            let mut editor = LineEditor {
                line: b"ab\t".to_vec(),
                start_column,
            };
            assert_eq!(editor.key(0x08), Edit::Removed { columns });
        }
    }

    #[test]
    fn ctrl_d_ends_the_input() {
        assert_eq!(type_keys(b"\x04"), (b"".to_vec(), Some(Edit::End)));
        assert_eq!(type_keys(b"ab\x04"), (b"ab".to_vec(), Some(Edit::End)));
    }

    #[test]
    fn other_control_characters_are_ignored() {
        assert_eq!(type_keys(b"a\x1B"), (b"a".to_vec(), Some(Edit::None)));
    }

    #[test]
    fn a_full_line_still_ends() {
        let mut editor = LineEditor::default();
        for _ in 0..MAX_LINE {
            editor.key(b'a');
        }
        assert_eq!(editor.key(b'a'), Edit::None);
        assert_eq!(editor.key(b'\r'), Edit::Newline);
        assert_eq!(editor.line.len(), MAX_LINE);
    }
}
