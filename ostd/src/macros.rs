//! The print macros. They print to the screen and the serial port, and work in
//! every context (see [`crate::console`]).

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
        // SAFETY: It does nothing on a CPU. Bochs stops at it, if `magic_break` is
        // enabled.
        unsafe {
            core::arch::asm!("xchg bx, bx")
        }
    };
}
