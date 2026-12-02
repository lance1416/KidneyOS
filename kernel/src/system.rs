//! The kernel state that is set up once, when the threads start.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::block::block_core::BlockManager;
use crate::drivers::input::input_core::InputBuffer;
use crate::fs::fs_manager::RootFileSystem;
use crate::interrupts::mutex_irq::SpinLockIrq;
use crate::sync::mutex::sleep::SleepMutex;
use crate::sync::rwlock::sleep::RwLock;
use crate::threading::ThreadState;
use crate::threading::process::ProcessState;
use alloc::boxed::Box;

pub struct SystemState {
    pub threads: ThreadState,
    pub process: ProcessState,

    pub block_manager: RwLock<BlockManager>,
    /// A sleep lock: file system work may wait for the disk.
    pub root_filesystem: SleepMutex<RootFileSystem>,
    /// Filled by the keyboard interrupt handler, so the lock masks
    /// interrupts.
    pub input_buffer: SpinLockIrq<InputBuffer>,
}

impl core::fmt::Debug for SystemState {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // probably isn't very helpful to show all the fields here.
        write!(f, "<SystemState>")
    }
}

/// The kernel state, set once by [`init_system`] when the threads are about to
/// start. Boxed: `SystemState` is several KiB, and moving it through
/// `Once::call_once` takes several copies on the boot stack in debug builds,
/// which overflows it.
static SYSTEM: spin::Once<Box<SystemState>> = spin::Once::new();

/// Sets the kernel state. Panics if it is already set.
pub fn init_system(state: SystemState) {
    let state = Box::new(state);
    let mut first = false;
    SYSTEM.call_once(|| {
        first = true;
        state
    });
    assert!(first, "System initialized twice");
}

/// Whether [`init_system`] has finished, so that [`unwrap_system`] can be used.
pub fn system_initialized() -> bool {
    SYSTEM.is_completed()
}

/// Returns the kernel state. Panics if [`init_system`] has not finished.
pub fn unwrap_system() -> &'static SystemState {
    SYSTEM.get().expect("System not initialized.")
}

pub fn root_filesystem() -> &'static SleepMutex<RootFileSystem> {
    &unwrap_system().root_filesystem
}

/// The scheduler and the running thread. Panics if [`init_system`] has not
/// finished.
pub fn threads() -> &'static ThreadState {
    &unwrap_system().threads
}
