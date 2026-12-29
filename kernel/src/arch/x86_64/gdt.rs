//! The 64-bit GDT and TSS.
//!
//! In long mode, a code segment selects only the privilege level and 64-bit
//! mode. The TSS holds stack pointers: for interrupts from user mode (`rsp0`)
//! and for the interrupt stack table (IST).
//!
//! See <https://wiki.osdev.org/GDT_Tutorial#Long_Mode_Setup> and
//! <https://wiki.osdev.org/Task_State_Segment#Long_Mode>.

use core::{cell::UnsafeCell, mem::size_of, ptr::NonNull, sync::atomic::AtomicBool};
use kidneyos_shared::mem::PAGE_FRAME_SIZE;

pub const KERNEL_CODE_SELECTOR: u16 = 0x08;
pub const KERNEL_DATA_SELECTOR: u16 = 0x10;
// `sysret` requires user data before user code (see syscall_entry.rs).
pub const USER_DATA_SELECTOR: u16 = 0x18 | 3;
pub const USER_CODE_SELECTOR: u16 = 0x20 | 3;
pub const TSS_SELECTOR: u16 = 0x28;

/// The IST entry for double faults (1-based, as in IDT gates).
pub const DOUBLE_FAULT_IST: u8 = 1;
/// The IST entry for NMIs.
pub const NMI_IST: u8 = 2;
/// The IST entry for machine checks.
pub const MACHINE_CHECK_IST: u8 = 3;

/// Bits of a segment descriptor's access byte.
mod access {
    pub const PRESENT: u8 = 1 << 7;
    pub const DPL_3: u8 = 3 << 5;
    /// A code or data segment (not a system segment such as the TSS).
    pub const CODE_OR_DATA: u8 = 1 << 4;
    pub const EXECUTABLE: u8 = 1 << 3;
    /// Readable for code, writable for data.
    pub const READ_WRITE: u8 = 1 << 1;
}

/// Bits of a segment descriptor's flags (the upper nibble of byte 6).
mod flags {
    /// The limit is in 4KiB pages.
    pub const GRANULARITY: u8 = 1 << 3;
    /// A 32-bit segment (data segments; ignored in long mode).
    pub const SIZE_32: u8 = 1 << 2;
    /// A 64-bit code segment.
    pub const LONG_MODE: u8 = 1 << 1;
}

/// The descriptor of a flat segment (base 0, limit 0xFFFFF).
const fn flat_segment(access: u8, flags: u8) -> u64 {
    const LIMIT: u64 = 0xF_FFFF;
    (LIMIT & 0xFFFF) | (access as u64) << 40 | (LIMIT >> 16) << 48 | (flags as u64 & 0xF) << 52
}

use access::{CODE_OR_DATA, DPL_3, EXECUTABLE, PRESENT, READ_WRITE};
use flags::{GRANULARITY, LONG_MODE, SIZE_32};

const KERNEL_CODE: u64 = flat_segment(
    PRESENT | CODE_OR_DATA | EXECUTABLE | READ_WRITE,
    GRANULARITY | LONG_MODE,
);
const KERNEL_DATA: u64 = flat_segment(PRESENT | CODE_OR_DATA | READ_WRITE, GRANULARITY | SIZE_32);
const USER_DATA: u64 = flat_segment(
    PRESENT | DPL_3 | CODE_OR_DATA | READ_WRITE,
    GRANULARITY | SIZE_32,
);
const USER_CODE: u64 = flat_segment(
    PRESENT | DPL_3 | CODE_OR_DATA | EXECUTABLE | READ_WRITE,
    GRANULARITY | LONG_MODE,
);

/// Returns the two GDT entries of a 64-bit TSS descriptor.
fn tss_descriptor(base: u64, limit: u32) -> [u64; 2] {
    const PRESENT_AVAILABLE_TSS: u64 = 0x89;
    let limit = u64::from(limit);
    let low = (limit & 0xFFFF)
        | (base & 0xFF_FFFF) << 16
        | PRESENT_AVAILABLE_TSS << 40
        | ((limit >> 16) & 0xF) << 48
        | ((base >> 24) & 0xFF) << 56;
    [low, base >> 32]
}

#[repr(C, packed(4))]
struct TaskStateSegment {
    _reserved0: u32,
    /// The stack pointers for interrupts to rings 0-2 (only rsp0 is used).
    rsp: [u64; 3],
    _reserved1: u64,
    /// The interrupt stack table. A gate with a nonzero IST field `n` always
    /// switches to `ist[n - 1]`.
    ist: [u64; 7],
    _reserved2: u64,
    _reserved3: u16,
    iomap_base: u16,
}

