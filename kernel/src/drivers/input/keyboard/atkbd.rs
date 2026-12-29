//! The PS/2 keyboard driver.
//!
//! Reference: <https://wiki.osdev.org/%228042%22_PS/2_Controller>

use crate::drivers::input::INPUT_WAITERS;
use crate::system::input_buffer;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize};
use kidneyos_shared::{println, serial::inb};

/// Whether the interrupt handler prints each byte of the scancodes, for
/// `KIDNEYOS_TEST=printstorm`.
static PRINT_SCANCODES: AtomicBool = AtomicBool::new(false);
/// The number of bytes that the interrupt handler printed.
static PRINTED_SCANCODES: AtomicUsize = AtomicUsize::new(0);

/// Sets whether the interrupt handler prints each byte of the scancodes.
pub fn print_scancodes(enable: bool) {
    PRINT_SCANCODES.store(enable, Relaxed);
}

/// The number of bytes that the interrupt handler printed.
pub fn printed_scancodes() -> usize {
    PRINTED_SCANCODES.load(Relaxed)
}

const DATA_PORT: u16 = 0x60;
const STATUS_PORT: u16 = 0x64;
/// Status bit: the controller has a byte for the CPU.
const STATUS_OUTPUT_FULL: u8 = 1 << 0;

/// The place in a scancode, from one interrupt to the next: the start, or one of
/// the values below.
static POSITION: AtomicU8 = AtomicU8::new(START);
const START: u8 = 0;
/// After the prefix 0xE0.
const EXTENDED: u8 = 1;
/// In the scancode of Pause, with two bytes left.
const PAUSE_2: u8 = 2;
/// In the scancode of Pause, with one byte left.
const PAUSE_1: u8 = 3;

// The state of the modifier keys.
static L_SHIFT: AtomicBool = AtomicBool::new(false);
static R_SHIFT: AtomicBool = AtomicBool::new(false);
static L_CTRL: AtomicBool = AtomicBool::new(false);
static R_CTRL: AtomicBool = AtomicBool::new(false);
static L_ALT: AtomicBool = AtomicBool::new(false);
static R_ALT: AtomicBool = AtomicBool::new(false);
static CAPS_LOCK: AtomicBool = AtomicBool::new(false);

/// The characters of consecutive scancodes.
struct Keymap {
    first_scancode: u16,
    chars: &'static str,
}

/// The keys that Shift does not change, except for the case of letters.
static INVARIANT_KEYMAP: &[Keymap] = &[
    Keymap {
        first_scancode: 0x01,
        chars: "\x1B",
    }, // Escape
    Keymap {
        first_scancode: 0x0e,
        chars: "\x08",
    }, // Backspace
    Keymap {
        first_scancode: 0x0f,
        chars: "\tQWERTYUIOP",
    },
    Keymap {
        first_scancode: 0x1c,
        chars: "\r",
    }, // Enter
    Keymap {
        first_scancode: 0x1e,
        chars: "ASDFGHJKL",
    },
    Keymap {
        first_scancode: 0x2c,
        chars: "ZXCVBNM",
    },
    Keymap {
        first_scancode: 0x37,
        chars: "*",
    }, // Keypad *
    Keymap {
        first_scancode: 0x39,
        chars: " ",
    }, // Space
    Keymap {
        first_scancode: 0x47,
        chars: "789-456+1230.",
    }, // The rest of the keypad, as if Num Lock were always on
    Keymap {
        first_scancode: 0,
        chars: "",
    },
];

/// The keys that Shift changes, without Shift.
static UNSHIFTED_KEYMAP: &[Keymap] = &[
    Keymap {
        first_scancode: 0x02,
        chars: "1234567890-=",
    },
    Keymap {
        first_scancode: 0x1a,
        chars: "[]",
    },
    Keymap {
        first_scancode: 0x27,
        chars: ";'`",
    },
    Keymap {
        first_scancode: 0x2b,
        chars: "\\",
    },
    Keymap {
        first_scancode: 0x33,
        chars: ",./",
    },
    Keymap {
        first_scancode: 0,
        chars: "",
    },
];

