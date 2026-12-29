//! Four-level page tables (see <https://wiki.osdev.org/Paging#64-Bit_Paging>).
//!
//! - Functions that take `write` and `user` make writable pages non-executable,
//!   and read-only pages executable (W^X). The `*_flags` functions take
//!   [`PageFlags`].
//! - Address spaces share the kernel half (PML4 entries 256..512), see
//!   [`PageManager::share_kernel_half`].
//! - Kernel pages in the kernel half are global: if CR4.PGE is on, a CR3 load
//!   doesn't flush them from the TLB, so a change to one needs an `invlpg`.
//! - A page can own its frame, see [`PageManager::map_owned`].
//! - The functions that map pages fail with [`AllocError`] if a page table
//!   can't be allocated. The tables that they allocated before stay.
//!
//! Host tests can use everything except [`PageManager::load`] and
//! [`PageManager::is_loaded`].

use core::{
    alloc::{AllocError, Allocator, Layout},
    ptr::NonNull,
};

/// The size of a page, and of a page table.
pub const PAGE_SIZE: u64 = 0x1000;
/// The size of a huge page.
pub const HUGE_PAGE_SIZE: u64 = 0x20_0000;
/// The exclusive upper bound of user addresses (see
/// [`mem::USER_TOP`](crate::mem::USER_TOP)).
pub const USER_TOP: u64 = 0x0000_7FFF_FFFF_F000;

const ENTRIES: usize = 512;
/// The PML4 entries of the kernel half.
const KERNEL_HALF: core::ops::Range<usize> = 256..512;
/// The first address of the kernel half.
const KERNEL_HALF_START: u64 = 0xFFFF_8000_0000_0000;

/// An address, as `u64` or `usize`.
pub trait Address: Copy {
    fn to_u64(self) -> u64;
}

impl Address for u64 {
    fn to_u64(self) -> u64 {
        self
    }
}

impl Address for usize {
    fn to_u64(self) -> u64 {
        self as u64
    }
}
const TABLE_LAYOUT: Layout = Layout::new::<PageTable>();
/// The layout of a frame that a page owns (see [`PageManager::map_owned`]).
pub const FRAME_LAYOUT: Layout = TABLE_LAYOUT;

/// Whether `addr` is canonical: bits 47 to 63 are equal. An access to a
/// non-canonical address raises #GP, not #PF.
pub const fn is_canonical(addr: u64) -> bool {
    let top = addr >> 47;
    top == 0 || top == 0x1_FFFF
}

/// The PML4, PDPT, PD and PT indices of `virt`.
const fn indices(virt: u64) -> [usize; 4] {
    [
        ((virt >> 39) & 0x1FF) as usize,
        ((virt >> 30) & 0x1FF) as usize,
        ((virt >> 21) & 0x1FF) as usize,
        ((virt >> 12) & 0x1FF) as usize,
    ]
}

/// What a mapping allows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageFlags {
    pub write: bool,
    pub user: bool,
    pub exec: bool,
}

impl PageFlags {
    /// A user page that can only be read.
    pub const USER_READ: Self = Self {
        write: false,
        user: true,
        exec: false,
    };
    /// A user page that can be read and written.
    pub const USER_WRITE: Self = Self {
        write: true,
        ..Self::USER_READ
    };
    /// A user page that can be read and executed.
    pub const USER_EXEC: Self = Self {
        exec: true,
        ..Self::USER_READ
    };

    /// Executable if not writable.
    pub const fn w_xor_x(write: bool, user: bool) -> Self {
        Self {
            write,
            user,
            exec: !write,
        }
    }
}

/// An entry of any of the four levels of page tables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(transparent)]
pub struct PageTableEntry(u64);

impl PageTableEntry {
    const PRESENT: u64 = 1 << 0;
    const WRITABLE: u64 = 1 << 1;
    const USER: u64 = 1 << 2;
    /// In a PDPT or PD entry: it maps a huge page, and doesn't point to a table.
    const HUGE: u64 = 1 << 7;
    /// In an entry that maps a page: the page is global (see the module
    /// documentation).
    const GLOBAL: u64 = 1 << 8;
    /// The page owns its frame (see [`PageManager::map_owned`]). The CPU
    /// ignores this bit.
    const OWNED: u64 = 1 << 9;
    const NO_EXECUTE: u64 = 1 << 63;
    const ADDR_MASK: u64 = 0x000F_FFFF_FFFF_F000;

    const fn new(addr: u64, flags: PageFlags, huge: bool) -> Self {
        let mut bits = (addr & Self::ADDR_MASK) | Self::PRESENT;
        if flags.write {
            bits |= Self::WRITABLE;
        }
        if flags.user {
            bits |= Self::USER;
        }
        if !flags.exec {
            bits |= Self::NO_EXECUTE;
        }
        if huge {
            bits |= Self::HUGE;
        }
        Self(bits)
    }

    /// An entry that maps the page at `virt` to `addr`. It is global for a
    /// kernel page in the kernel half.
    const fn leaf(addr: u64, flags: PageFlags, huge: bool, virt: u64) -> Self {
        let entry = Self::new(addr, flags, huge);
        if virt >= KERNEL_HALF_START && !flags.user {
            Self(entry.0 | Self::GLOBAL)
        } else {
            entry
        }
    }

    pub const fn bits(self) -> u64 {
        self.0
    }

    pub const fn present(self) -> bool {
        self.0 & Self::PRESENT != 0
    }

    pub const fn writable(self) -> bool {
        self.0 & Self::WRITABLE != 0
    }

    pub const fn user(self) -> bool {
        self.0 & Self::USER != 0
    }

    pub const fn huge(self) -> bool {
        self.0 & Self::HUGE != 0
    }

    /// Whether the page is global. Only for an entry that maps a page.
    pub const fn global(self) -> bool {
        self.0 & Self::GLOBAL != 0
    }

    /// Whether the page owns its frame (see [`PageManager::map_owned`]).
    pub const fn owned(self) -> bool {
        self.0 & Self::OWNED != 0
    }

    pub const fn executable(self) -> bool {
        self.0 & Self::NO_EXECUTE == 0
    }

    /// The physical address of the next table or of the page.
    pub const fn addr(self) -> u64 {
        self.0 & Self::ADDR_MASK
    }
}

#[repr(C, align(4096))]
struct PageTable([PageTableEntry; ENTRIES]);

/// The result of a successful page table walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Translation {
    /// The physical address.
    pub phys: u64,
    /// The accesses that every level allows.
    pub flags: PageFlags,
    /// Whether a huge page maps it.
    pub huge: bool,
    /// Whether the page is global (see the module documentation).
    pub global: bool,
}

