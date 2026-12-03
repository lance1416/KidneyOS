fn main() {
    // Away from the user stack, whose pages are mapped on demand: they would
    // hide a part of `.bss` that the ELF loader doesn't map.
    println!("cargo:rustc-link-arg-bins=-Wl,--image-base=0x20000000");
}
