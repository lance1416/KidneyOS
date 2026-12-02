//! Processes: what a process owns, the process tree, and pids.
//!
//! A process ([`Process`]) owns its resources in its [`ProcessControlBlock`]:
//! the address space, the VMAs, the file descriptors and the working
//! directory. Its threads refer to it (and to its address space) through
//! `Arc`s. When the last thread of a process exits, the process gives its
//! resources back ([`Process::release_resources`]) and becomes a zombie: only
//! its pid and exit status are left, in the [`ProcessTree`], until its parent
//! reaps it with `waitpid`. The children of a process that exits go to init
//! (the kernel process, pid [`INIT_PID`]), which reaps them as soon as they
//! exit.
//!
//! Lock order (see `docs/kernel-locking.md`): the root file system, then a
//! PCB, then the waiters of a wait queue, then the process tree, then the
//! address space. The tree and the address space are `SpinLockIrq` leaf
//! locks (only the allocators come after them).

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::fs::fd_table::FdTable;
use crate::fs::fs_manager::{Cwd, OpenFile};
use crate::fs::put_file;
use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::mem::vma::VMAList;
use crate::paging::PageManager;
use crate::sync::mutex::Mutex;
use crate::sync::wait_queue::WaitQueue;
use crate::system::{root_filesystem, unwrap_system};
use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::AtomicU16;

pub type Pid = u16;
pub type Tid = u16;
pub type AtomicTid = AtomicU16;

/// The pid of the kernel process, which is init: the parent of the first
/// user programs, and of every process whose parent exits first.
pub const INIT_PID: Pid = 1;

/// The address space of a process: its page tables. The threads of the
/// process hold it too, so that it stays until none of them runs.
pub struct AddressSpace {
    page_manager: SpinLockIrq<PageManager>,
}

// SAFETY: The page manager owns its page tables (and the frames mapped with
// `map_owned`) like a `Box`, so it can move between threads; the lock makes
// sharing it safe.
unsafe impl Send for AddressSpace {}
// SAFETY: See above.
unsafe impl Sync for AddressSpace {}

impl core::fmt::Debug for AddressSpace {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AddressSpace").finish_non_exhaustive()
    }
}

impl AddressSpace {
    pub fn new(page_manager: PageManager) -> Self {
        Self {
            page_manager: SpinLockIrq::new(page_manager),
        }
    }

    /// The page tables, locked (interrupts are masked meanwhile).
    pub fn lock(&self) -> crate::interrupts::mutex_irq::SpinLockIrqGuard<'_, PageManager> {
        self.page_manager.lock()
    }
}

/// What a process owns. Reached through [`Process::pcb`].
pub struct ProcessControlBlock {
    pub cwd: Cwd,
    pub vmas: VMAList,
    pub fds: FdTable<OpenFile>,
    /// `None` once the process has exited.
    pub address_space: Option<Arc<AddressSpace>>,
}

/// A process. See the module documentation.
///
/// A user process has one thread (there is no system call that makes
/// another). The kernel process has all the kernel threads, and never exits.
pub struct Process {
    pub pid: Pid,
    /// The threads of this process that wait in `waitpid`. Woken when a child
    /// exits.
    pub child_exited: WaitQueue,
    /// The process's resources. Never held across blocking work (I/O, a
    /// sleep lock, a user copy): copy what you need out of it, or clone the
    /// `Arc`s, and let go of it.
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

    /// A process with nothing in it, for the host tests.
    #[cfg(test)]
    pub fn new_for_test() -> Self {
        Self::new(
            0,
            ProcessControlBlock {
                cwd: Cwd {
                    dir: (0, 0),
                    path: "/".into(),
                },
                vmas: VMAList::new(),
                fds: FdTable::new(),
                address_space: None,
            },
        )
    }

    /// Takes the resources of a process that exits. The PCB is left empty.
    pub fn take_resources(&self) -> ReleasedResources {
        self.pcb.lock().take_resources()
    }
}

impl ProcessControlBlock {
    /// Takes the resources, and leaves the PCB empty.
    pub fn take_resources(&mut self) -> ReleasedResources {
        ReleasedResources {
            files: self.fds.take_all(),
            vmas: core::mem::take(&mut self.vmas),
            cwd: self.cwd.clone(),
            address_space: self.address_space.take(),
        }
    }
}

/// The resources of a process that exits, for [`Self::release`].
pub struct ReleasedResources {
    pub files: Vec<Arc<OpenFile>>,
    pub vmas: VMAList,
    pub cwd: Cwd,
    pub address_space: Option<Arc<AddressSpace>>,
}

impl ReleasedResources {
    /// Closes the files, and gives up the references on the working
    /// directory and the mapped files. The address space goes when the last
    /// thread that uses it is freed. Takes the root file system lock, so no
    /// lock may be held.
    pub fn release(self) {
        for file in self.files {
            // A close error (from a write-back, say) has no one to go to.
            let _ = put_file(file);
        }
        let mut root = root_filesystem().lock();
        root.release_vmas(&self.vmas);
        root.release_cwd(self.cwd);
        drop(root);
        drop(self.address_space);
    }
}

/// Hands out small ids (pids, tids) that are not in use, starting at 1,
/// and keeps a value for each.
#[derive(Debug)]
pub struct IdMap<V> {
    entries: BTreeMap<u16, V>,
    /// Where the search for a free id starts: the one after the last given
    /// out, so that ids aren't reused soon.
    next: u16,
}

impl<V> IdMap<V> {
    pub const fn new() -> Self {
        Self {
            entries: BTreeMap::new(),
            next: 1,
        }
    }

