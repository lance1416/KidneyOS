# From Source

This page lists the tools to install on an `x86_64-linux` or `aarch64-linux`
host, or in WSL. On a Mac, install the Rust toolchain as described here, and
then follow the [macOS instructions](./macos.md).

Package names differ between distributions. The links go to
[Repology](https://repology.org/), which lists the names.

## Install the Rust toolchain

Install rustup from [its website](https://rustup.rs/) or with the
[`rustup`](https://repology.org/project/rustup/versions) package. Then run
this command in the repository, where `rust-toolchain.toml` selects the
version:

```sh
rustup toolchain install
```

`cargo --version` now prints:

```text
cargo 1.100.1 (3acc79c0c 2026-11-05)
```

Don't use `rustup override`: it takes precedence over `rust-toolchain.toml`.

## Install the x86-64 Linux build tools

The user programs are x86-64 Linux programs, which need `gcc`, `as` and `ld`
for x86-64.

- On `x86_64-linux`, install the `gcc` and `binutils` packages.
- On other hosts, install a cross toolchain whose tools have the prefix
  `x86_64-unknown-linux-gnu-`. If the prefix is different, set `CROSS_PREFIX`
  in `local.mk`. Cargo needs the linker too:

  ```sh
  export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-unknown-linux-gnu-gcc
  ```

## Install the other tools

- [`grub`](https://repology.org/project/grub/versions): GRUB 2 with the
  `i386-pc` modules, because KidneyOS boots from the BIOS. The usual package
  on `x86_64-linux` has them. On `aarch64-linux`, you may have to build GRUB
  from source.
- [`qemu`](https://repology.org/project/qemu/versions)
- [`xorriso`](https://repology.org/project/xorriso/versions)
- [`bochs`](https://repology.org/project/bochs/versions), which is optional
  (see [Useful Tools](../useful-tools.md#bochs))
