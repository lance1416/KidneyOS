//! The checks that every scheduling policy must pass.

use super::Scheduler;
use crate::threading::process::Tid;
use crate::threading::thread_control_block::{ThreadControlBlock, ThreadStatus};
use alloc::{boxed::Box, vec::Vec};

/// A policy with the ready threads `tids`.
fn with_threads<P: Scheduler>(tids: &[Tid]) -> P {
    let mut policy = P::new();
    for &tid in tids {
        policy.push(Box::new(ThreadControlBlock::new_for_test(
            tid,
            ThreadStatus::Ready,
        )));
    }
    policy
}

/// Pops every thread, and returns the tids in ascending order.
fn drain(policy: &mut impl Scheduler) -> Vec<Tid> {
    let mut tids: Vec<Tid> = core::iter::from_fn(|| policy.pop())
        .map(|thread| thread.tid())
        .collect();
    tids.sort_unstable();
    tids
}

/// Checks that `P` keeps each thread until `pop` or `remove` returns it, and
/// that threads that are equal all get the CPU.
pub fn policy_test<P: Scheduler>() {
    let mut policy = with_threads::<P>(&[]);
    assert!(policy.pop().is_none(), "a new policy has no threads");
    assert!(policy.remove(1).is_none());
    assert!(policy.get_mut(1).is_none());

    let mut policy = with_threads::<P>(&[5, 3, 9, 1]);
    assert_eq!(
        drain(&mut policy),
        [1, 3, 5, 9],
        "pop returns each thread once"
    );
    assert!(policy.get_mut(3).is_none(), "a popped thread is gone");

    let mut policy = with_threads::<P>(&[5, 3, 9, 1]);
    let found = policy.get_mut(9).map(|thread| thread.tid());
    assert_eq!(found, Some(9));
    let removed = policy.remove(9).map(|thread| thread.tid());
    assert_eq!(removed, Some(9), "get_mut leaves the thread in place");
    assert!(policy.remove(9).is_none(), "a removed thread is gone");
    assert!(policy.remove(7).is_none(), "there is no thread 7");
    assert_eq!(drain(&mut policy), [1, 3, 5], "the other threads stay");

    // Each thread uses its time slice, and is ready again.
    let mut policy = with_threads::<P>(&[1, 2, 3, 4]);
    let mut runs = [0; 4];
    for _ in 0..400 {
        let thread = policy.pop().expect("four threads are ready");
        runs[usize::from(thread.tid()) - 1] += 1;
        policy.push(thread);
    }
    assert!(
        runs.iter().all(|&count| count >= 50),
        "equal threads ran {runs:?} times"
    );
}
