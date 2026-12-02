//! The Rust entry point of the x86_64 kernel, and the boot-time tests
//! (`KIDNEYOS_TEST`).

use super::{
    cpu, gdt,
    idt::{self, TrapFrame},
    paging::{self, phys_to_virt},
    syscall_entry,
};
use crate::{
    INIT_PROGRAMS,
    drivers::input::keyboard::atkbd,
    interrupts::{IntrLevel, mutex_irq::hold_interrupts, pic, timer},
    kernel_allocator, ktest,
    paging::{PageManager, PageManagerDefault},
    start_kernel,
    threading::thread_functions::ThreadFunction,
};
use core::{
    fmt,
    hint::spin_loop,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use kidneyos_shared::{
    console,
    mem::regions::PhysRegion,
    multiboot2::{EXPECTED_MAGIC, Info, InfoTag},
    paging::PageFlags,
    println,
    serial::{inb, outb},
};

/// Set at build time with `make KIDNEYOS_TEST=...` to run one of
/// the tests below while booting, or the kernel tests (`ktest`).
const TEST: Option<&str> = ktest::TEST;

/// The address `KIDNEYOS_TEST=pagefault` writes to: unmapped, so the write
/// faults, and the page fault handler maps a page there. It must be canonical
/// (bit 47 clear in the lower half), or the write raises #GP instead.
const PAGE_FAULT_TEST_ADDRESS: u64 = 0x0000_0BAD_BEEF_0128;

/// The user address where `KIDNEYOS_TEST=smep` puts a `ret` instruction.
const SMEP_TEST_ADDRESS: usize = 0x0000_05EE_0000;

/// The user address that `KIDNEYOS_TEST=smap` reads without the user copies.
const SMAP_TEST_ADDRESS: usize = 0x0000_05AA_0000;

/// Called by `_start` in boot.s, in long mode, with the multiboot2 magic and
/// the physical address of the multiboot2 boot information.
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

    // SAFETY: Only changes how x87/SSE instructions behave, which the kernel
    // doesn't use.
    unsafe { enable_sse() };

    // SAFETY: The bootloader passed the physical address of a valid boot
    // information structure, which nothing has overwritten (nothing has
    // allocated memory yet). The boot stub maps it in the direct map, as the
    // assertion checks.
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
    // information (which the memory map is part of).
    let reserved = [image_region(), {
        let start = multiboot2_info_phys as u64;
        PhysRegion {
            start,
            end: start + u64::from(info.total_size),
        }
    }];
    let memory = paging::init_frames(memory_map, &reserved);

    // SAFETY: Called once; the stack, the descriptor tables and everything
    // else in use are in the kernel image.
    unsafe { paging::init_kernel_page_tables(&memory) };

    // SAFETY: The kernel page tables are loaded, they map no kernel code in a
    // user page, and no user page yet.
    unsafe { cpu::enable_protections() };
    // SAFETY: The kernel page tables are loaded.
    unsafe { cpu::enable_global_pages() };

    match TEST {
        None => {}
        Some("pagefault") => page_fault_test(),
        Some("smep") => smep_test(),
        Some("smap") => smap_test(),
        // Their kernel threads start below.
        Some("sleep" | "printstorm" | "ktest" | "sleeplock") => {}
        // The IDE driver's thread runs it, see drivers/ata/ata_core.rs.
        Some("ata") => {}
        // These only choose the init programs, see the Makefile.
        Some("usergp" | "protfault" | "badsyscall") => {}
        Some(test) => panic!("unknown KIDNEYOS_TEST {test:?}"),
    }

    // The kernel heap gets one region; the frame allocator above keeps the
    // rest.
    let heap = paging::take_largest_region();
    let to_usize = |addr| usize::try_from(addr).expect("physical addresses fit in usize");
    // SAFETY: Single core, interrupts disabled; the region is free memory in
    // the direct map that nothing else will hand out.
    unsafe { kernel_allocator().init(to_usize(heap.start)..to_usize(heap.end)) };

    // The address space of the thread kmain becomes: the kernel's half only.
    let page_manager = PageManager::default();
    // SAFETY: Same kernel half as the page tables loaded now, and nothing in
    // use is in the user half.
    unsafe { page_manager.load() };

    println!("Setting up PIT");
    // SAFETY: Interrupts are still disabled (until the threads start), and
    // the IDT handles every IRQ.
    unsafe {
        pic::pic_remap(pic::PIC1_OFFSET, pic::PIC2_OFFSET);
        pic::init_pit();
    }
    println!("PIT set up!");

    let kernel_threads: &[ThreadFunction] = match TEST {
        Some("sleep") => &[timer::sleep_test::long, timer::sleep_test::short],
        Some("printstorm") => &[preemption_test, preemption_test, printstorm_test],
        Some("ktest") => &[ktest::run, super::ktests::context_switch_partner],
        Some("sleeplock") => &[crate::sync::held_spinlocks::sleep_under_lock_test],
        _ => &[preemption_test, preemption_test],
    };
    start_kernel(page_manager, INIT_PROGRAMS, kernel_threads)
}