/// Allocates an empty page table with `alloc`.
fn allocate_table(alloc: &impl Allocator) -> Result<NonNull<PageTable>, AllocError> {
    let table = alloc.allocate(TABLE_LAYOUT)?.cast::<PageTable>();
    // SAFETY: It was just allocated with the layout of a PageTable.
    unsafe { table.as_ptr().write_bytes(0, 1) };
    Ok(table)
}

/// The page tables of one address space. `alloc` allocates them (see
/// [`new_in`](Self::new_in)).
#[derive(Debug)]
pub struct PageManager<A: Allocator> {
    root: NonNull<PageTable>,
    alloc: A,
    phys_to_alloc_addr_offset: usize,
    /// Whether the tables of the kernel half belong to another PageManager. This
    /// one then must not change or free them.
    shares_kernel_half: bool,
}

impl<A: Allocator> PageManager<A> {
    /// Allocates an empty PML4.
    ///
    /// # Safety
    ///
    /// For each block that `alloc` returns, the physical address of the block
    /// must be its address minus `phys_to_alloc_addr_offset`, and the block
    /// must stay accessible at its address. Page tables that are never loaded
    /// can use any offset, if they only map numbers.
    pub unsafe fn new_in(alloc: A, phys_to_alloc_addr_offset: usize) -> Result<Self, AllocError> {
        let root = allocate_table(&alloc)?;
        Ok(Self {
            root,
            alloc,
            phys_to_alloc_addr_offset,
            shares_kernel_half: false,
        })
    }

    /// Like [`new_in`](Self::new_in), with `mapping_ranges` mapped.
    ///
    /// # Safety
    ///
    /// As for [`new_in`](Self::new_in).
    pub unsafe fn from_mapping_ranges_in<R: IntoIterator<Item = MappingRange>>(
        mapping_ranges: R,
        alloc: A,
        phys_to_alloc_addr_offset: usize,
    ) -> Result<Self, AllocError> {
        // SAFETY: Per the caller.
        let mut res = unsafe { Self::new_in(alloc, phys_to_alloc_addr_offset) }?;
        for range in mapping_ranges {
            // SAFETY: `res` isn't loaded.
            unsafe {
                res.map_range_flags(range.phys_start, range.virt_start, range.len, range.flags())?;
            }
        }
        Ok(res)
    }

    /// The physical address of the PML4, for CR3.
    pub fn root_phys(&self) -> u64 {
        self.phys_of(self.root)
    }

    /// Loads these page tables into CR3.
    ///
    /// # Safety
    ///
    /// Everything in use (such as the stack, the running code and the descriptor
    /// tables) must be mapped in these page tables as it was before.
    pub unsafe fn load(&self) {
        // SAFETY: The root is a valid PML4, and the rest is per the caller.
        unsafe { core::arch::asm!("mov cr3, {}", in(reg) self.root_phys(), options(nostack)) };
    }

