//! The threads that aren't running, and how a wakeup moves them. There is no
//! hardware access here, so host tests can use it.

use super::scheduler::Scheduler;
use crate::threading::process::Tid;
use crate::threading::thread_control_block::{ThreadControlBlock, ThreadStatus};
use alloc::{boxed::Box, collections::BTreeMap};

/// The threads that aren't running: the ready ones in the policy `P`, and the
/// blocked ones in a set.
///
/// It is the kernel's [`Scheduler`]. Its `push` looks at the thread's status,
/// `pop` returns only ready threads, and `remove` and `get_mut` look in both
/// places.
pub struct ThreadQueues<P> {
    ready: P,
    blocked: BTreeMap<Tid, Box<ThreadControlBlock>>,
}

impl<P: Scheduler> Scheduler for ThreadQueues<P> {
    fn new() -> Self {
        Self {
            ready: P::new(),
            blocked: BTreeMap::new(),
        }
    }

    fn push(&mut self, thread: Box<ThreadControlBlock>) {
        match thread.status() {
            ThreadStatus::Ready => self.ready.push(thread),
            ThreadStatus::Blocked => {
                debug_assert!(!thread.wake_pending, "a blocked thread has a wakeup");
                let previous = self.blocked.insert(thread.tid(), thread);
                assert!(previous.is_none(), "two blocked threads with one tid");
            }
            status => panic!("a {status:?} thread can't wait to run"),
        }
    }

    fn pop(&mut self) -> Option<Box<ThreadControlBlock>> {
        self.ready.pop()
    }

    fn should_switch(&mut self, running: &ThreadControlBlock) -> bool {
        self.ready.should_switch(running)
    }

    fn remove(&mut self, tid: Tid) -> Option<Box<ThreadControlBlock>> {
        self.blocked.remove(&tid).or_else(|| self.ready.remove(tid))
    }

    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock> {
        match self.blocked.get_mut(&tid) {
            Some(thread) => Some(thread),
            None => self.ready.get_mut(tid),
        }
    }
}

/// Wakes the thread `tid`. A blocked thread becomes ready. A running or ready
/// thread gets a pending wakeup, so that its next sleep returns at once. Returns
/// whether the thread exists.
pub fn wake(
    running: Option<&mut ThreadControlBlock>,
    queues: &mut dyn Scheduler,
    tid: Tid,
) -> bool {
    if let Some(running) = running
        && running.tid() == tid
    {
        running.wake_pending = true;
        return true;
    }

    let Some(thread) = queues.get_mut(tid) else {
        return false;
    };
    if thread.status() == ThreadStatus::Blocked {
        let mut thread = queues.remove(tid).expect("it was just found");
        thread.unblock();
        queues.push(thread);
    } else {
        thread.wake_pending = true;
    }
    true
}

/// Clears the pending wakeup of the running thread, and returns whether there
/// was one. If so, the thread must not block.
pub fn take_pending_wakeup(thread: &mut ThreadControlBlock) -> bool {
    core::mem::take(&mut thread.wake_pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threading::scheduling::fifo_scheduler::FIFOScheduler;
    use alloc::vec::Vec;

    fn thread(tid: Tid, status: ThreadStatus) -> Box<ThreadControlBlock> {
        Box::new(ThreadControlBlock::new_for_test(tid, status))
    }

    fn queues(threads: &[(Tid, ThreadStatus)]) -> ThreadQueues<FIFOScheduler> {
        let mut queues = ThreadQueues::<FIFOScheduler>::new();
        for &(tid, status) in threads {
            queues.push(thread(tid, status));
        }
        queues
    }

    /// Pops every thread that can run, in order.
    fn drain(queues: &mut ThreadQueues<FIFOScheduler>) -> Vec<Tid> {
        core::iter::from_fn(|| queues.pop())
            .map(|tcb| tcb.tid())
            .collect()
    }

    use ThreadStatus::{Blocked, Ready, Running};

    #[test]
    fn ready_threads_run_in_fifo_order() {
        let mut queues = queues(&[(3, Ready), (1, Ready), (2, Ready)]);
        assert_eq!(drain(&mut queues), [3, 1, 2]);
    }

    #[test]
    fn blocked_threads_are_not_popped() {
        let mut queues = queues(&[(1, Ready), (2, Blocked), (3, Ready), (4, Blocked)]);
        assert_eq!(drain(&mut queues), [1, 3]);
        assert!(queues.get_mut(2).is_some());
        assert!(queues.get_mut(4).is_some());
    }

    #[test]
    fn a_woken_thread_is_queued_behind_the_ready_ones() {
        let mut queues = queues(&[(1, Blocked), (2, Ready)]);
        assert!(wake(None, &mut queues, 1));
        let woken = queues.get_mut(1).expect("still there");
        assert_eq!(woken.status(), Ready);
        assert!(!woken.wake_pending);
        assert_eq!(drain(&mut queues), [2, 1]);
    }

    #[test]
    fn waking_a_ready_thread_leaves_a_pending_wakeup() {
        let mut queues = queues(&[(1, Blocked)]);
        assert!(wake(None, &mut queues, 1));
        // The next sleep uses a second wakeup.
        assert!(wake(None, &mut queues, 1));
        let mut thread = queues.pop().expect("it is ready");
        assert_eq!(thread.status(), Ready);
        assert!(take_pending_wakeup(&mut thread));
        assert!(!take_pending_wakeup(&mut thread));
    }

    #[test]
    fn a_wakeup_before_sleeping_is_not_lost() {
        // The wakeup comes after the thread joins a wait queue, but before it
        // sleeps.
        let mut running = ThreadControlBlock::new_for_test(7, Running);
        let mut queues = queues(&[]);
        assert!(wake(Some(&mut running), &mut queues, 7));
        assert!(take_pending_wakeup(&mut running));
        // The next sleep blocks.
        assert!(!take_pending_wakeup(&mut running));
    }

    #[test]
    fn waking_a_thread_that_doesnt_exist_does_nothing() {
        let mut running = ThreadControlBlock::new_for_test(1, Running);
        let mut queues = queues(&[(2, Ready)]);
        assert!(!wake(Some(&mut running), &mut queues, 3));
        assert!(!running.wake_pending);
        assert_eq!(drain(&mut queues), [2]);
    }

    /// Never takes the CPU from a running thread.
    struct Cooperative;

    impl Scheduler for Cooperative {
        fn new() -> Self {
            Self
        }
        fn push(&mut self, _: Box<ThreadControlBlock>) {}
        fn pop(&mut self) -> Option<Box<ThreadControlBlock>> {
            None
        }
        fn should_switch(&mut self, _: &ThreadControlBlock) -> bool {
            false
        }
        fn remove(&mut self, _: Tid) -> Option<Box<ThreadControlBlock>> {
            None
        }
        fn get_mut(&mut self, _: Tid) -> Option<&mut ThreadControlBlock> {
            None
        }
    }

    #[test]
    fn the_policy_decides_whether_to_switch() {
        let running = ThreadControlBlock::new_for_test(1, Running);
        assert!(queues(&[(2, Ready)]).should_switch(&running));
        assert!(!ThreadQueues::<Cooperative>::new().should_switch(&running));
    }

    #[test]
    fn remove_finds_ready_and_blocked_threads() {
        let mut queues = queues(&[(1, Ready), (2, Blocked), (3, Ready)]);
        assert_eq!(queues.remove(2).map(|tcb| tcb.tid()), Some(2));
        assert_eq!(queues.remove(1).map(|tcb| tcb.tid()), Some(1));
        assert!(queues.remove(2).is_none());
        assert_eq!(drain(&mut queues), [3]);
    }
}