/// Lets user programs use SSE (every x86_64 CPU has it): CR0.EM off (no x87
/// emulation), CR0.MP on (wait/fwait honour CR0.TS), CR0.NE on (x87 errors
/// raise #MF rather than the legacy external interrupt), and CR4.OSFXSR
/// (fxsave/fxrstor and SSE instructions) and CR4.OSXMMEXCPT (unmasked SIMD
/// floating-point exceptions raise #XM rather than #UD) on. Threads' register
/// state is switched with `fxsave`/`fxrstor` (see `context::FpuState`).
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

/// The physical memory the kernel image (including the boot stub) was loaded
/// into.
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
/// handler prints the fault (with cr2), maps a page there and returns, so the
/// write is retried and succeeds.
fn page_fault_test() {
    fn map_test_page(cr2: u64, _frame: &TrapFrame) -> bool {
        // SAFETY: Nothing uses this address yet.
        cr2 == PAGE_FAULT_TEST_ADDRESS && unsafe { paging::map_fresh_page(cr2) }
    }

    println!("KIDNEYOS_TEST=pagefault: writing to {PAGE_FAULT_TEST_ADDRESS:#018X}");
    idt::set_page_fault_fixup(map_test_page);

    let pointer = PAGE_FAULT_TEST_ADDRESS as *mut u64;
    // SAFETY: Faults, and the handler maps the page before the write is
    // retried. Volatile, so that the write and read really happen.
    let value = unsafe {
        pointer.write_volatile(0x1234_5678);
        pointer.read_volatile()
    };
    assert_eq!(value, 0x1234_5678);
    println!("KIDNEYOS_TEST=pagefault: passed, read back {value:#X} after the page fault");
}

/// `KIDNEYOS_TEST=smep`: maps a user page that holds a `ret` instruction,
/// and calls it. With SMEP on, the call is a page fault (an instruction fetch
/// from a user page, error code bit 4) that nothing handles, so the kernel
/// panics: that is the pass. If the call returns, the kernel ran user code,
/// and the test fails.
fn smep_test() {
    // A CPU without SMEP can't pass, even by accident.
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

    // SAFETY: The page holds `ret`, so if the CPU runs it, the call returns
    // at once and changes nothing.
    let user_code = unsafe { core::mem::transmute::<usize, extern "C" fn()>(SMEP_TEST_ADDRESS) };
    user_code();
    println!("KIDNEYOS_TEST=smep: failed: the kernel ran code from a user page");
    crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure);
}

/// `KIDNEYOS_TEST=smap`: maps a user page and reads it directly, as a bug
/// that skips the user copies would. With SMAP on (and AC clear), the read is
/// a page fault (a protection violation, error code bit 0) that nothing
/// handles, so the kernel panics: that is the pass. If the read gives the
/// byte, the kernel read user memory, and the test fails.
fn smap_test() {
    // A CPU without SMAP can't pass, even by accident.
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

    // SAFETY: The page is mapped and readable (without SMAP), and nothing
    // else uses it. Volatile, so that the read really happens. This is the
    // access that the AC rule forbids: it must fault.
    let value = unsafe { (SMAP_TEST_ADDRESS as *const u8).read_volatile() };
    println!("KIDNEYOS_TEST=smap: failed: the kernel read {value:#X} from a user page");
    crate::ktest::exit_qemu(crate::ktest::QemuExitCode::Failure);
}

static PREEMPTION_TEST_THREADS: AtomicUsize = AtomicUsize::new(0);
static PREEMPTION_TEST_STARTED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];

/// Run by two kernel threads at startup, to show that the timer preempts
/// threads: each spins without yielding until the other one has started. The
/// first one to run only gets past that if it is preempted.
// Kernel threads don't make system calls, so this checks the timer's
// preemption on its own.
extern "C" fn preemption_test() -> i32 {
    let me = PREEMPTION_TEST_THREADS.fetch_add(1, Ordering::Relaxed) % 2;
    let other = 1 - me;
    PREEMPTION_TEST_STARTED[me].store(true, Ordering::Relaxed);

    let start = idt::ticks();
    while !PREEMPTION_TEST_STARTED[other].load(Ordering::Relaxed) {
        spin_loop();
    }
    let waited = idt::ticks() - start;

    // Each line is printed whole (the console lock masks interrupts).
    if waited > 0 {
        println!(
            "Preemption test: thread {me} was preempted while spinning, \
             and saw thread {other} start {waited} ticks later"
        );
    } else {
        println!("Preemption test: thread {me} started after thread {other}");
    }
    0
}

