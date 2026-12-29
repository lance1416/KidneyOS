//! The numbers, constants, types and errors of the system calls.

/// Information about a file, for `fstat`: `struct stat` of x86_64 Linux.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "zerocopy",
    derive(
        zerocopy::FromBytes,
        zerocopy::IntoBytes,
        zerocopy::Immutable,
        zerocopy::KnownLayout
    )
)]
pub struct Stat {
    /// The file system of the file.
    pub st_dev: u64,
    pub st_ino: u64,
    /// The number of hard links.
    pub st_nlink: u64,
    /// The type (`S_IF*`) and the permissions of the file.
    pub st_mode: u32,
    pub st_uid: u32,
    pub st_gid: u32,
    /// Always zero.
    pub __pad0: u32,
    /// The device, for a device file.
    pub st_rdev: u64,
    /// The size in bytes.
    pub st_size: i64,
    pub st_blksize: i64,
    /// The size in blocks of 512 bytes.
    pub st_blocks: i64,
    /// KidneyOS keeps no file times: they are zero.
    pub st_atim: Timespec,
    pub st_mtim: Timespec,
    pub st_ctim: Timespec,
    /// Always zero.
    pub __unused: [i64; 3],
}

/// A directory entry, for `getdents64`: `struct linux_dirent64` of Linux.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Dirent64 {
    pub d_ino: u64,
    /// The offset of the next entry, for `lseek` with `SEEK_SET`.
    pub d_off: i64,
    /// The size of this entry in bytes, with its name.
    pub d_reclen: u16,
    /// The type of the file (`DT_*`).
    pub d_type: u8,
    /// The file name, which ends with a NUL byte.
    pub d_name: [u8; 0],
}

/// A time, for `clock_gettime` and `nanosleep`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(
    feature = "zerocopy",
    derive(
        zerocopy::FromBytes,
        zerocopy::IntoBytes,
        zerocopy::Immutable,
        zerocopy::KnownLayout
    )
)]
pub struct Timespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

// The layouts are part of the ABI.
const _: () = {
    use core::mem::{offset_of, size_of};
    assert!(size_of::<Stat>() == 144);
    assert!(offset_of!(Stat, st_ino) == 8);
    assert!(offset_of!(Stat, st_nlink) == 16);
    assert!(offset_of!(Stat, st_mode) == 24);
    assert!(offset_of!(Stat, st_rdev) == 40);
    assert!(offset_of!(Stat, st_size) == 48);
    assert!(offset_of!(Stat, st_blocks) == 64);
    assert!(offset_of!(Stat, st_atim) == 72);
    assert!(offset_of!(Stat, st_ctim) == 104);
    assert!(size_of::<Timespec>() == 16);
    assert!(offset_of!(Timespec, tv_nsec) == 8);
    assert!(size_of::<Dirent64>() == 24);
    assert!(offset_of!(Dirent64, d_off) == 8);
    assert!(offset_of!(Dirent64, d_reclen) == 16);
    assert!(offset_of!(Dirent64, d_type) == 18);
    assert!(offset_of!(Dirent64, d_name) == 19);
};

// One of these three says how `open` opens the file.
pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 0o1;
pub const O_RDWR: i32 = 0o2;
/// The bits of `O_RDONLY`, `O_WRONLY` and `O_RDWR`.
pub const O_ACCMODE: i32 = 0o3;
/// Create the file if it doesn't exist.
pub const O_CREAT: i32 = 0o100;
/// With `O_CREAT`: fail if the file exists.
pub const O_EXCL: i32 = 0o200;
/// Remove the contents of the file.
pub const O_TRUNC: i32 = 0o1000;
/// Move the offset to the end of the file before each write.
pub const O_APPEND: i32 = 0o2000;
/// Fail if the file is not a directory.
pub const O_DIRECTORY: i32 = 0o200_000;
/// Close the descriptor in a program that `execve` or `spawn` starts.
pub const O_CLOEXEC: i32 = 0o2_000_000;

pub const SEEK_SET: i32 = 0;
pub const SEEK_CUR: i32 = 1;
pub const SEEK_END: i32 = 2;

/// An error number, with the value that Linux uses. A system call that fails
/// returns `-errno`.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Errno {
    /// Operation not permitted.
    EPERM = 1,
    /// No such file or directory.
    ENOENT = 2,
    /// I/O error.
    EIO = 5,
    /// Argument list too long.
    E2BIG = 7,
    /// Exec format error.
    ENOEXEC = 8,
    /// Bad file descriptor.
    EBADF = 9,
    /// No child process.
    ECHILD = 10,
    /// Resource temporarily unavailable.
    EAGAIN = 11,
    /// Out of memory.
    ENOMEM = 12,
    /// Permission denied.
    EACCES = 13,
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
            Self::EPERM,
            Self::ENOENT,
            Self::EIO,
            Self::E2BIG,
            Self::ENOEXEC,
            Self::EBADF,
            Self::ECHILD,
            Self::EAGAIN,
            Self::ENOMEM,
            Self::EACCES,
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
    pub fn from_i32(value: i32) -> Option<Self> {
        Self::all()
            .iter()
            .copied()
            .find(|errno| errno.as_i32() == value)
    }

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

    /// The error that the result of a system call stands for, if it is one.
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

