# Unsafe Code

KidneyOS is a kernel, so some of its code must be `unsafe`: it writes to
page tables, talks to devices through ports, switches stacks, and reads
memory that the type system knows nothing about. This page gives the rules
for that code. The lints below check most of them, and `make clippy` fails
when one is broken.

## The rules

1. **Every `unsafe {}` block has a `// SAFETY:` comment** just above it. The
   comment names the invariant that makes the block sound, not what the
   code does. For example:

   ```rust,ignore
   // SAFETY: `frame` came from the frame allocator and is in the direct
   // map, and nothing else refers to it yet.
   unsafe { frame.as_ptr().write_bytes(0, PAGE_FRAME_SIZE) };
   ```

2. **Every `unsafe fn` has a `# Safety` section** in its doc comment. It
   says what the caller must make true. A caller's `SAFETY` comment then
   says why that is true at the call.
3. **Every `unsafe impl` has a `SAFETY` comment** that says why the type
   meets the trait's contract (usually `Send` or `Sync`).
4. **Unsafe operations in an `unsafe fn` are in `unsafe {}` blocks** too,
   each with its own `SAFETY` comment. Being in an `unsafe fn` does not make
   an operation sound.
5. **One unsafe operation per block** where practical, so that each comment
   is about one thing.
6. **Keep `unsafe` in small, named places**: the architecture code
   (`kernel/src/arch/`), raw paging (`shared/src/paging.rs`,
   `kernel/src/arch/x86_64/paging.rs`), the allocators (`kernel/src/mem/`),
   the user-copy functions (`kernel/src/mem/user.rs`), the context switch,
   the locks (`kernel/src/sync/`) and the device drivers. The rest of the
   kernel is safe Rust, and it uses the safe interfaces of those places.
7. **Never make a Rust reference into user memory.** System calls take
   user addresses as `UserPtr<T>`, `UserSlice<T>` or `UserCStr`, and copy
   through `UserPtr::read`, `copy_from_user`, `copy_to_user`, `read_cstr` and
   the other functions in `kernel/src/mem/user.rs`. These check the address
   and return `EFAULT` instead of faulting in the kernel.

## The lints

The root `Cargo.toml` sets the lints for the kernel workspace (`kernel`,
`shared` and `syscalls`), and `programs/Cargo.toml` sets the same lints for
the user programs. Each crate opts in with `[lints] workspace = true`.

| Lint | What it checks |
|---|---|
| `unsafe_op_in_unsafe_fn` | Rule 4: an unsafe operation in an `unsafe fn` must be in an `unsafe {}` block. |
| `clippy::undocumented_unsafe_blocks` | Rules 1 and 3: each `unsafe {}` block and `unsafe impl` has a `SAFETY` comment. |
| `clippy::missing_safety_doc` | Rule 2: each public `unsafe fn` has a `# Safety` section. |
| `clippy::allow_attributes_without_reason` | Each `#[allow]` says why. |

`make clippy` runs clippy with `-D warnings`, so each of these lints stops
the build.

## Turning a lint off

Use `#[expect(lint, reason = "...")]`, not `#[allow]`. If the code changes
and the lint stops firing, `#[expect]` gives a warning (and `make clippy`
fails), so that stale exceptions do not stay in the code.

Use `#[allow(lint, reason = "...")]` only where `#[expect]` cannot work: in
code that a macro makes, where some uses of the macro trigger the lint and
others do not (for example the accessors that `bitfield!` makes in
`shared/src/bit_array.rs`). Say in a comment why it is not `#[expect]`.

Do not turn off `undocumented_unsafe_blocks`, `missing_safety_doc` or
`unsafe_op_in_unsafe_fn` for a file or a module. Write the comments.
