//! The file system calls.
//!
//! Rules for the handlers:
//!
//! - Copy user memory through kernel buffers (see [`crate::mem::user`]), with no
//!   lock held.
//! - If a call can't be undone, check the user buffer for the result first. The
//!   whole buffer (truncated to [`MAX_TRANSFER`]) must be valid, not only the
//!   part that the call fills. So a count that is larger than the buffer gives
//!   `EFAULT`, where Linux gives a short result.
//! - Release the PCB lock before any I/O.
//! - Give each `Arc<OpenFile>` from the file descriptor table to [`put_file`],
//!   with no lock held.

use crate::block::block_core::Block;
use crate::fs::fat::FatFS;
use crate::fs::fs_manager::{Create, FileAccess, FsLocation, OpenFile, OpenOptions, SeekFrom};
use crate::fs::vsfs::VSFS;
use crate::fs::{self, FileDescriptor, put_file};
use crate::mem::address_space::Placement;
use crate::mem::user::{
    Access, UserCStr, UserPtr, UserSlice, copy_from_user, copy_to_user, read_cstr,
};
use crate::mem::vma::{MMAP_MIN_ADDR, VMA, VMAInfo};
use crate::system::{block_manager, root_filesystem};
use crate::threading::{current_address_space, process};
use crate::user_program::syscall::{
    Dirent64, Errno, MAP_ANONYMOUS, MAP_FIXED, MAP_PRIVATE, O_ACCMODE, O_APPEND, O_CLOEXEC,
    O_CREAT, O_DIRECTORY, O_EXCL, O_RDONLY, O_RDWR, O_TRUNC, O_WRONLY, PROT_EXEC, PROT_NONE,
    PROT_READ, PROT_WRITE, S_IFCHR, S_IFIFO, SEEK_CUR, SEEK_END, SEEK_SET, Stat, zeroed_buffer,
};
use crate::vfs::tempfs::TempFS;
use alloc::string::String;
use alloc::sync::Arc;
use core::alloc::AllocError;
use core::ops::Range;
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, USER_TOP};
use kidneyos_shared::paging::PageFlags;

/// The size of the longest path, with its NUL byte (as on Linux).
pub const PATH_MAX: usize = 4096;

/// The most bytes that one `read`, `write` or `getdents64` moves.
const MAX_TRANSFER: usize = 128 << 10;

/// Copies the path at user address `addr`. Returns `bad_utf8` if it is not
/// UTF-8.
pub(crate) fn read_path(addr: usize, bad_utf8: Errno) -> Result<String, Errno> {
    let bytes = read_cstr(UserCStr::new(addr), PATH_MAX - 1)?;
    String::from_utf8(bytes).map_err(|_| bad_utf8)
}

/// A file descriptor argument. One that doesn't fit is never open.
fn fd_arg(fd: usize) -> Result<FileDescriptor, Errno> {
    FileDescriptor::try_from(fd).map_err(|_| Errno::EBADF)
}

/// Runs `f` on the file of the running process's descriptor `fd`, with no lock
/// held.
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

/// Gives `file` the lowest free descriptor of the running process. Closes
/// `file` if there is none.
fn install(file: OpenFile, close_on_exec: bool) -> Result<usize, Errno> {
    let file = Arc::new(file);
    let result = process::current()
        .pcb
        .lock()
        .fds
        .insert(file.clone(), close_on_exec);
    // This closes the file if the insert failed.
    let closed = put_file(file);
    let fd = result?;
    closed?;
    Ok(fd_result(fd))
}

/// A new file descriptor as a system call result.
fn fd_result(fd: FileDescriptor) -> usize {
    usize::try_from(fd).expect("new file descriptors are not negative")
}

