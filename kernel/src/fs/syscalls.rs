//! The file system calls.
//!
//! Each handler takes its arguments as the registers carried them and copies
//! user memory through kernel buffers (see [`crate::mem::user`]), so that no
//! handler touches user memory while it holds the root file system's lock.
//! When a call can't be undone (a read from a pipe, a new pipe), the handler
//! checks the user buffer that receives the result first.
//!
//! A handler takes what it needs from the running process's PCB (a clone of
//! a file's `Arc`, the working directory) and lets go of the PCB lock before
//! it does any I/O. Every `Arc<OpenFile>` it cloned or took out of the file
//! descriptor table goes to [`put_file`] at the end, with no lock held.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use crate::fs::fs_manager::{FsLocation, Mode, OpenFile, RootFileSystem, SeekFrom};
use crate::fs::{FileDescriptor, put_file};
use crate::mem::user::{
    Access, UserCStr, UserPtr, UserSlice, copy_from_user, copy_to_user, read_cstr,
};
use crate::system::root_filesystem;
use crate::threading::process;
use crate::user_program::syscall::{
    Dirent, Errno, O_CREATE, PROT_EXEC, PROT_READ, PROT_WRITE, SEEK_CUR, SEEK_END, SEEK_SET, Stat,
};
use crate::vfs::tempfs::TempFS;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, USER_TOP};

/// The size of the longest path, with its NUL (Linux's `PATH_MAX`).
pub const PATH_MAX: usize = 4096;

/// The most bytes that one read, write or getdents moves, so that one call
/// doesn't starve other processes.
const MAX_TRANSFER: usize = 128 << 10;

/// Copies the path at user address `addr`. A path that isn't UTF-8 gives
/// `bad_utf8` (no file has that name).
pub(crate) fn read_path(addr: usize, bad_utf8: Errno) -> Result<String, Errno> {
    let bytes = read_cstr(UserCStr::new(addr), PATH_MAX - 1)?;
    String::from_utf8(bytes).map_err(|_| bad_utf8)
}

/// A file descriptor argument. One that doesn't fit is never open.
fn fd_arg(fd: usize) -> Result<FileDescriptor, Errno> {
    FileDescriptor::try_from(fd).map_err(|_| Errno::EBADF)
}

/// Runs `f` on the file that the running process's descriptor `fd` refers
/// to, with no lock held.
fn with_file<T>(fd: usize, f: impl FnOnce(&OpenFile) -> Result<T, Errno>) -> Result<T, Errno> {
    let fd = fd_arg(fd)?;
    let file = process::current().pcb.lock().fds.get(fd)?;
    let result = f(&file);
    let closed = put_file(file);
    let value = result?;
    closed?;
    Ok(value)
}

/// The running process's working directory.
fn cwd() -> FsLocation {
    process::current().pcb.lock().cwd.dir
}

/// Gives `file` the lowest free descriptor of the running process, or
/// closes it if there is none.
fn install(file: OpenFile) -> Result<usize, Errno> {
    let file = Arc::new(file);
    let result = process::current().pcb.lock().fds.insert(file.clone());
    // The table holds the file now, unless the insert failed.
    put_file(file)?;
    Ok(fd_result(result?))
}

/// A new file descriptor as a system call result.
fn fd_result(fd: FileDescriptor) -> usize {
    usize::try_from(fd).expect("new file descriptors are not negative")
}

pub fn open(path: usize, flags: usize) -> Result<usize, Errno> {
    if (flags & !O_CREATE) != 0 {
        return Err(Errno::EINVAL);
    }
    let path = read_path(path, Errno::ENOENT)?;
    let mode = if (flags & O_CREATE) != 0 {
        Mode::CreateReadWrite
    } else {
        Mode::ReadWrite
    };
    let file = root_filesystem().lock().open(cwd(), &path, mode)?;
    install(file)
}

pub fn read(fd: usize, buf: usize, count: usize) -> Result<usize, Errno> {
    let buf = UserSlice::<u8>::new(buf, count).truncate(MAX_TRANSFER);
    // The whole (truncated) buffer must be mapped and present, not only the
    // part that the call fills: a large count into a short buffer gives
    // EFAULT, where Linux gives a short result. This holds until user copies
    // fault pages in (wave 3).
    // What a pipe gives can't be put back, so fail before the read.
    buf.check(Access::Write)?;
    let mut data = vec![0; buf.len()];
    let n = with_file(fd, |file| {
        Ok(RootFileSystem::read(root_filesystem(), file, &mut data)?)
    })?;
    copy_to_user(buf, &data[..n])?;
    Ok(n)
}

