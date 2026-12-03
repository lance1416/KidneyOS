use crate::drivers::input::INPUT_WAITERS;
use crate::rush::env::{HOST_NAME, current_dir};
use crate::rush::parser::parse_input;
use crate::system::input_buffer;
use crate::threading::scheduling::scheduler_yield_and_continue;
use alloc::format;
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
    // With one call, other output can't split the prompt.
    print!("{}", prompt(is_root));
}

fn prompt(is_root: bool) -> String {
    let host_name = HOST_NAME.read();

    let sign = if is_root { '#' } else { '$' };
    format!("{}:{}{sign} ", host_name.as_str(), current_dir())
}

kernel_test! {
    /// The prompt shows the working directory.
    fn prompt_after_cd() {
        let fs = crate::system::root_filesystem();
        let root = fs.lock().get_root().expect("the root is mounted");
        fs.lock().mkdir(root, "/rush_prompt").expect("the directory is new");
        parse_input("cd /rush_prompt");
        assert_eq!(prompt(false), "kidney:/rush_prompt$ ");
        parse_input("cd");
        assert_eq!(prompt(false), "kidney:/$ ");
        fs.lock().rmdir(root, "/rush_prompt").expect("the directory is empty");
    }
}
