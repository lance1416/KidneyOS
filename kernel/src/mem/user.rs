//! Typed access to user memory.
//!
//! The kernel never holds a Rust reference into user memory: a user address
//! is a [`UserPtr`], [`UserSlice`] or [`UserCStr`], and the only ways to get
//! at what it points to are [`copy_from_user`], [`copy_to_user`] (and
//! [`UserPtr::read`] and [`UserPtr::write`], built on them) and
//! [`read_cstr`]. They copy between user memory and kernel buffers, and fail
//! with [`Errno::EFAULT`] if the user range is not all accessible.
//!
//! A request for zero bytes always succeeds without touching memory, even
//! with a null or misaligned pointer. Otherwise, a range is accessible if it
//! is not null, is aligned for its type, does not overflow, ends at or below
//! [`USER_TOP`], and every page it touches is mapped for user mode (and
//! writeable, for writes). A page that a VMA covers but that is not mapped
//! yet is faulted in first ([`fault_in_user_page`]), as a page fault in user
//! mode would do. If that fails, the copy fails with the fault's error:
//! [`Errno::EFAULT`] if no VMA covers the page, [`Errno::ENOMEM`] if there is
//! no free frame, or [`Errno::EIO`] if a mapped file can't be read.
//!
//! The range checks run against an [`AddressSpace`], so that they can be
//! tested on the host with a fake page table; the kernel uses the running
//! thread's ([`CurrentAddressSpace`]).
//!
//! Lock rule: to check the page tables, the user copies take `running_thread`
//! and then the running thread's address space, one at a time and briefly.
//! To fault a page in, they take the locks of [`fault_in_user_page`]: the
//! PCB, and the root file system for a memory-mapped file, so they may
//! sleep. Callers must not hold any kernel lock while they copy: copy into a
//! kernel buffer first, or after the lock is released.

use crate::arch;
use crate::mem::vma::{FaultError, fault_in_user_page};
use crate::threading::current_address_space;
use crate::user_program::syscall::Errno;
use alloc::vec::Vec;
use core::marker::PhantomData;
use core::mem::{align_of, size_of};
use kidneyos_shared::mem::{PAGE_FRAME_SIZE, USER_TOP};
use zerocopy::{FromBytes, Immutable, IntoBytes};

/// Whether user memory is read or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// The view of an address space that the user copies need.
pub trait AddressSpace {
    /// Returns whether user mode may access the page that starts at `page`
    /// (which is page-aligned and below [`USER_TOP`]) for `access`.
    fn user_can_access(&self, page: usize, access: Access) -> bool;

    /// Maps the page that starts at `page` (page-aligned and below
    /// [`USER_TOP`]) from the VMA that covers it, if it isn't mapped yet.
    fn fault_in(&self, page: usize) -> Result<(), FaultError>;

    /// Copies `dst.len()` bytes from user address `addr` into `dst`.
    ///
    /// # Safety
    ///
    /// [`check_range`] must have accepted `addr..addr + dst.len()` for
    /// [`Access::Read`] in this address space, with nothing unmapped since.
    unsafe fn read_bytes(&self, addr: usize, dst: &mut [u8]);

    /// Copies `src` to user address `addr`.
    ///
    /// # Safety
    ///
    /// [`check_range`] must have accepted `addr..addr + src.len()` for
    /// [`Access::Write`] in this address space, with nothing unmapped since.
    unsafe fn write_bytes(&self, addr: usize, src: &[u8]);
}

/// Checks that the `len` bytes at user address `addr` can be accessed: see
/// the [module documentation](self). `align` is the alignment of the type
/// they hold.
pub fn check_range(
    space: &impl AddressSpace,
    addr: usize,
    len: usize,
    align: usize,
    access: Access,
) -> Result<(), Errno> {
    if len == 0 {
        return Ok(());
    }
    if addr == 0 || !addr.is_multiple_of(align) {
        return Err(Errno::EFAULT);
    }
    let end = addr.checked_add(len).ok_or(Errno::EFAULT)?;
    if end > USER_TOP {
        return Err(Errno::EFAULT);
    }
    let mut page = addr - addr % PAGE_FRAME_SIZE;
    while page < end {
        if !space.user_can_access(page, access) {
            // Not mapped yet, or mapped without `access` (then faulting in
            // changes nothing).
            space.fault_in(page)?;
            if !space.user_can_access(page, access) {
                return Err(Errno::EFAULT);
            }
        }
        // No overflow: page < end <= USER_TOP.
        page += PAGE_FRAME_SIZE;
    }
    Ok(())
}

