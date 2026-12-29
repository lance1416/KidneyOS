//! The kernel console: the VGA text screen and the serial port, behind one lock.
//!
//! The print macros ([`print!`](crate::print), [`println!`](crate::println),
//! [`eprint!`](crate::eprint), [`eprintln!`](crate::eprintln)) use it. They work
//! in every context, also in interrupt handlers and the panic handler.
//!
//! The lock masks interrupts, so hold it only for short work that doesn't block.
//! There is one CPU, so if the lock is already held, the holder is the code that
//! this code interrupted (for example, an exception while printing). Waiting
//! would never end. The print macros then write to the serial port only (see
//! [`RawSerial`]), and the panic handler takes the console with [`force_lock`].

use crate::serial::{RawSerial, SerialWriter};
use crate::video_memory::{Attribute, Colour, VideoMemoryWriter};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// The outputs of the kernel.
pub struct Console {
    /// The VGA text screen.
    pub video: VideoMemoryWriter,
    /// The first serial port (COM1), which the smoke tests read.
    pub serial: SerialWriter,
}

impl Console {
    /// Writes `args` to the screen (in `attribute`, if given) and then to the
    /// serial port, which can fail.
    pub fn write_fmt_to_both(&mut self, attribute: Option<Attribute>, args: fmt::Arguments) {
        let previous = self.video.attribute;
        if let Some(attribute) = attribute {
            self.video.attribute = attribute;
        }
        // An error can come only from a `Display` implementation. The message is
        // then incomplete.
        let _ = self.video.write_fmt(args);
        self.video.attribute = previous;
        let _ = self.serial.write_fmt(args);
    }

    /// Removes the `columns` columns before the cursor from the screen, and from a
    /// terminal on the serial port.
    pub fn erase(&mut self, columns: usize) {
        for _ in 0..columns {
            self.video.backspace();
            let _ = self.serial.write_str("\x08 \x08");
        }
    }
}

/// The lock of the console.
struct ConsoleLock {
    locked: AtomicBool,
    console: UnsafeCell<Console>,
}

// SAFETY: Only a `ConsoleGuard` gives access to the console, and `locked` allows
// one guard at a time (except in `force_lock`, whose caller guarantees that the
// other guard isn't used again).
unsafe impl Sync for ConsoleLock {}

static CONSOLE: ConsoleLock = ConsoleLock {
    locked: AtomicBool::new(false),
    console: UnsafeCell::new(Console {
        video: VideoMemoryWriter::vga(),
        serial: SerialWriter::new(),
    }),
};

/// Exclusive access to the console. Interrupts are masked until it is dropped,
/// in the thread that took it.
pub struct ConsoleGuard {
    interrupts: irq::Saved,
    _not_send: PhantomData<*const ()>,
}

impl Deref for ConsoleGuard {
    type Target = Console;

    fn deref(&self) -> &Console {
        // SAFETY: This guard is the only one (see `ConsoleLock`).
        unsafe { &*CONSOLE.console.get() }
    }
}

impl DerefMut for ConsoleGuard {
    fn deref_mut(&mut self) -> &mut Console {
        // SAFETY: This guard is the only one (see `ConsoleLock`).
        unsafe { &mut *CONSOLE.console.get() }
    }
}

impl Drop for ConsoleGuard {
    fn drop(&mut self) {
        CONSOLE.locked.store(false, Ordering::Release);
        self.interrupts.restore();
    }
}

/// Takes the console, or returns `None` if it is held (see the module
/// documentation).
pub fn try_lock() -> Option<ConsoleGuard> {
    let interrupts = irq::Saved::disable();
    if CONSOLE
        .locked
        .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_ok()
    {
        Some(ConsoleGuard {
            interrupts,
            _not_send: PhantomData,
        })
    } else {
        interrupts.restore();
        None
    }
}

/// Takes the console. Panics if it is held (see the module documentation).
pub fn lock() -> ConsoleGuard {
    try_lock().expect("the console is already held by this CPU (re-entrant use)")
}

