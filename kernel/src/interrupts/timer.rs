//! The timer tick count, and sleeping until a tick.

use super::mutex_irq::SpinLockIrq;
use crate::threading::current_tid;
use crate::threading::process::Tid;
use crate::threading::thread_sleep::{thread_sleep, thread_wakeup};
use alloc::collections::BTreeSet;
use core::sync::atomic::{AtomicU64, Ordering};
use core::time::Duration;

/// The time between timer interrupts. The PIT's clock runs at 3579545 / 3 Hz,
/// and it interrupts every `pic::PIT_RELOAD` cycles (see
/// <https://wiki.osdev.org/Programmable_Interval_Timer>).
pub const TIMER_INTERRUPT_INTERVAL: Duration =
    Duration::from_micros((10u64).pow(6) * super::pic::PIT_RELOAD as u64 * 3 / 3579545);

/// The number of timer interrupts since boot.
static TICKS: AtomicU64 = AtomicU64::new(0);

/// The threads that sleep until a tick.
static SLEEPERS: SpinLockIrq<SleepQueue> = SpinLockIrq::new(SleepQueue::new());

/// Counts a timer interrupt, and wakes the threads whose deadline has come.
/// Only the timer interrupt handler calls it.
pub fn step_sys_clock() {
    let now = TICKS.fetch_add(1, Ordering::Relaxed) + 1;
    loop {
        // `while let` would hold the lock while it wakes the thread.
        let expired = SLEEPERS.lock().pop_expired(now);
        let Some(tid) = expired else { break };
        thread_wakeup(tid);
    }
}

/// The number of timer interrupts since boot.
pub fn ticks() -> u64 {
    TICKS.load(Ordering::Relaxed)
}

/// Blocks the running thread until the tick count reaches `deadline`.
///
/// Call it in thread context with interrupts enabled.
pub fn sleep_until(deadline: u64) {
    debug_assert_eq!(
        super::intr_get_level(),
        super::IntrLevel::IntrOn,
        "sleeping with interrupts masked (or in an interrupt handler)"
    );
    crate::sync::held_spinlocks::debug_assert_none_held();
    if ticks() >= deadline {
        return;
    }
    let me = current_tid();
    loop {
        {
            // Interrupts are masked, so no tick comes between the check and
            // the insertion.
            let mut sleepers = SLEEPERS.lock();
            if ticks() >= deadline {
                // Still queued if this thread woke for another reason.
                sleepers.remove(deadline, me);
                return;
            }
            sleepers.insert(deadline, me);
        }
        // Returns at once if the wakeup has already come.
        thread_sleep();
    }
}

/// A pending timer wakeup of thread `tid` at tick `deadline`. Dropping it
/// cancels the wakeup.
///
/// Timed waits arm it before they sleep on something else (see
/// `WaitQueue::wait_until_timeout`). Arm and drop it with no other lock held.
#[must_use = "dropping the guard cancels the wakeup"]
pub(crate) struct TimedWakeup {
    deadline: u64,
    tid: Tid,
}

impl TimedWakeup {
    /// Arms the wakeup of thread `tid` at tick `deadline`.
    pub(crate) fn arm(deadline: u64, tid: Tid) -> Self {
        SLEEPERS.lock().insert(deadline, tid);
        Self { deadline, tid }
    }
}

impl Drop for TimedWakeup {
    fn drop(&mut self) {
        SLEEPERS.lock().remove(self.deadline, self.tid);
    }
}

/// Whether thread `tid` is in the sleep queue.
#[cfg(target_os = "none")]
pub(crate) fn is_sleeping(tid: Tid) -> bool {
    SLEEPERS.lock().contains_thread(tid)
}

/// The tick count at which `duration` from now is over. It counts one extra
/// tick, since the current one is partly over.
pub(crate) fn deadline_after(duration: Duration) -> u64 {
    ticks().saturating_add(ticks_for(duration).saturating_add(1))
}

/// Blocks the running thread for at least `duration`.
///
/// It sleeps in whole ticks (see [`deadline_after`]).
pub fn sleep(duration: Duration) {
    if !duration.is_zero() {
        sleep_until(deadline_after(duration));
    }
}

/// The number of ticks that `duration` covers, rounded up.
fn ticks_for(duration: Duration) -> u64 {
    let ticks = duration
        .as_nanos()
        .div_ceil(TIMER_INTERRUPT_INTERVAL.as_nanos());
    u64::try_from(ticks).unwrap_or(u64::MAX)
}

/// Sleeping threads, in deadline order. It doesn't block or wake threads, so
/// host tests can use it.
#[derive(Debug, Default)]
pub struct SleepQueue {
    /// (deadline, thread), so that the earliest deadline comes first.
    sleepers: BTreeSet<(u64, Tid)>,
}

impl SleepQueue {
    pub const fn new() -> Self {
        Self {
            sleepers: BTreeSet::new(),
        }
    }

    /// Adds `tid`, to be woken at `deadline` (once, even if added twice).
    pub fn insert(&mut self, deadline: u64, tid: Tid) {
        self.sleepers.insert((deadline, tid));
    }

