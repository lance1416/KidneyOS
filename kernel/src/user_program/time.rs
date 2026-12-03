//! The clocks of `clock_gettime`.

use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts, pic, timer};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};
use kidneyos_shared::println;
use kidneyos_syscalls::Timespec;

/// The rate of the time stamp counter (TSC) in Hz. [`measure_tsc_rate`] sets it.
static TSC_RATE: AtomicU64 = AtomicU64::new(0);

/// Measures the rate of the TSC against the PIT, which takes about 30 ms.
///
/// Call it once at boot, after `pic::init_pit`, with interrupts masked.
pub fn measure_tsc_rate() {
    let period = u64::from(pic::PIT_RELOAD);
    let start_count = u64::from(pic::pit_count());
    let start = read_tsc();
    // Stop in the same period, or the count doesn't show the time.
    let (cycles, elapsed) = loop {
        // The PIT counts down.
        let cycles = (start_count + period - u64::from(pic::pit_count())) % period;
        let elapsed = read_tsc() - start;
        if cycles > period / 2 {
            break (cycles, elapsed);
        }
    };
    let interval = timer::TIMER_INTERRUPT_INTERVAL.as_micros();
    let rate = u128::from(elapsed * period / cycles) * 1_000_000 / interval;
    let rate = u64::try_from(rate).expect("the TSC rate fits in 64 bits");
    println!("TSC: {} MHz", rate / 1_000_000);
    TSC_RATE.store(rate, Ordering::Relaxed);
}

/// Converts a UTC date and time to seconds since 1970-01-01 00:00:00 UTC.
fn rtc_to_unix_timestamp(
    year: i32,
    month: u8,
    day: u8,
    hours: u8,
    minutes: u8,
    seconds: u8,
) -> i64 {
    const DAYS_IN_MONTH: [i32; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    let mut days = 0;
    for y in 1970..year {
        days += if is_leap_year(y) { 366 } else { 365 };
    }

    days += DAYS_IN_MONTH.iter().take((month - 1) as usize).sum::<i32>();

    if month > 2 && is_leap_year(year) {
        days += 1;
    }

    days += i32::from(day) - 1;

    i64::from(days) * 24 * 3600
        + i64::from(hours) * 3600
        + i64::from(minutes) * 60
        + i64::from(seconds)
}

fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn read_tsc() -> u64 {
    let mut tsc_high: u32;
    let mut tsc_low: u32;

    // SAFETY: rdtsc only writes eax and edx.
    unsafe {
        asm!(
            "rdtsc",
            lateout("eax") tsc_low,
            lateout("edx") tsc_high,
            options(nomem, nostack),
        );
    }

    (u64::from(tsc_high) << 32) | u64::from(tsc_low)
}

/// The time since boot, from the TSC.
pub fn get_tsc() -> Timespec {
    let tsc = read_tsc();
    let rate = TSC_RATE.load(Ordering::Relaxed);
    let nanoseconds = u128::from(tsc % rate) * 1_000_000_000 / u128::from(rate);
    Timespec {
        tv_sec: (tsc / rate).cast_signed(),
        tv_nsec: i64::try_from(nanoseconds).expect("less than a second"),
    }
}

/// The date and time of the real-time clock (RTC).
pub fn get_rtc() -> Timespec {
    let mut seconds: u8;
    let mut minutes: u8;
    let mut hours: u8;
    let mut day: u8;
    let mut month: u8;
    let mut year: u8;

    // A read selects a register on port 0x70 and then reads port 0x71. With
    // interrupts disabled, no other thread selects a register in between.
    let _interrupts = hold_interrupts(IntrLevel::IntrOff);

    // SAFETY: The blocks use only the CMOS ports (see above), al and the flags.
    unsafe {
        // Wait until the RTC isn't updating.
        asm!(
            "2:",
            "mov al, 0x0A",  // Load RTC register A
            "out 0x70, al",  // Output to address 0x70
            "in al, 0x71",   // Read from RTC register A
            "test al, 0x80", // Check if update is in progress (bit 7)
            "jne 2b",        // Loop if update is in progress
            out("al") _,
        );

        // seconds
        asm!(
            "mov al, 0x00",
            "out 0x70, al",
            "in al, 0x71",
            out("al") seconds
        );

        // minutes
        asm!(
            "mov al, 0x02",
            "out 0x70, al",
            "in al, 0x71",
            out("al") minutes
        );

        // hours
        asm!(
            "mov al, 0x04",
            "out 0x70, al",
            "in al, 0x71",
            out("al") hours
        );

        // day of month
        asm!(
            "mov al, 0x07",
            "out 0x70, al",
            "in al, 0x71",
            out("al") day
        );

        // month
        asm!(
            "mov al, 0x08",
            "out 0x70, al",
            "in al, 0x71",
            out("al") month
        );

        // year
        asm!(
            "mov al, 0x09",
            "out 0x70, al",
            "in al, 0x71",
            out("al") year
        );
    }

    let full_year = 2000 + i32::from(year);

    let unix_time = rtc_to_unix_timestamp(full_year, month, day, hours, minutes, seconds);

    Timespec {
        tv_sec: unix_time,
        tv_nsec: 0,
    }
}

#[cfg(target_os = "none")]
mod ktests {
    use super::get_tsc;
    use crate::interrupts::timer;
    use core::time::Duration;

    /// Waits for tick `tick`, and returns the `CLOCK_MONOTONIC` time.
    fn time_at_tick(tick: u64) -> Duration {
        while timer::ticks() < tick {
            core::hint::spin_loop();
        }
        let now = get_tsc();
        Duration::from_secs(now.tv_sec.cast_unsigned())
            + Duration::from_nanos(now.tv_nsec.cast_unsigned())
    }

    kernel_test! {
        /// The monotonic clock runs at the speed of the timer.
        fn monotonic_clock_matches_the_timer() {
            const TICKS: u32 = 10;
            let first = timer::ticks() + 1;
            let start = time_at_tick(first);
            let elapsed = time_at_tick(first + u64::from(TICKS)) - start;
            let expected = timer::TIMER_INTERRUPT_INTERVAL * TICKS;
            // An emulator can delay timer interrupts.
            assert!(
                expected / 2 < elapsed && elapsed < expected * 2,
                "{TICKS} ticks took {elapsed:?} instead of {expected:?}"
            );
        }
    }
}