    /// Returns whether these page tables are loaded.
    pub fn is_loaded(&self) -> bool {
        let cr3: u64;
        // SAFETY: Only reads CR3.
        unsafe { core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack)) };
        cr3 & PageTableEntry::ADDR_MASK == self.root_phys()
    }

    /// Maps the page at `virt_addr` to the frame at `phys_addr`. Both must be
    /// `PAGE_SIZE` aligned. The page is executable if it isn't writable.
    ///
    /// # Safety
    ///
    /// The mapping must not change what any existing pointer refers to. If these
    /// page tables are loaded, the caller must flush the TLB where needed.
    pub unsafe fn map(
        &mut self,
        phys_addr: impl Address,
        virt_addr: impl Address,
        write: bool,
        user: bool,
    ) -> Result<(), AllocError> {
        // SAFETY: Per the caller.
        unsafe { self.map_flags(phys_addr, virt_addr, PageFlags::w_xor_x(write, user)) }
    }

    /// Like [`map`](Self::map), with explicit flags.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn map_flags(
        &mut self,
        phys_addr: impl Address,
        virt_addr: impl Address,
        flags: PageFlags,
    ) -> Result<(), AllocError> {
        let (phys_addr, virt_addr) = (phys_addr.to_u64(), virt_addr.to_u64());
        assert_eq!(phys_addr % PAGE_SIZE, 0, "phys_addr was not page-aligned");
        assert_eq!(virt_addr % PAGE_SIZE, 0, "virt_addr was not page-aligned");
        let [l4, l3, l2, l1] = self.checked_indices(virt_addr);

        let pdpt = self.next_table(self.root, l4, flags, virt_addr)?;
        let pd = self.next_table(pdpt, l3, flags, virt_addr)?;
        let pt = self.next_table(pd, l2, flags, virt_addr)?;

        // SAFETY: Only this PageManager accesses its page tables.
        let entry = unsafe { &mut (*pt.as_ptr()).0[l1] };
        assert!(
            !entry.present(),
            "virtual address {virt_addr:#X} was already mapped"
        );
        *entry = PageTableEntry::leaf(phys_addr, flags, false, virt_addr);
        Ok(())
    }

    /// Allocates a frame for [`map_owned`](Self::map_owned), with undefined
    /// contents. Returns `None` if there is no memory.
    pub fn allocate_frame(&self) -> Option<NonNull<u8>> {
        self.alloc.allocate(FRAME_LAYOUT).ok().map(NonNull::cast)
    }

    /// Like [`map_flags`](Self::map_flags), but the page owns its frame:
    /// [`unmap`](Self::unmap) and dropping this PageManager free it. `frame` is
    /// the address that the allocator returned, not the physical address. On
    /// an error, the caller still owns the frame.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map). `frame` must come from this PageManager's
    /// allocator (or from one whose memory it can free), with [`FRAME_LAYOUT`].
    /// Afterwards, nothing may use or free it, except through this mapping.
    pub unsafe fn map_owned(
        &mut self,
        frame: NonNull<u8>,
        virt_addr: impl Address,
        flags: PageFlags,
    ) -> Result<(), AllocError> {
        let phys_addr = self.phys_of(frame.cast());
        // SAFETY: Per the caller.
        unsafe { self.map_flags(phys_addr, virt_addr, flags)? };
        let entry = self
            .leaf_entry(virt_addr.to_u64())
            .expect("the page was just mapped");
        // SAFETY: Only this PageManager accesses its page tables.
        unsafe { (*entry.as_ptr()).0 |= PageTableEntry::OWNED };
        Ok(())
    }

    /// Unmaps the page at `virt_addr`, which must be `PAGE_SIZE` aligned, and
    /// frees its frame if the page owns it. Returns whether the page was mapped.
    /// Empty page tables stay until the PageManager is dropped.
    ///
    /// # Panics
    ///
    /// If the page is part of a huge page, or in a shared kernel half.
    ///
    /// # Safety
    ///
    /// Nothing may use the page afterwards. If these page tables are loaded, the
    /// caller must flush the page from the TLB before anything can use the freed
    /// frame again: before it releases the lock of this PageManager.
    pub unsafe fn unmap(&mut self, virt_addr: impl Address) -> bool {
        let virt_addr = virt_addr.to_u64();
        assert_eq!(virt_addr % PAGE_SIZE, 0, "virt_addr was not page-aligned");
        self.checked_indices(virt_addr);
        let Some(entry) = self.leaf_entry(virt_addr) else {
            return false;
        };
        // SAFETY: Only this PageManager accesses its page tables.
        let old = unsafe { entry.as_ptr().replace(PageTableEntry::default()) };
        if !old.present() {
            return false;
        }
        if old.owned() {
            // SAFETY: The page owned the frame, and is gone.
            unsafe { self.free_frame(old.addr()) };
        }
        true
    }

    /// Changes the flags of the page at `virt_addr`, which must be `PAGE_SIZE`
    /// aligned. Returns whether the page was mapped. The upper levels then
    /// allow `flags` too.
    ///
    /// # Panics
    ///
    /// If the page is part of a huge page, or in a shared kernel half.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn protect(&mut self, virt_addr: impl Address, flags: PageFlags) -> bool {
        let virt_addr = virt_addr.to_u64();
        assert_eq!(virt_addr % PAGE_SIZE, 0, "virt_addr was not page-aligned");
        self.checked_indices(virt_addr);
        let Some(entry) = self.leaf_entry(virt_addr) else {
            return false;
        };
        // SAFETY: Only this PageManager accesses its page tables.
        let entry = unsafe { &mut *entry.as_ptr() };
        if !entry.present() {
            return false;
        }
        let owned = entry.0 & PageTableEntry::OWNED;
        *entry = PageTableEntry::leaf(entry.addr(), flags, false, virt_addr);
        entry.0 |= owned;
        self.widen_upper_entries(virt_addr, flags);
        true
    }

    /// Like [`map`](Self::map), for a huge page. Both addresses must be
    /// `HUGE_PAGE_SIZE` aligned.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn huge_map(
        &mut self,
        phys_addr: impl Address,
        virt_addr: impl Address,
        write: bool,
        user: bool,
    ) -> Result<(), AllocError> {
        // SAFETY: Per the caller.
        unsafe { self.huge_map_flags(phys_addr, virt_addr, PageFlags::w_xor_x(write, user)) }
    }

    /// Like [`huge_map`](Self::huge_map), with explicit flags.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn huge_map_flags(
        &mut self,
        phys_addr: impl Address,
        virt_addr: impl Address,
        flags: PageFlags,
    ) -> Result<(), AllocError> {
        let (phys_addr, virt_addr) = (phys_addr.to_u64(), virt_addr.to_u64());
        assert_eq!(
            phys_addr % HUGE_PAGE_SIZE,
            0,
            "phys_addr was not huge-page-aligned"
        );
        assert_eq!(
            virt_addr % HUGE_PAGE_SIZE,
            0,
            "virt_addr was not huge-page-aligned"
        );
        let [l4, l3, l2, _] = self.checked_indices(virt_addr);

        let pdpt = self.next_table(self.root, l4, flags, virt_addr)?;
        let pd = self.next_table(pdpt, l3, flags, virt_addr)?;

        // SAFETY: Only this PageManager accesses its page tables.
        let entry = unsafe { &mut (*pd.as_ptr()).0[l2] };
        assert!(
            !entry.present(),
            "virtual address {virt_addr:#X} was already mapped"
        );
        *entry = PageTableEntry::leaf(phys_addr, flags, true, virt_addr);
        Ok(())
    }

    /// Maps `len` bytes at `virt_start` to `phys_start`, with huge pages where
    /// possible. The addresses and `len` must be `PAGE_SIZE` aligned.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn map_range(
        &mut self,
        phys_start: impl Address,
        virt_start: impl Address,
        len: impl Address,
        write: bool,
        user: bool,
    ) -> Result<(), AllocError> {
        // SAFETY: Per the caller.
        unsafe {
            self.map_range_flags(phys_start, virt_start, len, PageFlags::w_xor_x(write, user))
        }
    }

    /// Like [`map_range`](Self::map_range), with explicit flags.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn map_range_flags(
        &mut self,
        phys_start: impl Address,
        virt_start: impl Address,
        len: impl Address,
        flags: PageFlags,
    ) -> Result<(), AllocError> {
        let (phys_start, virt_start, len) =
            (phys_start.to_u64(), virt_start.to_u64(), len.to_u64());
        assert_eq!(phys_start % PAGE_SIZE, 0, "phys_start was not page-aligned");
        assert_eq!(virt_start % PAGE_SIZE, 0, "virt_start was not page-aligned");
        assert_eq!(len % PAGE_SIZE, 0, "len was not a multiple of PAGE_SIZE");

        let mut offset = 0;
        while offset < len {
            let (phys, virt) = (phys_start + offset, virt_start + offset);
            // SAFETY: Per the caller, for the whole range.
            unsafe {
                if phys % HUGE_PAGE_SIZE == 0
                    && virt % HUGE_PAGE_SIZE == 0
                    && len - offset >= HUGE_PAGE_SIZE
                {
                    self.huge_map_flags(phys, virt, flags)?;
                    offset += HUGE_PAGE_SIZE;
                } else {
                    self.map_flags(phys, virt, flags)?;
                    offset += PAGE_SIZE;
                }
            }
        }
        Ok(())
    }

    /// Like [`map_range`](Self::map_range), with equal physical and virtual
    /// addresses.
    ///
    /// # Safety
    ///
    /// As for [`map`](Self::map).
    pub unsafe fn id_map_range(
        &mut self,
        start: impl Address,
        len: impl Address,
        write: bool,
        user: bool,
    ) -> Result<(), AllocError> {
        // SAFETY: Per the caller.
        unsafe { self.map_range(start, start, len, write, user) }
    }

    /// Makes this address space use the kernel half of `kernel`, through the
    /// same page tables. It also sees what `kernel` maps there later, if
    /// [`allocate_kernel_half`](Self::allocate_kernel_half) was called for
    /// `kernel`. This PageManager can't map pages there afterwards.
    ///
    /// # Safety
    ///
    /// `kernel`'s page tables must outlive this PageManager.
    pub unsafe fn share_kernel_half<B: Allocator>(&mut self, kernel: &PageManager<B>) {
        assert_eq!(
            self.phys_to_alloc_addr_offset, kernel.phys_to_alloc_addr_offset,
            "page tables accessed at different offsets"
        );
        // SAFETY: Only the PageManagers access their page tables, and the kernel's
        // are only read.
        unsafe {
            let ours = &mut (*self.root.as_ptr()).0;
            let theirs = &(*kernel.root.as_ptr()).0;
            for index in KERNEL_HALF {
                assert!(!ours[index].present(), "kernel half already in use");
                ours[index] = theirs[index];
            }
        }
        self.shares_kernel_half = true;
    }

    /// Allocates a table for every PML4 entry of the kernel half. Call it before
    /// [`share_kernel_half`](Self::share_kernel_half).
    pub fn allocate_kernel_half(&mut self) -> Result<(), AllocError> {
        assert!(
            !self.shares_kernel_half,
            "the kernel half belongs to another PageManager"
        );
        let flags = PageFlags {
            write: true,
            user: false,
            exec: true,
        };
        for index in KERNEL_HALF {
            self.next_table(self.root, index, flags, 0)?;
        }
        Ok(())
    }

    /// Translates `virt` as the CPU does. Returns `None` if it isn't mapped.
    pub fn translate(&self, virt: impl Address) -> Option<Translation> {
        let virt = virt.to_u64();
        if !is_canonical(virt) {
            return None;
        }
        let indices = indices(virt);
        let mut table = self.root;
        let mut flags = PageFlags {
            write: true,
            user: true,
            exec: true,
        };
        for (level, &index) in indices.iter().enumerate() {
            // SAFETY: Only this PageManager accesses its page tables.
            let entry = unsafe { (*table.as_ptr()).0[index] };
            if !entry.present() {
                return None;
            }
            flags.write &= entry.writable();
            flags.user &= entry.user();
            flags.exec &= entry.executable();

            let page_size = match level {
                3 => Some(PAGE_SIZE),
                2 if entry.huge() => Some(HUGE_PAGE_SIZE),
                _ => None,
            };
            if let Some(page_size) = page_size {
                return Some(Translation {
                    phys: entry.addr() + virt % page_size,
                    flags,
                    huge: page_size == HUGE_PAGE_SIZE,
                    global: entry.global(),
                });
            }
            table = self.table_at(entry.addr());
        }
        unreachable!("the last level always returns")
    }

    /// Returns whether `pointer` can be read, and written if `write`. If `user`,
    /// user mode must be able to do it, which it never can at or above
    /// [`USER_TOP`].
    pub fn can_access(&self, pointer: impl Address, write: bool, user: bool) -> bool {
        let pointer = pointer.to_u64();
        if user && pointer >= USER_TOP {
            return false;
        }
        self.translate(pointer)
            .is_some_and(|t| (!write || t.flags.write) && (!user || t.flags.user))
    }

    /// Like [`can_access`](Self::can_access), for `count` bytes from `pointer`.
    pub fn can_access_range(
        &self,
        pointer: impl Address,
        count: impl Address,
        write: bool,
        user: bool,
    ) -> bool {
        let (pointer, count) = (pointer.to_u64(), count.to_u64());
        let Some(end) = pointer.checked_add(count) else {
            return false;
        };
        if user && end > USER_TOP {
            return false;
        }
        let start = pointer - pointer % PAGE_SIZE;
        let mut page = start;
        while page < end {
            if !self.can_access(page, write, user) {
                return false;
            }
            page += PAGE_SIZE;
        }
        true
    }

    /// Returns the lowest address in `range` that a 4 KiB page maps, without a
    /// look at the parts of `range` whose page tables don't exist.
    ///
    /// # Panics
    ///
    /// If a huge page maps a part of `range`.
    pub fn next_mapped(&self, range: core::ops::Range<u64>) -> Option<u64> {
        // The sizes that a PML4, PDPT, PD and PT entry cover.
        const COVERS: [u64; 4] = [1 << 39, 1 << 30, HUGE_PAGE_SIZE, PAGE_SIZE];
        let mut addr = range.start - range.start % PAGE_SIZE;
        'addresses: while addr < range.end && is_canonical(addr) {
            let mut table = self.root;
            for (level, index) in indices(addr).into_iter().enumerate() {
                // SAFETY: Only this PageManager accesses its page tables.
                let entry = unsafe { (*table.as_ptr()).0[index] };
                if !entry.present() {
                    let covers = COVERS[level];
                    addr = (addr - addr % covers).checked_add(covers)?;
                    continue 'addresses;
                }
                if level == 3 {
                    return Some(addr);
                }
                assert!(
                    !entry.huge(),
                    "virtual address {addr:#X} is mapped by a huge page"
                );
                table = self.table_at(entry.addr());
            }
        }
        None
    }

    /// Returns whether `pointer` is mapped.
    pub fn is_mapped(&self, pointer: impl Address) -> bool {
        self.can_access(pointer, false, false)
    }

    /// Returns whether `count` bytes from `pointer` are mapped.
    pub fn is_range_mapped(&self, pointer: impl Address, count: impl Address) -> bool {
        self.can_access_range(pointer, count, false, false)
    }

    /// Returns whether `pointer` is writable.
    pub fn is_writeable(&self, pointer: impl Address) -> bool {
        self.can_access(pointer, true, false)
    }

    /// Returns whether `count` bytes from `pointer` are writable.
    pub fn is_range_writeable(&self, pointer: impl Address, count: impl Address) -> bool {
        self.can_access_range(pointer, count, true, false)
    }

    fn checked_indices(&self, virt: u64) -> [usize; 4] {
        assert!(
            is_canonical(virt),
            "virtual address {virt:#X} is not canonical"
        );
        let indices = indices(virt);
        assert!(
            !(self.shares_kernel_half && KERNEL_HALF.contains(&indices[0])),
            "virtual address {virt:#X} is in the shared kernel half"
        );
        indices
    }

    fn phys_of(&self, table: NonNull<PageTable>) -> u64 {
        (table.as_ptr() as usize - self.phys_to_alloc_addr_offset) as u64
    }

    fn table_at(&self, phys: u64) -> NonNull<PageTable> {
        let phys = usize::try_from(phys).expect("page tables are allocated in addressable memory");
        NonNull::new((phys + self.phys_to_alloc_addr_offset) as *mut PageTable)
            .expect("page table at a null address")
    }

    /// Returns the table of `table[index]`, and allocates it if needed. The
    /// entry then allows `flags`.
    fn next_table(
        &mut self,
        table: NonNull<PageTable>,
        index: usize,
        flags: PageFlags,
        virt: u64,
    ) -> Result<NonNull<PageTable>, AllocError> {
        // SAFETY: Only this PageManager accesses its page tables.
        let entry = unsafe { (*table.as_ptr()).0[index] };
        let next = if entry.present() {
            assert!(
                !entry.huge(),
                "virtual address {virt:#X} was already mapped by a huge page"
            );
            entry.addr()
        } else {
            let next = allocate_table(&self.alloc)?;
            self.phys_of(next)
        };
        // Every level must allow an access, so this entry allows what any page
        // below it needs. Only the last level restricts execution.
        let allowed = PageFlags {
            write: flags.write || (entry.present() && entry.writable()),
            user: flags.user || (entry.present() && entry.user()),
            exec: true,
        };
        // SAFETY: As above.
        unsafe { (*table.as_ptr()).0[index] = PageTableEntry::new(next, allowed, false) };
        Ok(self.table_at(next))
    }

    /// Returns the last-level entry of `virt`, if the tables above it exist.
    ///
    /// # Panics
    ///
    /// If `virt` is part of a huge page.
    fn leaf_entry(&self, virt: u64) -> Option<NonNull<PageTableEntry>> {
        let [l4, l3, l2, l1] = indices(virt);
        let mut table = self.root;
        for index in [l4, l3, l2] {
            // SAFETY: Only this PageManager accesses its page tables.
            let entry = unsafe { (*table.as_ptr()).0[index] };
            if !entry.present() {
                return None;
            }
            assert!(
                !entry.huge(),
                "virtual address {virt:#X} is mapped by a huge page"
            );
            table = self.table_at(entry.addr());
        }
        // SAFETY: `table` is a valid page table, and `l1` is in bounds.
        Some(unsafe { NonNull::new_unchecked(&raw mut (*table.as_ptr()).0[l1]) })
    }

    /// Makes the PML4, PDPT and PD entries above `virt`, which must exist, allow
    /// `flags` (see [`next_table`](Self::next_table)).
    fn widen_upper_entries(&mut self, virt: u64, flags: PageFlags) {
        let [l4, l3, l2, _] = indices(virt);
        let mut table = self.root;
        for index in [l4, l3, l2] {
            // SAFETY: Only this PageManager accesses its page tables.
            let entry = unsafe { &mut (*table.as_ptr()).0[index] };
            if flags.write {
                entry.0 |= PageTableEntry::WRITABLE;
            }
            if flags.user {
                entry.0 |= PageTableEntry::USER;
            }
            table = self.table_at(entry.addr());
        }
    }

    /// Frees the frame at physical address `phys`.
    ///
    /// # Safety
    ///
    /// A page must have owned the frame (see [`map_owned`](Self::map_owned)), and
    /// must be gone.
    unsafe fn free_frame(&mut self, phys: u64) {
        let frame = self.table_at(phys).cast::<u8>();
        // SAFETY: Per `map_owned`, the frame comes from this allocator with
        // FRAME_LAYOUT. Nothing maps it any more.
        unsafe { self.alloc.deallocate(frame, FRAME_LAYOUT) };
    }

    /// Frees `table`, the tables below it, and the frames that their pages own.
    /// `level` is 4 for the PML4.
    fn free_table(&mut self, table: NonNull<PageTable>, level: u8) {
        for index in 0..ENTRIES {
            if level == 4 && self.shares_kernel_half && KERNEL_HALF.contains(&index) {
                continue;
            }
            // SAFETY: Only this PageManager accesses its page tables.
            let entry = unsafe { (*table.as_ptr()).0[index] };
            if !entry.present() {
                continue;
            }
            if level == 1 {
                if entry.owned() {
                    // SAFETY: The page owned the frame, and its table is freed below.
                    unsafe { self.free_frame(entry.addr()) };
                }
            } else if !entry.huge() {
                self.free_table(self.table_at(entry.addr()), level - 1);
            }
        }
        // SAFETY: `allocate_table` allocated it.
        unsafe { self.alloc.deallocate(table.cast(), TABLE_LAYOUT) };
    }
}

