//! The clocks of `clock_gettime`.

use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts, pic, timer};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};
use kidneyos_shared::{
    println,
    serial::{inb, outb},
};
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

/// The registers of the real-time clock (RTC).
struct RtcRegisters {
    seconds: u8,
    minutes: u8,
    hours: u8,
    day: u8,
    month: u8,
    /// The year of the century.
    year: u8,
    /// Status register B, which has the format of the others.
    status_b: u8,
}

impl RtcRegisters {
    /// The time in seconds since 1970-01-01 00:00:00 UTC.
    fn unix_timestamp(&self) -> i64 {
        /// Status register B: the values are binary, not BCD.
        const BINARY: u8 = 1 << 2;
        /// Status register B: the hours are 0 to 23, not 1 to 12.
        const HOURS_24: u8 = 1 << 1;
        /// The hours register, in 12-hour format.
        const PM: u8 = 1 << 7;

        let decode = |value: u8| {
            if self.status_b & BINARY != 0 {
                value
            } else {
                (value >> 4) * 10 + (value & 0xF)
            }
        };
        let hours = if self.status_b & HOURS_24 != 0 {
            decode(self.hours)
        } else {
            let pm = if self.hours & PM != 0 { 12 } else { 0 };
            decode(self.hours & !PM) % 12 + pm
        };
        rtc_to_unix_timestamp(
            2000 + i32::from(decode(self.year)),
            decode(self.month),
            decode(self.day),
            hours,
            decode(self.minutes),
            decode(self.seconds),
        )
    }
}

/// Reads a register of the RTC.
///
/// Interrupts must be masked, so that no other thread selects a register in
/// between.
fn read_rtc(register: u8) -> u8 {
    // SAFETY: Selecting and reading an RTC register doesn't affect memory.
    unsafe {
        outb(0x70, register);
        inb(0x71)
    }
}

/// The date and time of the RTC.
pub fn get_rtc() -> Timespec {
    /// Bit 7 of status register A: the RTC is updating the time.
    const UPDATE_IN_PROGRESS: u8 = 1 << 7;

    let _interrupts = hold_interrupts(IntrLevel::IntrOff);
    while read_rtc(0x0A) & UPDATE_IN_PROGRESS != 0 {}
    let registers = RtcRegisters {
        seconds: read_rtc(0x00),
        minutes: read_rtc(0x02),
        hours: read_rtc(0x04),
        day: read_rtc(0x07),
        month: read_rtc(0x08),
        year: read_rtc(0x09),
        status_b: read_rtc(0x0B),
    };

    Timespec {
        tv_sec: registers.unix_timestamp(),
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

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-03 14:59:07 UTC, in BCD and 24-hour format.
    const TIME: RtcRegisters = RtcRegisters {
        seconds: 0x07,
        minutes: 0x59,
        hours: 0x14,
        day: 0x03,
        month: 0x12,
        year: 0x26,
        status_b: 0x02,
    };
    const TIMESTAMP: i64 = 1_796_309_947;

    #[test]
    fn rtc_in_bcd() {
        assert_eq!(TIME.unix_timestamp(), TIMESTAMP);
    }

    #[test]
    fn rtc_in_binary() {
        let time = RtcRegisters {
            seconds: 7,
            minutes: 59,
            hours: 14,
            day: 3,
            month: 12,
            year: 26,
            status_b: 0x06,
        };
        assert_eq!(time.unix_timestamp(), TIMESTAMP);
    }

    #[test]
    fn rtc_in_12_hour_format() {
        let midnight = TIMESTAMP - 14 * 3600;
        // 12 AM, 1 AM, 12 PM, 1 PM and 11 PM. Bit 7 is PM.
        for (hours, hour) in [(0x12, 0), (0x01, 1), (0x92, 12), (0x81, 13), (0x91, 23)] {
            let time = RtcRegisters {
                hours,
                status_b: 0x00,
                ..TIME
            };
            assert_eq!(time.unix_timestamp(), midnight + hour * 3600);
        }
    }
}