/// The address space of the running thread, whose page tables are the
/// active ones.
pub struct CurrentAddressSpace;

impl AddressSpace for CurrentAddressSpace {
    fn user_can_access(&self, page: usize, access: Access) -> bool {
        current_address_space()
            .lock()
            .can_access(page, access == Access::Write, true)
    }

    fn fault_in(&self, page: usize) -> Result<(), FaultError> {
        fault_in_user_page(page)
    }

    unsafe fn read_bytes(&self, addr: usize, dst: &mut [u8]) {
        let _access = UserAccess::begin();
        // SAFETY: The caller checked that the range is mapped and readable
        // for user mode in the running thread's page tables, which are the
        // active ones, and `_access` lets the kernel access user pages with
        // SMAP; so it can't fault. Mappings are only removed when an address
        // space is dropped, which the running thread's isn't (the thread
        // holds it). User memory is never a Rust object of the kernel's, so
        // the copy can't alias one; `dst` is kernel memory.
        unsafe {
            core::ptr::copy_nonoverlapping(addr as *const u8, dst.as_mut_ptr(), dst.len());
        }
    }

    unsafe fn write_bytes(&self, addr: usize, src: &[u8]) {
        let _access = UserAccess::begin();
        // SAFETY: As in `read_bytes`, with the range checked to be writeable.
        unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), addr as *mut u8, src.len());
        }
    }
}

/// While it lives, the kernel may access user pages with SMAP on: it sets AC
/// (`stac`), and its drop clears it (`clac`). Only the two copies above use
/// it, around nothing but the copy, as the AC rule requires (see
/// [`arch::allow_user_access`]). The copy doesn't fault or switch threads,
/// and calls only `memcpy` (which `copy_nonoverlapping` may become); an
/// interrupt in it runs with AC clear, and `iretq` sets it again.
///
/// It isn't `Send`: AC belongs to the CPU that runs the copy.
struct UserAccess(PhantomData<*mut ()>);

impl UserAccess {
    fn begin() -> Self {
        // SAFETY: The AC rule: the guard clears AC when it is dropped, at the
        // end of the copy that it was created for.
        unsafe { arch::allow_user_access() };
        Self(PhantomData)
    }
}

impl Drop for UserAccess {
    fn drop(&mut self) {
        arch::forbid_user_access();
    }
}

/// The byte length of `len` values of `T`.
fn byte_len<T>(len: usize) -> Result<usize, Errno> {
    len.checked_mul(size_of::<T>()).ok_or(Errno::EFAULT)
}

/// A user-space pointer to a `T`.
pub struct UserPtr<T> {
    addr: usize,
    _type: PhantomData<fn() -> T>,
}

impl<T> Clone for UserPtr<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for UserPtr<T> {}

impl<T> core::fmt::Debug for UserPtr<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "UserPtr({:#x})", self.addr)
    }
}

impl<T> UserPtr<T> {
    /// The pointer to user address `addr` (from a system call's arguments).
    pub const fn new(addr: usize) -> Self {
        Self {
            addr,
            _type: PhantomData,
        }
    }

    pub const fn addr(self) -> usize {
        self.addr
    }

    pub const fn is_null(self) -> bool {
        self.addr == 0
    }

    /// The pointer as a slice of one value.
    pub const fn as_slice(self) -> UserSlice<T> {
        UserSlice::new(self.addr, 1)
    }
}

impl<T: FromBytes + IntoBytes> UserPtr<T> {
    /// Copies the value from user memory.
    pub fn read(self) -> Result<T, Errno> {
        self.read_in(&CurrentAddressSpace)
    }

    /// [`read`](Self::read) in `space`.
    pub fn read_in(self, space: &impl AddressSpace) -> Result<T, Errno> {
        let mut value = T::new_zeroed();
        copy_from_user_in(space, core::slice::from_mut(&mut value), self.as_slice())?;
        Ok(value)
    }
}

