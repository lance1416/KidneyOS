//! The Rust entry point of the x86_64 kernel, and the boot-time tests
//! (`KIDNEYOS_TEST`).

use super::{
    cpu, gdt,
    idt::{self, TrapFrame},
    paging::{self, phys_to_virt},
    syscall_entry,
};
use crate::{
    console,
    mem::regions::PhysRegion,
    multiboot2::{EXPECTED_MAGIC, Info, InfoTag},
    paging::PageFlags,
    println,
    serial::{inb, outb},
};
use crate::{
    interrupts::{IntrLevel, mutex_irq::hold_interrupts, pic, timer},
    kernel::kernel,
    ktest::TEST,
    mem::kernel_allocator,
    task,
};
use core::{
    fmt,
    hint::spin_loop,
    sync::atomic::{AtomicUsize, Ordering},
};

/// The unmapped address that `KIDNEYOS_TEST=pagefault` writes to. It must be
/// canonical, or the write raises #GP.
const PAGE_FAULT_TEST_ADDRESS: u64 = 0x0000_0BAD_BEEF_0128;

/// The user address where `KIDNEYOS_TEST=smep` puts a `ret` instruction.
const SMEP_TEST_ADDRESS: usize = 0x0000_05EE_0000;

/// The user address that `KIDNEYOS_TEST=smap` reads without the user copies.
const SMAP_TEST_ADDRESS: usize = 0x0000_05AA_0000;

/// The Rust entry point. `_start` (boot.s) calls it in long mode, with the
/// multiboot2 magic and the physical address of the boot information.
#[unsafe(no_mangle)]
extern "C" fn kmain(magic: u32, multiboot2_info_phys: usize) -> ! {
    console::init();

    println!("KidneyOS x86_64: hello");

    assert_eq!(
        magic, EXPECTED_MAGIC,
        "invalid multiboot2 magic, expected {EXPECTED_MAGIC:#X}, got {magic:#X}"
    );

    // SAFETY: Called once, with interrupts disabled.
    unsafe {
        gdt::init();
        idt::init();
        syscall_entry::init();
    }
    println!("GDT, TSS, IDT and syscall loaded");
    // SAFETY: They are loaded.
    unsafe { cpu::enable_machine_checks() };

    // SAFETY: The kernel uses no x87 or SSE instructions.
    unsafe { enable_sse() };

    // SAFETY: The bootloader passed the physical address of a valid boot
    // information structure. Nothing has allocated memory, so it is intact.
    // The boot stub's direct map covers it (checked below).
    let info = unsafe {
        let phys = multiboot2_info_phys as u64;
        assert!(phys < 1 << 30, "the multiboot2 information isn't mapped");
        &*(phys_to_virt(phys) as *const Info)
    };
    let memory_map = info
        .iter()
        .find_map(|tag| match tag {
            InfoTag::MemoryMap(tag) => Some(tag),
            _ => None,
        })
        .expect("no memory map in the multiboot2 information");

    // The frame allocator must not hand out the kernel image or the boot
    // information.
    let reserved = [image_region(), {
        let start = multiboot2_info_phys as u64;
        PhysRegion {
            start,
            end: start + u64::from(info.total_size),
        }
    }];
    let memory = paging::init_frames(memory_map, &reserved);

    // SAFETY: Called once. Everything in use is in the kernel image.
    unsafe { paging::init_kernel_page_tables(&memory) };

    // SAFETY: The kernel page tables are loaded, and they map no user page.
    unsafe { cpu::enable_protections() };
    // SAFETY: The kernel page tables are loaded.
    unsafe { cpu::enable_global_pages() };

    match TEST {
        None => {}
        Some("pagefault") => page_fault_test(),
        Some("smep") => smep_test(),
        Some("smap") => smap_test(),
        // The kernel runs the other tests.
        Some(_) => {}
    }

    // SAFETY: Single core, interrupts disabled. The regions are free memory in
    // the direct map, and nothing else hands them out.
    unsafe { kernel_allocator().init(paging::take_free_regions().as_slice()) };

    task::adopt_boot_code();

    println!("Setting up PIT");
    // SAFETY: Interrupts are disabled until the threads start, and the IDT
    // handles every IRQ.
    unsafe {
        pic::pic_remap(pic::PIC1_OFFSET, pic::PIC2_OFFSET);
        pic::init_pit();
    }
    println!("PIT set up!");

    kernel().main()
}

