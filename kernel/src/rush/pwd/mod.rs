use crate::rush::env::current_dir;
use ostd::println;

pub fn pwd() {
    println!("{}", current_dir());
}