// The numbers are those of x86_64 Linux (see `docs/syscalls.md`).
pub const SYS_READ: usize = 0;
pub const SYS_WRITE: usize = 1;
pub const SYS_OPEN: usize = 2;
pub const SYS_CLOSE: usize = 3;
pub const SYS_FSTAT: usize = 5;
pub const SYS_LSEEK: usize = 8;
pub const SYS_MMAP: usize = 9;
pub const SYS_MUNMAP: usize = 11;
pub const SYS_PIPE: usize = 22;
pub const SYS_SCHED_YIELD: usize = 24;
pub const SYS_DUP: usize = 32;
pub const SYS_DUP2: usize = 33;
pub const SYS_NANOSLEEP: usize = 35;
pub const SYS_GETPID: usize = 39;
pub const SYS_FORK: usize = 57;
pub const SYS_EXECVE: usize = 59;
pub const SYS_EXIT: usize = 60;
pub const SYS_WAIT4: usize = 61;
pub const SYS_FTRUNCATE: usize = 77;
pub const SYS_GETCWD: usize = 79;
pub const SYS_CHDIR: usize = 80;
pub const SYS_RENAME: usize = 82;
pub const SYS_MKDIR: usize = 83;
pub const SYS_RMDIR: usize = 84;
pub const SYS_LINK: usize = 86;
pub const SYS_UNLINK: usize = 87;
pub const SYS_SYMLINK: usize = 88;
pub const SYS_GETPPID: usize = 110;
pub const SYS_SYNC: usize = 162;
pub const SYS_MOUNT: usize = 165;
pub const SYS_UMOUNT2: usize = 166;
pub const SYS_GETDENTS64: usize = 217;
pub const SYS_CLOCK_GETTIME: usize = 228;
pub const SYS_DUP3: usize = 292;
pub const SYS_PIPE2: usize = 293;
pub const SYS_GETRANDOM: usize = 318;
/// A call that only KidneyOS has.
pub const SYS_SPAWN: usize = 1000;
/// A call that only KidneyOS has.
pub const SYS_FRAMES_IN_USE: usize = 1001;

// The types of files, in `st_mode`.
/// The bits of the type.
pub const S_IFMT: u32 = 0o170_000;
/// A pipe.
pub const S_IFIFO: u32 = 0o010_000;
/// A character device: the console.
pub const S_IFCHR: u32 = 0o020_000;
pub const S_IFDIR: u32 = 0o040_000;
pub const S_IFREG: u32 = 0o100_000;
/// A symbolic link.
pub const S_IFLNK: u32 = 0o120_000;

// The types of files, in `d_type`.
pub const DT_DIR: u8 = 4;
pub const DT_REG: u8 = 8;
/// A symbolic link.
pub const DT_LNK: u8 = 10;

pub const CLOCK_REALTIME: i32 = 0;
pub const CLOCK_MONOTONIC: i32 = 1;
pub const CLOCK_MONOTONIC_RAW: i32 = 4;
pub const CLOCK_REALTIME_COARSE: i32 = 5;
pub const CLOCK_MONOTONIC_COARSE: i32 = 6;
pub const CLOCK_BOOTTIME: i32 = 7;

/// `waitpid` returns 0 if no child has exited.
pub const WNOHANG: i32 = 1;
/// No effect: no child stops.
pub const WUNTRACED: i32 = 2;
/// No effect: no child continues.
pub const WCONTINUED: i32 = 8;

// `getrandom` never blocks, so its flags have no effect.
pub const GRND_NONBLOCK: u32 = 1;
pub const GRND_RANDOM: u32 = 2;
pub const GRND_INSECURE: u32 = 4;

/// The types of the entries of the auxiliary vector, which follows `envp` on the
/// initial stack. Each entry is a type and a value of 8 bytes. `AT_NULL` ends
/// the vector.
pub const AT_NULL: usize = 0;
/// The address of the program headers.
pub const AT_PHDR: usize = 3;
/// The size of a program header.
pub const AT_PHENT: usize = 4;
/// The number of program headers.
pub const AT_PHNUM: usize = 5;
/// The page size.
pub const AT_PAGESZ: usize = 6;
/// The entry point.
pub const AT_ENTRY: usize = 9;
/// The user and group ids, which are always 0.
pub const AT_UID: usize = 11;
pub const AT_EUID: usize = 12;
pub const AT_GID: usize = 13;
pub const AT_EGID: usize = 14;
/// Not 0 if the program has more privileges than its parent. Always 0.
pub const AT_SECURE: usize = 23;
/// The address of 16 random bytes.
pub const AT_RANDOM: usize = 25;
/// The address of the path that started the program.
pub const AT_EXECFN: usize = 31;

/// Nothing can access the mapping.
pub const PROT_NONE: i32 = 0;
pub const PROT_READ: i32 = 1;
/// Includes `PROT_READ`.
pub const PROT_WRITE: i32 = 2;
/// Includes `PROT_READ`. `mmap` fails with `EACCES` for `PROT_WRITE | PROT_EXEC`.
pub const PROT_EXEC: i32 = 4;

/// Not supported: `mmap` fails with `EINVAL`.
pub const MAP_SHARED: i32 = 0x01;
/// Required: the mapping is a copy that only this process sees.
pub const MAP_PRIVATE: i32 = 0x02;
/// Map at the address, in place of what is there.
pub const MAP_FIXED: i32 = 0x10;
/// Map zeroes instead of a file. `mmap` ignores `fd`.
pub const MAP_ANONYMOUS: i32 = 0x20;
