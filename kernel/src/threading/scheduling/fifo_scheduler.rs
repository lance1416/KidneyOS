#![cfg_attr(
    not(test),
    allow(dead_code, reason = "the kernel can use another policy")
)]

use super::super::ThreadControlBlock;
use super::scheduler::Scheduler;
use crate::threading::process::Tid;
use alloc::{boxed::Box, collections::VecDeque};

/// Runs threads in the order in which they became ready.
pub struct FIFOScheduler {
    ready_queue: VecDeque<Box<ThreadControlBlock>>,
}

impl Scheduler for FIFOScheduler {
    fn new() -> FIFOScheduler {
        FIFOScheduler {
            ready_queue: VecDeque::new(),
        }
    }

    fn push(&mut self, thread: Box<ThreadControlBlock>) {
        self.ready_queue.push_back(thread);
    }

    fn pop(&mut self) -> Option<Box<ThreadControlBlock>> {
        self.ready_queue.pop_front()
    }

    fn remove(&mut self, tid: Tid) -> Option<Box<ThreadControlBlock>> {
        let pos = self.ready_queue.iter().position(|tcb| tcb.tid() == tid);
        self.ready_queue.remove(pos?)
    }

    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock> {
        self.ready_queue
            .iter_mut()
            .find(|tcb| tcb.tid() == tid)
            .map(|tcb| &mut **tcb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::threading::scheduling::policy_test::policy_test;

    #[test]
    fn fifo_passes_the_policy_test() {
        policy_test::<FIFOScheduler>();
    }
}
