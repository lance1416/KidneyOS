use crate::drivers::input::INPUT_WAITERS;
use crate::rush::env::{CURR_DIR, HOST_NAME};
use crate::rush::parser::parse_input;
use crate::system::unwrap_system;
use crate::threading::scheduling::scheduler_yield_and_continue;
use alloc::string::String;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering::SeqCst;
use kidneyos_shared::{console, print, println};

pub static IS_SYSTEM_FULLY_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// The kernel shell. It reads the keyboard input buffer in thread context:
/// the keyboard interrupt handler only puts bytes into the buffer and wakes
/// the shell, so it never waits for the shell.
pub extern "C" fn rush_loop() -> ! {
    // Wait until the system is fully initialized to avoid weird display issues
    while !IS_SYSTEM_FULLY_INITIALIZED.load(SeqCst) {
        scheduler_yield_and_continue();
    }

    let mut line = String::new();
    print_prompt(false);
    loop {
        // Sleep until the keyboard interrupt handler adds a byte. The
        // buffer's lock is only held inside the condition, so it is released
        // before the input is handled.
        let mut input = None;
        INPUT_WAITERS.wait_until(|| {
            input = unwrap_system().input_buffer.lock().getc();
            input.is_some()
        });
        match input {
            None => unreachable!("wait_until returns when there is input"),
            // BS (Backspace) or DEL (Delete)
            Some(0x08 | 0x7F) => {
                if line.pop().is_some() {
                    console::lock().backspace();
                }
            }
            Some(b'\r') => {
                println!();
                parse_input(&line);
                line.clear();
                print_prompt(false);
            }
            Some(c) => {
                let c = char::from(c);
                line.push(c);
                print!("{c}");
            }
        }
    }
}

fn print_prompt(is_root: bool) {
    let curr_dir = CURR_DIR.read();
    let host_name = HOST_NAME.read();

    let sign = if is_root { '#' } else { '$' };
    // One print, so that other output cannot split the prompt.
    print!("{}:{}{sign} ", host_name.as_str(), curr_dir.as_str());
}
