//! File access for the commands.

use crate::fs::fs_manager::{OpenFile, OpenOptions};
use crate::system::root_filesystem;
use crate::threading::process;
use crate::user_program::abi::{DIRENT_NAME_OFFSET, UserDirentHeader};
use crate::vfs::{Path, Result};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use zerocopy::FromBytes;

/// Opens `path`, which can be relative, and runs `f` on the file.
pub fn with_file<T>(path: &Path, f: impl FnOnce(&OpenFile) -> Result<T>) -> Result<T> {
    let cwd = process::current().pcb.lock().cwd.dir;
    let file = root_filesystem()
        .lock()
        .open(cwd, path, OpenOptions::READ)?;
    let result = f(&file);
    // Close the file also after an error.
    let closed = root_filesystem().lock().close(file);
    let value = result?;
    closed?;
    Ok(value)
}

/// The names in the open directory `dir`, sorted.
pub fn read_dir(dir: &OpenFile) -> Result<Vec<String>> {
    let mut names = vec![];
    let mut buf = vec![0; 4096];
    loop {
        let size = root_filesystem().lock().getdents(dir, &mut buf)?;
        if size == 0 {
            break;
        }
        let mut entries = &buf[..size];
        while !entries.is_empty() {
            let (header, _) = UserDirentHeader::read_from_prefix(entries)
                .expect("getdents returns whole entries");
            let (entry, rest) = entries.split_at(usize::from(header.d_reclen));
            let name = entry[DIRENT_NAME_OFFSET..]
                .split(|&byte| byte == 0)
                .next()
                .expect("split gives at least one part");
            names.push(String::from_utf8_lossy(name).into_owned());
            entries = rest;
        }
    }
    names.sort_unstable();
    Ok(names)
}
