//! The VGA text screen.
//!
//! [`TextScreen`] has the logic, for any [`Cells`]. [`Vga`] is the hardware. The
//! kernel uses the screen through the console ([`crate::console`]).

use core::fmt;

/// The physical address of the VGA text buffer.
pub const VIDEO_MEMORY_PHYS: usize = 0xb8000;
/// The address of the VGA text buffer in the direct map.
pub const VIDEO_MEMORY_BASE: usize = VIDEO_MEMORY_PHYS + crate::mem::PHYS_MAP_OFFSET;
pub const VIDEO_MEMORY_COLS: usize = 80;
const VIDEO_MEMORY_LINES: usize = 25;
/// The distance between tab stops. A row has a whole number of them.
pub const TAB_WIDTH: usize = 8;
pub const VIDEO_MEMORY_SIZE: usize = VIDEO_MEMORY_COLS * VIDEO_MEMORY_LINES;

pub enum Colour {
    Black = 0,
    Blue = 1,
    Green = 2,
    Cyan = 3,
    Red = 4,
    Purple = 5,
    Brown = 6,
    Gray = 7,
    DarkGray = 8,
    LightBlue = 9,
    LightGreen = 10,
    LightCyan = 11,
    LightRed = 12,
    LightPurple = 13,
    Yellow = 14,
    White = 15,
}

/// The colours of a character: the foreground in bits 0 to 3, the background in
/// bits 4 to 6. Bit 7 is blink.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Attribute(u8);

impl Attribute {
    pub const fn new(fg: Colour, bg: Colour) -> Self {
        const MASK_3: u8 = (1 << 3) - 1;
        Self((((bg as u8) & MASK_3) << 4) | (fg as u8))
    }
}

/// One character cell of the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Character {
    pub ascii: u8,
    pub attribute: Attribute,
}

impl Character {
    /// The hardware format: the character is in the low byte.
    fn to_u16(self) -> u16 {
        u16::from(self.ascii) | u16::from(self.attribute.0) << 8
    }

    fn from_u16(cell: u16) -> Self {
        let [ascii, attribute] = cell.to_le_bytes();
        Self {
            ascii,
            attribute: Attribute(attribute),
        }
    }
}

/// The `VIDEO_MEMORY_SIZE` character cells of a screen, row by row.
pub trait Cells {
    /// Returns cell `index` (less than `VIDEO_MEMORY_SIZE`).
    fn get(&self, index: usize) -> Character;
    /// Sets cell `index` (less than `VIDEO_MEMORY_SIZE`).
    fn set(&mut self, index: usize, c: Character);
    /// Shows the cursor at cell `index`, if the screen has a visible cursor.
    fn show_cursor(&mut self, _index: usize) {}
}

/// A screen in an array, for tests.
impl Cells for [Character; VIDEO_MEMORY_SIZE] {
    fn get(&self, index: usize) -> Character {
        self[index]
    }

    fn set(&mut self, index: usize, c: Character) {
        self[index] = c;
    }
}

/// The VGA text buffer and cursor. Only the console has one, so the console lock
/// protects them.
pub struct Vga(());

impl Vga {
    fn cell(index: usize) -> *mut u16 {
        assert!(index < VIDEO_MEMORY_SIZE, "cell {index} is off the screen");
        (VIDEO_MEMORY_BASE as *mut u16).wrapping_add(index)
    }
}

impl Cells for Vga {
    fn get(&self, index: usize) -> Character {
        // SAFETY: The cell is in the VGA buffer, which the direct map maps, and only
        // this `Vga` accesses it. Volatile, since it is MMIO.
        Character::from_u16(unsafe { Self::cell(index).read_volatile() })
    }

    fn set(&mut self, index: usize, c: Character) {
        // SAFETY: As in `get`.
        unsafe { Self::cell(index).write_volatile(c.to_u16()) }
    }

    fn show_cursor(&mut self, index: usize) {
        use crate::serial::outb;
        // The ports and cursor registers of the CRT controller.
        const INDEX: u16 = 0x3D4;
        const DATA: u16 = 0x3D5;
        const CURSOR_HIGH: u8 = 0x0E;
        const CURSOR_LOW: u8 = 0x0F;
        let [low, high] = u16::try_from(index.min(VIDEO_MEMORY_SIZE - 1))
            .expect("the screen has fewer than 65536 cells")
            .to_le_bytes();
        // SAFETY: Only moves the VGA cursor, which only this `Vga` does.
        unsafe {
            outb(INDEX, CURSOR_HIGH);
            outb(DATA, high);
            outb(INDEX, CURSOR_LOW);
            outb(DATA, low);
        }
    }
}