/// The keys that Shift changes, with Shift.
static SHIFTED_KEYMAP: &[Keymap] = &[
    Keymap {
        first_scancode: 0x02,
        chars: "!@#$%^&*()_+",
    },
    Keymap {
        first_scancode: 0x1a,
        chars: "{}",
    },
    Keymap {
        first_scancode: 0x27,
        chars: ":\"~",
    },
    Keymap {
        first_scancode: 0x2b,
        chars: "|",
    },
    Keymap {
        first_scancode: 0x33,
        chars: "<>?",
    },
    Keymap {
        first_scancode: 0,
        chars: "",
    },
];

/// The keys with a 0xE0 prefix.
static EXTENDED_KEYMAP: &[Keymap] = &[
    Keymap {
        first_scancode: 0xE01C,
        chars: "\r",
    }, // Keypad Enter
    Keymap {
        first_scancode: 0xE035,
        chars: "/",
    }, // Keypad /
    Keymap {
        first_scancode: 0xE053,
        chars: "\x7F",
    }, // Delete
];

/// Takes the next byte of a scancode at `position`. Returns the new position, and
/// the scancode if it is complete (with its 0xE0 prefix, if any).
fn decode(position: u8, byte: u8) -> (u8, Option<u16>) {
    match (byte, position) {
        (0xE0, _) => (EXTENDED, None),
        // Pause has a scancode of 0xE1 and two bytes, which look like Ctrl and Num
        // Lock.
        (0xE1, _) => (PAUSE_2, None),
        (_, PAUSE_2) => (PAUSE_1, None),
        (_, PAUSE_1) => (START, None),
        (_, EXTENDED) => (START, Some(0xE000 | u16::from(byte))),
        _ => (START, Some(u16::from(byte))),
    }
}

/// Handles IRQ 1, which the controller raises for each byte.
pub fn on_keyboard_interrupt() {
    // SAFETY: A read of the status changes nothing.
    if unsafe { inb(STATUS_PORT) } & STATUS_OUTPUT_FULL == 0 {
        return;
    }
    // SAFETY: Takes the byte that the controller has.
    let byte = unsafe { inb(DATA_PORT) };

    if PRINT_SCANCODES.load(Relaxed) {
        let n = PRINTED_SCANCODES.fetch_add(1, Relaxed);
        println!("keyboard interrupt {n}: scancode {byte:#04X}");
    }

    // Only this handler uses the position, and it does not interrupt itself.
    let (position, code) = decode(POSITION.load(Relaxed), byte);
    POSITION.store(position, Relaxed);
    if let Some(code) = code {
        on_scancode(code);
    }
}

/// Handles the press or release of a key.
fn on_scancode(mut code: u16) {
    let shift: bool = L_SHIFT.load(Relaxed) || R_SHIFT.load(Relaxed);
    let ctrl: bool = L_CTRL.load(Relaxed) || R_CTRL.load(Relaxed);
    // TODO: Handle Alt.
    let _alt: bool = L_ALT.load(Relaxed) || R_ALT.load(Relaxed);

    // Bit 7 marks the release of a key.
    let release: bool = code & 0x80 != 0;
    code &= !0x80;

    // Caps Lock.
    if code == 0x3A {
        if !release {
            CAPS_LOCK.fetch_xor(true, AcqRel);
        }
        return;
    }

    let c = key_byte(code, shift);

    if let Some(c) = c {
        if release {
            return;
        }

        let lowercase = shift == CAPS_LOCK.load(Acquire);
        input_buffer()
            .lock()
            .putc(modify_letter(c, lowercase, ctrl));
        INPUT_WAITERS.wake_one();
    } else {
        match code {
            0x2A => L_SHIFT.store(!release, Relaxed),
            0x36 => R_SHIFT.store(!release, Relaxed),
            0x38 => L_ALT.store(!release, Relaxed),
            0xE038 => R_ALT.store(!release, Relaxed),
            0x1D => L_CTRL.store(!release, Relaxed),
            0xE01D => R_CTRL.store(!release, Relaxed),
            _ => (),
        }
    }
}

