//! The arguments and environment of a new program, and its initial stack.

use crate::fs::syscalls::PATH_MAX;
use crate::mem::user::{UserCStr, UserPtr, read_cstr};
use alloc::vec::Vec;
use kidneyos_syscalls::defs::Errno;

/// The most bytes of `argv` and `envp`: the strings with their NULs, and a
/// pointer for each. It fits in the stack, and in one kernel buffer.
pub const ARG_MAX: usize = 128 << 10;
const _: () = assert!(ARG_MAX > PATH_MAX);

const WORD: usize = size_of::<usize>();

/// The arguments and environment of a new program.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProgramArgs {
    /// The arguments and then the environment, each with its NUL.
    strings: Vec<u8>,
    argc: usize,
    envc: usize,
}

/// The initial stack of a program.
#[derive(Debug)]
pub struct InitialStack {
    /// The initial stack pointer: the address of `data`.
    pub pointer: usize,
    pub data: Vec<u8>,
}

impl ProgramArgs {
    /// The arguments of an init program: only its name.
    pub fn from_name(name: &str) -> Self {
        let mut strings = Vec::from(name);
        strings.push(0);
        Self {
            strings,
            argc: 1,
            envc: 0,
        }
    }

    /// Copies the null-terminated arrays of strings at the user addresses `argv`
    /// and `envp`. A null address is an empty array, as on Linux. Gives
    /// `E2BIG` if they are larger than [`ARG_MAX`].
    pub fn from_user(argv: usize, envp: usize) -> Result<Self, Errno> {
        let mut args = Self::default();
        args.argc = args.push_user_array(argv)?;
        args.envc = args.push_user_array(envp)?;
        Ok(args)
    }

    /// Adds the strings of the array at user address `array`, and returns how
    /// many there are.
    fn push_user_array(&mut self, array: usize) -> Result<usize, Errno> {
        if array == 0 {
            return Ok(0);
        }
        // While `envp` is copied, `argc` is set.
        let before = self.argc;
        let mut count = 0;
        loop {
            let entry = array.checked_add(count * WORD).ok_or(Errno::EFAULT)?;
            let string = UserPtr::<usize>::new(entry).read()?;
            if string == 0 {
                return Ok(count);
            }
            count += 1;
            let used = self.strings.len() + (before + count) * WORD;
            // The string needs room for at least its NUL.
            let max_len = ARG_MAX.checked_sub(used + 1).ok_or(Errno::E2BIG)?;
            let string =
                read_cstr(UserCStr::new(string), max_len).map_err(|errno| match errno {
                    Errno::ENAMETOOLONG => Errno::E2BIG,
                    errno => errno,
                })?;
            self.strings
                .try_reserve(string.len() + 1)
                .map_err(|_| Errno::ENOMEM)?;
            self.strings.extend_from_slice(&string);
            self.strings.push(0);
        }
    }

    /// The initial stack that ends at `top`, as the System V ABI defines it.
    /// From the stack pointer up: `argc`, the pointers of `argv` and a null, the
    /// pointers of `envp` and a null, an empty auxiliary vector, and the
    /// strings.
    pub fn initial_stack(&self, top: usize) -> Result<InitialStack, Errno> {
        let strings_start = top - self.strings.len();
        // `argc`, two nulls, and the last entry (two words) of the auxiliary
        // vector.
        let words = self.argc + self.envc + 5;
        // The ABI requires a stack pointer that is a multiple of 16.
        let pointer = (strings_start - words * WORD) / 16 * 16;

        let mut data = Vec::new();
        data.try_reserve_exact(top - pointer)
            .map_err(|_| Errno::ENOMEM)?;
        data.extend_from_slice(&self.argc.to_le_bytes());
        let mut address = strings_start;
        for (index, string) in self.strings.split_inclusive(|&byte| byte == 0).enumerate() {
            if index == self.argc {
                data.extend_from_slice(&[0; WORD]);
            }
            data.extend_from_slice(&address.to_le_bytes());
            address += string.len();
        }
        // The remaining nulls, the auxiliary vector and the padding.
        data.resize(strings_start - pointer, 0);
        data.extend_from_slice(&self.strings);
        Ok(InitialStack { pointer, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: usize = 0x7000_0000;

    /// The stack as words, up to `strings`.
    fn words(stack: &InitialStack, strings: usize) -> Vec<usize> {
        stack.data[..stack.data.len() - strings]
            .as_chunks::<WORD>()
            .0
            .iter()
            .map(|&word| usize::from_le_bytes(word))
            .collect()
    }

    #[test]
    fn layout() {
        let args = ProgramArgs {
            strings: b"ls\0-l\0\0A=b\0".to_vec(),
            argc: 3,
            envc: 1,
        };
        let stack = args.initial_stack(TOP).unwrap();
        assert_eq!(stack.pointer % 16, 0);
        assert_eq!(stack.pointer + stack.data.len(), TOP);
        assert!(stack.data.ends_with(b"ls\0-l\0\0A=b\0"));
        let strings = TOP - 11;
        let expected = [
            3,
            strings,
            strings + 3,
            strings + 6,
            0,
            strings + 7,
            0,
            0,
            0,
        ];
        assert_eq!(words(&stack, 11)[..9], expected);
    }

    #[test]
    fn no_strings() {
        let stack = ProgramArgs::default().initial_stack(TOP).unwrap();
        assert_eq!(stack.pointer, TOP - 48);
        assert_eq!(stack.data, [0; 48]);
    }

    #[test]
    fn only_a_name() {
        let stack = ProgramArgs::from_name("init").initial_stack(TOP).unwrap();
        assert_eq!(words(&stack, 5)[..3], [1, TOP - 5, 0]);
    }
}