pub fn write(fd: usize, buf: usize, count: usize) -> Result<usize, Errno> {
    let buf = UserSlice::<u8>::new(buf, count).truncate(MAX_TRANSFER);
    let mut data = vec![0; buf.len()];
    copy_from_user(&mut data, buf)?;
    with_file(fd, |file| {
        Ok(RootFileSystem::write(root_filesystem(), file, &data)?)
    })
}

/// Returns the new offset.
pub fn lseek(fd: usize, offset: i64, whence: i32) -> Result<usize, Errno> {
    let whence = match whence {
        SEEK_SET => SeekFrom::Start,
        SEEK_CUR => SeekFrom::Current,
        SEEK_END => SeekFrom::End,
        _ => return Err(Errno::EINVAL),
    };
    let offset = with_file(fd, |file| {
        Ok(root_filesystem().lock().lseek(file, whence, offset)?)
    })?;
    // A negative offset would read as an error.
    usize::try_from(offset).map_err(|_| Errno::EINVAL)
}

pub fn close(fd: usize) -> Result<usize, Errno> {
    let file = process::current().pcb.lock().fds.remove(fd_arg(fd)?)?;
    put_file(file)?;
    Ok(0)
}

pub fn chdir(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::ENOENT)?;
    let me = process::current();
    // Changed outside the PCB lock: `chdir` reads the file system. The
    // process has one thread (this one), so nothing else changes it
    // meanwhile.
    let mut cwd = me.pcb.lock().cwd.clone();
    root_filesystem().lock().chdir(&mut cwd, &path)?;
    me.pcb.lock().cwd = cwd;
    Ok(0)
}

pub fn getcwd(buf: usize, size: usize) -> Result<usize, Errno> {
    let mut cwd = process::current().pcb.lock().cwd.path.clone().into_bytes();
    cwd.push(0);
    if size < cwd.len() {
        return Err(Errno::ERANGE);
    }
    copy_to_user(UserSlice::new(buf, size), &cwd)?;
    Ok(0)
}

pub fn mkdir(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::EINVAL)?;
    root_filesystem().lock().mkdir(cwd(), &path)?;
    Ok(0)
}

pub fn fstat(fd: usize, statbuf: usize) -> Result<usize, Errno> {
    let statbuf = UserPtr::<Stat>::new(statbuf);
    let info = with_file(fd, |file| Ok(root_filesystem().lock().fstat(file)?))?;
    statbuf.write(&Stat {
        inode: info.inode,
        nlink: info.nlink,
        size: info.size,
        r#type: info.r#type.to_u8(),
        _padding: [0; 7],
    })?;
    Ok(0)
}

pub fn unlink(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::EINVAL)?;
    root_filesystem().lock().unlink(cwd(), &path)?;
    Ok(0)
}

pub fn rmdir(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::EINVAL)?;
    root_filesystem().lock().rmdir(cwd(), &path)?;
    Ok(0)
}

pub fn sync() -> Result<usize, Errno> {
    root_filesystem().lock().sync()?;
    Ok(0)
}

/// Fills `output` with [`Dirent`]s and returns the number of bytes used.
pub fn getdents(fd: usize, output: usize, size: usize) -> Result<usize, Errno> {
    if !output.is_multiple_of(align_of::<Dirent>()) {
        return Err(Errno::EINVAL);
    }
    let output = UserSlice::<u8>::new(output, size).truncate(MAX_TRANSFER);
    // The whole (truncated) buffer must be mapped and present, not only the
    // part that the call fills: a large count into a short buffer gives
    // EFAULT, where Linux gives a short result. This holds until user copies
    // fault pages in (wave 3).
    // getdents moves the directory's offset, so fail before it does.
    output.check(Access::Write)?;
    let mut data = vec![0; output.len()];
    let n = with_file(fd, |file| {
        Ok(root_filesystem().lock().getdents(file, &mut data)?)
    })?;
    copy_to_user(output, &data[..n])?;
    Ok(n)
}

pub fn link(source: usize, dest: usize) -> Result<usize, Errno> {
    let source = read_path(source, Errno::ENOENT)?;
    let dest = read_path(dest, Errno::EINVAL)?;
    root_filesystem().lock().link(cwd(), &source, &dest)?;
    Ok(0)
}

pub fn symlink(source: usize, dest: usize) -> Result<usize, Errno> {
    let source = read_path(source, Errno::EINVAL)?;
    let dest = read_path(dest, Errno::EINVAL)?;
    root_filesystem().lock().symlink(cwd(), &source, &dest)?;
    Ok(0)
}

pub fn rename(source: usize, dest: usize) -> Result<usize, Errno> {
    let source = read_path(source, Errno::ENOENT)?;
    let dest = read_path(dest, Errno::EINVAL)?;
    root_filesystem().lock().rename(cwd(), &source, &dest)?;
    Ok(0)
}