/// The byte of the key `code` (with the 0xE0 prefix, if any). Letters are in
/// upper case.
fn key_byte(code: u16, shift: bool) -> Option<u8> {
    let case_keymap = if shift {
        SHIFTED_KEYMAP
    } else {
        UNSHIFTED_KEYMAP
    };
    map_key(INVARIANT_KEYMAP, code)
        .or_else(|| map_key(EXTENDED_KEYMAP, code))
        .or_else(|| map_key(case_keymap, code))
}

/// Changes the letter `c`, which is in upper case. Ctrl gives a control
/// character, for example 0x04 for Ctrl-D. Returns other bytes unchanged.
fn modify_letter(c: u8, lowercase: bool, ctrl: bool) -> u8 {
    match c {
        b'A'..=b'Z' if ctrl => c - b'@',
        b'A'..=b'Z' if lowercase => c.to_ascii_lowercase(),
        _ => c,
    }
}

/// The byte for `scancode` in the keymaps `k`.
fn map_key(k: &[Keymap], scancode: u16) -> Option<u8> {
    k.iter().find_map(|keymap| {
        let index = scancode.checked_sub(keymap.first_scancode)?;
        keymap.chars.as_bytes().get(usize::from(index)).copied()
    })
}

#[cfg(test)]
mod tests {
    use super::{START, decode, key_byte, modify_letter};
    use alloc::vec::Vec;

    /// The scancodes in `bytes`, which arrive one at a time.
    fn scancodes(bytes: &[u8]) -> Vec<u16> {
        let mut position = START;
        bytes
            .iter()
            .filter_map(|&byte| {
                let code;
                (position, code) = decode(position, byte);
                code
            })
            .collect()
    }

    #[test]
    fn scancodes_with_a_prefix() {
        // Delete, A, and right Ctrl.
        assert_eq!(
            scancodes(&[0xE0, 0x53, 0xE0, 0xD3, 0x1E, 0x9E, 0xE0, 0x1D]),
            [0xE053, 0xE0D3, 0x1E, 0x9E, 0xE01D]
        );
        // A prefix without its second byte.
        assert_eq!(scancodes(&[0xE0, 0xE0, 0x1C, 0x1C]), [0xE01C, 0x1C]);
    }

    #[test]
    fn pause_gives_no_scancode() {
        // Pause, and then A.
        assert_eq!(
            scancodes(&[0xE1, 0x1D, 0x45, 0xE1, 0x9D, 0xC5, 0x1E]),
            [0x1E]
        );
    }

    #[test]
    fn keypad() {
        for (code, byte) in [
            (0x37, b'*'),
            (0x47, b'7'),
            (0x4A, b'-'),
            (0x4E, b'+'),
            (0x52, b'0'),
            (0x53, b'.'),
        ] {
            assert_eq!(key_byte(code, false), Some(byte));
        }
        // The arrow keys have the same codes with a prefix.
        assert_eq!(key_byte(0xE048, false), None);
    }

    #[test]
    fn extended_keys() {
        assert_eq!(key_byte(0xE01C, false), Some(b'\r'), "keypad Enter");
        assert_eq!(key_byte(0xE053, false), Some(0x7F), "Delete");
        assert_eq!(key_byte(0xE035, false), Some(b'/'), "keypad /");
        assert_eq!(key_byte(0xE035, true), Some(b'/'), "keypad / with Shift");
        // Right Ctrl and Alt produce no byte.
        assert_eq!(key_byte(0xE01D, false), None);
        assert_eq!(key_byte(0xE038, false), None);
    }

    #[test]
    fn letters() {
        assert_eq!(modify_letter(b'D', false, false), b'D');
        assert_eq!(modify_letter(b'D', true, false), b'd');
        assert_eq!(modify_letter(b'D', true, true), 0x04);
        assert_eq!(modify_letter(b'1', true, true), b'1');
    }

    #[test]
    fn ordinary_keys() {
        assert_eq!(key_byte(0x1C, false), Some(b'\r'), "Enter");
        assert_eq!(key_byte(0x1E, false), Some(b'A'));
        assert_eq!(key_byte(0x02, false), Some(b'1'));
        assert_eq!(key_byte(0x02, true), Some(b'!'));
        assert_eq!(key_byte(0x35, false), Some(b'/'));
        assert_eq!(key_byte(0x35, true), Some(b'?'));
        // Left Shift.
        assert_eq!(key_byte(0x2A, false), None);
    }
}