/// A text screen that works like a terminal: it breaks lines at `\n` and at the
/// end of a row, and scrolls at the bottom. `\r`, `\t` and `\x08` (backspace) only
/// move the cursor.
pub struct TextScreen<C> {
    cells: C,
    /// The cell of the next character. It is `VIDEO_MEMORY_SIZE` when the bottom
    /// row is full, and the next character then scrolls the screen.
    pub cursor: usize,
    /// The colours of new characters.
    pub attribute: Attribute,
    /// Whether the last character filled its row, which moved the cursor to the
    /// next row. A newline then doesn't move it again.
    wrap_pending: bool,
}

/// The screen of the kernel.
pub type VideoMemoryWriter = TextScreen<Vga>;

impl VideoMemoryWriter {
    /// The VGA screen. Only the console creates one.
    pub(crate) const fn vga() -> Self {
        Self::new(Vga(()))
    }
}

impl<C: Cells> TextScreen<C> {
    /// A screen on `cells`, with the cursor at the top left.
    pub const fn new(cells: C) -> Self {
        Self {
            cells,
            cursor: 0,
            attribute: Attribute::new(Colour::White, Colour::Black),
            wrap_pending: false,
        }
    }

    fn blank(&self) -> Character {
        Character {
            ascii: b' ',
            attribute: self.attribute,
        }
    }

    /// Moves every row up by one, and clears the bottom row.
    fn scroll(&mut self) {
        for i in VIDEO_MEMORY_COLS..VIDEO_MEMORY_SIZE {
            let c = self.cells.get(i);
            self.cells.set(i - VIDEO_MEMORY_COLS, c);
        }
        let blank = self.blank();
        for i in VIDEO_MEMORY_SIZE - VIDEO_MEMORY_COLS..VIDEO_MEMORY_SIZE {
            self.cells.set(i, blank);
        }
    }

    /// The column of the cursor.
    pub fn column(&self) -> usize {
        self.cursor % VIDEO_MEMORY_COLS
    }

    /// Moves the cursor to the start of its row, or to the left by one column if
    /// `one_column`. With a pending wrap, the cursor is still in the full row.
    fn move_left(&mut self, one_column: bool) {
        if core::mem::take(&mut self.wrap_pending) {
            self.cursor -= 1;
        }
        let column = self.column();
        self.cursor -= if one_column { column.min(1) } else { column };
    }

    fn put(&mut self, b: u8) {
        match b {
            b'\r' => return self.move_left(false),
            b'\x08' => return self.move_left(true),
            _ => {}
        }
        if self.cursor >= VIDEO_MEMORY_SIZE {
            self.scroll();
            self.cursor = VIDEO_MEMORY_SIZE - VIDEO_MEMORY_COLS;
        }
        if b == b'\n' {
            if !core::mem::take(&mut self.wrap_pending) {
                self.cursor = (self.cursor + 1).next_multiple_of(VIDEO_MEMORY_COLS);
            }
            return;
        }
        if b == b'\t' {
            self.cursor = (self.cursor + 1).next_multiple_of(TAB_WIDTH);
        } else {
            let attribute = self.attribute;
            self.cells.set(
                self.cursor,
                Character {
                    ascii: b,
                    attribute,
                },
            );
            self.cursor += 1;
        }
        self.wrap_pending = self.cursor.is_multiple_of(VIDEO_MEMORY_COLS);
    }

    /// Writes `bytes`, in the character set of the screen.
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.put(b));
        self.cells.show_cursor(self.cursor);
    }

    /// Moves the cursor down `n` lines, to the start of a line. Doesn't scroll.
    pub fn skip_lines(&mut self, mut n: usize) {
        // A pending wrap has already moved the cursor down one line.
        if core::mem::take(&mut self.wrap_pending) || !self.cursor.is_multiple_of(VIDEO_MEMORY_COLS)
        {
            self.cursor = self.cursor.next_multiple_of(VIDEO_MEMORY_COLS);
            n = n.saturating_sub(1);
        }
        self.cursor += VIDEO_MEMORY_COLS * n;
        if self.cursor >= VIDEO_MEMORY_SIZE {
            self.cursor = VIDEO_MEMORY_SIZE - VIDEO_MEMORY_COLS;
        }
        self.cells.show_cursor(self.cursor);
    }

    /// Clears the screen and moves the cursor to the top left.
    pub fn clear_screen(&mut self) {
        let blank = self.blank();
        for i in 0..VIDEO_MEMORY_SIZE {
            self.cells.set(i, blank);
        }
        self.cursor = 0;
        self.wrap_pending = false;
        self.cells.show_cursor(self.cursor);
    }

    /// Moves the cursor back one character and clears that cell.
    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return; // Not enough characters to delete.
        }
        self.wrap_pending = false;
        self.cursor = self.cursor.min(VIDEO_MEMORY_SIZE) - 1;
        let blank = self.blank();
        self.cells.set(self.cursor, blank);
        self.cells.show_cursor(self.cursor);
    }
}

