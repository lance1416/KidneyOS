use crate::rush::cat::cat;
use crate::rush::cd::cd;
use crate::rush::clear::clear;
use crate::rush::echo::echo;
use crate::rush::ls::ls_core::ls;
use crate::rush::pwd::pwd;
use alloc::vec::Vec;
use kidneyos_shared::eprintln;

pub(crate) fn parse_input(input: &str) {
    let mut tokens = input.split_whitespace();
    let Some(command) = tokens.next() else {
        return;
    };
    let args = tokens.collect::<Vec<&str>>();

    match command {
        "cat" => cat(&args),
        "cd" => cd(&args),
        "clear" => clear(),
        "echo" => echo(&args),
        "exit" => {
            // rush is a thread of the kernel process, which never ends, and
            // the kernel can't power the machine off.
            eprintln!("rush: exit: the kernel shell can't exit");
        }
        "ls" => ls(&args),
        "pwd" => pwd(),
        _ => eprintln!("rush: {command}: command not found"),
    }
}

kernel_test! {
    /// `exit` prints an error and returns.
    fn exit_returns() {
        parse_input("exit");
    }
}