/// Enables x87 and SSE for user programs.
///
/// - CR0: EM off (no x87 emulation), MP on (`wait` honours TS), NE on (x87
///   errors raise #MF).
/// - CR4: OSFXSR on (`fxsave`, `fxrstor` and SSE), OSXMMEXCPT on (SIMD
///   floating-point exceptions raise #XM).
///
/// `context::FpuState` holds each thread's registers.
///
/// # Safety
///
/// The kernel must not depend on the x87 and SSE state.
unsafe fn enable_sse() {
    const CR0_MP: u64 = 1 << 1;
    const CR0_EM: u64 = 1 << 2;
    const CR0_TS: u64 = 1 << 3;
    const CR0_NE: u64 = 1 << 5;
    const CR4_OSFXSR: u64 = 1 << 9;
    const CR4_OSXMMEXCPT: u64 = 1 << 10;
    // SAFETY: Per the caller.
    unsafe {
        core::arch::asm!(
            "mov {tmp}, cr0",
            "and {tmp}, {cr0_clear}",
            "or {tmp}, {cr0_set}",
            "mov cr0, {tmp}",
            "mov {tmp}, cr4",
            "or {tmp}, {cr4_set}",
            "mov cr4, {tmp}",
            tmp = out(reg) _,
            cr0_clear = in(reg) !(CR0_EM | CR0_TS),
            cr0_set = const CR0_MP | CR0_NE,
            cr4_set = const CR4_OSFXSR | CR4_OSXMMEXCPT,
            options(nostack),
        );
    }
}

/// The physical memory that holds the kernel image and the boot stub.
fn image_region() -> PhysRegion {
    unsafe extern "C" {
        static image_start_phys: u8;
        static kernel_end_phys: u8;
    }
    // Only the addresses of the linker symbols are used.
    PhysRegion {
        start: &raw const image_start_phys as u64,
        end: &raw const kernel_end_phys as u64,
    }
}

/// `KIDNEYOS_TEST=pagefault`: writes to an unmapped address. The page fault
/// fixup maps a page there, and the write is retried.
fn page_fault_test() {
    fn map_test_page(cr2: u64, _frame: &TrapFrame) -> bool {
        // SAFETY: Nothing uses this address yet.
        cr2 == PAGE_FAULT_TEST_ADDRESS && unsafe { paging::map_fresh_page(cr2) }
    }

    println!("KIDNEYOS_TEST=pagefault: writing to {PAGE_FAULT_TEST_ADDRESS:#018X}");
    idt::set_page_fault_fixup(map_test_page);

    let pointer = PAGE_FAULT_TEST_ADDRESS as *mut u64;
    // SAFETY: The fixup maps the page before the write is retried. Volatile,
    // so that the accesses happen.
    let value = unsafe {
        pointer.write_volatile(0x1234_5678);
        pointer.read_volatile()
    };
    assert_eq!(value, 0x1234_5678);
    println!("KIDNEYOS_TEST=pagefault: passed, read back {value:#X} after the page fault");
}

/// `KIDNEYOS_TEST=smep`: calls a `ret` instruction in a user page. SMEP must
/// turn the call into a fatal page fault, so the test passes when the kernel
/// panics.
fn smep_test() {
    // Without SMEP, another fault must not count as a pass.
    assert!(
        cpu::cr4() & cpu::CR4_SMEP != 0,
        "KIDNEYOS_TEST=smep: failed: SMEP is off"
    );
    let flags = PageFlags {
        write: false,
        user: true,
        exec: true,
    };
    // SAFETY: Nothing uses this address.
    let frame = unsafe { paging::map_fresh_frame(SMEP_TEST_ADDRESS as u64, flags) }
        .expect("KIDNEYOS_TEST=smep: no memory for the test page");
    // SAFETY: The frame is fresh, only this page maps it, and the direct map
    // maps it writable.
    unsafe { (phys_to_virt(frame) as *mut u8).write(0xC3) }; // ret
    println!("KIDNEYOS_TEST=smep: calling user code at {SMEP_TEST_ADDRESS:#X}");

    // SAFETY: The page holds `ret`, so the call has no effect if it runs.
    let user_code = unsafe { core::mem::transmute::<usize, extern "C" fn()>(SMEP_TEST_ADDRESS) };
    user_code();
    println!("KIDNEYOS_TEST=smep: failed: the kernel ran code from a user page");
    crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure);
}

