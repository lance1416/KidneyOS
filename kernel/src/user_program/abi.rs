//! The system call layouts that [`kidneyos_syscalls::defs`] has no type for.
//!
//! The kernel copies `Stat` and `Timespec` to user memory as they are (with
//! that crate's `zerocopy` feature). A [`Dirent`] ends in its name, so
//! getdents encodes a record as the header here followed by the name. The
//! `const` block checks that the header's layout agrees with `Dirent`'s.

use core::mem::{offset_of, size_of};
use kidneyos_syscalls::defs::Dirent;
use zerocopy::{FromBytes, Immutable, IntoBytes};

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