impl<A: Allocator> Drop for PageManager<A> {
    fn drop(&mut self) {
        #[cfg(target_os = "none")]
        assert!(!self.is_loaded(), "page manager dropped while still loaded");
        self.free_table(self.root, 4);
    }
}

/// A range for [`PageManager::from_mapping_ranges_in`].
#[derive(Clone, Copy, Debug)]
pub struct MappingRange {
    pub phys_start: u64,
    pub virt_start: u64,
    pub len: u64,
    pub write: bool,
    pub user: bool,
    pub exec: bool,
}

impl MappingRange {
    pub const fn flags(&self) -> PageFlags {
        PageFlags {
            write: self.write,
            user: self.user,
            exec: self.exec,
        }
    }
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use std::alloc::Global;

    const KERNEL_HALF: u64 = 0xFFFF_8000_0000_0000_u64;
    const MB: u64 = 1 << 20;

    // The offset is 0, so the tables are ordinary heap memory. The mapped
    // addresses are only numbers.
    fn page_manager() -> PageManager<Global> {
        // SAFETY: These page tables are never loaded.
        unsafe { PageManager::new_in(Global, 0) }.expect("memory")
    }

    fn counting(live: &std::cell::Cell<usize>) -> PageManager<CountingAllocator<'_>> {
        // SAFETY: These page tables are never loaded.
        unsafe { PageManager::new_in(CountingAllocator(live), 0) }.expect("memory")
    }

    fn limited(allocations: usize) -> Result<PageManager<LimitedAllocator>, AllocError> {
        // SAFETY: These page tables are never loaded.
        unsafe { PageManager::new_in(LimitedAllocator(std::cell::Cell::new(allocations)), 0) }
    }

    fn rw(user: bool) -> PageFlags {
        PageFlags::w_xor_x(true, user)
    }

    #[test]
    fn canonical_addresses() {
        assert!(is_canonical(0));
        assert!(is_canonical(USER_TOP));
        assert!(is_canonical(0x7FFF_FFFF_FFFF));
        assert!(!is_canonical(0x8000_0000_0000));
        assert!(!is_canonical(0xFFFF_7FFF_FFFF_FFFF_u64));
        assert!(is_canonical(KERNEL_HALF));
        assert!(is_canonical(u64::MAX));
    }

    #[test]
    fn map_and_translate_in_both_halves() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x5000_u64, 0x40_0000_u64, false, true)
                .expect("memory");
            pm.map(0x6000_u64, KERNEL_HALF + 0x1234_5000_u64, true, false)
                .expect("memory");
        }

        let user = pm.translate(0x40_0123_u64).expect("mapped");
        assert_eq!(user.phys, 0x5123_u64);
        assert_eq!(
            user.flags,
            PageFlags {
                write: false,
                user: true,
                exec: true
            }
        );
        assert!(!user.huge);

        let kernel = pm.translate(KERNEL_HALF + 0x1234_5FFF_u64).expect("mapped");
        assert_eq!(kernel.phys, 0x6FFF_u64);
        assert_eq!(
            kernel.flags,
            PageFlags {
                write: true,
                user: false,
                exec: false
            }
        );

        assert_eq!(pm.translate(0x40_1000_u64), None);
        assert_eq!(pm.translate(KERNEL_HALF), None);
    }

    #[test]
    fn kernel_pages_are_global() {
        let mut pm = page_manager();
        let kernel_page = KERNEL_HALF + 0x1000;
        let kernel_huge_page = KERNEL_HALF + 2 * MB;
        let user_page = 0x40_0000_u64;
        // SAFETY: Not loaded.
        unsafe {
            pm.map_flags(0x1000_u64, kernel_page, rw(false))
                .expect("memory");
            pm.huge_map_flags(2 * MB, kernel_huge_page, rw(false))
                .expect("memory");
            pm.map_flags(0x2000_u64, user_page, rw(true))
                .expect("memory");
            // A kernel page in the user half (as the page fault test maps)
            // isn't global: a CR3 load must flush it.
            pm.map_flags(0x3000_u64, 0x50_0000_u64, rw(false))
                .expect("memory");
        }
        let global =
            |pm: &PageManager<Global>, virt: u64| pm.translate(virt).expect("mapped").global;
        assert!(global(&pm, kernel_page));
        assert!(global(&pm, kernel_huge_page));
        assert!(!global(&pm, user_page));
        assert!(!global(&pm, 0x50_0000));

        // protect keeps it, also when a page becomes a user page.
        // SAFETY: Not loaded.
        unsafe {
            assert!(pm.protect(kernel_page, PageFlags::default()));
        }
        assert!(global(&pm, kernel_page));
        // SAFETY: Not loaded.
        unsafe {
            assert!(pm.protect(kernel_page, rw(true)));
        }
        assert!(!global(&pm, kernel_page));
    }

    #[test]
    fn huge_pages() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.huge_map(0x4000_0000_u64, KERNEL_HALF + 0x20_0000_u64, true, false)
                .expect("memory")
        };
        let t = pm.translate(KERNEL_HALF + 0x3F_FFFF_u64).expect("mapped");
        assert_eq!(t.phys, 0x401F_FFFF_u64);
        assert!(t.huge);
        assert_eq!(pm.translate(KERNEL_HALF + 0x40_0000_u64), None);
    }

    #[test]
    fn map_range_uses_huge_pages_where_aligned() {
        let mut pm = page_manager();
        // 1MiB..5MiB: 4KiB pages up to 2MiB, one huge page, then 4KiB pages.
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map_range(MB, KERNEL_HALF + MB, 4 * MB, true, false)
                .expect("memory")
        };
        assert!(!pm.translate(KERNEL_HALF + MB).expect("mapped").huge);
        assert!(pm.translate(KERNEL_HALF + 2 * MB).expect("mapped").huge);
        assert!(!pm.translate(KERNEL_HALF + 4 * MB).expect("mapped").huge);
        for addr in (MB..5 * MB).step_by(0x1_0000) {
            assert_eq!(pm.translate(KERNEL_HALF + addr).expect("mapped").phys, addr);
        }
        assert_eq!(pm.translate(KERNEL_HALF + 5 * MB), None);

        // Misaligned physical addresses can't use huge pages.
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map_range(0x1000_u64, 2 * MB, 2 * MB, true, false)
                .expect("memory")
        };
        assert!(!pm.translate(2 * MB).expect("mapped").huge);
        assert_eq!(
            pm.translate(4 * MB - 1).expect("mapped").phys,
            2 * MB + 0xFFF_u64
        );
    }

    #[test]
    #[should_panic(expected = "already mapped")]
    fn double_map_panics() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x1000_u64, 0x40_0000_u64, true, false)
                .expect("memory");
            pm.map(0x2000_u64, 0x40_0000_u64, true, false)
                .expect("memory");
        }
    }

    #[test]
    #[should_panic(expected = "already mapped by a huge page")]
    fn mapping_inside_a_huge_page_panics() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.huge_map(0_u64, 0x20_0000_u64, true, false)
                .expect("memory");
            pm.map(0x1000_u64, 0x20_1000_u64, true, false)
                .expect("memory");
        }
    }

    #[test]
    #[should_panic(expected = "not canonical")]
    fn mapping_non_canonical_address_panics() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x1000_u64, 0x8000_0000_0000_u64, true, true)
                .expect("memory")
        };
    }

    #[test]
    fn exec_and_write_combine_across_levels() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            // Shares all upper levels with the writable page below.
            pm.map_flags(
                0x1000_u64,
                0x40_0000_u64,
                PageFlags {
                    write: false,
                    user: true,
                    exec: true,
                },
            )
            .expect("memory");
            pm.map_flags(0x2000_u64, 0x40_1000_u64, rw(true))
                .expect("memory");
        }
        assert!(pm.can_access(0x40_0000_u64, false, true));
        assert!(
            !pm.can_access(0x40_0000_u64, true, true),
            "upgrading the upper levels doesn't leak"
        );
        assert!(pm.can_access(0x40_1000_u64, true, true));
        assert!(pm.translate(0x40_0000_u64).expect("mapped").flags.exec);
        assert!(!pm.translate(0x40_1000_u64).expect("mapped").flags.exec);
    }

    #[test]
    fn user_access_requires_user_bit() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x1000_u64, 0x40_0000_u64, true, false)
                .expect("memory");
            pm.map(0x2000_u64, 0x40_1000_u64, false, true)
                .expect("memory");
        }
        assert!(pm.can_access(0x40_0000_u64, true, false));
        assert!(!pm.can_access(0x40_0000_u64, false, true));
        assert!(pm.can_access(0x40_1000_u64, false, true));
        assert!(!pm.can_access(0x40_1000_u64, true, true));
        assert!(!pm.can_access_range(0x40_0FF0_u64, 0x20_u64, false, true));
        assert!(pm.can_access_range(0x40_0FF0_u64, 0x20_u64, false, false));
    }

    #[test]
    fn user_access_rejected_at_or_above_user_top() {
        let mut pm = page_manager();
        // Even if (wrongly) mapped for user mode, kernel-half addresses are
        // never accessible from user mode.
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe { pm.map(0x1000_u64, KERNEL_HALF, true, true).expect("memory") };
        assert!(pm.can_access(KERNEL_HALF, true, false));
        assert!(!pm.can_access(KERNEL_HALF, false, true));

        // Non-canonical addresses are not accessible at all.
        assert!(!pm.can_access(0x8000_0000_0000_u64, false, false));
        assert!(!pm.can_access(0x1234_5678_9ABC_DEF0_u64, false, false));

        // Ranges ending past USER_TOP or wrapping around are rejected.
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x2000_u64, USER_TOP - PAGE_SIZE, true, true)
                .expect("memory")
        };
        assert!(pm.can_access_range(USER_TOP - PAGE_SIZE, PAGE_SIZE, true, true));
        assert!(!pm.can_access_range(USER_TOP - PAGE_SIZE, PAGE_SIZE + 1, false, true));
        assert!(!pm.can_access_range(u64::MAX - 0xF_u64, 0x20_u64, false, false));
        assert!(pm.can_access_range(USER_TOP - 8, 0_u64, false, true));
    }

    #[test]
    fn from_mapping_ranges() {
        // SAFETY: These page tables are never loaded.
        let pm = unsafe {
            PageManager::from_mapping_ranges_in(
                [
                    MappingRange {
                        phys_start: 0x10_0000_u64,
                        virt_start: KERNEL_HALF + 0x10_0000_u64,
                        len: 0x2000_u64,
                        write: false,
                        user: false,
                        exec: true,
                    },
                    MappingRange {
                        phys_start: 0,
                        virt_start: 0x4000_0000_u64,
                        len: 4 * MB,
                        write: true,
                        user: false,
                        exec: false,
                    },
                ],
                Global,
                0,
            )
        }
        .expect("memory");
        assert!(
            pm.translate(KERNEL_HALF + 0x10_1000_u64)
                .expect("mapped")
                .flags
                .exec
        );
        assert!(pm.is_range_writeable(0x4000_0000_u64, 4 * MB));
        assert!(!pm.is_mapped(0x4000_0000_u64 + 4 * MB));
    }

    #[test]
    fn sharing_the_kernel_half() {
        let mut kernel = page_manager();
        kernel.allocate_kernel_half().expect("memory");
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            kernel
                .map(0x1000_u64, KERNEL_HALF, true, false)
                .expect("memory")
        };

        let mut user = page_manager();
        // SAFETY: `kernel` outlives `user`, and only numbers are mapped here.
        unsafe {
            user.share_kernel_half(&kernel);
            user.map(0x2000_u64, 0x40_0000_u64, true, true)
                .expect("memory");
        }
        assert_eq!(user.translate(KERNEL_HALF).map(|t| t.phys), Some(0x1000));
        assert_eq!(
            kernel.translate(0x40_0000_u64),
            None,
            "user halves are separate"
        );

        // Mapped in the kernel's page tables after sharing: seen by both.
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            kernel
                .map(0x3000_u64, u64::MAX - 0xFFF, false, false)
                .expect("memory")
        };
        assert_eq!(user.translate(u64::MAX).map(|t| t.phys), Some(0x3FFF));

        // Dropping the user address space leaves the kernel's tables alone.
        drop(user);
        assert_eq!(kernel.translate(KERNEL_HALF).map(|t| t.phys), Some(0x1000));
    }

    #[test]
    #[should_panic(expected = "shared kernel half")]
    fn mapping_into_a_shared_kernel_half_panics() {
        let mut kernel = page_manager();
        kernel.allocate_kernel_half().expect("memory");
        let mut user = page_manager();
        // SAFETY: `kernel` outlives `user`, and only numbers are mapped here.
        unsafe {
            user.share_kernel_half(&kernel);
            user.map(0x1000_u64, KERNEL_HALF, true, false)
                .expect("memory");
        }
    }

    /// Counts the allocations that are live, so that tests can check that
    /// everything is freed.
    #[derive(Clone, Copy)]
    struct CountingAllocator<'a>(&'a std::cell::Cell<usize>);

    // SAFETY: Forwards to Global.
    unsafe impl Allocator for CountingAllocator<'_> {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, core::alloc::AllocError> {
            let block = Global.allocate(layout)?;
            self.0.set(self.0.get() + 1);
            Ok(block)
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            self.0.set(self.0.get() - 1);
            // SAFETY: Allocated by `allocate` above, with Global.
            unsafe { Global.deallocate(ptr, layout) };
        }
    }

    fn owned_page<A: Allocator>(pm: &mut PageManager<A>, virt: u64) {
        let frame = pm.allocate_frame().expect("out of memory");
        // SAFETY: The frame was just allocated with the PageManager's
        // allocator.
        unsafe { pm.map_owned(frame, virt, rw(true)).expect("memory") };
    }

    /// Fails every allocation after the first `left`.
    struct LimitedAllocator(std::cell::Cell<usize>);

    // SAFETY: Forwards to Global.
    unsafe impl Allocator for LimitedAllocator {
        fn allocate(&self, layout: Layout) -> Result<NonNull<[u8]>, core::alloc::AllocError> {
            let left = self.0.get().checked_sub(1).ok_or(core::alloc::AllocError)?;
            self.0.set(left);
            Global.allocate(layout)
        }

        unsafe fn deallocate(&self, ptr: NonNull<u8>, layout: Layout) {
            // SAFETY: Allocated by `allocate` above, with Global.
            unsafe { Global.deallocate(ptr, layout) };
        }
    }

    #[test]
    fn mapping_without_memory_fails() {
        // The PML4 and the PDPT.
        let mut pm = limited(2).expect("memory");
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        let result = unsafe { pm.map(0x1000_u64, 0x40_0000_u64, true, true) };
        assert_eq!(result, Err(AllocError));
        assert!(!pm.is_mapped(0x40_0000_u64));
        assert_eq!(limited(0).err(), Some(AllocError));
    }

    #[test]
    fn unmap_frees_owned_frames_only() {
        let live = std::cell::Cell::new(0);
        let mut pm = counting(&live);
        let tables = live.get();

        owned_page(&mut pm, 0x40_0000);
        // Three new tables (PDPT, PD, PT) and the frame.
        assert_eq!(live.get(), tables + 4);
        let t = pm.translate(0x40_0000_u64).expect("mapped");
        assert_eq!(t.flags, rw(true));
        // SAFETY: Only numbers are mapped here.
        unsafe {
            pm.map(0x1000_u64, 0x40_1000_u64, true, true)
                .expect("memory")
        };
        assert_eq!(live.get(), tables + 4, "map doesn't allocate a frame");

        // SAFETY: Nothing uses the pages.
        unsafe {
            assert!(pm.unmap(0x40_0000_u64));
            assert_eq!(live.get(), tables + 3, "the owned frame is freed");
            assert!(!pm.is_mapped(0x40_0000_u64));
            assert!(!pm.unmap(0x40_0000_u64), "already unmapped");

            assert!(pm.unmap(0x40_1000_u64));
            assert_eq!(live.get(), tables + 3, "a frame it doesn't own stays");
            assert!(!pm.unmap(0x7000_0000_u64), "no tables there");
        }

        // The page can be mapped again.
        owned_page(&mut pm, 0x40_0000);
        assert!(pm.is_mapped(0x40_0000_u64));
    }

    #[test]
    fn protect_keeps_the_frame_and_its_owner() {
        let live = std::cell::Cell::new(0);
        let mut pm = counting(&live);
        owned_page(&mut pm, 0x40_0000);
        let before = pm.translate(0x40_0000_u64).expect("mapped");
        let flags = PageFlags::w_xor_x(false, true);
        // SAFETY: Nothing uses the pages.
        unsafe {
            assert!(pm.protect(0x40_0000_u64, flags));
            assert!(!pm.protect(0x40_1000_u64, flags), "not mapped");
        }
        let after = pm.translate(0x40_0000_u64).expect("mapped");
        assert_eq!((after.phys, after.flags), (before.phys, flags));
        let with_page = live.get();
        // SAFETY: Nothing uses the page.
        unsafe { assert!(pm.unmap(0x40_0000_u64)) };
        assert_eq!(live.get(), with_page - 1, "the page still owns the frame");
    }

    #[test]
    fn protect_widens_the_upper_levels() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            // The only page under its upper entries, so they are read-only.
            pm.map(0x1000_u64, 0x40_0000_u64, false, true)
                .expect("memory");
            assert!(pm.protect(0x40_0000_u64, rw(true)));
        }
        assert!(pm.can_access(0x40_0000_u64, true, true));
        // The other pages under them keep their own rights.
        // SAFETY: As above.
        unsafe {
            pm.map(0x2000_u64, 0x40_1000_u64, false, true)
                .expect("memory")
        };
        assert!(!pm.can_access(0x40_1000_u64, true, true));
        assert!(pm.can_access(0x40_1000_u64, false, true));

        // A kernel page that becomes a user page.
        // SAFETY: As above.
        unsafe {
            pm.map(0x3000_u64, 0x80_0000_u64, false, false)
                .expect("memory");
            assert!(pm.protect(0x80_0000_u64, PageFlags::w_xor_x(false, true)));
        }
        assert!(pm.can_access(0x80_0000_u64, false, true));
    }

    #[test]
    fn next_mapped_skips_missing_tables() {
        let mut pm = page_manager();
        assert_eq!(pm.next_mapped(0..USER_TOP), None);
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x1000_u64, 0x40_3000_u64, true, true)
                .expect("memory");
            pm.map(0x1000_u64, 0x7F_0000_0000_u64, true, true)
                .expect("memory");
            pm.map(0x1000_u64, USER_TOP - PAGE_SIZE, true, true)
                .expect("memory");
        }
        assert_eq!(pm.next_mapped(0..USER_TOP), Some(0x40_3000));
        assert_eq!(pm.next_mapped(0x40_3FFF..USER_TOP), Some(0x40_3000));
        assert_eq!(pm.next_mapped(0x40_4000..USER_TOP), Some(0x7F_0000_0000));
        assert_eq!(pm.next_mapped(0x40_4000..0x7F_0000_0000), None);
        assert_eq!(
            pm.next_mapped(0x7F_0000_1000..USER_TOP),
            Some(USER_TOP - PAGE_SIZE)
        );
        assert_eq!(
            pm.next_mapped(USER_TOP - PAGE_SIZE + 1..USER_TOP),
            Some(USER_TOP - PAGE_SIZE)
        );
        assert_eq!(pm.next_mapped(0x40_0000..0x40_3000), None);
    }

    #[test]
    fn drop_frees_tables_and_owned_frames() {
        let live = std::cell::Cell::new(0);
        {
            let mut pm = counting(&live);
            for page in 0..600_u64 {
                owned_page(&mut pm, 0x40_0000 + page * PAGE_SIZE);
            }
            owned_page(&mut pm, KERNEL_HALF);
            // SAFETY: Only numbers are mapped here.
            unsafe {
                pm.map(0x1000_u64, 0x8000_0000_u64, true, true)
                    .expect("memory")
            };
            assert!(live.get() > 601);
        }
        assert_eq!(live.get(), 0, "everything was freed");
    }

    #[test]
    fn drop_leaves_the_shared_kernel_half() {
        let live = std::cell::Cell::new(0);
        let mut kernel = counting(&live);
        kernel.allocate_kernel_half().expect("memory");
        owned_page(&mut kernel, KERNEL_HALF);
        let kernel_allocations = live.get();
        {
            let mut user = counting(&live);
            // SAFETY: `kernel` outlives `user`.
            unsafe { user.share_kernel_half(&kernel) };
            owned_page(&mut user, 0x40_0000);
        }
        assert_eq!(live.get(), kernel_allocations);
        assert!(kernel.is_mapped(KERNEL_HALF));
    }

    #[test]
    #[should_panic(expected = "huge page")]
    fn unmapping_part_of_a_huge_page_panics() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here, and nothing uses the pages.
        unsafe {
            pm.huge_map(0_u64, 0x20_0000_u64, true, false)
                .expect("memory");
            pm.unmap(0x20_1000_u64);
        }
    }

    #[test]
    fn usize_addresses() {
        let mut pm = page_manager();
        // SAFETY: Only numbers are mapped here: these page tables are never loaded.
        unsafe {
            pm.map(0x1000_usize, 0x40_0000_usize, true, true)
                .expect("memory")
        };
        assert!(pm.can_access_range(0x40_0000_usize, 0x1000_usize, true, true));
        assert!(!pm.can_access(0x40_1000_usize, false, false));
    }
}