pub fn ftruncate(fd: usize, size: u64) -> Result<usize, Errno> {
    // The size is an off_t, which is signed.
    if i64::try_from(size).is_err() {
        return Err(Errno::EINVAL);
    }
    with_file(fd, |file| {
        Ok(root_filesystem().lock().ftruncate(file, size)?)
    })?;
    Ok(0)
}

pub fn unmount(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::ENOENT)?;
    root_filesystem().lock().unmount(cwd(), &path)?;
    Ok(0)
}

pub fn mount(device: usize, target: usize, file_system_type: usize) -> Result<usize, Errno> {
    let device = read_path(device, Errno::ENOENT)?;
    let target = read_path(target, Errno::EINVAL)?;
    let file_system_type = read_path(file_system_type, Errno::ENODEV)?;
    match file_system_type.as_str() {
        "tmpfs" => {
            if !device.is_empty() {
                // should set device to empty string for tmpfs
                return Err(Errno::EINVAL);
            }
            root_filesystem()
                .lock()
                .mount(cwd(), &target, TempFS::new())?;
            Ok(0)
        }
        _ => Err(Errno::ENODEV),
    }
}

pub fn dup(fd: usize) -> Result<usize, Errno> {
    let fd = fd_arg(fd)?;
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let file = pcb.fds.get(fd)?;
    // On failure, the clone is dropped with the PCB lock held, which is
    // fine: `fd` still refers to the file, so it isn't closed.
    Ok(fd_result(pcb.fds.insert(file)?))
}

pub fn dup2(old: usize, new: usize) -> Result<usize, Errno> {
    let (old, new) = (fd_arg(old)?, fd_arg(new)?);
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let file = pcb.fds.get(old)?;
    let replaced = pcb.fds.insert_at(new, file)?;
    drop(pcb);
    // `new` referred to another file, which it no longer does.
    if let Some(replaced) = replaced {
        put_file(replaced)?;
    }
    Ok(0)
}

/// Writes the two new file descriptors to `fds`, an `int[2]` in C.
pub fn pipe(fds: usize) -> Result<usize, Errno> {
    let fds = UserSlice::<i32>::new(fds, 2);
    // A pipe that the process never hears of would never be closed.
    fds.check(Access::Write)?;
    let (read_end, write_end) = OpenFile::pipe();
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let read_fd = pcb.fds.insert(Arc::new(read_end))?;
    let write_fd = match pcb.fds.insert(Arc::new(write_end)) {
        Ok(fd) => fd,
        Err(errno) => {
            let read_end = pcb.fds.remove(read_fd);
            drop(pcb);
            // Pipe ends close when they are dropped.
            drop(read_end);
            return Err(errno);
        }
    };
    drop(pcb);
    copy_to_user(fds, &[i32::from(read_fd), i32::from(write_fd)])?;
    Ok(0)
}

/// Maps `length` bytes of the file `fd`, from `offset` on, at `addr`
/// (rounded down to a page) and returns that address.
pub fn mmap(
    addr: usize,
    length: usize,
    prot: i32,
    flags: i32,
    fd: i32,
    offset: i64,
) -> Result<usize, Errno> {
    let _ = flags; // TODO: anonymous mapping
    if (prot & PROT_READ) == 0 {
        // non-readable pages can't be created on x86
        return Err(Errno::EINVAL);
    }
    if (prot & !(PROT_READ | PROT_WRITE | PROT_EXEC)) != 0 {
        return Err(Errno::EINVAL);
    }
    // it's important we impose an upper bound on length so that rounding it up to the page size doesn't overflow.
    if length == 0 || length > 0x8000_0000 {
        return Err(Errno::EINVAL);
    }
    // The offset must be a whole number of pages.
    if !u64::try_from(offset).is_ok_and(|offset| offset.is_multiple_of(PAGE_FRAME_SIZE as u64)) {
        return Err(Errno::EINVAL);
    }
    let fd = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
    // align addr to page
    let addr = addr & !(PAGE_FRAME_SIZE - 1);
    // round length up to page frame size
    let length = length.div_ceil(PAGE_FRAME_SIZE) * PAGE_FRAME_SIZE;
    if !addr.checked_add(length).is_some_and(|end| end <= USER_TOP) {
        return Err(Errno::EINVAL);
    }
    let me = process::current();
    let mapped = with_file(fd, |file| {
        // Root file system, then PCB: the lock order.
        let mut root = root_filesystem().lock();
        let mut pcb = me.pcb.lock();
        let writeable = (prot & PROT_WRITE) != 0;
        Ok(root.mmap_file(&mut pcb.vmas, addr, file, length, offset, writeable)?)
    })?;
    if mapped {
        Ok(addr)
    } else {
        // TODO: figure out an address range that is free
        Err(Errno::ENOMEM)
    }
}

// TODO: munmap
