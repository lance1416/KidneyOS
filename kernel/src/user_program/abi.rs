//! The system call layouts that [`kidneyos_syscalls::defs`] has no type for.
//!
//! A [`Dirent64`] ends in its name, so `getdents64` writes the header here and then
//! the name.

use core::mem::{offset_of, size_of};
use kidneyos_syscalls::defs::Dirent64;
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// The fields of a [`Dirent64`] before its name.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug, Default, FromBytes, IntoBytes, Immutable)]
pub struct UserDirentHeader {
    pub d_ino: u64,
    pub d_off: i64,
    pub d_reclen: u16,
    pub d_type: u8,
}

/// The offset of the name in a [`Dirent64`].
pub const DIRENT_NAME_OFFSET: usize = offset_of!(Dirent64, d_name);

const _: () = {
    assert!(size_of::<UserDirentHeader>() == DIRENT_NAME_OFFSET);
    assert!(offset_of!(UserDirentHeader, d_off) == offset_of!(Dirent64, d_off));
    assert!(offset_of!(UserDirentHeader, d_ino) == offset_of!(Dirent64, d_ino));
    assert!(offset_of!(UserDirentHeader, d_reclen) == offset_of!(Dirent64, d_reclen));
    assert!(offset_of!(UserDirentHeader, d_type) == offset_of!(Dirent64, d_type));
};
