use crate::threading::process;
use kidneyos_shared::println;

pub fn pwd() {
    let curr_path = process::current().pcb.lock().cwd.path.clone();
    println!("{}", curr_path);
}
