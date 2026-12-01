// syscall constants and types
// These are in a separate file so that both the kernel code and userspace libc can include/use them.

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Stat {
    pub inode: u32,
    pub nlink: u32,
    pub size: u64,
    pub r#type: u8,
    /// Always zero. (It makes the padding explicit, so that the kernel
    /// never copies uninitialized bytes to user memory.)
    pub _padding: [u8; 7],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Dirent {
    /// Opaque offset value to be used with seekdir.
    pub offset: i64,
    pub inode: u32,
    /// Length of this directory entry in bytes.
    pub reclen: u16,
    pub r#type: u8,
    /// Null-terminated file name
    pub name: [u8; 0],
}

/// A time, for `clock_gettime` and `nanosleep`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

pub const O_CREATE: usize = 0x40;

pub const SEEK_SET: i32 = 0;
pub const SEEK_CUR: i32 = 1;
pub const SEEK_END: i32 = 2;

/// An error number, with the values Linux uses. A system call that fails
/// returns `-errno` in rax.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Errno {
    /// No such file or directory.
    ENOENT = 2,
    /// I/O error.
    EIO = 5,
    /// Exec format error.
    ENOEXEC = 8,
    /// Bad file descriptor.
    EBADF = 9,
    /// No child process (to wait for).
    ECHILD = 10,
    /// Out of memory.
    ENOMEM = 12,
    /// Bad address.
    EFAULT = 14,
    /// Device or resource busy.
    EBUSY = 16,
    /// File exists.
    EEXIST = 17,
    /// Cross-device link.
    EXDEV = 18,
    /// No such device.
    ENODEV = 19,
    /// Not a directory.
    ENOTDIR = 20,
    /// Is a directory.
    EISDIR = 21,
    /// Invalid argument.
    EINVAL = 22,
    /// Too many open files.
    EMFILE = 24,
    /// No space left on device.
    ENOSPC = 28,
    /// Illegal seek.
    ESPIPE = 29,
    /// Read-only file system.
    EROFS = 30,
    /// Too many links.
    EMLINK = 31,
    /// Broken pipe.
    EPIPE = 32,
    /// Result out of range.
    ERANGE = 34,
    /// File name too long.
    ENAMETOOLONG = 36,
    /// Function not implemented.
    ENOSYS = 38,
    /// Directory not empty.
    ENOTEMPTY = 39,
    /// Too many levels of symbolic links.
    ELOOP = 40,
}

impl Errno {
    /// Every error number.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::ENOENT,
            Self::EIO,
            Self::ENOEXEC,
            Self::EBADF,
            Self::ECHILD,
            Self::ENOMEM,
            Self::EFAULT,
            Self::EBUSY,
            Self::EEXIST,
            Self::EXDEV,
            Self::ENODEV,
            Self::ENOTDIR,
            Self::EISDIR,
            Self::EINVAL,
            Self::EMFILE,
            Self::ENOSPC,
            Self::ESPIPE,
            Self::EROFS,
            Self::EMLINK,
            Self::EPIPE,
            Self::ERANGE,
            Self::ENAMETOOLONG,
            Self::ENOSYS,
            Self::ENOTEMPTY,
            Self::ELOOP,
        ]
    }

    /// The error with the number `value`, if there is one.
    #[must_use]
    pub const fn from_i32(value: i32) -> Option<Self> {
        Some(match value {
            2 => Self::ENOENT,
            5 => Self::EIO,
            8 => Self::ENOEXEC,
            9 => Self::EBADF,
            10 => Self::ECHILD,
            12 => Self::ENOMEM,
            14 => Self::EFAULT,
            16 => Self::EBUSY,
            17 => Self::EEXIST,
            18 => Self::EXDEV,
            19 => Self::ENODEV,
            20 => Self::ENOTDIR,
            21 => Self::EISDIR,
            22 => Self::EINVAL,
            24 => Self::EMFILE,
            28 => Self::ENOSPC,
            29 => Self::ESPIPE,
            30 => Self::EROFS,
            31 => Self::EMLINK,
            32 => Self::EPIPE,
            34 => Self::ERANGE,
            36 => Self::ENAMETOOLONG,
            38 => Self::ENOSYS,
            39 => Self::ENOTEMPTY,
            40 => Self::ELOOP,
            _ => return None,
        })
    }
}

impl Errno {
    /// The error number.
    #[must_use]
    pub const fn as_i32(self) -> i32 {
        self as i32
    }

    /// What a system call returns for this error: `-errno`.
    #[must_use]
    pub const fn to_result(self) -> isize {
        -(self as isize)
    }

