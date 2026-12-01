//! [`ThreadQueues`]: where the threads that aren't running wait, and how a
//! wakeup moves them. This is plain data (no hardware access), so that it can
//! be tested on the host.

use super::scheduler::Scheduler;
use crate::threading::process::Tid;
use crate::threading::thread_control_block::{ThreadControlBlock, ThreadStatus};
use alloc::{boxed::Box, collections::BTreeMap};

/// The threads that aren't running: the ready ones in the scheduling policy
/// `P`, and the blocked ones in a set of their own, so that the policy never
/// has to skip them.
///
/// It is a [`Scheduler`] itself (the one the kernel keeps): [`push`] puts a
/// blocked thread in the blocked set and a ready one in the policy, and
/// [`remove`] and [`get_mut`] look in both. [`wake`] moves a thread from the
/// blocked set back to the policy.
///
/// [`push`]: Scheduler::push
/// [`remove`]: Scheduler::remove
/// [`get_mut`]: Scheduler::get_mut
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
        match thread.status {
            ThreadStatus::Ready => self.ready.push(thread),
            ThreadStatus::Blocked => {
                debug_assert!(!thread.wake_pending, "a blocked thread has a wakeup");
                let previous = self.blocked.insert(thread.tid, thread);
                assert!(previous.is_none(), "two blocked threads with one tid");
            }
            status => panic!("a {status:?} thread can't wait to run"),
        }
    }

    fn pop(&mut self) -> Option<Box<ThreadControlBlock>> {
        self.ready.pop()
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

/// Wakes the thread `tid`, given the running thread and the waiting ones: a
/// blocked thread becomes ready (at the back of the ready queue); a running
/// or ready one gets a pending wakeup, so that its next sleep returns at once.
/// Returns whether the thread exists.
pub fn wake(
    running: Option<&mut ThreadControlBlock>,
    queues: &mut dyn Scheduler,
    tid: Tid,
) -> bool {
    if let Some(running) = running
        && running.tid == tid
    {
        running.wake_pending = true;
        return true;
    }

    let Some(thread) = queues.get_mut(tid) else {
        return false;
    };
    if thread.status == ThreadStatus::Blocked {
        let mut thread = queues.remove(tid).expect("it was just found");
        thread.status = ThreadStatus::Ready;
        queues.push(thread);
    } else {
        thread.wake_pending = true;
    }
    true
}

/// Whether the running thread `thread` has a pending wakeup, which it uses up:
/// if so, it must not block.
pub fn take_pending_wakeup(thread: &mut ThreadControlBlock) -> bool {
    core::mem::take(&mut thread.wake_pending)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threading::scheduling::FIFOScheduler;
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
            .map(|tcb| tcb.tid)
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
        assert_eq!(woken.status, Ready);
        assert!(!woken.wake_pending);
        assert_eq!(drain(&mut queues), [2, 1]);
    }

    #[test]
    fn waking_a_ready_thread_leaves_a_pending_wakeup() {
        let mut queues = queues(&[(1, Blocked)]);
        assert!(wake(None, &mut queues, 1));
        // A second wakeup before it runs again is kept for its next sleep.
        assert!(wake(None, &mut queues, 1));
        let mut thread = queues.pop().expect("it is ready");
        assert_eq!(thread.status, Ready);
        assert!(take_pending_wakeup(&mut thread));
        assert!(!take_pending_wakeup(&mut thread));
    }

    #[test]
    fn a_wakeup_before_sleeping_is_not_lost() {
        // The running thread joins a wait queue, and is woken before it gets
        // to sleep: its sleep must return at once rather than block.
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

    #[test]
    fn remove_finds_ready_and_blocked_threads() {
        let mut queues = queues(&[(1, Ready), (2, Blocked), (3, Ready)]);
        assert_eq!(queues.remove(2).map(|tcb| tcb.tid), Some(2));
        assert_eq!(queues.remove(1).map(|tcb| tcb.tid), Some(1));
        assert!(queues.remove(2).is_none());
        assert_eq!(drain(&mut queues), [3]);
    }
}
