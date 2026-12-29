//! The clocks of `clock_gettime`.

use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts, pic};
use core::arch::asm;
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;
use kidneyos_shared::{
    println,
    serial::{inb, outb},
};
use kidneyos_syscalls::Timespec;

/// The rate of the time stamp counter (TSC) in Hz.
static TSC_RATE: AtomicU64 = AtomicU64::new(0);
/// The TSC when the monotonic clock was 0.
static TSC_START: AtomicU64 = AtomicU64::new(0);
/// The Unix time in seconds when the monotonic clock was 0.
static START_TIME: AtomicU64 = AtomicU64::new(0);

/// Starts the clocks: measures the rate of the TSC, and reads the date from the
/// real-time clock (RTC).
///
/// Call it once at boot, after `pic::init_pit`, with interrupts masked.
pub fn init() {
    TSC_START.store(read_tsc(), Ordering::Relaxed);
    // The median, because the host of a virtual machine can pause it during a
    // measurement.
    let mut rates = [(); 5].map(|()| measure_tsc_rate());
    rates.sort_unstable();
    let rate = rates[rates.len() / 2];
    TSC_RATE.store(rate, Ordering::Relaxed);
    println!("TSC: {} MHz", rate / 1_000_000);

    match read_rtc_time() {
        Some(time) => START_TIME.store(
            time.saturating_sub(monotonic().as_secs()),
            Ordering::Relaxed,
        ),
        None => println!("No valid date in the RTC: the date is 1970-01-01"),
    }
}

/// Measures the rate of the TSC against the PIT, for about 5 ms.
fn measure_tsc_rate() -> u64 {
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
    // The PIT runs at 3579545 / 3 Hz.
    elapsed * 3_579_545 / (3 * cycles)
}

/// The time since boot (`CLOCK_MONOTONIC`).
pub fn monotonic() -> Duration {
    let ticks = read_tsc() - TSC_START.load(Ordering::Relaxed);
    let rate = TSC_RATE.load(Ordering::Relaxed);
    let nanoseconds = u128::from(ticks % rate) * 1_000_000_000 / u128::from(rate);
    Duration::from_secs(ticks / rate)
        + Duration::from_nanos(u64::try_from(nanoseconds).expect("less than a second"))
}

/// The time since 1970-01-01 00:00:00 UTC (`CLOCK_REALTIME`).
pub fn realtime() -> Duration {
    Duration::from_secs(START_TIME.load(Ordering::Relaxed)) + monotonic()
}

/// `time` as a system call returns it.
pub fn to_timespec(time: Duration) -> Timespec {
    Timespec {
        tv_sec: time.as_secs().cast_signed(),
        tv_nsec: time.subsec_nanos().into(),
    }
}

/// The duration in `time`, or `None` if it is negative or has too many
/// nanoseconds.
pub fn from_timespec(time: Timespec) -> Option<Duration> {
    let seconds = u64::try_from(time.tv_sec).ok()?;
    let nanoseconds = u32::try_from(time.tv_nsec).ok()?;
    (nanoseconds < 1_000_000_000).then(|| Duration::new(seconds, nanoseconds))
}

