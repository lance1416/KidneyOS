//! The print macros. They print to the screen and the serial port through
//! the console lock ([`crate::console`]), so they are safe in every context,
//! including interrupt handlers. The caller's arguments are not in an
//! `unsafe` block.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::console::_print(false, format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::console::_print(false, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::console::_print(false, format_args!("{}\n", format_args!($($arg)*)))
    };
}

/// Like [`print!`], in red on the screen.
#[macro_export]
macro_rules! eprint {
    ($($arg:tt)*) => {
        $crate::console::_print(true, format_args!($($arg)*))
    };
}

/// Like [`println!`], in red on the screen.
#[macro_export]
macro_rules! eprintln {
    () => {
        $crate::console::_print(true, format_args!("\n"))
    };
    ($($arg:tt)*) => {
        $crate::console::_print(true, format_args!("{}\n", format_args!($($arg)*)))
    };
}

#[macro_export]
macro_rules! bochs_break {
    () => {
        #[cfg(debug_assertions)]
        // SAFETY: This is safe to use anywhere since it's a noop. The Bochs
        // emulator will break upon encountering it when magic_break: enabled=1
        // is enabled.
        unsafe {
            core::arch::asm!("xchg bx, bx")
        }
    };
}