const TSS_SIZE: usize = size_of::<TaskStateSegment>();
const _: () = assert!(TSS_SIZE == 104);

impl TaskStateSegment {
    /// A TSS without stacks and without an I/O permission bitmap
    /// (`iomap_base` is past the end), so user mode can use no port.
    const fn new() -> Self {
        Self {
            _reserved0: 0,
            rsp: [0; 3],
            _reserved1: 0,
            ist: [0; 7],
            _reserved2: 0,
            _reserved3: 0,
            #[expect(clippy::cast_possible_truncation, reason = "checked above: 104")]
            iomap_base: TSS_SIZE as u16,
        }
    }
}

/// Memory that the CPU reads and writes through GDTR, TR or the IST. The
/// kernel reaches it only through raw pointers.
#[repr(transparent)]
struct CpuOwned<T>(UnsafeCell<T>);

// SAFETY: Only `init` (once) and `set_kernel_stack` write the contents, both
// with interrupts disabled, and nothing makes references to them.
unsafe impl<T> Sync for CpuOwned<T> {}

impl<T> CpuOwned<T> {
    const fn new(value: T) -> Self {
        Self(UnsafeCell::new(value))
    }

    const fn get(&self) -> *mut T {
        self.0.get()
    }
}

const IST_STACK_SIZE: usize = 16 * 1024;

/// A stack for the interrupt stack table, above a guard page that the kernel's
/// page tables don't map.
#[repr(C, align(4096))]
struct IstStack {
    guard: [u8; PAGE_FRAME_SIZE],
    stack: CpuOwned<[u8; IST_STACK_SIZE]>,
}

impl IstStack {
    const fn new() -> Self {
        Self {
            guard: [0; PAGE_FRAME_SIZE],
            stack: CpuOwned::new([0; IST_STACK_SIZE]),
        }
    }

    fn top(&self) -> u64 {
        self.stack.get().wrapping_add(1) as u64
    }
}

/// Null, kernel code and data, user data and code, and the two entries of the
/// TSS (set by `init`).
const GDT_LEN: usize = 7;
static GDT: CpuOwned<[u64; GDT_LEN]> =
    CpuOwned::new([0, KERNEL_CODE, KERNEL_DATA, USER_DATA, USER_CODE, 0, 0]);
static TSS: CpuOwned<TaskStateSegment> = CpuOwned::new(TaskStateSegment::new());
static DOUBLE_FAULT_STACK: IstStack = IstStack::new();
static NMI_STACK: IstStack = IstStack::new();
static MACHINE_CHECK_STACK: IstStack = IstStack::new();

/// The addresses of the guard pages in the kernel image, from the lowest up:
/// those of the boot stack and of the IST stacks.
#[cfg(target_os = "none")]
pub fn image_guard_pages() -> [u64; 4] {
    unsafe extern "C" {
        /// The page below the stack of kmain (see boot.s).
        static kernel_stack_guard: u8;
    }
    // Only the address of the linker symbol is used.
    let mut pages = [
        &raw const kernel_stack_guard as u64,
        &raw const DOUBLE_FAULT_STACK.guard as u64,
        &raw const NMI_STACK.guard as u64,
        &raw const MACHINE_CHECK_STACK.guard as u64,
    ];
    pages.sort_unstable();
    pages
}

/// Whether `init` has run.
static INITIALIZED: AtomicBool = AtomicBool::new(false);

#[repr(C, packed)]
struct DescriptorTablePointer {
    limit: u16,
    base: u64,
}

