//! The kernel console: the VGA text screen and the serial port, behind one
//! lock that masks interrupts.
//!
//! The print macros ([`print!`](crate::print), [`println!`](crate::println),
//! [`eprint!`](crate::eprint), [`eprintln!`](crate::eprintln)) go through
//! [`_print`]. They work in every context: threads, interrupt handlers,
//! exception handlers and the panic handler.
//!
//! # Rules
//!
//! - The lock masks interrupts while it is held, so an interrupt handler can
//!   never wait for a thread that holds it, and the holder is never
//!   preempted. Hold it only for short, non-blocking work.
//! - KidneyOS runs on one CPU, so when the lock is already held, the holder is
//!   this CPU, deeper in the same stack: an exception or NMI that arrived
//!   while printing, or a `Display` implementation that prints. Waiting would
//!   never end. The print macros write to the serial port directly instead
//!   (see [`RawSerial`]), and skip the screen.
//! - The panic handler uses [`force_lock`], which takes the console even when
//!   it is held, because the holder never runs again.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::serial::{RawSerial, SerialWriter};
use crate::video_memory::{Attribute, Colour, VideoMemoryWriter};
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::marker::PhantomData;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, Ordering};

/// The two outputs that every message goes to.
pub struct Console {
    /// The VGA text screen.
    pub video: VideoMemoryWriter,
    /// The first serial port (COM1), which the smoke tests read.
    pub serial: SerialWriter,
}

impl Console {
    /// Writes `args` to the screen (in `attribute`, if given) and then to the
    /// serial port.
    ///
    /// The screen comes first: it always works, while the serial port can
    /// fail if the chip misbehaves.
    pub fn write_fmt_to_both(&mut self, attribute: Option<Attribute>, args: fmt::Arguments) {
        let previous = self.video.attribute;
        if let Some(attribute) = attribute {
            self.video.attribute = attribute;
        }
        // Neither writer returns errors of its own; an error can only come
        // from a `Display` implementation, and the message is then cut short.
        let _ = self.video.write_fmt(args);
        self.video.attribute = previous;
        let _ = self.serial.write_fmt(args);
    }

    /// Removes the character before the cursor from the screen, and from a
    /// terminal on the serial port.
    pub fn backspace(&mut self) {
        self.video.backspace();
        let _ = self.serial.write_str("\x08 \x08");
    }
}

/// A spinlock that masks interrupts, for the console only.
struct ConsoleLock {
    locked: AtomicBool,
    console: UnsafeCell<Console>,
}

// SAFETY: The console is only reached through a `ConsoleGuard`, and `locked`
// lets only one guard exist at a time (except in `force_lock`, whose caller
// guarantees that the other guard is never used again).
unsafe impl Sync for ConsoleLock {}

static CONSOLE: ConsoleLock = ConsoleLock {
    locked: AtomicBool::new(false),
    console: UnsafeCell::new(Console {
        video: VideoMemoryWriter::vga(),
        serial: SerialWriter::new(),
    }),
};

/// Exclusive access to the console. Interrupts stay masked until it is
/// dropped. It is not `Send`: it must be dropped on the CPU (and in the
/// thread) that took it, because that is where the interrupts were masked.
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

/// Takes the console, or returns `None` if it is held (which, on one CPU,
/// means by this CPU deeper in the same stack; see the module docs).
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

/// Takes the console. Panics if it is already held, since on one CPU waiting
/// for it would never end (see the module docs).
pub fn lock() -> ConsoleGuard {
    try_lock().expect("the console is already held by this CPU (re-entrant use)")
}

/// Takes the console even if it is held, for the panic handler.
///
/// # Safety
///
/// The holder of any other [`ConsoleGuard`] must never use it again (for
/// example, because the CPU halts after this). Interrupts must be disabled.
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

/// Initializes the serial port and clears the screen.
pub fn init() {
    let mut console = lock();
    console.serial.init();
    console.video.clear_screen();
}

/// Prints `args` to the console, in red if `error`. Used by the print macros.
#[doc(hidden)]
pub fn _print(error: bool, args: fmt::Arguments) {
    let attribute = error.then(|| Attribute::new(Colour::Red, Colour::Black));
    if let Some(mut console) = try_lock() {
        console.write_fmt_to_both(attribute, args);
    } else {
        // Re-entered (see the module docs): the serial port only, without
        // the writer's state.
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

/// Exclusive access to the screen; see [`video_memory_writer`].
pub struct VideoGuard(ConsoleGuard);

impl Deref for VideoGuard {
    type Target = VideoMemoryWriter;

    fn deref(&self) -> &VideoMemoryWriter {
        &self.0.video
    }
}

impl DerefMut for VideoGuard {
    fn deref_mut(&mut self) -> &mut VideoMemoryWriter {
        &mut self.0.video
    }
}

/// Returns the screen, with the console held (and interrupts masked) until
/// the guard is dropped.
///
/// # Safety
///
/// Kept `unsafe` for its old callers only (wave 2 of the modernization plan
/// moves them to [`lock`]); it is safe to call. It panics if the console is
/// already held by the caller.
pub unsafe fn video_memory_writer() -> VideoGuard {
    VideoGuard(lock())
}

/// Saving, masking and restoring the interrupt flag. On the host (in tests),
/// a process cannot mask interrupts, and nothing interrupts the console.
mod irq {
    /// Whether interrupts were enabled before they were masked.
    pub struct Saved(bool);

    impl Saved {
        /// Masks interrupts and returns whether they were enabled.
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
        // SAFETY: Only reads the flags and clears IF. Not `nomem`: memory
        // accesses must not move out of the masked section.
        unsafe { core::arch::asm!("pushfq", "pop {}", "cli", out(reg) flags) };
        // IF (interrupt enable flag)
        flags & (1 << 9) != 0
    }

    #[cfg(target_os = "none")]
    fn enable() {
        // SAFETY: Only sets IF, which was set before this section. Not
        // `nomem`, as above.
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

    // One test, since the console is global and tests run in parallel. It
    // also covers the panic path: `emergency_print` takes the console with
    // `force_lock`, which must not wait when the console is held.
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