/// `KIDNEYOS_TEST=smap`: reads a user page without the user copies. SMAP must
/// turn the read into a fatal page fault, so the test passes when the kernel
/// panics.
fn smap_test() {
    // Without SMAP, another fault must not count as a pass.
    assert!(
        cpu::cr4() & cpu::CR4_SMAP != 0,
        "KIDNEYOS_TEST=smap: failed: SMAP is off"
    );
    let flags = PageFlags {
        write: false,
        user: true,
        exec: false,
    };
    // SAFETY: Nothing uses this address.
    let frame = unsafe { paging::map_fresh_frame(SMAP_TEST_ADDRESS as u64, flags) }
        .expect("KIDNEYOS_TEST=smap: no memory for the test page");
    // SAFETY: The frame is fresh, only this page maps it, and the direct map
    // maps it writable.
    unsafe { (phys_to_virt(frame) as *mut u8).write(0x5A) };
    println!("KIDNEYOS_TEST=smap: reading user memory at {SMAP_TEST_ADDRESS:#X}");

    // SAFETY: The page is mapped and readable, and nothing else uses it.
    // Volatile, so that the read happens. It breaks the AC rule on purpose.
    let value = unsafe { (SMAP_TEST_ADDRESS as *const u8).read_volatile() };
    println!("KIDNEYOS_TEST=smap: failed: the kernel read {value:#X} from a user page");
    crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure);
}

/// The number of keyboard interrupts that printed.
static PRINTED_INTERRUPTS: AtomicUsize = AtomicUsize::new(0);

/// Prints each keyboard interrupt, for `KIDNEYOS_TEST=printstorm`.
pub fn on_keyboard_interrupt() {
    if TEST == Some("printstorm") {
        let n = PRINTED_INTERRUPTS.fetch_add(1, Ordering::Relaxed);
        println!("keyboard interrupt {n}");
    }
}

/// How many lines `KIDNEYOS_TEST=printstorm` prints.
const PRINTSTORM_LINES: usize = 300;
/// The scancodes it injects, in turn: left Shift press and release. They give
/// the shell no input.
const PRINTSTORM_SCANCODES: [u8; 2] = [0x2A, 0xAA];
/// The longest wait for the keyboard handler, in timer ticks (30 seconds).
const PRINTSTORM_TIMEOUT_TICKS: u64 = 30 * 100;
/// The unmapped kernel address it writes to once. It is in the top-level page
/// table entry of the kernel image, which every address space shares.
const PRINTSTORM_FAULT_ADDRESS: u64 = 0xFFFF_FFA0_BADB_E000;
/// The longest wait for the keyboard controller with interrupts masked, in
/// status reads.
const PRINTSTORM_MASKED_SPINS: u32 = 10_000_000;