    /// Adds `make(id)` with an unused id (never 0), and returns the id, or
    /// `None` if every id is in use.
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

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

impl<V> Default for IdMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

/// A process in the tree: alive, or a zombie that waits to be reaped.
#[derive(Debug)]
struct TreeEntry<P> {
    process: P,
    parent: Pid,
    /// The exit status, once the process is a zombie.
    exit_status: Option<i32>,
}

/// What `waitpid` waits for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitFor {
    Any,
    Child(Pid),
}

/// Why `waitpid` can't wait.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoSuchChild;

/// Every process that hasn't been reaped, with its parent and, once it has
/// exited, its exit status. `P` is what is kept for each one (the process,
/// in the kernel). It doesn't lock or block, so it is tested on the host.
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

    /// Adds a process (made by `make` from its new pid) with the parent
    /// `parent`. Returns the pid, or `None` if every pid is in use.
    pub fn add(&mut self, parent: Pid, make: impl FnOnce(Pid) -> P) -> Option<Pid> {
        self.processes.insert_new(|pid| TreeEntry {
            process: make(pid),
            parent,
            exit_status: None,
        })
    }

    pub fn get(&self, pid: Pid) -> Option<&P> {
        self.processes.get(pid).map(|entry| &entry.process)
    }

    /// The parent of `pid`.
    pub fn parent(&self, pid: Pid) -> Option<Pid> {
        self.processes.get(pid).map(|entry| entry.parent)
    }

    /// Marks `pid` as exited with `status`, and gives its children to init.
    /// Returns what is reaped at once: `pid` itself if its parent is init,
    /// and its children that were zombies already (init reaps them).
    pub fn exit(&mut self, pid: Pid, status: i32) -> Vec<P> {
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

    /// Reaps a zombie child of `parent` that `wait_for` asks for, and
    /// returns its pid, exit status and value. `Ok(None)` means that there
    /// is such a child, but it hasn't exited yet.
    #[allow(clippy::type_complexity)]
    pub fn try_reap(
        &mut self,
        parent: Pid,
        wait_for: WaitFor,
    ) -> Result<Option<(Pid, i32, P)>, NoSuchChild> {
        let is_child = |entry: &TreeEntry<P>| entry.parent == parent;
        let candidates: Vec<(Pid, Option<i32>)> = match wait_for {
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
    #[cfg(test)]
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
    unwrap_system()
        .threads
        .running_thread
        .lock()
        .as_ref()
        .expect("no running thread")
        .process
        .clone()
}

/// The process and thread bookkeeping of the kernel (in `SystemState`).
pub struct ProcessState {
    pub tree: SpinLockIrq<ProcessTree<Arc<Process>>>,
    /// The live threads. A tid is free again once its thread is freed.
    tids: SpinLockIrq<IdMap<()>>,
}

pub fn create_process_state() -> ProcessState {
    ProcessState {
        tree: SpinLockIrq::new(ProcessTree::new()),
        tids: SpinLockIrq::new(IdMap::new()),
    }
}

impl ProcessState {
    /// A new tid, or `None` if every one is in use.
    pub fn allocate_tid(&self) -> Option<Tid> {
        self.tids.lock().insert_new(|_| ())
    }

    /// Makes `tid` free again, once its thread is freed.
    pub fn release_tid(&self, tid: Tid) {
        self.tids.lock().remove(tid);
    }
}

#[cfg(test)]
mod tests {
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

    /// init (1) with the children 2 and 3; 3 has the child 4.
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
        // A child that runs still.
        assert_eq!(tree.try_reap(3, WaitFor::Child(4)), Ok(None));
        assert_eq!(tree.try_reap(3, WaitFor::Any), Ok(None));
    }

    #[test]
    fn a_zombie_is_reaped_once() {
        let mut tree = tree();
        assert!(tree.exit(4, 7).is_empty(), "3 reaps it, not init");
        assert_eq!(tree.parent(4), Some(3));
        assert_eq!(tree.try_reap(3, WaitFor::Child(4)), Ok(Some((4, 7, "c"))));
        assert_eq!(tree.try_reap(3, WaitFor::Child(4)).err(), Some(NoSuchChild));
        assert!(tree.get(4).is_none());
    }

    #[test]
    fn waitpid_any_takes_a_zombie() {
        let mut tree = tree();
        tree.add(3, |_| "d"); // 5
        tree.exit(5, 1);
        assert_eq!(tree.try_reap(3, WaitFor::Any), Ok(Some((5, 1, "d"))));
        assert_eq!(tree.try_reap(3, WaitFor::Any), Ok(None), "4 runs still");
    }

    #[test]
    fn orphans_go_to_init_which_reaps_them() {
        let mut tree = tree();
        tree.add(3, |_| "d"); // 5
        tree.exit(5, 1); // a zombie child of 3
        // 3 exits: init reaps 3 (its child) and the zombie 5, and adopts 4.
        let mut reaped = tree.exit(3, 0);
        reaped.sort_unstable();
        assert_eq!(reaped, ["b", "d"]);
        assert_eq!(tree.parent(4), Some(INIT_PID));
        // 4 exits: its parent is init now, so it is reaped at once.
        assert_eq!(tree.exit(4, 0), ["c"]);
        assert_eq!(tree.len(), 2, "init and 2 are left");
    }

    #[test]
    fn many_processes_leave_nothing_behind() {
        let mut tree = tree();
        for round in 0..1000 {
            let pid = tree.add(2, |_| "child").unwrap();
            assert!(tree.exit(pid, round).is_empty());
            assert_eq!(
                tree.try_reap(2, WaitFor::Child(pid)),
                Ok(Some((pid, round, "child")))
            );
        }
        assert_eq!(tree.len(), 4);
    }
}
