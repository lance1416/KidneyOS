use super::super::ThreadControlBlock;
use super::scheduler::Scheduler;
use crate::threading::process::Tid;
use alloc::{boxed::Box, collections::VecDeque};

/// Runs threads in the order they became ready (first in, first out).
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
        let pos = self.ready_queue.iter().position(|tcb| tcb.tid == tid);
        self.ready_queue.remove(pos?)
    }

    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock> {
        self.ready_queue
            .iter_mut()
            .find(|tcb| tcb.tid == tid)
            .map(|tcb| &mut **tcb)
    }
}
