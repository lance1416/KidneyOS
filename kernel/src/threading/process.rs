//! Processes, the process tree and pids. See `docs/process-model.md`.
//!
//! A process ([`Process`]) owns its resources in its [`ProcessControlBlock`].
//! When it exits, it releases them ([`Process::take_resources`]) and becomes a
//! zombie: the [`ProcessTree`] keeps its pid and exit status until its parent
//! reaps it. The children of a process that exits go to init, which reaps them
//! as soon as they exit.
//!
//! The lock order is in `docs/kernel-locking.md`.

use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::{Cwd, OpenFile};
use crate::fs::put_file;
use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::mem::address_space::AddressSpace;
use crate::sync::mutex::Mutex;
use crate::sync::wait_queue::WaitQueue;
use crate::system::{root_filesystem, threads};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::AtomicU16;

pub type Pid = u16;
pub type Tid = u16;
pub type AtomicTid = AtomicU16;

/// The pid of the kernel process, which is init.
pub const INIT_PID: Pid = 1;

/// The resources of a process (see [`Process::pcb`]).
pub struct ProcessControlBlock {
    pub cwd: Cwd,
    pub fds: FdTable<OpenFile>,
    /// The memory of the process. Its thread holds the same address space.
    /// `None` once the process has exited.
    pub address_space: Option<Arc<AddressSpace>>,
}

/// A process. A user process has one thread. The kernel process has all the
/// kernel threads, and never exits.
pub struct Process {
    pub pid: Pid,
    /// The threads that wait in `waitpid`. A child's exit wakes them. In the
    /// kernel process, the shell waits here for the init programs.
    pub child_exited: WaitQueue,
    /// Don't hold it across blocking work (I/O, a sleep lock, a user copy):
    /// copy what you need, or clone the `Arc`s.
    pub pcb: Mutex<ProcessControlBlock>,
}

impl core::fmt::Debug for Process {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Process")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

impl Process {
    pub fn new(pid: Pid, pcb: ProcessControlBlock) -> Self {
        Self {
            pid,
            child_exited: WaitQueue::new(),
            pcb: Mutex::new(pcb),
        }
    }

    /// An empty process, for host tests.
    #[cfg(test)]
    pub fn new_for_test() -> Self {
        Self::new(
            0,
            ProcessControlBlock {
                cwd: Cwd {
                    dir: (0, 0),
                    path: "/".into(),
                },
                fds: FdTable::new(),
                address_space: None,
            },
        )
    }

