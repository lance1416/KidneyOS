# KidneyOS

[![CI](https://github.com/lance1416/KidneyOS/actions/workflows/ci.yaml/badge.svg)](https://github.com/lance1416/KidneyOS/actions/workflows/ci.yaml)

<!-- The book's introduction includes the text between the anchors. -->
<!-- ANCHOR: introduction -->
KidneyOS is a small operating system for teaching operating systems concepts.
It is written in Rust, runs on 64-bit x86 (x86-64) PCs and in
[QEMU](https://www.qemu.org/), and is under development. It is loosely based
on [PintOS](https://pintos-os.org/); the name refers to kidney beans, as
PintOS can be read as "pintos", another kind of bean.

This repository is an independent fork of the original
[KidneyOS](https://github.com/KidneyOS/KidneyOS), which students at the
University of Toronto developed under the supervision of
[Professor Jack Sun](https://www.cs.toronto.edu/~sunk/). Many thanks to them
for creating it. The fork is not maintained by, or affiliated with, the
University of Toronto.
<!-- ANCHOR_END: introduction -->

## Quick start

Set up a
[build environment](https://lance1416.github.io/KidneyOS/building.html), then
run these commands from the root of the repository:

```sh
make help          # list the targets
make               # build the ISO, build/kidneyos.iso
make run-qemu-ng   # run it in QEMU, without a graphical window
make check         # run the checks, the tests and the build
```

## Documentation

The [KidneyOS book](https://lance1416.github.io/KidneyOS/) covers building,
testing and the kernel's design. Its source is in [`docs/`](docs/SUMMARY.md).
See [CONTRIBUTING.md](CONTRIBUTING.md) for how to contribute.