    /// Removes `tid` sleeping until `deadline`, if it is there.
    pub fn remove(&mut self, deadline: u64, tid: Tid) {
        self.sleepers.remove(&(deadline, tid));
    }

    /// Whether `tid` is waiting for any deadline.
    pub fn contains_thread(&self, tid: Tid) -> bool {
        self.sleepers.iter().any(|&(_, sleeper)| sleeper == tid)
    }

    /// Takes the thread with the earliest deadline, if that is `now` or
    /// earlier.
    pub fn pop_expired(&mut self, now: u64) -> Option<Tid> {
        let &(deadline, _) = self.sleepers.first()?;
        if deadline > now {
            return None;
        }
        self.sleepers.pop_first().map(|(_, tid)| tid)
    }
}

/// `KIDNEYOS_TEST=sleep`: two kernel threads sleep for different times, and
/// must wake in deadline order. The long sleeper starts first.
#[cfg(not(test))]
pub mod sleep_test {
    use super::{sleep, ticks, ticks_for};
    use crate::interrupts::{intr_disable, intr_enable};
    use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use core::time::Duration;
    use kidneyos_shared::println;

    /// How many of the threads have woken.
    static WOKEN: AtomicUsize = AtomicUsize::new(0);
    static FAILED: AtomicBool = AtomicBool::new(false);

    /// Sleeps for 1 s; it must wake second.
    pub extern "C" fn long() -> i32 {
        run("long", Duration::from_millis(1000), 1)
    }

    /// Sleeps for 250 ms; it must wake first.
    pub extern "C" fn short() -> i32 {
        run("short", Duration::from_millis(250), 0)
    }

    fn run(name: &str, duration: Duration, expected_place: usize) -> i32 {
        let start = ticks();
        sleep(duration);
        let slept = ticks() - start;
        let place = WOKEN.fetch_add(1, Ordering::Relaxed);

        let ok = place == expected_place && slept >= ticks_for(duration);
        if !ok {
            FAILED.store(true, Ordering::Relaxed);
        }

        // Keep the lines below together.
        intr_disable();
        println!(
            "KIDNEYOS_TEST=sleep: the {name} sleeper woke after {slept} ticks, in place {place}"
        );
        if !ok {
            println!("KIDNEYOS_TEST=sleep: failed: the {name} sleeper woke wrongly");
        } else if place == 1 && !FAILED.load(Ordering::Relaxed) {
            println!("KIDNEYOS_TEST=sleep: passed");
        }
        intr_enable();
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    /// The threads that wake at `now`, in order.
    fn expire(queue: &mut SleepQueue, now: u64) -> Vec<Tid> {
        core::iter::from_fn(|| queue.pop_expired(now)).collect()
    }

    #[test]
    fn contains_thread_finds_a_sleeper_at_any_deadline() {
        let mut queue = SleepQueue::new();
        queue.insert(30, 1);
        queue.insert(10, 2);
        assert!(queue.contains_thread(1));
        assert!(queue.contains_thread(2));
        queue.remove(30, 1);
        assert!(!queue.contains_thread(1));
        assert!(!queue.contains_thread(3));
    }

    #[test]
    fn sleepers_wake_in_deadline_order() {
        let mut queue = SleepQueue::new();
        queue.insert(30, 1);
        queue.insert(10, 2);
        queue.insert(20, 3);
        assert_eq!(expire(&mut queue, 100), [2, 3, 1]);
    }

    #[test]
    fn sleepers_wake_only_once_their_deadline_has_come() {
        let mut queue = SleepQueue::new();
        queue.insert(5, 1);
        queue.insert(7, 2);
        assert_eq!(expire(&mut queue, 4), []);
        assert_eq!(expire(&mut queue, 5), [1]);
        assert_eq!(expire(&mut queue, 6), []);
        assert_eq!(expire(&mut queue, 8), [2]);
        assert_eq!(expire(&mut queue, 1000), []);
    }

    #[test]
    fn a_thread_inserted_twice_wakes_once() {
        let mut queue = SleepQueue::new();
        queue.insert(5, 1);
        queue.insert(5, 1);
        assert_eq!(expire(&mut queue, 5), [1]);
    }

    #[test]
    fn a_removed_sleeper_doesnt_wake() {
        let mut queue = SleepQueue::new();
        queue.insert(5, 1);
        queue.insert(5, 2);
        queue.remove(5, 1);
        queue.remove(9, 2); // Not there with that deadline.
        assert_eq!(expire(&mut queue, 5), [2]);
    }

    #[test]
    fn durations_round_up_to_whole_ticks() {
        assert_eq!(ticks_for(Duration::ZERO), 0);
        assert_eq!(ticks_for(Duration::from_nanos(1)), 1);
        assert_eq!(ticks_for(TIMER_INTERRUPT_INTERVAL), 1);
        assert_eq!(ticks_for(TIMER_INTERRUPT_INTERVAL * 3), 3);
        assert_eq!(
            ticks_for(TIMER_INTERRUPT_INTERVAL * 3 + Duration::from_nanos(1)),
            4
        );
    }
}