/// Takes the console even if it is held, for the panic handler.
///
/// # Safety
///
/// Any other [`ConsoleGuard`] must never be used again (for example, because the
/// CPU halts). Interrupts must be disabled.
pub unsafe fn force_lock() -> ConsoleGuard {
    if let Some(guard) = try_lock() {
        return guard;
    }
    CONSOLE.locked.store(true, Ordering::Relaxed);
    ConsoleGuard {
        interrupts: irq::Saved::disable(),
        _not_send: PhantomData,
    }
}

/// The most bytes that [`write_bytes`] writes with interrupts masked. The serial
/// port needs about 70 ms for them.
const CHUNK_SIZE: usize = 256;

/// Writes `bytes` unchanged to the screen and the serial port. Other output can
/// come between two chunks of [`CHUNK_SIZE`] bytes. Panics as [`lock`].
pub fn write_bytes(bytes: &[u8]) {
    for chunk in bytes.chunks(CHUNK_SIZE) {
        let mut console = lock();
        console.video.write_bytes(chunk);
        console.serial.write_bytes(chunk);
    }
}

/// Initializes the serial port and clears the screen.
pub fn init() {
    let mut console = lock();
    let serial_works = console.serial.init();
    console.video.clear_screen();
    if !serial_works {
        let _ = writeln!(console.video, "COM1 is absent or faulty: no serial output");
    }
}

/// Prints `args`, in red if `error`. For the print macros.
#[doc(hidden)]
pub fn _print(error: bool, args: fmt::Arguments) {
    let attribute = error.then(|| Attribute::new(Colour::Red, Colour::Black));
    if let Some(mut console) = try_lock() {
        console.write_fmt_to_both(attribute, args);
    } else {
        // The console is held (see the module documentation).
        let _ = RawSerial.write_fmt(args);
    }
}

/// Prints `args` for the panic handler, even if the console is held.
///
/// # Safety
///
/// As for [`force_lock`].
pub unsafe fn emergency_print(args: fmt::Arguments) {
    // SAFETY: Per the caller.
    let mut console = unsafe { force_lock() };
    console.write_fmt_to_both(Some(Attribute::new(Colour::Red, Colour::Black)), args);
}

/// The interrupt flag. A host process can't mask interrupts, so this does nothing
/// in host tests.
mod irq {
    /// Whether interrupts were enabled before they were masked.
    pub struct Saved(bool);

    impl Saved {
        /// Masks interrupts, and saves whether they were enabled.
        pub fn disable() -> Self {
            Self(disable_and_save())
        }

        /// Enables interrupts again if they were enabled before.
        pub fn restore(&self) {
            if self.0 {
                enable();
            }
        }
    }

    #[cfg(target_os = "none")]
    fn disable_and_save() -> bool {
        let flags: u64;
        // SAFETY: Only reads the flags and clears IF. Not `nomem`, so that memory
        // accesses stay between this and `enable`.
        unsafe { core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags) };
        // IF (interrupt enable flag)
        flags & (1 << 9) != 0
    }

    #[cfg(target_os = "none")]
    fn enable() {
        // SAFETY: Only sets IF, which was set before `disable_and_save`. Not
        // `nomem`, as there.
        unsafe { core::arch::asm!("sti", options(nostack)) };
    }

    #[cfg(not(target_os = "none"))]
    fn disable_and_save() -> bool {
        false
    }

    #[cfg(not(target_os = "none"))]
    fn enable() {}
}

#[cfg(test)]
mod tests {
    use super::{CONSOLE, force_lock, try_lock};
    use core::sync::atomic::Ordering;

    // One test, since the console is global and tests run in parallel.
    #[test]
    fn lock_rules() {
        let guard = try_lock().expect("free at first");
        assert!(try_lock().is_none(), "re-entrance is detected");
        // SAFETY: `guard` is not used again.
        let forced = unsafe { force_lock() };
        assert!(CONSOLE.locked.load(Ordering::Relaxed));
        drop(forced);
        core::mem::forget(guard);
        assert!(try_lock().is_some(), "free again");
        assert!(try_lock().is_some(), "dropping the guard released it");
    }
}