    /// The error that a system call's (negative) result stands for, if it is
    /// one.
    #[must_use]
    pub fn from_result(result: isize) -> Option<Self> {
        let value = i32::try_from(result.checked_neg()?).ok()?;
        if value <= 0 {
            return None;
        }
        Self::from_i32(value)
    }
}

impl TryFrom<i32> for Errno {
    type Error = i32;

    fn try_from(value: i32) -> Result<Self, i32> {
        Self::from_i32(value).ok_or(value)
    }
}

impl From<Errno> for i32 {
    fn from(errno: Errno) -> Self {
        errno.as_i32()
    }
}

// Deprecated aliases of the `Errno` values, until their callers move to it.
// (cbindgen leaves them out: in C, the enum's constants have these names.)
pub const ENOENT: isize = Errno::ENOENT as isize;
pub const EIO: isize = Errno::EIO as isize;
pub const ENOEXEC: isize = Errno::ENOEXEC as isize;
pub const EBADF: isize = Errno::EBADF as isize;
pub const ENOMEM: isize = Errno::ENOMEM as isize;
pub const EFAULT: isize = Errno::EFAULT as isize;
pub const EBUSY: isize = Errno::EBUSY as isize;
pub const EEXIST: isize = Errno::EEXIST as isize;
pub const EXDEV: isize = Errno::EXDEV as isize;
pub const ENODEV: isize = Errno::ENODEV as isize;
pub const ENOTDIR: isize = Errno::ENOTDIR as isize;
pub const EISDIR: isize = Errno::EISDIR as isize;
pub const EINVAL: isize = Errno::EINVAL as isize;
pub const EMFILE: isize = Errno::EMFILE as isize;
pub const ENOSPC: isize = Errno::ENOSPC as isize;
pub const ESPIPE: isize = Errno::ESPIPE as isize;
pub const EROFS: isize = Errno::EROFS as isize;
pub const EMLINK: isize = Errno::EMLINK as isize;
pub const EPIPE: isize = Errno::EPIPE as isize;
pub const ERANGE: isize = Errno::ERANGE as isize;
pub const ENOSYS: isize = Errno::ENOSYS as isize;
pub const ENOTEMPTY: isize = Errno::ENOTEMPTY as isize;
pub const ELOOP: isize = Errno::ELOOP as isize;

pub const SYS_EXIT: usize = 0x1;
pub const SYS_FORK: usize = 0x2;
pub const SYS_READ: usize = 0x3;
pub const SYS_WRITE: usize = 0x4;
pub const SYS_OPEN: usize = 0x5;
pub const SYS_CLOSE: usize = 0x6;
pub const SYS_WAITPID: usize = 0x7;
pub const SYS_LINK: usize = 0x9;
pub const SYS_UNLINK: usize = 0x0a;
pub const SYS_EXECVE: usize = 0x0b;
pub const SYS_CHDIR: usize = 0xc;
pub const SYS_GETPID: usize = 0x14;
pub const SYS_MOUNT: usize = 0x15;
pub const SYS_UNMOUNT: usize = 0x16;
pub const SYS_SYNC: usize = 0x24;
pub const SYS_RENAME: usize = 0x26;
pub const SYS_MKDIR: usize = 0x27;
pub const SYS_RMDIR: usize = 0x28;
pub const SYS_DUP: usize = 0x29;
pub const SYS_PIPE: usize = 0x2A;
pub const SYS_DUP2: usize = 0x3F;
pub const SYS_GETPPID: usize = 0x40;
pub const SYS_SYMLINK: usize = 0x53;
pub const SYS_MMAP: usize = 0x5a;
pub const SYS_FTRUNCATE: usize = 0x5d;
pub const SYS_FSTAT: usize = 0x6c;
/// `lseek(fd, offset, whence)`, which returns the new offset. (The number is
/// i386 Linux's `_llseek`, which passes the offset by pointer.)
pub const SYS_LSEEK: usize = 0x8c;
pub const SYS_GETDENTS: usize = 0x8d;
pub const SYS_NANOSLEEP: usize = 0xa2;
pub const SYS_SCHED_YIELD: usize = 0x9e;
pub const SYS_GETCWD: usize = 0xb7;
pub const SYS_CLOCK_GETTIME: usize = 0x109;
pub const SYS_GETRANDOM: usize = 0x163;

pub const S_REGULAR_FILE: u8 = 1;
pub const S_SYMLINK: u8 = 2;
pub const S_DIRECTORY: u8 = 3;

pub const CLOCK_REALTIME: usize = 0;
pub const CLOCK_MONOTONIC: usize = 1;

pub const PROT_READ: i32 = 1;
pub const PROT_WRITE: i32 = 2;
pub const PROT_EXEC: i32 = 4;