/// `KIDNEYOS_TEST=printstorm`: a kernel thread prints many lines while
/// interrupt and exception handlers print too.
///
/// - Keyboard interrupt: the thread makes the keyboard controller send a
///   scancode while it holds the console. The interrupt arrives when the
///   console is released, and [`on_keyboard_interrupt`] prints.
/// - Page fault: once, formatting a line writes to an unmapped kernel address,
///   with the console held. The fixup maps a page and prints to the serial
///   port directly.
/// - Timer interrupt: preempts the thread between lines.
pub fn printstorm_test() -> i32 {
    /// Maps a page at `PRINTSTORM_FAULT_ADDRESS`, and prints.
    fn map_fault_page(cr2: u64, _frame: &TrapFrame) -> bool {
        // SAFETY: Nothing uses this address yet.
        let mapped = cr2 == PRINTSTORM_FAULT_ADDRESS && unsafe { paging::map_fresh_page(cr2) };
        if mapped {
            println!("printstorm: the page fault fixup mapped {cr2:#X}");
        }
        mapped
    }

    /// Writes to an unmapped address while it is formatted. Only the first
    /// write faults: the console formats the arguments once for each output.
    struct PageFault;

    impl fmt::Display for PageFault {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            let pointer = PRINTSTORM_FAULT_ADDRESS as *mut u64;
            // SAFETY: The fixup maps the page before the write is retried.
            // Nothing else uses this address.
            unsafe { pointer.write_volatile(0x5157_0F4E) };
            f.write_str("printstorm: returned from the page fault")
        }
    }

    idt::set_page_fault_fixup(map_fault_page);
    for line in 0..PRINTSTORM_LINES {
        let scancode = PRINTSTORM_SCANCODES[line % PRINTSTORM_SCANCODES.len()];
        // The handler must have taken the previous scancode.
        wait_for_keyboard_handler();
        let mut console = console::lock();
        send_scancode(scancode);
        console.write_fmt_to_both(None, format_args!("printstorm {line:3}: {:=<60}\n", ""));
        // The keyboard interrupt arrives here.
        drop(console);
        if line == PRINTSTORM_LINES / 2 {
            println!("{PageFault}");
        }
    }

    // Wait for the last interrupts.
    let start = timer::ticks();
    while PRINTED_INTERRUPTS.load(Ordering::Relaxed) < PRINTSTORM_LINES {
        assert!(
            timer::ticks() - start < PRINTSTORM_TIMEOUT_TICKS,
            "printstorm: only {} of {PRINTSTORM_LINES} keyboard interrupts arrived",
            PRINTED_INTERRUPTS.load(Ordering::Relaxed)
        );
        spin_loop();
    }
    println!(
        "printstorm: passed ({PRINTSTORM_LINES} lines, {} keyboard interrupts printed)",
        PRINTED_INTERRUPTS.load(Ordering::Relaxed)
    );
    0
}

/// The PS/2 controller's data, status and command ports.
const PS2_DATA: u16 = 0x60;
const PS2_STATUS: u16 = 0x64;
const PS2_COMMAND: u16 = 0x64;
/// Status bits: the output buffer (to the CPU) is full, the input buffer (to
/// the controller) is full.
const PS2_OUTPUT_FULL: u8 = 1 << 0;
const PS2_INPUT_FULL: u8 = 1 << 1;

/// Waits until the keyboard interrupt handler has read the output buffer.
/// Interrupts must be enabled.
fn wait_for_keyboard_handler() {
    let start = timer::ticks();
    // SAFETY: Reading the status register changes nothing.
    while unsafe { inb(PS2_STATUS) } & PS2_OUTPUT_FULL != 0 {
        assert!(
            timer::ticks() - start < PRINTSTORM_TIMEOUT_TICKS,
            "printstorm: the keyboard handler did not read the last scancode"
        );
        spin_loop();
    }
}

/// Makes the PS/2 controller send `scancode` as if it came from the keyboard,
/// which raises IRQ 1. The output buffer must be empty (see
/// [`wait_for_keyboard_handler`]).
fn send_scancode(scancode: u8) {
    /// "Write the next byte to the first port's output buffer".
    const WRITE_FIRST_PORT_OUTPUT: u8 = 0xD2;

    let wait_for_controller = || {
        let mut spins = 0;
        // SAFETY: Reading the status register changes nothing.
        while unsafe { inb(PS2_STATUS) } & PS2_INPUT_FULL != 0 {
            spins += 1;
            assert!(
                spins < PRINTSTORM_MASKED_SPINS,
                "printstorm: the keyboard controller is stuck"
            );
            spin_loop();
        }
    };

    // The handler must not read the data port between the command and its
    // byte.
    let _interrupts = hold_interrupts(IntrLevel::IntrOff);
    wait_for_controller();
    // SAFETY: The command only puts a byte in the output buffer.
    unsafe { outb(PS2_COMMAND, WRITE_FIRST_PORT_OUTPUT) };
    wait_for_controller();
    // SAFETY: The byte for the command above.
    unsafe { outb(PS2_DATA, scancode) };
}
