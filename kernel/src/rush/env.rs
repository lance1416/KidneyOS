use crate::sync::rwlock::sleep::RwLock;
use crate::system::root_filesystem;
use crate::threading::process;
use alloc::string::{String, ToString};
use spin::LazyLock;

pub static HOST_NAME: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new("kidney".to_string()));

/// The path of the working directory, or `(unreachable)` if it was removed.
pub fn current_dir() -> String {
    let dir = process::current().pcb.lock().cwd.dir;
    root_filesystem()
        .lock()
        .path_of(dir)
        .unwrap_or_else(|_| "(unreachable)".into())
}