    /// Takes the resources, and leaves the PCB empty.
    pub fn take_resources(&self) -> ReleasedResources {
        self.pcb.lock().take_resources()
    }
}

impl ProcessControlBlock {
    /// Takes the resources, and leaves the PCB empty.
    pub fn take_resources(&mut self) -> ReleasedResources {
        ReleasedResources {
            files: self.fds.take_all(),
            cwd: self.cwd.clone(),
            address_space: self.address_space.take(),
        }
    }
}

/// The resources of a process that exits. Call [`release`](Self::release).
pub struct ReleasedResources {
    pub files: Vec<Arc<OpenFile>>,
    pub cwd: Cwd,
    pub address_space: Option<Arc<AddressSpace>>,
}

impl ReleasedResources {
    /// Closes the files, unmaps the memory, and releases the references to the
    /// working directory and the address space. Takes the root file system
    /// lock, so the caller must hold no lock.
    pub fn release(self) {
        for file in self.files {
            // Nothing can handle a close error.
            let _ = put_file(file);
        }
        let mut root = root_filesystem().lock();
        if let Some(space) = &self.address_space {
            root.update_file_refs(space.unmap_all());
        }
        root.release_cwd(self.cwd);
        drop(root);
        drop(self.address_space);
    }
}

/// Values with small unique ids (pids, tids), which start at 1.
#[derive(Debug)]
pub struct IdMap<V> {
    entries: BTreeMap<u16, V>,
    /// Where the search for a free id starts: after the last new id, so that
    /// ids aren't reused soon.
    next: u16,
}

impl<V> IdMap<V> {
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next: 1,
        }
    }

    /// Adds `make(id)` with an unused id, and returns the id, or `None` if
    /// every id is in use.
    pub fn insert_new(&mut self, make: impl FnOnce(u16) -> V) -> Option<u16> {
        let id = (self.next..=u16::MAX)
            .chain(1..self.next)
            .find(|id| !self.entries.contains_key(id))?;
        self.entries.insert(id, make(id));
        self.next = id.checked_add(1).unwrap_or(1);
        Some(id)
    }

    pub fn get(&self, id: u16) -> Option<&V> {
        self.entries.get(&id)
    }

    pub fn get_mut(&mut self, id: u16) -> Option<&mut V> {
        self.entries.get_mut(&id)
    }

    pub fn remove(&mut self, id: u16) -> Option<V> {
        self.entries.remove(&id)
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = (u16, &mut V)> {
        self.entries.iter_mut().map(|(&id, value)| (id, value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl<V> Default for IdMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// How a process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitStatus {
    /// It called `exit` with this code.
    Exited(i32),
    /// The kernel killed it. Linux would send this signal.
    Killed(Signal),
}

impl ExitStatus {
    /// The status that `waitpid` stores, as Linux encodes it.
    pub fn wait_status(self) -> i32 {
        match self {
            Self::Exited(code) => (code & 0xff) << 8,
            Self::Killed(signal) => signal as i32,
        }
    }
}

/// The signals that the kernel kills a process with, with Linux's numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    /// An invalid instruction.
    Sigill = 4,
    /// A breakpoint or a debug exception.
    Sigtrap = 5,
    /// A bad memory access that the memory map allows.
    Sigbus = 7,
    /// An arithmetic error.
    Sigfpe = 8,
    /// Out of memory.
    Sigkill = 9,
    /// A memory access that isn't allowed.
    Sigsegv = 11,
}

/// A process in the tree.
#[derive(Debug)]
struct TreeEntry<P> {
    process: P,
    parent: Pid,
    /// How the process ended, if it is a zombie.
    exit_status: Option<ExitStatus>,
}

/// What `waitpid` waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitFor {
    Any,
    Child(Pid),
}

/// The error when there is no child to wait for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchChild;

/// Every process that hasn't been reaped, with the value `P` for each. It doesn't
/// lock or block, so host tests can use it.
#[derive(Debug)]
pub struct ProcessTree<P> {
    processes: IdMap<TreeEntry<P>>,
}

impl<P> ProcessTree<P> {
    pub const fn new() -> Self {
        Self {
            processes: IdMap::new(),
        }
    }

    /// Adds the process that `make` returns for its new pid, as a child of
    /// `parent`. Returns the pid, or `None` if every pid is in use.
    pub fn add(&mut self, parent: Pid, make: impl FnOnce(Pid) -> P) -> Option<Pid> {
        self.processes.insert_new(|pid| TreeEntry {
            process: make(pid),
            parent,
            exit_status: None,
        })
    }

    /// Removes `pid`, a process that never ran, and returns it.
    pub fn cancel(&mut self, pid: Pid) -> Option<P> {
        self.processes.remove(pid).map(|entry| entry.process)
    }

    pub fn get(&self, pid: Pid) -> Option<&P> {
        self.processes.get(pid).map(|entry| &entry.process)
    }

    /// The parent of `pid`.
    pub fn parent(&self, pid: Pid) -> Option<Pid> {
        self.processes.get(pid).map(|entry| entry.parent)
    }

    /// Makes `pid` a zombie with `status`, and gives its children to init.
    /// Returns the processes that init reaps: the zombies among the children,
    /// and `pid` itself if its parent is init.
    pub fn exit(&mut self, pid: Pid, status: ExitStatus) -> Vec<P> {
        let mut reaped = Vec::new();
        let Some(entry) = self.processes.get_mut(pid) else {
            return reaped;
        };
        entry.exit_status = Some(status);
        let parent = entry.parent;
        let mut zombie_children = Vec::new();
        for (child, entry) in self.processes.values_mut() {
            if entry.parent == pid {
                entry.parent = INIT_PID;
                if entry.exit_status.is_some() {
                    zombie_children.push(child);
                }
            }
        }
        if parent == INIT_PID {
            zombie_children.push(pid);
        }
        for zombie in zombie_children {
            if let Some(entry) = self.processes.remove(zombie) {
                reaped.push(entry.process);
            }
        }
        reaped
    }

    /// Reaps a zombie child of `parent` that `wait_for` selects, and returns its
    /// pid, exit status and process. Returns `Ok(None)` if no such child has
    /// exited yet.
    pub fn try_reap(
        &mut self,
        parent: Pid,
        wait_for: WaitFor,
    ) -> Result<Option<(Pid, ExitStatus, P)>, NoSuchChild> {
        let is_child = |entry: &TreeEntry<P>| entry.parent == parent;
        let candidates: Vec<(Pid, Option<ExitStatus>)> = match wait_for {
            WaitFor::Child(pid) => {
                let entry = self.processes.get(pid).filter(|entry| is_child(entry));
                let entry = entry.ok_or(NoSuchChild)?;
                alloc::vec![(pid, entry.exit_status)]
            }
            WaitFor::Any => self
                .processes
                .values_mut()
                .filter(|(_, entry)| is_child(entry))
                .map(|(pid, entry)| (pid, entry.exit_status))
                .collect(),
        };
        if candidates.is_empty() {
            return Err(NoSuchChild);
        }
        let Some((pid, status)) = candidates
            .into_iter()
            .find_map(|(pid, status)| Some((pid, status?)))
        else {
            return Ok(None);
        };
        let entry = self.processes.remove(pid).expect("found above");
        Ok(Some((pid, status, entry.process)))
    }

    /// The number of processes that haven't been reaped.
    pub fn len(&self) -> usize {
        self.processes.len()
    }
}

impl<P> Default for ProcessTree<P> {
    fn default() -> Self {
        Self::new()
    }
}

/// The process of the running thread.
pub fn current() -> Arc<Process> {
    threads()
        .running_thread
        .lock()
        .as_ref()
        .expect("no running thread")
        .process
        .clone()
}

/// The kernel's process tree and tids.
pub struct ProcessState {
    pub tree: SpinLockIrq<ProcessTree<Arc<Process>>>,
    /// The tids in use.
    tids: SpinLockIrq<IdMap<()>>,
}

pub fn create_process_state() -> ProcessState {
    ProcessState {
        tree: SpinLockIrq::new(ProcessTree::new()),
        tids: SpinLockIrq::new(IdMap::new()),
    }
}

impl ProcessState {
    /// Returns a new tid, or `None` if every tid is in use.
    pub fn allocate_tid(&self) -> Option<Tid> {
        self.tids.lock().insert_new(|_| ())
    }

    /// Makes `tid` free again. Its thread must have been freed.
    pub fn release_tid(&self, tid: Tid) {
        self.tids.lock().remove(tid);
    }
}

#[cfg(test)]
mod tests {
    use super::ExitStatus::Exited;
    use super::*;

    #[test]
    fn ids_start_at_one_and_are_not_reused_at_once() {
        let mut ids = IdMap::new();
        assert_eq!(ids.insert_new(|id| id), Some(1));
        assert_eq!(ids.insert_new(|id| id), Some(2));
        assert_eq!(ids.remove(1), Some(1));
        assert_eq!(ids.insert_new(|id| id), Some(3));
        assert_eq!(ids.get(3), Some(&3));
        assert_eq!(ids.len(), 2);
    }

    #[test]
    fn ids_wrap_around_and_skip_ids_in_use() {
        let mut ids = IdMap::new();
        for _ in 0..u16::MAX {
            ids.insert_new(|_| ()).unwrap();
        }
        // 1..=u16::MAX are all in use (0 never is).
        assert_eq!(ids.insert_new(|_| ()), None);
        ids.remove(7);
        ids.remove(9);
        assert_eq!(ids.insert_new(|_| ()), Some(7));
        assert_eq!(ids.insert_new(|_| ()), Some(9));
        assert_eq!(ids.insert_new(|_| ()), None);
    }

    /// init (1) with the children 2 and 3. 3 has the child 4.
    fn tree() -> ProcessTree<&'static str> {
        let mut tree = ProcessTree::new();
        assert_eq!(tree.add(0, |_| "init"), Some(INIT_PID));
        assert_eq!(tree.add(INIT_PID, |_| "a"), Some(2));
        assert_eq!(tree.add(INIT_PID, |_| "b"), Some(3));
        assert_eq!(tree.add(3, |_| "c"), Some(4));
        tree
    }

    #[test]
    fn waitpid_only_on_children() {
        let mut tree = tree();
        // 4 is a grandchild of init, and 2 is no child of 3.
        assert_eq!(
            tree.try_reap(INIT_PID, WaitFor::Child(4)).err(),
            Some(NoSuchChild)
        );
        assert_eq!(tree.try_reap(3, WaitFor::Child(2)).err(), Some(NoSuchChild));
        assert_eq!(
            tree.try_reap(3, WaitFor::Child(99)).err(),
            Some(NoSuchChild)
        );
        // A process without children.
        assert_eq!(tree.try_reap(4, WaitFor::Any).err(), Some(NoSuchChild));
        // A child that is still running.
        assert_eq!(tree.try_reap(3, WaitFor::Child(4)), Ok(None));
        assert_eq!(tree.try_reap(3, WaitFor::Any), Ok(None));
    }

    #[test]
    fn a_zombie_is_reaped_once() {
        let mut tree = tree();
        assert!(tree.exit(4, Exited(7)).is_empty(), "3 reaps it, not init");
        assert_eq!(tree.parent(4), Some(3));
        assert_eq!(
            tree.try_reap(3, WaitFor::Child(4)),
            Ok(Some((4, Exited(7), "c")))
        );
        assert_eq!(tree.try_reap(3, WaitFor::Child(4)).err(), Some(NoSuchChild));
        assert!(tree.get(4).is_none());
    }

    #[test]
    fn a_cancelled_process_leaves_no_child() {
        let mut tree = tree();
        let pid = tree.add(2, |_| "never ran").unwrap();
        assert_eq!(tree.cancel(pid), Some("never ran"));
        assert_eq!(tree.try_reap(2, WaitFor::Any).err(), Some(NoSuchChild));
        assert_eq!(tree.cancel(pid), None);
    }

    #[test]
    fn wait_statuses_are_those_of_linux() {
        assert_eq!(Exited(0).wait_status(), 0);
        assert_eq!(Exited(7).wait_status(), 0x700);
        assert_eq!(Exited(-1).wait_status(), 0xff00);
        assert_eq!(ExitStatus::Killed(Signal::Sigsegv).wait_status(), 11);
    }

    #[test]
    fn waitpid_any_takes_a_zombie() {
        let mut tree = tree();
        tree.add(3, |_| "d"); // 5
        tree.exit(5, Exited(1));
        assert_eq!(
            tree.try_reap(3, WaitFor::Any),
            Ok(Some((5, Exited(1), "d")))
        );
        assert_eq!(tree.try_reap(3, WaitFor::Any), Ok(None), "4 runs still");
    }

    #[test]
    fn orphans_go_to_init_which_reaps_them() {
        let mut tree = tree();
        tree.add(3, |_| "d"); // 5
        tree.exit(5, Exited(1)); // a zombie child of 3
        // 3 exits: init reaps 3 (its child) and the zombie 5, and adopts 4.
        let mut reaped = tree.exit(3, Exited(0));
        reaped.sort_unstable();
        assert_eq!(reaped, ["b", "d"]);
        assert_eq!(tree.parent(4), Some(INIT_PID));
        // 4 exits: its parent is init now, so it is reaped at once.
        assert_eq!(tree.exit(4, Exited(0)), ["c"]);
        assert_eq!(tree.len(), 2, "init and 2 are left");
    }

    #[test]
    fn many_processes_leave_nothing_behind() {
        let mut tree = tree();
        for round in 0..1000 {
            let pid = tree.add(2, |_| "child").unwrap();
            assert!(tree.exit(pid, Exited(round)).is_empty());
            assert_eq!(
                tree.try_reap(2, WaitFor::Child(pid)),
                Ok(Some((pid, Exited(round), "child")))
            );
        }
        assert_eq!(tree.len(), 4);
    }
}
