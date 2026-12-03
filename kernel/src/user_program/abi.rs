//! The system call layouts that [`kidneyos_syscalls::defs`] has no type for.
//!
//! A [`Dirent`] ends in its name, so getdents writes the header here and then
//! the name.

use core::mem::{offset_of, size_of};
use kidneyos_syscalls::defs::Dirent;
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// The fields of a [`Dirent`] before its name.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, FromBytes, IntoBytes, Immutable)]
pub struct UserDirentHeader {
    pub offset: i64,
    pub inode: u32,
    pub reclen: u16,
    pub r#type: u8,
}

/// The offset of the name in a [`Dirent`].
pub const DIRENT_NAME_OFFSET: usize = offset_of!(Dirent, name);

const _: () = {
    assert!(size_of::<UserDirentHeader>() == DIRENT_NAME_OFFSET);
    assert!(offset_of!(UserDirentHeader, offset) == offset_of!(Dirent, offset));
    assert!(offset_of!(UserDirentHeader, inode) == offset_of!(Dirent, inode));
    assert!(offset_of!(UserDirentHeader, reclen) == offset_of!(Dirent, reclen));
    assert!(offset_of!(UserDirentHeader, r#type) == offset_of!(Dirent, r#type));
};
