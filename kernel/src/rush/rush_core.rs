use crate::drivers::input::INPUT_WAITERS;
use crate::rush::env::{CURR_DIR, HOST_NAME};
use crate::rush::parser::parse_input;
use crate::system::input_buffer;
use crate::threading::scheduling::scheduler_yield_and_continue;
use alloc::string::String;
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering::SeqCst;
use kidneyos_shared::{console, print, println};

/// Whether the disks are registered.
pub static IS_SYSTEM_FULLY_INITIALIZED: AtomicBool = AtomicBool::new(false);

/// The kernel thread of the shell.
pub extern "C" fn rush_loop() -> ! {
    // The prompt comes after the messages of the disk driver.
    while !IS_SYSTEM_FULLY_INITIALIZED.load(SeqCst) {
        scheduler_yield_and_continue();
    }

    let mut line = String::new();
    print_prompt(false);
    loop {
        let mut input = None;
        INPUT_WAITERS.wait_until(|| {
            input = input_buffer().lock().getc();
            input.is_some()
        });
        match input {
            None => unreachable!("wait_until returns when there is input"),
            // Backspace or Delete.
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
    // With one call, other output can't split the prompt.
    print!("{}:{}{sign} ", host_name.as_str(), curr_dir.as_str());
}