/// Loads the GDT and the TSS, and reloads every segment register. Panics if
/// called twice.
///
/// # Safety
///
/// Interrupts must be disabled, and nothing may depend on the boot stub's GDT.
#[cfg(target_os = "none")]
pub unsafe fn init() {
    use core::{arch::asm, sync::atomic::Ordering};

    unsafe extern "C" {
        /// The stack of kmain (see boot.s).
        static kernel_stack_top: u8;
    }

    assert!(
        !INITIALIZED.swap(true, Ordering::Relaxed),
        "the GDT is initialized twice"
    );

    let tss = TSS.get();
    // SAFETY: The TSS isn't loaded yet, and only this call writes it. The
    // struct is packed, so the fields are written without references.
    unsafe {
        (*tss).rsp[0] = &raw const kernel_stack_top as u64;
        (*tss).ist[usize::from(DOUBLE_FAULT_IST - 1)] = DOUBLE_FAULT_STACK.top();
        (*tss).ist[usize::from(NMI_IST - 1)] = NMI_STACK.top();
        (*tss).ist[usize::from(MACHINE_CHECK_IST - 1)] = MACHINE_CHECK_STACK.top();
    }

    let gdt = GDT.get();
    let tss_index = usize::from(TSS_SELECTOR / 8);
    #[expect(clippy::cast_possible_truncation, reason = "checked above: 104")]
    let [low, high] = tss_descriptor(tss as u64, TSS_SIZE as u32 - 1);
    // SAFETY: This GDT isn't loaded yet, and only this call writes it.
    unsafe {
        (*gdt)[tss_index] = low;
        (*gdt)[tss_index + 1] = high;
    }

    #[expect(clippy::cast_possible_truncation, reason = "7 entries")]
    let pointer = DescriptorTablePointer {
        limit: size_of::<[u64; GDT_LEN]>() as u16 - 1,
        base: gdt as u64,
    };
    // SAFETY: The GDT is static, and has the kernel's segments and a valid TSS
    // descriptor. Interrupts are disabled, so none can see the segment
    // registers half reloaded.
    unsafe {
        asm!(
            "lgdt [{pointer}]",
            // Only a far jump, call or return changes cs.
            "push {code}",
            "lea {tmp}, [rip + 2f]",
            "push {tmp}",
            "retfq",
            "2:",
            "mov ds, {data:e}",
            "mov es, {data:e}",
            "mov ss, {data:e}",
            "xor {tmp:e}, {tmp:e}",
            "mov fs, {tmp:e}",
            "mov gs, {tmp:e}",
            "ltr {tss:x}",
            pointer = in(reg) &raw const pointer,
            code = const KERNEL_CODE_SELECTOR,
            data = in(reg) u32::from(KERNEL_DATA_SELECTOR),
            tss = in(reg) TSS_SELECTOR,
            tmp = out(reg) _,
        );
    }
}

/// Sets the stack that the CPU switches to for interrupts and system calls
/// from user mode. Interrupts must be disabled.
///
/// # Safety
///
/// `top` must be the 16-byte aligned top of a kernel stack that stays valid
/// while it is set, and that nothing else uses in user mode.
pub unsafe fn set_kernel_stack(top: NonNull<u8>) {
    #[cfg(target_os = "none")]
    assert!(
        !super::interrupts_enabled(),
        "the TSS stack must only change with interrupts disabled"
    );
    let tss = TSS.get();
    // SAFETY: The struct is packed, so it is written without a reference.
    // Interrupts are disabled (checked above), so the CPU doesn't read it.
    unsafe { (*tss).rsp[0] = top.as_ptr() as u64 };
    // `syscall` doesn't use the TSS.
    #[cfg(target_os = "none")]
    super::syscall_entry::set_kernel_stack(top.as_ptr() as u64);
}

#[cfg(test)]
mod tests {
    use super::{
        KERNEL_CODE, KERNEL_DATA, TSS_SIZE, TaskStateSegment, USER_CODE, USER_DATA, tss_descriptor,
    };
    use core::mem::offset_of;

    /// The encodings in the AMD and Intel manuals.
    #[test]
    fn flat_segments() {
        assert_eq!(KERNEL_CODE, 0x00AF_9A00_0000_FFFF);
        assert_eq!(KERNEL_DATA, 0x00CF_9200_0000_FFFF);
        assert_eq!(USER_DATA, 0x00CF_F200_0000_FFFF);
        assert_eq!(USER_CODE, 0x00AF_FA00_0000_FFFF);
    }

    #[test]
    fn tss_descriptor_higher_half() {
        let [low, high] = tss_descriptor(0xFFFF_8000_1234_5678, 0x67);
        assert_eq!(low, 0x1200_8934_5678_0067);
        assert_eq!(high, 0xFFFF_8000);
    }

    #[test]
    fn tss_descriptor_limit_high_bits() {
        let [low, high] = tss_descriptor(0x1000, 0xA_BCDE);
        assert_eq!(low, 0x000A_8900_1000_BCDE);
        assert_eq!(high, 0);
    }

    /// The layout in the AMD manual (vol. 2, "64-bit TSS").
    #[test]
    fn tss_layout() {
        assert_eq!(TSS_SIZE, 0x68);
        assert_eq!(offset_of!(TaskStateSegment, rsp), 0x04);
        assert_eq!(offset_of!(TaskStateSegment, ist), 0x24);
        assert_eq!(offset_of!(TaskStateSegment, iomap_base), 0x66);
        let tss = TaskStateSegment::new();
        assert_eq!({ tss.iomap_base }, 0x68, "no I/O permission bitmap");
    }
}
