use crate::rush::env::current_dir;
use kidneyos_shared::println;

pub fn pwd() {
    println!("{}", current_dir());
}
