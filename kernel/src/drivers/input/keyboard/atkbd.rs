//! The PS/2 keyboard driver.
//!
//! Reference: <https://wiki.osdev.org/%228042%22_PS/2_Controller>

use crate::drivers::input::INPUT_WAITERS;
use crate::system::input_buffer;
use core::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed};
use core::sync::atomic::{AtomicBool, AtomicUsize};
use kidneyos_shared::{println, serial::inb};

/// Whether the interrupt handler prints each scancode, for
/// `KIDNEYOS_TEST=printstorm`.
static PRINT_SCANCODES: AtomicBool = AtomicBool::new(false);
/// The number of scancodes that the interrupt handler printed.
static PRINTED_SCANCODES: AtomicUsize = AtomicUsize::new(0);

/// Sets whether the interrupt handler prints each scancode.
pub fn print_scancodes(enable: bool) {
    PRINT_SCANCODES.store(enable, Relaxed);
}

/// The number of scancodes that the interrupt handler printed.
pub fn printed_scancodes() -> usize {
    PRINTED_SCANCODES.load(Relaxed)
}

static DATA_PORT: u16 = 0x60;
/// For reads.
static _STATUS_REGISTER: u16 = 0x64;
/// For writes.
static _COMMAND_REGISTER: u16 = 0x64;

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
    },
    Keymap {
        first_scancode: 0x39,
        chars: " ",
    }, // Space
    Keymap {
        first_scancode: 0x53,
        chars: "\x7F",
    }, // Delete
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

pub fn on_keyboard_interrupt() {
    let shift: bool = L_SHIFT.load(Relaxed) || R_SHIFT.load(Relaxed);
    // TODO: Handle Ctrl and Alt.
    let _ctrl: bool = L_CTRL.load(Relaxed) || R_CTRL.load(Relaxed);
    let _alt: bool = L_ALT.load(Relaxed) || R_ALT.load(Relaxed);

    // SAFETY: The controller raised the interrupt because it has a byte, which
    // this read takes.
    let mut code = u16::from(unsafe { inb(DATA_PORT) });
    if code == 0xe0 {
        // SAFETY: As above, for the second byte of the scancode.
        code = code << 8 | u16::from(unsafe { inb(DATA_PORT) });
    }

    if PRINT_SCANCODES.load(Relaxed) {
        let n = PRINTED_SCANCODES.fetch_add(1, Relaxed);
        println!("keyboard interrupt {n}: scancode {code:#04X}");
    }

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

    if let Some(mut c) = c {
        if release {
            return;
        }

        // The keymaps have upper case letters.
        if shift == CAPS_LOCK.load(Acquire) {
            c = c.to_ascii_lowercase();
        }

        input_buffer().lock().putc(c);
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

/// The byte for `scancode` in the keymaps `k`.
fn map_key(k: &[Keymap], scancode: u16) -> Option<u8> {
    k.iter().find_map(|keymap| {
        let index = scancode.checked_sub(keymap.first_scancode)?;
        keymap.chars.as_bytes().get(usize::from(index)).copied()
    })
}

#[cfg(test)]
mod tests {
    use super::key_byte;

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
