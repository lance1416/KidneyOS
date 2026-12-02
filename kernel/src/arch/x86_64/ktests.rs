//! Kernel tests (see `crate::ktest`) of the x86_64 hardware paths: context
//! switches, the timer interrupt and the kernel's page tables.

use super::{cpu, interrupts_enabled, paging};
use crate::interrupts::{IntrLevel, mutex_irq::hold_interrupts, timer};
use crate::paging::{PageManager, PageManagerDefault};
use crate::threading::scheduling::scheduler_yield_and_continue;
use core::{
    hint::black_box,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

/// An unmapped kernel address for `map_fresh_page`: in the higher half below
/// the kernel image, like printstorm's (kmain.rs), but on another page.
const FRESH_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_7E57_0000;
/// An unmapped kernel address for `kernel_remap_survives_cr3_load`, like
/// [`FRESH_PAGE_ADDRESS`].
const REMAP_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_6E0B_0000;
/// An unmapped kernel address for `kernel_pages_are_global`, like
/// [`FRESH_PAGE_ADDRESS`].
const GLOBAL_PAGE_ADDRESS: u64 = 0xFFFF_FFA0_610B_0000;

kernel_test! {
    /// The runner calls tests in thread context with interrupts enabled.
    fn interrupts_are_enabled() {
        assert!(interrupts_enabled());
    }
}

/// How many times `context_switch_ping_pong` passes the turn to the partner
/// thread and back.
const PING_PONG_ROUNDS: u64 = 100;
/// How often it yields for one round before it gives up on the partner.
const PING_PONG_MAX_YIELDS: u32 = 100_000;
/// Whose turn it is: odd for the partner, even for the test. The partner
/// stops after the last round, `2 * PING_PONG_ROUNDS`.
static PING_PONG_TURN: AtomicU64 = AtomicU64::new(0);

/// The kernel thread that the `ktest` kernel starts besides the runner (see
/// kmain.rs): it takes its turns in `context_switch_ping_pong`, yielding the
/// CPU in between, and ends after the last round.
pub extern "C" fn context_switch_partner() -> i32 {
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
    /// Passes the turn to another kernel thread and back, many times, by
    /// yielding: each round needs a context switch to the partner and one
    /// back. Values the test keeps across the switches survive them.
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
    /// The timer interrupt comes (IRQ 0 through the PIC and the IDT), counts
    /// ticks, and wakes a sleeping thread when its time has come.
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
    /// A page mapped into the kernel's page tables at run time is usable at
    /// once (the TLB has no stale entry for it), and can't be mapped twice.
    fn kernel_page_maps() {
        // SAFETY: Nothing else uses this address.
        assert!(unsafe { paging::map_fresh_page(FRESH_PAGE_ADDRESS) });
        let pointer = FRESH_PAGE_ADDRESS as *mut u64;
        // SAFETY: Mapped above, writable, and only used here. Volatile, so
        // that the accesses really happen.
        let (fresh, written) = unsafe {
            let fresh = pointer.read_volatile();
            pointer.write_volatile(0x7E57_C0DE);
            (fresh, pointer.read_volatile())
        };
        assert_eq!(fresh, 0, "a fresh page is zeroed");
        assert_eq!(written, 0x7E57_C0DE);
        // SAFETY: Fails, since the page is mapped already, and changes
        // nothing.
        assert!(!unsafe { paging::map_fresh_page(FRESH_PAGE_ADDRESS) });
    }
}

kernel_test! {
    /// CR4.PGE is on, the kernel's pages are global and user pages aren't.
    fn kernel_pages_are_global() {
        assert_ne!(cpu::cr4() & cpu::CR4_PGE, 0, "CR4.PGE is set");
        // Shares the kernel half with the kernel's page tables.
        let mut pages = PageManager::default();
        let global = |pages: &PageManager, virt: u64| {
            pages.translate(virt).expect("mapped").global
        };
        // Kernel text (a huge page), the direct map and a page mapped at run
        // time.
        assert!(global(&pages, kernel_pages_are_global as *const () as u64));
        assert!(global(&pages, paging::phys_to_virt(0x1000) as u64));
        // SAFETY: Nothing else uses this address.
        assert!(unsafe { paging::map_fresh_page(GLOBAL_PAGE_ADDRESS) });
        assert!(global(&pages, GLOBAL_PAGE_ADDRESS));

        let user_page = 0x40_0000_u64;
        // SAFETY: The page tables aren't loaded, and are dropped below.
        unsafe { pages.map(0x1000_u64, user_page, true, true) };
        assert!(!global(&pages, user_page));
    }
}

kernel_test! {
    /// A remapped kernel page shows its new frame after a CR3 load: since the
    /// page is global, the load alone doesn't flush the old entry from the
    /// TLB, so the remap must (with `invlpg`).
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

        // SAFETY: Only this test uses the page, and only through `pointer`
        // after the remap below.
        assert!(unsafe { paging::unmap_kernel_page(REMAP_PAGE_ADDRESS) });
        let flags = kidneyos_shared::paging::PageFlags::w_xor_x(true, false);
        // SAFETY: The page isn't mapped any more.
        let frame = unsafe { paging::map_fresh_frame(REMAP_PAGE_ADDRESS, flags) }
            .expect("a free frame");
        // SAFETY: The frame is mapped writable by the direct map and at the
        // remapped page only.
        unsafe { (paging::phys_to_virt(frame) as *mut u64).write_volatile(0x0EE0_F1A3) };

        let other = PageManager::default();
        let read = {
            // No context switch may load another CR3 in between.
            let _interrupts = hold_interrupts(IntrLevel::IntrOff);
            let cr3: u64;
            // SAFETY: Only reads CR3.
            unsafe { core::arch::asm!("mov {}, cr3", out(reg) cr3, options(nomem, nostack)) };
            // SAFETY: The other page tables share the kernel half, which has
            // the code, the stack and `pointer`; the old CR3 is loaded again
            // before they are dropped.
            unsafe {
                other.load();
                let read = pointer.read_volatile();
                core::arch::asm!("mov cr3, {}", in(reg) cr3, options(nostack));
                read
            }
        };
        assert_eq!(read, 0x0EE0_F1A3, "the remapped page shows its new frame");
    }
}
