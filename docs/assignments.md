# Assignments

Each assignment replaces or extends one part of the kernel. This page
describes what they have in common.

| Assignment | Task |
| --- | --- |
| [Frame allocator](./assignments/frame-allocator.md) | Write a frame placement policy, and compare it with the others. |
| [Scheduler](./assignments/scheduler.md) | Write a priority scheduler with aging. |
| [File system](./assignments/file-system.md) | Make VSFS writable. |

The assignments are independent. The kernel already has a working version of
each part, which you can read as an example.

## Before you start

1. Set up a [build environment](./building.md).
2. Read [Architecture](./architecture.md) and the reference page that the
   assignment names.
3. Run `make check`, to see that the tests pass before your changes.

## Tests

Each part has a shared test suite, which every implementation must pass. An
assignment page also has tests for its own task: copy them into your code. Run
one group of host tests with a filter:

```sh
cargo test --target x86_64-unknown-linux-gnu --package kidneyos <text>
```

It runs the tests whose name contains `<text>`. It needs the user programs,
which `make programs` builds. Then boot the kernel with your change:

```sh
make clippy test
make smoke-test smoke-programs ktest
```

A solution is complete when all of these commands pass. See
[Testing](./testing.md) for the kinds of tests, and for how to add your own.