/// The options in the `flags` of `open`, without `O_CLOEXEC`.
fn open_options(flags: i32) -> Result<OpenOptions, Errno> {
    const KNOWN: i32 = O_ACCMODE | O_CREAT | O_EXCL | O_TRUNC | O_APPEND | O_DIRECTORY | O_CLOEXEC;
    if flags & !KNOWN != 0 {
        return Err(Errno::EINVAL);
    }
    let (read, write) = match flags & O_ACCMODE {
        O_RDONLY => (true, false),
        O_WRONLY => (false, true),
        O_RDWR => (true, true),
        _ => return Err(Errno::EINVAL),
    };
    let create = match (flags & O_CREAT != 0, flags & O_EXCL != 0) {
        (false, _) => Create::Never,
        (true, false) => Create::IfMissing,
        (true, true) => Create::New,
    };
    let directory = flags & O_DIRECTORY != 0;
    if directory && create != Create::Never {
        // `open` can't create a directory.
        return Err(Errno::EINVAL);
    }
    Ok(OpenOptions {
        access: FileAccess {
            read,
            write,
            append: flags & O_APPEND != 0,
        },
        create,
        truncate: flags & O_TRUNC != 0,
        directory,
    })
}

pub fn open(path: usize, flags: i32) -> Result<usize, Errno> {
    let options = open_options(flags)?;
    let path = read_path(path, Errno::ENOENT)?;
    let file = root_filesystem().lock().open(cwd(), &path, options)?;
    install(file, flags & O_CLOEXEC != 0)
}

pub fn read(fd: usize, buf: usize, count: usize) -> Result<usize, Errno> {
    let buf = UserSlice::<u8>::new(buf, count).truncate(MAX_TRANSFER);
    // A read from a pipe can't be undone.
    buf.check(Access::Write)?;
    let mut data = zeroed_buffer(buf.len())?;
    let n = with_file(fd, |file| Ok(fs::read(file, &mut data)?))?;
    copy_to_user(buf, &data[..n])?;
    Ok(n)
}

pub fn write(fd: usize, buf: usize, count: usize) -> Result<usize, Errno> {
    let buf = UserSlice::<u8>::new(buf, count).truncate(MAX_TRANSFER);
    let mut data = zeroed_buffer(buf.len())?;
    copy_from_user(&mut data, buf)?;
    with_file(fd, |file| Ok(fs::write(file, &data)?))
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
    // Nothing else changes the working directory without the PCB lock: the
    // process has only this thread.
    let mut cwd = me.pcb.lock().cwd.clone();
    root_filesystem().lock().chdir(&mut cwd, &path)?;
    me.pcb.lock().cwd = cwd;
    Ok(0)
}

/// Returns the size of the path, with its NUL byte.
pub fn getcwd(buf: usize, size: usize) -> Result<usize, Errno> {
    let mut path = root_filesystem().lock().path_of(cwd())?.into_bytes();
    path.push(0);
    if size < path.len() {
        return Err(Errno::ERANGE);
    }
    copy_to_user(UserSlice::new(buf, size), &path)?;
    Ok(path.len())
}

pub fn mkdir(path: usize) -> Result<usize, Errno> {
    let path = read_path(path, Errno::EINVAL)?;
    root_filesystem().lock().mkdir(cwd(), &path)?;
    Ok(0)
}

pub fn fstat(fd: usize, statbuf: usize) -> Result<usize, Errno> {
    let stat = with_file(fd, stat)?;
    UserPtr::<Stat>::new(statbuf).write(&stat)?;
    Ok(0)
}

/// The size of a page, as the best size for a transfer.
const BLOCK_SIZE: i64 = 4096;

