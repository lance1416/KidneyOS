//! The options of `ls`.
//!
//! Reference: <https://man7.org/linux/man-pages/man1/ls.1.html>

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// Which entries `ls` shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Files {
    /// No entries that start with `.`.
    #[default]
    Normal,
    /// `-A`, `--almost-all`: all entries except `.` and `..`.
    AlmostAll,
    /// `-a`, `--all`: all entries.
    All,
}

impl Files {
    pub fn shows(self, name: &str) -> bool {
        match self {
            Self::Normal => !name.starts_with('.'),
            Self::AlmostAll => name != "." && name != "..",
            Self::All => true,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct LsConfig<'a> {
    /// `-l`: show the type and the size of each file.
    pub long: bool,
    pub files: Files,
    pub paths: Vec<&'a str>,
}

impl<'a> LsConfig<'a> {
    /// Parses the arguments of `ls`. Returns a message for a bad option.
    pub fn from_args(args: &[&'a str]) -> Result<Self, String> {
        let mut config = Self::default();
        for &arg in args {
            match arg {
                "--all" => config.files = Files::All,
                "--almost-all" => config.files = Files::AlmostAll,
                _ => match arg.strip_prefix('-') {
                    None | Some("") => config.paths.push(arg),
                    Some(flags) => {
                        for flag in flags.chars() {
                            match flag {
                                // One file per line, which is the only format.
                                '1' => {}
                                'l' => config.long = true,
                                'A' => config.files = Files::AlmostAll,
                                'a' => config.files = Files::All,
                                _ => return Err(format!("{arg}: unknown option")),
                            }
                        }
                    }
                },
            }
        }
        Ok(config)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn options() {
        for (args, long, files, paths) in [
            (vec![], false, Files::Normal, vec![]),
            (vec!["--all"], false, Files::All, vec![]),
            (
                vec!["--almost-all", "/"],
                false,
                Files::AlmostAll,
                vec!["/"],
            ),
            (vec!["-la"], true, Files::All, vec![]),
            (
                vec!["a", "-1", "-A", "b"],
                false,
                Files::AlmostAll,
                vec!["a", "b"],
            ),
        ] {
            let expected = LsConfig { long, files, paths };
            assert_eq!(LsConfig::from_args(&args), Ok(expected), "{args:?}");
        }
        for option in ["-lz", "--size"] {
            assert!(LsConfig::from_args(&[option]).is_err());
        }
    }

    #[test]
    fn hidden_files() {
        let shown = |files: Files| [".", "..", ".a", "a"].map(|name| files.shows(name));
        assert_eq!(shown(Files::Normal), [false, false, false, true]);
        assert_eq!(shown(Files::AlmostAll), [false, false, true, true]);
        assert_eq!(shown(Files::All), [true; 4]);
    }
}
