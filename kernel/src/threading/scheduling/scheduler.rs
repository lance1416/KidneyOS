use super::super::ThreadControlBlock;
use crate::threading::process::Tid;
use alloc::boxed::Box;

/// A scheduling policy: the order in which the threads that can run get the
/// CPU. This is the seam of the scheduler assignment.
///
/// A policy only ever holds ready threads (status `Ready`): the kernel keeps
/// blocked threads in a set of their own (see [`ThreadQueues`]), and moves
/// them back with [`push`](Self::push) when they are woken.
///
/// [`ThreadQueues`]: super::ThreadQueues
pub trait Scheduler {
    fn new() -> Self
    where
        Self: Sized;

    /// Adds a thread that can run.
    fn push(&mut self, thread: Box<ThreadControlBlock>);
    /// Takes the thread to run next, if there is one.
    fn pop(&mut self) -> Option<Box<ThreadControlBlock>>;
    /// Takes the thread `tid` out (for example, to kill it), if it is here.
    fn remove(&mut self, tid: Tid) -> Option<Box<ThreadControlBlock>>;
    /// The thread `tid`, if it is here.
    fn get_mut(&mut self, tid: Tid) -> Option<&mut ThreadControlBlock>;
}
