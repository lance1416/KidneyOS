//! In-kernel tests (`make ktest`, that is `KIDNEYOS_TEST=ktest`), for code
//! that can't run in a host test: context switches, paging, interrupt paths.
//!
//! A test is a function registered with [`kernel_test!`]. The runner
//! ([`run`]) is a kernel thread: it runs every registered test in name order,
//! in thread context with interrupts enabled, and then ends QEMU with a
//! success exit code ([`exit_qemu`]). A test fails by panicking. The panic
//! handler then ends QEMU with a failure exit code, so the first failure ends
//! the run (the kernel doesn't unwind).
//!
//! `KIDNEYOS_KTEST_FILTER=text` runs only the tests whose name contains
//! `text`. A filter that matches no test fails the run.
//!
//! The tests are built into every kernel for the x86_64 target, so that
//! clippy checks them, but only the `ktest` kernel runs them. Host builds
//! leave them out.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

/// The boot-time test the kernel was built for, from `make KIDNEYOS_TEST=...`
/// (see kmain.rs), if any.
#[cfg(target_os = "none")]
pub const TEST: Option<&str> = match option_env!("KIDNEYOS_TEST") {
    Some(test) if !test.is_empty() => Some(test),
    _ => None,
};

/// Registers a kernel test, which the `ktest` kernel runs (see the module
/// docs). The `#[macro_use]` on this module makes it usable in every module
/// declared after it in main.rs, without an import. Host builds leave the
/// test out.
///
/// ```ignore
/// kernel_test! {
///     /// What it checks.
///     fn ticks_advance() {
///         assert!(...);
///     }
/// }
/// ```
macro_rules! kernel_test {
    ($(#[$meta:meta])* fn $name:ident() $body:block) => {
        $(#[$meta])*
        #[cfg(target_os = "none")]
        fn $name() $body

        #[cfg(target_os = "none")]
        const _: () = {
            // The linker script collects the `.ktests` sections into one
            // array of `KTest`s.
            #[used]
            #[unsafe(link_section = ".ktests")]
            static TEST: $crate::ktest::KTest = $crate::ktest::KTest {
                name: concat!(module_path!(), "::", stringify!($name)),
                run: $name,
            };
        };
    };
}
/// A registered kernel test. Only [`kernel_test!`] makes them.
#[cfg(target_os = "none")]
pub struct KTest {
    /// The test's full path, e.g. `kidneyos::arch::x86_64::ktests::paging`.
    pub name: &'static str,
    /// Runs the test; it fails by panicking.
    pub run: fn(),
}

/// What [`exit_qemu`] tells QEMU. QEMU's `isa-debug-exit` device exits with
/// `(value << 1) | 1`, so these are exit codes 33 and 35 (see
/// build-support/qemu-smoke.bash). Neither can be confused with QEMU's own
/// exit codes (0 or 1).
#[cfg(target_os = "none")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum QemuExitCode {
    Success = 0x10,
    Failure = 0x11,
}

/// The I/O port of QEMU's `isa-debug-exit` device (see `QEMU_FLAGS` in the
/// Makefile).
#[cfg(target_os = "none")]
const ISA_DEBUG_EXIT_PORT: u16 = 0xF4;

/// Ends QEMU with `code` (through the `isa-debug-exit` device). Without the
/// device (on Bochs or real hardware) the write does nothing, and the CPU
/// halts.
#[cfg(target_os = "none")]
pub fn exit_qemu(code: QemuExitCode) -> ! {
    // SAFETY: Only the isa-debug-exit device is at this port, and it only
    // ends QEMU.
    unsafe { kidneyos_shared::serial::outb(ISA_DEBUG_EXIT_PORT, code as u8) };
    crate::arch::halt_forever()
}

#[cfg(target_os = "none")]
pub use runner::run;

#[cfg(target_os = "none")]
mod runner {
    use super::{KTest, QemuExitCode, exit_qemu};
    use alloc::vec::Vec;
    use core::{mem, slice};
    use kidneyos_shared::println;

    const _: () = assert!(
        mem::size_of::<KTest>().is_multiple_of(mem::align_of::<KTest>()),
        "the linker packs the tests without padding"
    );

    /// Every registered test, in link order.
    fn registered() -> &'static [KTest] {
        // Defined by the linker script, around the `.ktests` sections. Only
        // their addresses are used.
        unsafe extern "C" {
            static ktests_start: u8;
            static ktests_end: u8;
        }
        let start = (&raw const ktests_start).cast::<KTest>();
        let end = &raw const ktests_end;
        let len = (end as usize - start as usize) / mem::size_of::<KTest>();
        // SAFETY: The linker script puts only the `KTest` statics of
        // `kernel_test!` between the two symbols, aligned and without
        // padding (see the assertion above), and nothing writes to them.
        unsafe { slice::from_raw_parts(start, len) }
    }

    /// The kernel thread that runs the tests (see the module docs). It ends
    /// QEMU, so it doesn't return.
    pub extern "C" fn run() -> i32 {
        let filter = option_env!("KIDNEYOS_KTEST_FILTER").unwrap_or("");
        let mut tests: Vec<&KTest> = registered()
            .iter()
            .filter(|test| test.name.contains(filter))
            .collect();
        tests.sort_unstable_by_key(|test| test.name);

        if tests.is_empty() {
            println!("ktest: failed: no test matches the filter {filter:?}");
            exit_qemu(QemuExitCode::Failure);
        }
        println!("ktest: running {} tests", tests.len());
        for test in &tests {
            println!("ktest: {} ...", test.name);
            (test.run)();
            println!("ktest: {} ok", test.name);
        }
        println!("ktest: passed ({} tests)", tests.len());
        exit_qemu(QemuExitCode::Success)
    }
}
