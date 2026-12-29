//! The arguments and environment of a new program, and its initial stack.

use crate::fs::syscalls::PATH_MAX;
use crate::mem::user::{UserCStr, UserPtr, read_cstr};
use crate::user_program::random::getrandom;
use alloc::vec::Vec;
use core::arch::x86_64::_rdtsc;
use kidneyos_shared::mem::PAGE_FRAME_SIZE;
use kidneyos_syscalls::defs::{
    AT_EGID, AT_ENTRY, AT_EUID, AT_EXECFN, AT_GID, AT_NULL, AT_PAGESZ, AT_PHDR, AT_PHENT, AT_PHNUM,
    AT_RANDOM, AT_SECURE, AT_UID, Errno,
};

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

/// What the auxiliary vector tells a program about itself.
#[derive(Clone, Copy, Debug)]
pub struct ProgramInfo<'a> {
    /// The path that started the program.
    pub path: &'a str,
    pub entry: usize,
    /// The address of the program headers, or 0 if no segment has them.
    pub headers: usize,
    pub header_size: usize,
    pub header_count: usize,
    pub random: [u8; 16],
}

impl ProgramInfo<'_> {
    /// The auxiliary vector, with the path and the random bytes at the given
    /// addresses.
    fn auxiliary_vector(&self, path: usize, random: usize) -> [[usize; 2]; 13] {
        [
            [AT_PHDR, self.headers],
            [AT_PHENT, self.header_size],
            [AT_PHNUM, self.header_count],
            [AT_PAGESZ, PAGE_FRAME_SIZE],
            [AT_ENTRY, self.entry],
            [AT_UID, 0],
            [AT_EUID, 0],
            [AT_GID, 0],
            [AT_EGID, 0],
            [AT_SECURE, 0],
            [AT_RANDOM, random],
            [AT_EXECFN, path],
            [AT_NULL, 0],
        ]
    }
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
    /// pointers of `envp` and a null, the auxiliary vector, the random bytes,
    /// the strings, and the path.
    pub fn initial_stack(&self, top: usize, info: &ProgramInfo) -> Result<InitialStack, Errno> {
        let path_start = top - (info.path.len() + 1);
        let strings_start = path_start - self.strings.len();
        let random_start = strings_start - info.random.len();
        let vector = info.auxiliary_vector(path_start, random_start);
        // `argc`, two nulls, and the auxiliary vector.
        let words = self.argc + self.envc + 3 + vector.as_flattened().len();
        // The ABI requires a stack pointer that is a multiple of 16.
        let pointer = (random_start - words * WORD) / 16 * 16;

        let mut data = Vec::new();
        data.try_reserve_exact(top - pointer)
            .map_err(|_| Errno::ENOMEM)?;
        let mut push = |word: usize| data.extend_from_slice(&word.to_le_bytes());
        push(self.argc);
        let mut address = strings_start;
        let mut strings = self.strings.split_inclusive(|&byte| byte == 0);
        for count in [self.argc, self.envc] {
            for string in strings.by_ref().take(count) {
                push(address);
                address += string.len();
            }
            push(0);
        }
        for &word in vector.as_flattened() {
            push(word);
        }
        // The padding.
        data.resize(random_start - pointer, 0);
        data.extend_from_slice(&info.random);
        data.extend_from_slice(&self.strings);
        data.extend_from_slice(info.path.as_bytes());
        data.push(0);
        Ok(InitialStack { pointer, data })
    }
}

/// The random bytes for `AT_RANDOM`. Without RDRAND, they come from the time
/// stamp counter, which a program can guess: they aren't secure.
pub fn random_seed() -> [u8; 16] {
    let mut seed = [0; 16];
    if getrandom(&mut seed).is_none() {
        for word in seed.as_chunks_mut::<8>().0 {
            // SAFETY: Every x86-64 CPU has the time stamp counter.
            *word = mix(unsafe { _rdtsc() }).to_le_bytes();
        }
    }
    seed
}

/// The hash function of SplitMix64: each bit of the input changes about half of
/// the output.
const fn mix(input: u64) -> u64 {
    let mut value = input.wrapping_add(0x9E37_79B9_7F4A_7C15);
    value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: usize = 0x7000_0000;
    const INFO: ProgramInfo = ProgramInfo {
        path: "/bin/ls",
        entry: 0x40_1000,
        headers: 0x40_0040,
        header_size: 56,
        header_count: 3,
        random: [9; 16],
    };
    /// The random bytes and the path with its NUL.
    const INFO_LEN: usize = 16 + 8;

    /// The stack as words, without the random bytes, `strings` bytes of
    /// strings, and the path.
    fn words(stack: &InitialStack, strings: usize) -> Vec<usize> {
        stack.data[..stack.data.len() - strings - INFO_LEN]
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
        let stack = args.initial_stack(TOP, &INFO).unwrap();
        assert_eq!(stack.pointer % 16, 0);
        assert_eq!(stack.pointer + stack.data.len(), TOP);
        assert!(stack.data.ends_with(b"\x09\x09ls\0-l\0\0A=b\0/bin/ls\0"));
        let strings = TOP - 8 - 11;
        let words = words(&stack, 11);
        let expected = [3, strings, strings + 3, strings + 6, 0, strings + 7, 0];
        assert_eq!(words[..7], expected);
        let vector = [
            [AT_PHDR, 0x40_0040],
            [AT_PHENT, 56],
            [AT_PHNUM, 3],
            [AT_PAGESZ, 4096],
            [AT_ENTRY, 0x40_1000],
            [AT_UID, 0],
            [AT_EUID, 0],
            [AT_GID, 0],
            [AT_EGID, 0],
            [AT_SECURE, 0],
            [AT_RANDOM, strings - 16],
            [AT_EXECFN, TOP - 8],
            [AT_NULL, 0],
        ];
        assert_eq!(words[7..33], *vector.as_flattened());
    }

    #[test]
    fn no_strings() {
        let stack = ProgramArgs::default().initial_stack(TOP, &INFO).unwrap();
        assert_eq!(stack.pointer % 16, 0);
        assert_eq!(words(&stack, 0)[..4], [0, 0, 0, AT_PHDR]);
    }

    #[test]
    fn only_a_name() {
        let args = ProgramArgs::from_name("init");
        let stack = args.initial_stack(TOP, &INFO).unwrap();
        assert_eq!(words(&stack, 5)[..3], [1, TOP - 8 - 5, 0]);
    }

    #[test]
    fn seeds_differ() {
        assert_ne!(random_seed(), random_seed());
        // The first output of SplitMix64 with the seed 0.
        assert_eq!(mix(0), 0xE220_A839_7B1D_CDAF);
    }
}
