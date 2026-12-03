# macOS (Apple Silicon)

This page sets up a native toolchain on a Mac. [Docker](./docker.md) is the
easier method.

Install [Homebrew](https://brew.sh) and the
[Rust toolchain](./from-source.md#install-the-rust-toolchain) first.

## Install a cross compiler

The user programs are x86-64 Linux programs, so they need a cross compiler.
This one is from
[messense/homebrew-macos-cross-toolchains](https://github.com/messense/homebrew-macos-cross-toolchains):

```sh
brew tap messense/macos-cross-toolchains
brew install x86_64-unknown-linux-gnu
```

Add this line to your shell's profile, so that Cargo uses it as the linker:

```sh
export CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-unknown-linux-gnu-gcc
```

## Install the other tools

```sh
brew install i686-elf-grub xorriso mtools qemu
```

KidneyOS boots from the BIOS, so it needs `i686-elf-grub`. The
`x86_64-elf-grub` package is for UEFI.

Create a file named `local.mk` in the root of the repository, with the name of
Homebrew's `grub-mkrescue`:

```make
GRUB_MKRESCUE := i686-elf-grub-mkrescue
```

[Bochs](../useful-tools.md#bochs) is optional: `brew install bochs`.

## Limitations

`make test` doesn't run on macOS, because the tests are x86-64 Linux programs.
Run it in the [Docker](./docker.md) container.