impl<T: IntoBytes + Immutable> UserPtr<T> {
    /// Copies `value` to user memory.
    pub fn write(self, value: &T) -> Result<(), Errno> {
        self.write_in(&CurrentAddressSpace, value)
    }

    /// [`write`](Self::write) in `space`.
    pub fn write_in(self, space: &impl AddressSpace, value: &T) -> Result<(), Errno> {
        copy_to_user_in(space, self.as_slice(), core::slice::from_ref(value))
    }
}

/// `len` values of type `T` at a user-space address.
pub struct UserSlice<T> {
    addr: usize,
    len: usize,
    _type: PhantomData<fn() -> T>,
}

impl<T> Clone for UserSlice<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for UserSlice<T> {}

impl<T> core::fmt::Debug for UserSlice<T> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "UserSlice({:#x}, {})", self.addr, self.len)
    }
}

impl<T> UserSlice<T> {
    /// The `len` values at user address `addr` (from a system call's
    /// arguments).
    pub const fn new(addr: usize, len: usize) -> Self {
        Self {
            addr,
            len,
            _type: PhantomData,
        }
    }

    pub const fn addr(self) -> usize {
        self.addr
    }

    /// The number of values (not bytes).
    pub const fn len(self) -> usize {
        self.len
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    /// The first `len` values, or all of them if there are fewer.
    pub const fn truncate(self, len: usize) -> Self {
        Self::new(self.addr, if len < self.len { len } else { self.len })
    }

    /// Checks that the whole slice can be accessed for `access`, without
    /// accessing it: for a system call to fail early, before it does
    /// something that it can't undo.
    pub fn check(self, access: Access) -> Result<(), Errno> {
        self.check_in(&CurrentAddressSpace, access)
    }

    /// [`check`](Self::check) in `space`.
    pub fn check_in(self, space: &impl AddressSpace, access: Access) -> Result<(), Errno> {
        check_range(
            space,
            self.addr,
            byte_len::<T>(self.len)?,
            align_of::<T>(),
            access,
        )
    }
}

/// Copies `dst.len()` values from the start of `src` (in user memory) to
/// `dst`. Fails with [`Errno::EFAULT`] if they can't all be read, or if `src`
/// is shorter than `dst`.
pub fn copy_from_user<T: FromBytes + IntoBytes>(
    dst: &mut [T],
    src: UserSlice<T>,
) -> Result<(), Errno> {
    copy_from_user_in(&CurrentAddressSpace, dst, src)
}

/// [`copy_from_user`] in `space`.
pub fn copy_from_user_in<T: FromBytes + IntoBytes>(
    space: &impl AddressSpace,
    dst: &mut [T],
    src: UserSlice<T>,
) -> Result<(), Errno> {
    if dst.len() > src.len {
        return Err(Errno::EFAULT);
    }
    let dst = dst.as_mut_bytes();
    check_range(space, src.addr, dst.len(), align_of::<T>(), Access::Read)?;
    if !dst.is_empty() {
        // SAFETY: Just checked, with nothing in between.
        unsafe { space.read_bytes(src.addr, dst) };
    }
    Ok(())
}

/// Copies `src` to the start of `dst` (in user memory). Fails with
/// [`Errno::EFAULT`] if that can't all be written, or if `dst` is shorter
/// than `src`.
pub fn copy_to_user<T: IntoBytes + Immutable>(dst: UserSlice<T>, src: &[T]) -> Result<(), Errno> {
    copy_to_user_in(&CurrentAddressSpace, dst, src)
}

/// [`copy_to_user`] in `space`.
pub fn copy_to_user_in<T: IntoBytes + Immutable>(
    space: &impl AddressSpace,
    dst: UserSlice<T>,
    src: &[T],
) -> Result<(), Errno> {
    if src.len() > dst.len {
        return Err(Errno::EFAULT);
    }
    let src = src.as_bytes();
    check_range(space, dst.addr, src.len(), align_of::<T>(), Access::Write)?;
    if !src.is_empty() {
        // SAFETY: Just checked, with nothing in between.
        unsafe { space.write_bytes(dst.addr, src) };
    }
    Ok(())
}

/// A NUL-terminated string at a user-space address.
#[derive(Clone, Copy, Debug)]
pub struct UserCStr {
    addr: usize,
}

impl UserCStr {
    /// The string at user address `addr` (from a system call's arguments).
    pub const fn new(addr: usize) -> Self {
        Self { addr }
    }

