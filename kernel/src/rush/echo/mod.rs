use kidneyos_shared::println;

/// Prints `args` with one space between them.
pub fn echo(args: &[&str]) {
    println!("{}", args.join(" "));
}
