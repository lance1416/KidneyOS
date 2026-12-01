//! Kernel copies of the system call structs that the kernel writes to user
//! memory.
//!
//! The structs in [`kidneyos_syscalls::defs`] don't derive the zerocopy
//! traits (that crate has no dependencies). The types here have the same
//! layouts, so that [`crate::mem::user`] can copy them and getdents can encode
//! its records safely. The `const` blocks check that the layouts agree.

#![deny(clippy::undocumented_unsafe_blocks, clippy::missing_safety_doc)]

use core::mem::{align_of, offset_of, size_of};
use kidneyos_syscalls::defs::{Dirent, Stat, Timespec};
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// The layout of [`Stat`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable)]
pub struct UserStat {
    pub inode: u32,
    pub nlink: u32,
    pub size: u64,
    pub r#type: u8,
    pub _padding: [u8; 7],
}

const _: () = {
    assert!(size_of::<UserStat>() == size_of::<Stat>());
    assert!(align_of::<UserStat>() == align_of::<Stat>());
    assert!(offset_of!(UserStat, inode) == offset_of!(Stat, inode));
    assert!(offset_of!(UserStat, nlink) == offset_of!(Stat, nlink));
    assert!(offset_of!(UserStat, size) == offset_of!(Stat, size));
    assert!(offset_of!(UserStat, r#type) == offset_of!(Stat, r#type));
    assert!(offset_of!(UserStat, _padding) == offset_of!(Stat, _padding));
};

/// The fields of a [`Dirent`] before its name, which starts right after
/// them (at [`DIRENT_NAME_OFFSET`]).
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, FromBytes, IntoBytes, Immutable)]
pub struct UserDirentHeader {
    pub offset: i64,
    pub inode: u32,
    pub reclen: u16,
    pub r#type: u8,
}

/// Where a [`Dirent`]'s name starts.
pub const DIRENT_NAME_OFFSET: usize = offset_of!(Dirent, name);

const _: () = {
    assert!(size_of::<UserDirentHeader>() == DIRENT_NAME_OFFSET);
    assert!(offset_of!(UserDirentHeader, offset) == offset_of!(Dirent, offset));
    assert!(offset_of!(UserDirentHeader, inode) == offset_of!(Dirent, inode));
    assert!(offset_of!(UserDirentHeader, reclen) == offset_of!(Dirent, reclen));
    assert!(offset_of!(UserDirentHeader, r#type) == offset_of!(Dirent, r#type));
};

/// The layout of [`Timespec`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, FromBytes, IntoBytes, Immutable)]
pub struct UserTimespec {
    pub tv_sec: i64,
    pub tv_nsec: i64,
}

const _: () = {
    assert!(size_of::<UserTimespec>() == size_of::<Timespec>());
    assert!(align_of::<UserTimespec>() == align_of::<Timespec>());
    assert!(offset_of!(UserTimespec, tv_sec) == offset_of!(Timespec, tv_sec));
    assert!(offset_of!(UserTimespec, tv_nsec) == offset_of!(Timespec, tv_nsec));
};

impl From<Timespec> for UserTimespec {
    fn from(time: Timespec) -> Self {
        Self {
            tv_sec: time.tv_sec,
            tv_nsec: time.tv_nsec,
        }
    }
}