/// The information that `fstat` gives for `file`.
fn stat(file: &OpenFile) -> Result<Stat, Errno> {
    /// Device 5:1, `/dev/console` on Linux.
    const CONSOLE_DEVICE: u64 = 5 << 8 | 1;

    let special = Stat {
        st_nlink: 1,
        st_blksize: BLOCK_SIZE,
        ..Stat::default()
    };
    match file {
        OpenFile::Console => Ok(Stat {
            st_mode: S_IFCHR | 0o600,
            st_rdev: CONSOLE_DEVICE,
            ..special
        }),
        OpenFile::PipeRead(_) | OpenFile::PipeWrite(_) => Ok(Stat {
            st_mode: S_IFIFO | 0o600,
            ..special
        }),
        OpenFile::Regular { fs, .. } => {
            let info = root_filesystem().lock().fstat(file)?;
            Ok(Stat {
                // Linux has no device 0.
                st_dev: u64::from(*fs) + 1,
                st_ino: info.inode.into(),
                st_nlink: info.nlink.into(),
                st_mode: info.r#type.mode(),
                st_size: info.size.cast_signed(),
                st_blocks: info.size.div_ceil(512).cast_signed(),
                ..special
            })
        }
    }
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

/// Fills `output` with [`Dirent64`]s and returns the number of bytes used.
pub fn getdents64(fd: usize, output: usize, size: usize) -> Result<usize, Errno> {
    if !output.is_multiple_of(align_of::<Dirent64>()) {
        return Err(Errno::EINVAL);
    }
    let output = UserSlice::<u8>::new(output, size).truncate(MAX_TRANSFER);
    // The call moves the offset of the directory.
    output.check(Access::Write)?;
    let mut data = zeroed_buffer(output.len())?;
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

pub fn ftruncate(fd: usize, size: i64) -> Result<usize, Errno> {
    let size = u64::try_from(size).map_err(|_| Errno::EINVAL)?;
    with_file(fd, |file| {
        Ok(root_filesystem().lock().ftruncate(file, size)?)
    })?;
    Ok(0)
}

pub fn umount2(target: usize, flags: i32) -> Result<usize, Errno> {
    if flags != 0 {
        return Err(Errno::EINVAL);
    }
    let target = read_path(target, Errno::ENOENT)?;
    root_filesystem().lock().unmount(cwd(), &target)?;
    Ok(0)
}

pub fn mount(
    source: usize,
    target: usize,
    file_system_type: usize,
    flags: usize,
) -> Result<usize, Errno> {
    if flags != 0 {
        return Err(Errno::EINVAL);
    }
    let target = read_path(target, Errno::EINVAL)?;
    let file_system_type = read_path(file_system_type, Errno::ENODEV)?;
    // A tmpfs has no source.
    let device = || block_device(&read_path(source, Errno::ENOENT)?);
    match file_system_type.as_str() {
        "tmpfs" => {
            root_filesystem()
                .lock()
                .mount(cwd(), &target, TempFS::new())?;
        }
        "fat" => {
            let fs = FatFS::new(device()?)?;
            root_filesystem().lock().mount(cwd(), &target, fs)?;
        }
        "vsfs" => {
            let fs = VSFS::new(device()?)?;
            root_filesystem().lock().mount(cwd(), &target, fs)?;
        }
        _ => return Err(Errno::ENODEV),
    }
    Ok(0)
}

/// The block device `name`, for example `hda1`.
fn block_device(name: &str) -> Result<Arc<Block>, Errno> {
    block_manager().read().by_name(name).ok_or(Errno::ENODEV)
}

pub fn dup(fd: usize) -> Result<usize, Errno> {
    let fd = fd_arg(fd)?;
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let file = pcb.fds.get(fd)?;
    // If the insert fails, dropping the clone does not close the file: `fd`
    // still refers to it.
    Ok(fd_result(pcb.fds.insert(file, false)?))
}

/// Makes `new` refer to the file of `old`, and returns `new`.
pub fn dup2(old: usize, new: usize) -> Result<usize, Errno> {
    if old == new {
        // The descriptor doesn't change, but must be open.
        let fd = fd_arg(old)?;
        let file = process::current().pcb.lock().fds.get(fd)?;
        put_file(file)?;
        return Ok(new);
    }
    dup3(old, new, 0)
}

/// [`dup2`], with `O_CLOEXEC` in `flags`. `old` and `new` can't be the same.
pub fn dup3(old: usize, new: usize, flags: i32) -> Result<usize, Errno> {
    let close_on_exec = close_on_exec_flag(flags)?;
    if old == new {
        return Err(Errno::EINVAL);
    }
    let (old, new) = (fd_arg(old)?, fd_arg(new)?);
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let file = pcb.fds.get(old)?;
    let replaced = pcb.fds.insert_at(new, file, close_on_exec)?;
    drop(pcb);
    if let Some(replaced) = replaced {
        put_file(replaced)?;
    }
    Ok(fd_result(new))
}

/// Whether `flags` has `O_CLOEXEC`. Other flags give `EINVAL`.
fn close_on_exec_flag(flags: i32) -> Result<bool, Errno> {
    match flags {
        0 => Ok(false),
        O_CLOEXEC => Ok(true),
        _ => Err(Errno::EINVAL),
    }
}

/// Writes the two new file descriptors to `fds`, an `int[2]` in C.
pub fn pipe2(fds: usize, flags: i32) -> Result<usize, Errno> {
    let close_on_exec = close_on_exec_flag(flags)?;
    let fds = UserSlice::<i32>::new(fds, 2);
    // The descriptors must not stay open if the process can't get them.
    fds.check(Access::Write)?;
    let (read_end, write_end) = OpenFile::pipe();
    let me = process::current();
    let mut pcb = me.pcb.lock();
    let read_fd = pcb.fds.insert(Arc::new(read_end), close_on_exec)?;
    let write_fd = match pcb.fds.insert(Arc::new(write_end), close_on_exec) {
        Ok(fd) => fd,
        Err(errno) => {
            let read_end = pcb.fds.remove(read_fd);
            drop(pcb);
            drop(read_end);
            return Err(errno);
        }
    };
    drop(pcb);
    copy_to_user(fds, &[i32::from(read_fd), i32::from(write_fd)])?;
    Ok(0)
}

/// The `flags` of `mmap` that the kernel supports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MmapFlags {
    fixed: bool,
    anonymous: bool,
}

impl MmapFlags {
    /// Checks the flags of `mmap`. `MAP_PRIVATE` is required: there are no
    /// shared mappings.
    fn parse(flags: i32) -> Result<Self, Errno> {
        if flags & !(MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS) != 0 || flags & MAP_PRIVATE == 0 {
            return Err(Errno::EINVAL);
        }
        Ok(Self {
            fixed: flags & MAP_FIXED != 0,
            anonymous: flags & MAP_ANONYMOUS != 0,
        })
    }
}

/// The flags of the pages of a mapping with the protection `prot`, or `None`
/// for `PROT_NONE`. x86 has no pages that can be written or executed but not
/// read, so `PROT_WRITE` and `PROT_EXEC` include `PROT_READ`.
fn page_flags(prot: i32) -> Result<Option<PageFlags>, Errno> {
    if prot & !(PROT_READ | PROT_WRITE | PROT_EXEC) != 0 {
        return Err(Errno::EINVAL);
    }
    match (prot & PROT_WRITE != 0, prot & PROT_EXEC != 0) {
        (true, true) => Err(Errno::EACCES),
        (true, false) => Ok(Some(PageFlags::USER_WRITE)),
        (false, true) => Ok(Some(PageFlags::USER_EXEC)),
        (false, false) if prot == PROT_NONE => Ok(None),
        (false, false) => Ok(Some(PageFlags::USER_READ)),
    }
}

/// The VMA of a mapping of `length` bytes that contains `info`. Without
/// `flags`, nothing can access it, so it doesn't need `info`.
fn mapping_vma(info: VMAInfo, length: usize, flags: Option<PageFlags>) -> VMA {
    match flags {
        Some(flags) => VMA::new(info, length, flags),
        None => VMA::new(VMAInfo::Guard, length, PageFlags::USER_READ),
    }
}

/// Where `mmap` places `length` bytes (a whole number of pages) for `addr`.
fn placement(addr: usize, length: usize, flags: MmapFlags) -> Result<Placement, Errno> {
    if !flags.fixed {
        return Ok(Placement::Hint(addr));
    }
    if !addr.is_multiple_of(PAGE_FRAME_SIZE) {
        return Err(Errno::EINVAL);
    }
    if !addr.checked_add(length).is_some_and(|end| end <= USER_TOP) {
        return Err(Errno::ENOMEM);
    }
    if addr < MMAP_MIN_ADDR {
        return Err(Errno::EPERM);
    }
    Ok(Placement::Fixed(addr))
}

/// Maps `length` bytes of the file `fd`, from `offset` on, or zeroes with
/// `MAP_ANONYMOUS`, and returns the address of the mapping. `addr` is a hint,
/// or the address with `MAP_FIXED`.
pub fn mmap(
    addr: usize,
    length: usize,
    prot: i32,
    flags: i32,
    fd: i32,
    offset: i64,
) -> Result<usize, Errno> {
    let flags = MmapFlags::parse(flags)?;
    let page_flags = page_flags(prot)?;
    if length == 0 {
        return Err(Errno::EINVAL);
    }
    let length = length
        .checked_next_multiple_of(PAGE_FRAME_SIZE)
        .filter(|&length| length <= USER_TOP)
        .ok_or(Errno::ENOMEM)?;
    // The offset must be a whole number of pages.
    let offset = u64::try_from(offset)
        .ok()
        .filter(|offset| offset.is_multiple_of(PAGE_FRAME_SIZE as u64))
        .ok_or(Errno::EINVAL)?;
    let placement = placement(addr, length, flags)?;
    let space = current_address_space();
    if flags.anonymous {
        let vma = mapping_vma(VMAInfo::Anonymous, length, page_flags);
        // MAP_FIXED can replace a file mapping. Lock order: root file
        // system, then address space.
        let mut root = root_filesystem().lock();
        return space
            .mmap(placement, vma, |refs| root.update_file_refs(refs))
            .ok_or(Errno::ENOMEM);
    }
    let fd = usize::try_from(fd).map_err(|_| Errno::EBADF)?;
    with_file(fd, |file| {
        // Lock order: root file system, then address space.
        let mut root = root_filesystem().lock();
        let info = root.file_mapping(file, offset)?;
        let vma = mapping_vma(info, length, page_flags);
        space
            .mmap(placement, vma, |refs| root.update_file_refs(refs))
            .ok_or(Errno::ENOMEM)
    })
}

/// Removes the mappings in the `length` bytes (rounded up to a page) from
/// `addr`, which is page-aligned. Succeeds if nothing is mapped there.
pub fn munmap(addr: usize, length: usize) -> Result<(), Errno> {
    let range = munmap_range(addr, length)?;
    let space = current_address_space();
    // Lock order: root file system, then address space.
    let mut root = root_filesystem().lock();
    space
        .unmap(range, |refs| root.update_file_refs(refs))
        .map_err(|AllocError| Errno::ENOMEM)
}

/// Checks the arguments of `munmap`, and returns its range of pages.
fn munmap_range(addr: usize, length: usize) -> Result<Range<usize>, Errno> {
    if !addr.is_multiple_of(PAGE_FRAME_SIZE) || length == 0 {
        return Err(Errno::EINVAL);
    }
    length
        .checked_next_multiple_of(PAGE_FRAME_SIZE)
        .and_then(|length| addr.checked_add(length))
        .filter(|&end| end <= USER_TOP)
        .map(|end| addr..end)
        .ok_or(Errno::EINVAL)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user_program::syscall::MAP_SHARED;

    const PAGE: usize = PAGE_FRAME_SIZE;

    #[test]
    fn open_flags() {
        assert_eq!(open_options(O_RDONLY), Ok(OpenOptions::READ));
        assert_eq!(
            open_options(O_RDWR | O_CLOEXEC),
            Ok(OpenOptions::READ_WRITE)
        );
        assert_eq!(open_options(O_RDWR | O_CREAT), Ok(OpenOptions::CREATE));
        let options = open_options(O_WRONLY | O_CREAT | O_EXCL | O_TRUNC | O_APPEND).unwrap();
        assert_eq!((options.access.read, options.access.write), (false, true));
        assert!(options.access.append && options.truncate);
        assert_eq!(options.create, Create::New);
        // Without `O_CREAT`, `O_EXCL` has no effect.
        assert_eq!(open_options(O_EXCL), Ok(OpenOptions::READ));
        for flags in [O_ACCMODE, O_CREAT | O_DIRECTORY, 0o4000, -1] {
            assert_eq!(open_options(flags), Err(Errno::EINVAL), "{flags:#o}");
        }
    }

    #[test]
    fn mmap_needs_map_private_and_known_flags() {
        let flags = |fixed, anonymous| Ok(MmapFlags { fixed, anonymous });
        assert_eq!(MmapFlags::parse(MAP_PRIVATE), flags(false, false));
        assert_eq!(
            MmapFlags::parse(MAP_PRIVATE | MAP_FIXED),
            flags(true, false)
        );
        assert_eq!(
            MmapFlags::parse(MAP_PRIVATE | MAP_ANONYMOUS),
            flags(false, true)
        );
        assert_eq!(
            MmapFlags::parse(MAP_PRIVATE | MAP_FIXED | MAP_ANONYMOUS),
            flags(true, true)
        );
        for flags in [
            0,
            MAP_FIXED,
            MAP_ANONYMOUS,
            MAP_SHARED,
            MAP_SHARED | MAP_PRIVATE,
            MAP_SHARED | MAP_ANONYMOUS,
            MAP_PRIVATE | 0x4000,
        ] {
            assert_eq!(MmapFlags::parse(flags), Err(Errno::EINVAL), "{flags:#X}");
        }
    }

    #[test]
    fn a_page_is_writable_or_executable() {
        const WRITE: PageFlags = PageFlags::USER_WRITE;
        const EXEC: PageFlags = PageFlags::USER_EXEC;
        assert_eq!(page_flags(PROT_NONE), Ok(None));
        assert_eq!(page_flags(PROT_READ), Ok(Some(PageFlags::USER_READ)));
        assert_eq!(page_flags(PROT_WRITE), Ok(Some(WRITE)));
        assert_eq!(page_flags(PROT_READ | PROT_WRITE), Ok(Some(WRITE)));
        assert_eq!(page_flags(PROT_EXEC), Ok(Some(EXEC)));
        assert_eq!(page_flags(PROT_READ | PROT_EXEC), Ok(Some(EXEC)));
        assert_eq!(page_flags(PROT_WRITE | PROT_EXEC), Err(Errno::EACCES));
        assert_eq!(page_flags(8), Err(Errno::EINVAL));
    }

    #[test]
    fn a_hint_can_be_any_address() {
        let hint = MmapFlags {
            fixed: false,
            anonymous: false,
        };
        for addr in [0, 1, PAGE + 1, USER_TOP, usize::MAX] {
            assert_eq!(placement(addr, PAGE, hint), Ok(Placement::Hint(addr)));
        }
    }

    #[test]
    fn a_fixed_address_must_be_valid() {
        let fixed = MmapFlags {
            fixed: true,
            anonymous: false,
        };
        assert_eq!(
            placement(MMAP_MIN_ADDR, PAGE, fixed),
            Ok(Placement::Fixed(MMAP_MIN_ADDR))
        );
        assert_eq!(
            placement(USER_TOP - PAGE, PAGE, fixed),
            Ok(Placement::Fixed(USER_TOP - PAGE))
        );
        assert_eq!(
            placement(MMAP_MIN_ADDR + 1, PAGE, fixed),
            Err(Errno::EINVAL)
        );
        assert_eq!(placement(0, PAGE, fixed), Err(Errno::EPERM));
        assert_eq!(
            placement(MMAP_MIN_ADDR - PAGE, PAGE, fixed),
            Err(Errno::EPERM)
        );
        assert_eq!(
            placement(USER_TOP - PAGE, 2 * PAGE, fixed),
            Err(Errno::ENOMEM)
        );
        assert_eq!(
            placement(usize::MAX & !(PAGE - 1), 2 * PAGE, fixed),
            Err(Errno::ENOMEM)
        );
    }

    #[test]
    fn munmap_needs_an_aligned_range_in_the_user_half() {
        assert_eq!(munmap_range(PAGE, 1), Ok(PAGE..2 * PAGE));
        assert_eq!(munmap_range(0, USER_TOP), Ok(0..USER_TOP));
        assert_eq!(munmap_range(PAGE + 1, PAGE), Err(Errno::EINVAL));
        assert_eq!(munmap_range(PAGE, 0), Err(Errno::EINVAL));
        assert_eq!(munmap_range(USER_TOP - PAGE, 2 * PAGE), Err(Errno::EINVAL));
        assert_eq!(munmap_range(USER_TOP, PAGE), Err(Errno::EINVAL));
        assert_eq!(munmap_range(PAGE, usize::MAX), Err(Errno::EINVAL));
    }
}