impl<C: Cells> fmt::Write for TextScreen<C> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.write_bytes(s.as_bytes());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Attribute, Cells, Character, Colour, TextScreen, VIDEO_MEMORY_COLS as COLS};
    use super::{VIDEO_MEMORY_LINES as LINES, VIDEO_MEMORY_SIZE as SIZE};
    use core::fmt::Write;

    type Screen = TextScreen<[Character; SIZE]>;

    fn screen() -> Screen {
        let blank = Character {
            ascii: b' ',
            attribute: Attribute::new(Colour::White, Colour::Black),
        };
        TextScreen::new([blank; SIZE])
    }

    /// Row `row` of the screen, with trailing blanks removed.
    fn row(screen: &Screen, row: usize) -> alloc_free::Row {
        let mut text = alloc_free::Row::default();
        for i in row * COLS..(row + 1) * COLS {
            text.push(screen.cells.get(i).ascii);
        }
        text.trim();
        text
    }

    /// A fixed-size string, since `shared` has no allocator.
    mod alloc_free {
        use super::COLS;

        pub struct Row {
            bytes: [u8; COLS],
            len: usize,
        }

        impl Default for Row {
            fn default() -> Self {
                Self {
                    bytes: [0; COLS],
                    len: 0,
                }
            }
        }

        impl Row {
            pub fn push(&mut self, b: u8) {
                self.bytes[self.len] = b;
                self.len += 1;
            }

            pub fn trim(&mut self) {
                while self.len > 0 && self.bytes[self.len - 1] == b' ' {
                    self.len -= 1;
                }
            }

            pub fn as_str(&self) -> &str {
                core::str::from_utf8(&self.bytes[..self.len]).expect("ASCII")
            }
        }
    }

    #[test]
    fn writes_and_breaks_lines() {
        let mut s = screen();
        write!(s, "hello\nworld").expect("no error");
        assert_eq!(row(&s, 0).as_str(), "hello");
        assert_eq!(row(&s, 1).as_str(), "world");
        assert_eq!(s.cursor, COLS + 5);
    }

    #[test]
    fn bytes_need_not_be_utf8() {
        let mut s = screen();
        s.write_bytes(b"a\xFF\xE9\nb");
        let cells = [0, 1, 2, 3, COLS].map(|i| s.cells.get(i).ascii);
        assert_eq!(cells, *b"a\xFF\xE9 b");
        assert_eq!(s.cursor, COLS + 1);
    }

    #[test]
    fn newline_at_line_start_gives_an_empty_line() {
        let mut s = screen();
        write!(s, "a\n\nb").expect("no error");
        assert_eq!(row(&s, 0).as_str(), "a");
        assert_eq!(row(&s, 1).as_str(), "");
        assert_eq!(row(&s, 2).as_str(), "b");
    }

    #[test]
    fn long_lines_wrap() {
        let mut s = screen();
        for _ in 0..COLS + 3 {
            s.write_str("x").expect("no error");
        }
        assert_eq!(row(&s, 1).as_str(), "xxx");
        assert_eq!(s.cursor, COLS + 3);
    }

    /// A newline right after a full row ends that row; it adds no empty row.
    #[test]
    fn full_line_then_newline() {
        let mut s = screen();
        for _ in 0..COLS {
            s.write_str("x").expect("no error");
        }
        write!(s, "\nb").expect("no error");
        assert_eq!(row(&s, 1).as_str(), "b");
        assert_eq!(s.cursor, COLS + 1);
    }

    #[test]
    fn full_line_then_two_newlines() {
        let mut s = screen();
        for _ in 0..COLS {
            s.write_str("x").expect("no error");
        }
        write!(s, "\n\nb").expect("no error");
        assert_eq!(row(&s, 1).as_str(), "");
        assert_eq!(row(&s, 2).as_str(), "b");
    }

    #[test]
    fn full_bottom_line_then_newline_scrolls_once() {
        let mut s = screen();
        for _ in 0..SIZE {
            s.write_str("#").expect("no error");
        }
        write!(s, "\nb").expect("no error");
        assert_eq!(row(&s, LINES - 2).as_str().len(), COLS);
        assert_eq!(row(&s, LINES - 1).as_str(), "b");
    }

    #[test]
    fn scrolls_at_the_bottom() {
        let mut s = screen();
        for line in 0..LINES {
            writeln!(s, "line {line}").expect("no error");
        }
        // The last newline doesn't scroll yet.
        assert_eq!(s.cursor, SIZE);
        assert_eq!(row(&s, 0).as_str(), "line 0");
        write!(s, "next").expect("no error");
        assert_eq!(row(&s, 0).as_str(), "line 1");
        assert_eq!(row(&s, LINES - 2).as_str(), "line 24");
        assert_eq!(row(&s, LINES - 1).as_str(), "next");
        assert_eq!(s.cursor, SIZE - COLS + 4);
    }

    #[test]
    fn scroll_clears_the_bottom_row_in_the_current_colours() {
        let mut s = screen();
        for _ in 0..SIZE {
            s.write_str("#").expect("no error");
        }
        s.attribute = Attribute::new(Colour::Red, Colour::Blue);
        s.write_str("!").expect("no error");
        let bottom = SIZE - COLS;
        assert_eq!(s.cells.get(bottom).ascii, b'!');
        assert_eq!(s.cells.get(bottom + 1).ascii, b' ');
        assert_eq!(s.cells.get(bottom + 1).attribute, s.attribute);
        assert_eq!(s.cells.get(bottom - 1).ascii, b'#');
    }

    #[test]
    fn carriage_return_goes_to_the_start_of_the_row() {
        let mut s = screen();
        write!(s, "\nabc\rX").expect("no error");
        assert_eq!(row(&s, 1).as_str(), "Xbc");
        // After a full row, the cursor is still in that row.
        s.clear_screen();
        write!(s, "{:#<1$}\rX", "", COLS).expect("no error");
        assert_eq!(s.cells.get(0).ascii, b'X');
        assert_eq!(s.cursor, 1);
        // After a newline in the bottom row, it is in the next row.
        s.clear_screen();
        write!(s, "{:\n<1$}\rX", "", LINES).expect("no error");
        assert_eq!(row(&s, LINES - 1).as_str(), "X");
    }

    #[test]
    fn tab_goes_to_the_next_tab_stop() {
        let mut s = screen();
        write!(s, "\ta\tb").expect("no error");
        assert_eq!(row(&s, 0).as_str(), "        a       b");
        // The last tab stop is the end of the row.
        write!(s, "{:\t<1$}\nc", "", 8).expect("no error");
        assert_eq!(row(&s, 1).as_str(), "c");
        // A tab doesn't clear text.
        write!(s, "defghijk\r\tX").expect("no error");
        assert_eq!(row(&s, 1).as_str(), "cdefghijX");
    }

    #[test]
    fn a_backspace_character_moves_the_cursor() {
        let mut s = screen();
        write!(s, "\x08ab\x08").expect("no error");
        assert_eq!((row(&s, 0).as_str(), s.cursor), ("ab", 1));
        write!(s, " \x08").expect("no error");
        assert_eq!((row(&s, 0).as_str(), s.cursor), ("a", 1));
        // It doesn't go to the previous row.
        write!(s, "\n\x08").expect("no error");
        assert_eq!(s.cursor, COLS);
    }

    #[test]
    fn backspace() {
        let mut s = screen();
        s.backspace();
        assert_eq!(s.cursor, 0, "nothing to delete");
        write!(s, "ab").expect("no error");
        s.backspace();
        assert_eq!(row(&s, 0).as_str(), "a");
        assert_eq!(s.cursor, 1);
    }

    #[test]
    fn backspace_after_a_full_screen() {
        let mut s = screen();
        for _ in 0..SIZE {
            s.write_str("#").expect("no error");
        }
        assert_eq!(s.cursor, SIZE);
        s.backspace();
        assert_eq!(s.cursor, SIZE - 1);
        assert_eq!(s.cells.get(SIZE - 1).ascii, b' ');
    }

    #[test]
    fn clear_screen() {
        let mut s = screen();
        write!(s, "text").expect("no error");
        s.clear_screen();
        assert_eq!(s.cursor, 0);
        assert_eq!(row(&s, 0).as_str(), "");
    }

    #[test]
    fn skip_lines() {
        let mut s = screen();
        s.write_str("abc").expect("no error");
        s.skip_lines(2);
        assert_eq!(s.cursor, 2 * COLS);
        s.skip_lines(100);
        assert_eq!(s.cursor, SIZE - COLS, "stays on the screen");
    }

    #[test]
    fn character_encoding() {
        let c = Character {
            ascii: b'A',
            attribute: Attribute::new(Colour::Yellow, Colour::Blue),
        };
        assert_eq!(c.to_u16(), 0x1E41);
        assert_eq!(Character::from_u16(0x1E41), c);
        // The background has three bits.
        assert_eq!(Attribute::new(Colour::White, Colour::White).0, 0x7F);
    }
}