    pub const fn addr(self) -> usize {
        self.addr
    }
}

/// Copies the string `src` from user memory, without its NUL. Fails with
/// [`Errno::EFAULT`] if a byte up to its NUL can't be read, and with
/// [`Errno::ENAMETOOLONG`] if it is longer than `max_len` bytes (not counting
/// the NUL). It never reads past the NUL or more than `max_len + 1` bytes.
pub fn read_cstr(src: UserCStr, max_len: usize) -> Result<Vec<u8>, Errno> {
    read_cstr_in(&CurrentAddressSpace, src, max_len)
}

/// [`read_cstr`] in `space`.
pub fn read_cstr_in(
    space: &impl AddressSpace,
    src: UserCStr,
    max_len: usize,
) -> Result<Vec<u8>, Errno> {
    let mut bytes = Vec::new();
    let mut addr = src.addr;
    // The string, with its NUL, must fit in max_len + 1 bytes.
    let limit = max_len.saturating_add(1);
    loop {
        // Read up to the end of the page (all of which is accessible if one
        // byte is), or to the limit.
        check_range(space, addr, 1, 1, Access::Read)?;
        let page_left = PAGE_FRAME_SIZE - addr % PAGE_FRAME_SIZE;
        let chunk = page_left.min(limit - bytes.len());
        let start = bytes.len();
        bytes.resize(start + chunk, 0);
        // SAFETY: `check_range` accepted addr's page, and the chunk doesn't
        // go past it.
        unsafe { space.read_bytes(addr, &mut bytes[start..]) };
        if let Some(nul) = bytes[start..].iter().position(|&byte| byte == 0) {
            bytes.truncate(start + nul);
            return Ok(bytes);
        }
        if bytes.len() >= limit {
            return Err(Errno::ENAMETOOLONG);
        }
        // No overflow: addr's page is below USER_TOP.
        addr += chunk;
    }
}

/// The error that a system call gives when a page of its user memory can't
/// be faulted in.
impl From<FaultError> for Errno {
    fn from(error: FaultError) -> Self {
        match error {
            FaultError::NotMapped => Errno::EFAULT,
            FaultError::OutOfMemory => Errno::ENOMEM,
            FaultError::Io => Errno::EIO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec;
    use core::cell::RefCell;

    const PAGE: usize = PAGE_FRAME_SIZE;

    #[test]
    fn fault_errors() {
        assert_eq!(Errno::from(FaultError::NotMapped), Errno::EFAULT);
        assert_eq!(Errno::from(FaultError::OutOfMemory), Errno::ENOMEM);
        assert_eq!(Errno::from(FaultError::Io), Errno::EIO);
    }

    /// A fake page table: pages that exist are readable, and writeable if
    /// they say so. Their contents live in the map. Lazy pages (with the
    /// writeable flag, or the fault's error) are mapped when faulted in.
    #[derive(Default)]
    struct FakeSpace {
        pages: RefCell<BTreeMap<usize, (bool, Vec<u8>)>>,
        lazy: BTreeMap<usize, Result<bool, FaultError>>,
        faults: RefCell<Vec<usize>>,
    }

    impl FakeSpace {
        fn map(self, page: usize, writeable: bool) -> Self {
            assert!(page.is_multiple_of(PAGE));
            self.pages
                .borrow_mut()
                .insert(page, (writeable, vec![0; PAGE]));
            self
        }

        fn lazy(mut self, page: usize, fault: Result<bool, FaultError>) -> Self {
            assert!(page.is_multiple_of(PAGE));
            self.lazy.insert(page, fault);
            self
        }

        fn poke(&self, addr: usize, bytes: &[u8]) {
            for (i, &byte) in bytes.iter().enumerate() {
                let a = addr + i;
                self.pages
                    .borrow_mut()
                    .get_mut(&(a - a % PAGE))
                    .expect("poke at an unmapped page")
                    .1[a % PAGE] = byte;
            }
        }

        fn peek(&self, addr: usize, len: usize) -> Vec<u8> {
            (addr..addr + len)
                .map(|a| self.pages.borrow()[&(a - a % PAGE)].1[a % PAGE])
                .collect()
        }
    }

    impl AddressSpace for FakeSpace {
        fn user_can_access(&self, page: usize, access: Access) -> bool {
            assert!(page.is_multiple_of(PAGE) && page < USER_TOP);
            self.pages
                .borrow()
                .get(&page)
                .is_some_and(|&(writeable, _)| access == Access::Read || writeable)
        }

        fn fault_in(&self, page: usize) -> Result<(), FaultError> {
            assert!(page.is_multiple_of(PAGE) && page < USER_TOP);
            self.faults.borrow_mut().push(page);
            let writeable = self
                .lazy
                .get(&page)
                .copied()
                .unwrap_or(Err(FaultError::NotMapped))?;
            self.pages
                .borrow_mut()
                .entry(page)
                .or_insert_with(|| (writeable, vec![0; PAGE]));
            Ok(())
        }

        unsafe fn read_bytes(&self, addr: usize, dst: &mut [u8]) {
            dst.copy_from_slice(&self.peek(addr, dst.len()));
        }

        unsafe fn write_bytes(&self, addr: usize, src: &[u8]) {
            // Writes to read-only pages would be a bug in the checks.
            for page in (addr - addr % PAGE..addr + src.len()).step_by(PAGE) {
                assert!(self.pages.borrow()[&page].0, "write to a read-only page");
            }
            self.poke(addr, src);
        }
    }

    fn check(space: &FakeSpace, addr: usize, len: usize, access: Access) -> Result<(), Errno> {
        check_range(space, addr, len, 1, access)
    }

    #[test]
    fn lazy_pages_are_faulted_in() {
        let space = FakeSpace::default()
            .map(PAGE, true)
            .lazy(2 * PAGE, Ok(true))
            .lazy(3 * PAGE, Ok(false));
        // Across a mapped and a lazy page: only the lazy one faults.
        copy_to_user_in(&space, UserSlice::new(2 * PAGE - 2, 4), &[1u8, 2, 3, 4]).unwrap();
        assert_eq!(space.peek(2 * PAGE - 2, 4), [1, 2, 3, 4]);
        assert_eq!(*space.faults.borrow(), [2 * PAGE]);
        // Mapped now: no second fault.
        let mut read = [0u8; 2];
        copy_from_user_in(&space, &mut read, UserSlice::new(2 * PAGE, 2)).unwrap();
        assert_eq!(read, [3, 4]);
        assert_eq!(space.faults.borrow().len(), 1);
        // A read-only lazy page can be read, but not written.
        assert_eq!(check(&space, 3 * PAGE, 1, Access::Read), Ok(()));
        assert_eq!(
            check(&space, 3 * PAGE, 1, Access::Write),
            Err(Errno::EFAULT)
        );
        let mut string = [0u8; 1];
        copy_from_user_in(&space, &mut string, UserSlice::new(3 * PAGE + 7, 1)).unwrap();
        assert_eq!(read_cstr_in(&space, UserCStr::new(3 * PAGE), 8), Ok(vec![]));
    }

    #[test]
    fn failed_faults_give_their_error() {
        let space = FakeSpace::default()
            .map(PAGE, true)
            .lazy(2 * PAGE, Err(FaultError::OutOfMemory))
            .lazy(3 * PAGE, Err(FaultError::Io));
        assert_eq!(
            check(&space, PAGE, PAGE + 1, Access::Read),
            Err(Errno::ENOMEM)
        );
        assert_eq!(check(&space, 3 * PAGE, 1, Access::Write), Err(Errno::EIO));
        // No VMA.
        assert_eq!(check(&space, 4 * PAGE, 1, Access::Read), Err(Errno::EFAULT));
        assert_eq!(*space.faults.borrow(), [2 * PAGE, 3 * PAGE, 4 * PAGE]);
    }

    #[test]
    fn zero_length_never_touches_memory() {
        let space = FakeSpace::default();
        for addr in [0, 1, USER_TOP, usize::MAX] {
            assert_eq!(check(&space, addr, 0, Access::Write), Ok(()));
            assert_eq!(
                copy_to_user_in(&space, UserSlice::<u8>::new(addr, 0), &[]),
                Ok(())
            );
            assert_eq!(
                copy_from_user_in(&space, &mut [], UserSlice::<u8>::new(addr, 0)),
                Ok(())
            );
            assert_eq!(
                UserSlice::<u64>::new(addr, 0).check_in(&space, Access::Read),
                Ok(())
            );
        }
        // An empty slice of a misaligned type is fine too.
        assert_eq!(
            copy_to_user_in(&space, UserSlice::<u32>::new(3, 5), &[]),
            Ok(())
        );
    }

    #[test]
    fn null_is_a_fault() {
        let space = FakeSpace::default().map(0, true);
        assert_eq!(check(&space, 0, 1, Access::Read), Err(Errno::EFAULT));
        assert_eq!(UserPtr::<u32>::new(0).read_in(&space), Err(Errno::EFAULT));
        // The rest of page 0 is fine.
        assert_eq!(check(&space, 1, PAGE - 1, Access::Write), Ok(()));
    }

    #[test]
    fn overflow_is_a_fault() {
        let space = FakeSpace::default().map(PAGE, true);
        assert_eq!(
            check(&space, PAGE, usize::MAX, Access::Read),
            Err(Errno::EFAULT)
        );
        assert_eq!(
            check(&space, usize::MAX, 2, Access::Read),
            Err(Errno::EFAULT)
        );
        // The byte length overflows.
        assert_eq!(
            UserSlice::<u64>::new(PAGE, usize::MAX / 4).check_in(&space, Access::Read),
            Err(Errno::EFAULT)
        );
    }

    #[test]
    fn user_top_edge() {
        let last = USER_TOP - PAGE;
        let space = FakeSpace::default().map(last, true);
        // Up to USER_TOP is fine…
        assert_eq!(check(&space, last, PAGE, Access::Write), Ok(()));
        assert_eq!(check(&space, USER_TOP - 1, 1, Access::Write), Ok(()));
        // …but not one byte past it, or anything at or above it.
        assert_eq!(
            check(&space, last, PAGE + 1, Access::Read),
            Err(Errno::EFAULT)
        );
        assert_eq!(check(&space, USER_TOP, 1, Access::Read), Err(Errno::EFAULT));
        assert_eq!(
            check(&space, usize::MAX - PAGE, 1, Access::Read),
            Err(Errno::EFAULT)
        );
    }

    #[test]
    fn unaligned_is_a_fault() {
        let space = FakeSpace::default().map(PAGE, true);
        assert_eq!(
            UserPtr::<u32>::new(PAGE + 2).read_in(&space),
            Err(Errno::EFAULT)
        );
        assert_eq!(
            UserPtr::<u64>::new(PAGE + 4).write_in(&space, &1),
            Err(Errno::EFAULT)
        );
        assert_eq!(UserPtr::<u32>::new(PAGE + 4).read_in(&space), Ok(0));
        // Bytes have no alignment.
        assert_eq!(UserPtr::<u8>::new(PAGE + 3).read_in(&space), Ok(0));
    }

    #[test]
    fn cross_page() {
        let space = FakeSpace::default().map(PAGE, true).map(2 * PAGE, true);
        let value = 0x1122_3344_5566_7788_u64;
        // Straddles the two pages.
        let ptr = UserPtr::<u64>::new(2 * PAGE - 4);
        // Not aligned for u64: copy it as bytes.
        let bytes = UserSlice::<u8>::new(ptr.addr(), 8);
        assert_eq!(copy_to_user_in(&space, bytes, value.as_bytes()), Ok(()));
        let mut back = [0u8; 8];
        assert_eq!(copy_from_user_in(&space, &mut back, bytes), Ok(()));
        assert_eq!(u64::from_ne_bytes(back), value);
        // Into a missing page.
        let missing = UserSlice::<u8>::new(3 * PAGE - 4, 8);
        assert_eq!(
            copy_to_user_in(&space, missing, &[0; 8]),
            Err(Errno::EFAULT)
        );
        assert_eq!(space.peek(3 * PAGE - 4, 4), [0; 4], "nothing written");
        // A hole in the middle.
        let space = FakeSpace::default().map(PAGE, true).map(3 * PAGE, true);
        assert_eq!(
            check(&space, PAGE, 3 * PAGE, Access::Read),
            Err(Errno::EFAULT)
        );
    }

    #[test]
    fn read_only_page() {
        let space = FakeSpace::default().map(PAGE, false).map(2 * PAGE, true);
        space.poke(PAGE, &7u32.to_ne_bytes());
        assert_eq!(UserPtr::<u32>::new(PAGE).read_in(&space), Ok(7));
        assert_eq!(
            UserPtr::<u32>::new(PAGE).write_in(&space, &8),
            Err(Errno::EFAULT)
        );
        // Writes that only reach into it fail as a whole.
        assert_eq!(
            copy_to_user_in(&space, UserSlice::new(2 * PAGE - 2, 4), &[1u8; 4]),
            Err(Errno::EFAULT)
        );
        assert_eq!(check(&space, 2 * PAGE, PAGE, Access::Write), Ok(()));
    }

    #[test]
    fn slice_lengths() {
        let space = FakeSpace::default().map(PAGE, true);
        space.poke(PAGE, &[1, 2, 3, 4]);
        let user = UserSlice::<u8>::new(PAGE, 4);
        // A shorter kernel buffer gets the start…
        let mut two = [0; 2];
        assert_eq!(copy_from_user_in(&space, &mut two, user), Ok(()));
        assert_eq!(two, [1, 2]);
        assert_eq!(copy_to_user_in(&space, user, &[9]), Ok(()));
        assert_eq!(space.peek(PAGE, 4), [9, 2, 3, 4]);
        // …but more than the user slice holds is an error.
        assert_eq!(
            copy_from_user_in(&space, &mut [0; 5], user),
            Err(Errno::EFAULT)
        );
        assert_eq!(copy_to_user_in(&space, user, &[0; 5]), Err(Errno::EFAULT));
        assert_eq!(user.truncate(2).len(), 2);
        assert_eq!(user.truncate(9).len(), 4);
    }

    #[test]
    fn cstr() {
        let space = FakeSpace::default().map(PAGE, true).map(2 * PAGE, false);
        space.poke(PAGE, b"hello\0world");
        assert_eq!(
            read_cstr_in(&space, UserCStr::new(PAGE), 100),
            Ok(b"hello".to_vec())
        );
        assert_eq!(
            read_cstr_in(&space, UserCStr::new(PAGE + 5), 100),
            Ok(vec![])
        );
        assert_eq!(
            read_cstr_in(&space, UserCStr::new(0), 100),
            Err(Errno::EFAULT)
        );
        // Across a page boundary.
        space.poke(2 * PAGE - 3, b"abc");
        space.poke(2 * PAGE, b"de\0");
        assert_eq!(
            read_cstr_in(&space, UserCStr::new(2 * PAGE - 3), 100),
            Ok(b"abcde".to_vec())
        );
        // Runs off the end of the mapped pages.
        let fake_end = FakeSpace::default().map(PAGE, true);
        fake_end.poke(2 * PAGE - 3, b"xyz");
        assert_eq!(
            read_cstr_in(&fake_end, UserCStr::new(2 * PAGE - 3), 100),
            Err(Errno::EFAULT)
        );
    }

    #[test]
    fn cstr_length_cap() {
        let space = FakeSpace::default().map(PAGE, true);
        space.poke(PAGE, b"12345\0");
        let s = UserCStr::new(PAGE);
        assert_eq!(read_cstr_in(&space, s, 5), Ok(b"12345".to_vec()));
        assert_eq!(read_cstr_in(&space, s, 4), Err(Errno::ENAMETOOLONG));
        assert_eq!(read_cstr_in(&space, s, 0), Err(Errno::ENAMETOOLONG));
        // The cap stops the read before it gets to a missing page.
        let at_end = UserCStr::new(2 * PAGE - 4);
        space.poke(at_end.addr(), b"abcd");
        assert_eq!(read_cstr_in(&space, at_end, 3), Err(Errno::ENAMETOOLONG));
        assert_eq!(read_cstr_in(&space, at_end, 4), Err(Errno::EFAULT));
        assert_eq!(
            read_cstr_in(&space, UserCStr::new(PAGE), usize::MAX),
            Ok(b"12345".to_vec())
        );
    }
}