/// How many lines `KIDNEYOS_TEST=printstorm` prints.
const PRINTSTORM_LINES: usize = 300;
/// The scancodes it injects, in turn: left Shift press and release. The
/// keyboard handler only changes its Shift state for them, so the shell gets
/// no input.
const PRINTSTORM_SCANCODES: [u8; 2] = [0x2A, 0xAA];
/// The longest it waits for the keyboard handler, in timer ticks (about 18 a
/// second).
const PRINTSTORM_TIMEOUT_TICKS: u64 = 18 * 30;
/// The kernel address it writes to once: unmapped, in the higher half but
/// below the kernel image (in its top-level page table entry, which every
/// address space shares).
const PRINTSTORM_FAULT_ADDRESS: u64 = 0xFFFF_FFA0_BADB_E000;
/// The longest it waits for the keyboard controller while interrupts are
/// masked (the timer does not tick then), in status reads.
const PRINTSTORM_MASKED_SPINS: u32 = 10_000_000;

/// `KIDNEYOS_TEST=printstorm`: a kernel thread prints many lines while
/// interrupt and exception handlers print too. The paths it covers:
///
/// - The keyboard interrupt (IRQ 1). For each line, the thread makes the
///   keyboard controller send a scancode while it holds the console. Thus the
///   interrupt is pending (masked) while the line is printed, and it arrives
///   when the console is released. The handler then prints the scancode.
/// - The page fault exception. Once, the thread writes to an unmapped kernel
///   address while it formats a line, thus while it holds the console. A
///   page fault fixup maps a page there and prints. It finds the console
///   held, so its message goes to the serial port directly.
/// - The timer interrupt (IRQ 0) preempts the thread between lines. It does
///   not print.
///
/// The panic path (`console::emergency_print`, which takes the console even
/// when it is held) is covered by the `console` host test `lock_rules`.
///
/// It passes when it prints "printstorm: passed" without a fault or a hang.
extern "C" fn printstorm_test() -> i32 {
    /// Maps a page at `PRINTSTORM_FAULT_ADDRESS`, and prints.
    fn map_fault_page(cr2: u64, _frame: &TrapFrame) -> bool {
        // SAFETY: Nothing uses this address yet.
        let mapped = cr2 == PRINTSTORM_FAULT_ADDRESS && unsafe { paging::map_fresh_page(cr2) };
        if mapped {
            println!("printstorm: the page fault fixup mapped {cr2:#X}");
        }
        mapped
    }

    /// Writes to an unmapped address while it is formatted, which is while
    /// the console is held. The page fault happens only the first time: the
    /// console formats the arguments once for each output.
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
    atkbd::print_scancodes(true);
    for line in 0..PRINTSTORM_LINES {
        let scancode = PRINTSTORM_SCANCODES[line % PRINTSTORM_SCANCODES.len()];
        // The handler must have taken the previous scancode. Interrupts are
        // enabled here, so it does.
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

    // Wait for the handler to print the last scancodes.
    let start = idt::ticks();
    while atkbd::printed_scancodes() < PRINTSTORM_LINES {
        assert!(
            idt::ticks() - start < PRINTSTORM_TIMEOUT_TICKS,
            "printstorm: only {} of {PRINTSTORM_LINES} keyboard interrupts arrived",
            atkbd::printed_scancodes()
        );
        spin_loop();
    }
    atkbd::print_scancodes(false);
    println!(
        "printstorm: passed ({PRINTSTORM_LINES} lines, {} keyboard interrupts printed)",
        atkbd::printed_scancodes()
    );
    0
}

/// The PS/2 controller's data, status and command ports.
const PS2_DATA: u16 = 0x60;
const PS2_STATUS: u16 = 0x64;
const PS2_COMMAND: u16 = 0x64;
/// Status bits: the output buffer (to us) is full, the input buffer (to the
/// controller) is full.
const PS2_OUTPUT_FULL: u8 = 1 << 0;
const PS2_INPUT_FULL: u8 = 1 << 1;

/// Waits until the keyboard interrupt handler has read the controller's
/// output buffer. Interrupts must be enabled.
fn wait_for_keyboard_handler() {
    let start = idt::ticks();
    // SAFETY: Reading the status register changes nothing.
    while unsafe { inb(PS2_STATUS) } & PS2_OUTPUT_FULL != 0 {
        assert!(
            idt::ticks() - start < PRINTSTORM_TIMEOUT_TICKS,
            "printstorm: the keyboard handler did not read the last scancode"
        );
        spin_loop();
    }
}

/// Makes the PS/2 controller send `scancode` as if the keyboard had sent it,
/// which raises IRQ 1. The output buffer must be empty (see
/// [`wait_for_keyboard_handler`]). It can be called with interrupts masked.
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

    // The command and its byte must not be split by the handler reading the
    // data port.
    let _interrupts = hold_interrupts(IntrLevel::IntrOff);
    wait_for_controller();
    // SAFETY: A controller command that only puts a byte in the output
    // buffer.
    unsafe { outb(PS2_COMMAND, WRITE_FIRST_PORT_OUTPUT) };
    wait_for_controller();
    // SAFETY: The byte for the command above.
    unsafe { outb(PS2_DATA, scancode) };
}
