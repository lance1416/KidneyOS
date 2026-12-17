use crate::rush::cd::cd;
use crate::rush::clear::clear;
use crate::rush::env::current_dir;
use crate::rush::ls::ls_config::LsConfig;
use crate::rush::ls::ls_core::list;
use crate::rush::pwd::pwd;
use alloc::vec::Vec;
use kidneyos_shared::eprintln;

pub(crate) fn parse_input(input: &str) {
    let mut tokens = input.split_whitespace();
    let command = tokens.next().unwrap_or("");
    let args = tokens.collect::<Vec<&str>>();

    match command {
        "cat" => {
            // TODO: Print a file.
        }
        "cd" => {
            cd(args);
        }
        "clear" => {
            clear();
        }
        "echo" => {
            // TODO: Print the arguments.
        }
        "exit" => {
            // rush is a thread of the kernel process, which never ends, and
            // the kernel can't power the machine off.
            eprintln!("rush: exit: the kernel shell can't exit");
        }
        "ls" => {
            let config = LsConfig::from_args(args);
            list(&current_dir(), config);
        }
        "pwd" => {
            pwd();
        }
        _ => {
            eprintln!("rush: {}: command not found", command);
        }
    }
}

kernel_test! {
    /// `exit` prints an error and returns.
    fn exit_returns() {
        parse_input("exit");
    }
}