/// Converts a UTC date and time to seconds since 1970-01-01 00:00:00 UTC.
fn rtc_to_unix_timestamp(
    year: u64,
    month: u8,
    day: u8,
    hours: u8,
    minutes: u8,
    seconds: u8,
) -> u64 {
    const DAYS_IN_MONTH: [u64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

    let mut days: u64 = (1970..year)
        .map(|year| if is_leap_year(year) { 366 } else { 365 })
        .sum();
    days += DAYS_IN_MONTH
        .iter()
        .take(usize::from(month) - 1)
        .sum::<u64>();
    if month > 2 && is_leap_year(year) {
        days += 1;
    }
    days += u64::from(day) - 1;

    days * 24 * 3600 + u64::from(hours) * 3600 + u64::from(minutes) * 60 + u64::from(seconds)
}

fn is_leap_year(year: u64) -> bool {
    (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400)
}

/// The TSC, read after all earlier instructions.
fn read_tsc() -> u64 {
    let high: u64;
    let low: u64;
    // SAFETY: Only writes rax and rdx, whose upper halves become 0.
    unsafe {
        asm!(
            "lfence",
            "rdtsc",
            out("rax") low,
            out("rdx") high,
            options(nomem, nostack, preserves_flags),
        );
    }
    high << 32 | low
}

/// The registers of the RTC.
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
    /// The time in seconds since 1970-01-01 00:00:00 UTC, or `None` if the
    /// registers hold no valid time.
    fn unix_timestamp(&self) -> Option<u64> {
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
        let (month, day) = (decode(self.month), decode(self.day));
        let (minutes, seconds) = (decode(self.minutes), decode(self.seconds));
        let valid = (1..=12).contains(&month)
            && (1..=31).contains(&day)
            && hours < 24
            && minutes < 60
            && seconds < 60;
        valid.then(|| {
            let year = 2000 + u64::from(decode(self.year));
            rtc_to_unix_timestamp(year, month, day, hours, minutes, seconds)
        })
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

/// The time of the RTC in seconds since 1970-01-01 00:00:00 UTC, or `None` if
/// there is no RTC with a valid time.
fn read_rtc_time() -> Option<u64> {
    /// Bit 7 of status register A: the RTC is updating the time.
    const UPDATE_IN_PROGRESS: u8 = 1 << 7;
    /// An update takes about 2 ms.
    const UPDATE_TIMEOUT: Duration = Duration::from_millis(20);

    let _interrupts = hold_interrupts(IntrLevel::IntrOff);
    let start = monotonic();
    while read_rtc(0x0A) & UPDATE_IN_PROGRESS != 0 {
        if monotonic() - start > UPDATE_TIMEOUT {
            return None;
        }
    }
    RtcRegisters {
        seconds: read_rtc(0x00),
        minutes: read_rtc(0x02),
        hours: read_rtc(0x04),
        day: read_rtc(0x07),
        month: read_rtc(0x08),
        year: read_rtc(0x09),
        status_b: read_rtc(0x0B),
    }
    .unix_timestamp()
}

#[cfg(target_os = "none")]
mod ktests {
    use super::monotonic;
    use crate::interrupts::timer;
    use core::time::Duration;

    /// Waits for tick `tick`, and returns the `CLOCK_MONOTONIC` time.
    fn time_at_tick(tick: u64) -> Duration {
        while timer::ticks() < tick {
            core::hint::spin_loop();
        }
        monotonic()
    }

    kernel_test! {
        /// The monotonic clock runs at the speed of the timer.
        fn monotonic_clock_matches_the_timer() {
            const TICKS: u32 = 10;
            let expected = timer::TIMER_INTERRUPT_INTERVAL * TICKS;
            // An emulator on a busy computer loses timer interrupts, so some
            // measurements can be wrong.
            let elapsed = [(); 20].map(|()| {
                let first = timer::ticks() + 1;
                let start = time_at_tick(first);
                time_at_tick(first + u64::from(TICKS)) - start
            });
            assert!(
                elapsed.iter().any(|&time| expected / 2 < time && time < expected * 2),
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
    const TIMESTAMP: u64 = 1_796_309_947;

    #[test]
    fn rtc_in_bcd() {
        assert_eq!(TIME.unix_timestamp(), Some(TIMESTAMP));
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
        assert_eq!(time.unix_timestamp(), Some(TIMESTAMP));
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
            assert_eq!(time.unix_timestamp(), Some(midnight + hour * 3600));
        }
    }

    #[test]
    fn a_missing_rtc_has_no_time() {
        for value in [0x00, 0xFF] {
            let time = RtcRegisters {
                seconds: value,
                minutes: value,
                hours: value,
                day: value,
                month: value,
                year: value,
                status_b: value,
            };
            assert_eq!(time.unix_timestamp(), None);
        }
    }

    #[test]
    fn timespecs() {
        let time = Duration::new(3, 999_999_999);
        assert_eq!(from_timespec(to_timespec(time)), Some(time));
        for (tv_sec, tv_nsec) in [(-1, 0), (0, -1), (0, 1_000_000_000), (0, i64::MAX)] {
            assert_eq!(from_timespec(Timespec { tv_sec, tv_nsec }), None);
        }
    }
}
