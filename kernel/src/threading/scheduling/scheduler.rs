use super::super::ThreadControlBlock;
use crate::threading::process::Tid;
use alloc::boxed::Box;

/// A scheduling policy: the order in which ready threads get the CPU. The
/// scheduler assignment replaces it.
///
/// A policy holds only ready threads. [`ThreadQueues`](super::ThreadQueues) holds
/// the blocked ones, and adds them with [`push`](Self::push) when they wake.
pub trait Scheduler {
    fn new() -> Self
    where
        Self: Sized;

    /// Adds a ready thread.
    fn push(&mut self, thread: Box<ThreadControlBlock>);
    /// Removes the thread to run next, if there is one.
    fn pop(&mut self) -> Option<Box<ThreadControlBlock>>;
    /// Whether `running` must give the CPU to the thread that [`pop`](Self::pop)
    /// returns. The kernel asks when `running` has used its time slice or
    /// yields, but not when it blocks or ends.
    fn should_switch(&mut self, _running: &ThreadControlBlock) -> bool {
        true
    }
    /// Removes the thread `tid`, if it is here.
    fn remove(&mut self, tid: Tid) -> Option<Box<ThreadControlBlock>>;
    /// The thread `tid`, if it is here.
    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock>;
}
