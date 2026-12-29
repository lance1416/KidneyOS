//! Kernel tests of context switches, the timer interrupt and the kernel's page
//! tables.

use super::{cpu, gdt, interrupts_enabled, paging};
use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts, timer};
use crate::kernel_allocator;
use crate::mem::frame::Frame;
use crate::mem::vm_space::VmSpace;
use crate::threading::scheduling::scheduler_yield_and_continue;
use core::{
    hint::black_box,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use ostd::{mem::PAGE_FRAME_SIZE, paging::PageFlags, sizes::GB};

// Unmapped kernel addresses, one for each test that maps a page.
const FRESH_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_7E57_0000;
const REMAP_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_6E0B_0000;
const GLOBAL_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_610B_0000;

kernel_test! {
    /// The runner calls tests in thread context with interrupts enabled.
    fn interrupts_are_enabled() {
        assert!(interrupts_enabled());
    }
}

/// How many rounds `context_switch_ping_pong` does.
const PING_PONG_ROUNDS: u64 = 100;
/// How often it yields in one round before it fails.
const PING_PONG_MAX_YIELDS: u32 = 100_000;
/// Whose turn it is: odd for the partner, even for the test.
static PING_PONG_TURN: AtomicU64 = AtomicU64::new(0);

/// The partner thread of `context_switch_ping_pong`, which kmain.rs starts. It
/// ends after the last round.
pub fn context_switch_partner() -> i32 {
    loop {
        let turn = PING_PONG_TURN.load(Ordering::Acquire);
        if turn % 2 == 1 {
            PING_PONG_TURN.store(turn + 1, Ordering::Release);
        } else if turn >= 2 * PING_PONG_ROUNDS {
            return 0;
        }
        scheduler_yield_and_continue();
    }
}

kernel_test! {
    /// Passes the turn to the partner thread and back, with two context
    /// switches in each round.
    fn context_switch_ping_pong() {
        let kept = black_box(0x5EED_0000_u64);
        for round in 0..PING_PONG_ROUNDS {
            PING_PONG_TURN.store(2 * round + 1, Ordering::Release);
            let mut yields = 0;
            while PING_PONG_TURN.load(Ordering::Acquire) != 2 * round + 2 {
                yields += 1;
                assert!(
                    yields < PING_PONG_MAX_YIELDS,
                    "round {round}: the partner thread didn't take its turn"
                );
                scheduler_yield_and_continue();
            }
            assert_eq!(black_box(kept) + round, 0x5EED_0000 + round);
        }
    }
}

kernel_test! {
    /// The timer interrupt counts ticks, and wakes a sleeping thread at its
    /// deadline.
    fn timer_wakes_sleeper() {
        const SLEEP_TICKS: u32 = 3;
        let start = timer::ticks();
        timer::sleep(timer::TIMER_INTERRUPT_INTERVAL * SLEEP_TICKS);
        let slept = timer::ticks() - start;
        assert!(
            slept >= u64::from(SLEEP_TICKS),
            "woke after {slept} ticks, before the {SLEEP_TICKS} it slept for"
        );
        // Sleeping a zero duration doesn't block.
        timer::sleep(Duration::ZERO);
    }
}

kernel_test! {
    /// The kernel allocator uses every region of free memory. The test machine
    /// has 4 GiB, in regions of at most 3 GiB.
    fn all_free_memory_is_used() {
        assert!(kernel_allocator().frames_free() > 3 * GB / PAGE_FRAME_SIZE);
    }
}

kernel_test! {
    /// A page mapped at run time is usable at once, and can't be mapped twice.
    fn kernel_page_maps() {
        // SAFETY: Nothing else uses this address.
        assert!(unsafe { paging::map_fresh_page(FRESH_PAGE_ADDRESS) });
        let pointer = FRESH_PAGE_ADDRESS as *mut u64;
        // SAFETY: Mapped above, writable, and only used here. Volatile, so that
        // the accesses happen.
        let (fresh, written) = unsafe {
            let fresh = pointer.read_volatile();
            pointer.write_volatile(0x7E57_C0DE);
            (fresh, pointer.read_volatile())
        };
        assert_eq!(fresh, 0, "a fresh page is zeroed");
        assert_eq!(written, 0x7E57_C0DE);
        // SAFETY: Fails without an effect, since the page is mapped.
        assert!(!unsafe { paging::map_fresh_page(FRESH_PAGE_ADDRESS) });
    }
}

kernel_test! {
    /// The CPU of the tests has these features, and the kernel turns them on.
    fn cpu_features_are_on() {
        for bit in [cpu::CR4_MCE, cpu::CR4_UMIP, cpu::CR4_SMEP, cpu::CR4_SMAP] {
            assert_ne!(cpu::cr4() & bit, 0, "CR4 bit {bit:#X} is off");
        }
    }
}

kernel_test! {
    /// CR4.PGE is on, kernel pages are global and user pages aren't.
    fn kernel_pages_are_global() {
        fn is_global(space: &VmSpace, virt: usize) -> bool {
            space.translate(virt).expect("mapped").global
        }

        assert_ne!(cpu::cr4() & cpu::CR4_PGE, 0, "CR4.PGE is set");
        let mut space = VmSpace::new().expect("memory");
        // Kernel text, the direct map and a page mapped at run time.
        assert!(is_global(&space, kernel_pages_are_global as *const () as usize));
        assert!(is_global(&space, paging::phys_to_virt(0x1000)));
        // SAFETY: Nothing else uses this address.
        assert!(unsafe { paging::map_fresh_page(GLOBAL_PAGE_ADDRESS) });
        assert!(is_global(&space, usize::try_from(GLOBAL_PAGE_ADDRESS).expect("64-bit")));

        let user_page = 0x40_0000;
        let frame = Frame::new_zeroed().expect("memory");
        assert_eq!(space.map(user_page, frame, PageFlags::USER_WRITE), Ok(()));
        assert!(!is_global(&space, user_page));
    }
}

kernel_test! {
    /// The code and the constants of the kernel are read-only, in the image and
    /// in the direct map. The direct map isn't executable.
    fn kernel_constants_are_read_only() {
        /// A constant with an address, in the section where position-independent
        /// code, such as the prebuilt `core`, has them.
        #[unsafe(link_section = ".data.rel.ro.ktest")]
        static WITH_ADDRESS: &fn() -> u64 = &(cpu::cr4 as fn() -> u64);
        /// A variable.
        static VARIABLE: AtomicU64 = AtomicU64::new(1);

        let space = VmSpace::new().expect("memory");
        let flags = |virt: usize| {
            let image = space.translate(virt).expect("mapped");
            let alias = paging::phys_to_virt(image.phys);
            (image.flags, space.translate(alias).expect("mapped").flags)
        };
        let read = PageFlags::default();
        let exec = PageFlags { exec: true, ..read };
        let write = PageFlags { write: true, ..read };
        assert_eq!(flags(kernel_constants_are_read_only as *const () as usize), (exec, read));
        assert_eq!(flags("a string".as_ptr() as usize), (read, read));
        assert_eq!(flags(&raw const WITH_ADDRESS as usize), (read, read));
        assert_eq!(flags(VARIABLE.as_ptr() as usize), (write, write));
    }
}

kernel_test! {
    /// The page below the boot stack and each IST stack isn't mapped, and the
    /// stack is.
    fn stacks_in_the_image_have_guard_pages() {
        let space = VmSpace::new().expect("memory");
        for guard in gdt::image_guard_pages() {
            let guard = usize::try_from(guard).expect("64-bit");
            assert!(space.translate(guard).is_none(), "{guard:#X} is mapped");
            for neighbour in [guard - 1, guard + PAGE_FRAME_SIZE] {
                assert!(space.translate(neighbour).expect("mapped").flags.write);
            }
        }
    }
}

kernel_test! {
    /// A remapped kernel page shows its new frame after a CR3 load, which
    /// doesn't flush global pages.
    fn kernel_remap_survives_cr3_load() {
        let pointer = REMAP_PAGE_ADDRESS as *mut u64;
        // SAFETY: Nothing else uses this address.
        assert!(unsafe { paging::map_fresh_page(REMAP_PAGE_ADDRESS) });
        // SAFETY: Mapped above and only used here. The read puts the page in
        // the TLB.
        let old = unsafe {
            pointer.write_volatile(0x01D0_F1A3);
            pointer.read_volatile()
        };
        assert_eq!(old, 0x01D0_F1A3);

        // SAFETY: Nothing uses the page until the remap below.
        assert!(unsafe { paging::unmap_kernel_page(REMAP_PAGE_ADDRESS) });
        let flags = PageFlags::w_xor_x(true, false);
        // SAFETY: The page isn't mapped any more.
        let frame = unsafe { paging::map_fresh_frame(REMAP_PAGE_ADDRESS, flags) }
            .expect("a free frame");
        // SAFETY: The frame is mapped writable by the direct map and at the
        // remapped page only.
        unsafe { (paging::phys_to_virt(frame) as *mut u64).write_volatile(0x0EE0_F1A3) };

        let other = VmSpace::new().expect("memory");
        let read = {
            // A context switch would load another CR3.
            let _interrupts = hold_interrupts(IntrLevel::IntrOff);
            other.activate();
            // SAFETY: The page is mapped in the kernel half, which `other`
            // shares.
            let read = unsafe { pointer.read_volatile() };
            crate::threading::current_address_space().load();
            read
        };
        assert_eq!(read, 0x0EE0_F1A3, "the remapped page shows its new frame");
    }
}
