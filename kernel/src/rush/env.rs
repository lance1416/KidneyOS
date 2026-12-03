use crate::sync::rwlock::sleep::RwLock;
use crate::threading::process;
use alloc::string::{String, ToString};
use spin::LazyLock;

pub static HOST_NAME: LazyLock<RwLock<String>> =
    LazyLock::new(|| RwLock::new("kidney".to_string()));

/// The path of the working directory.
pub fn current_dir() -> String {
    process::current().pcb.lock().cwd.path.clone()
}
