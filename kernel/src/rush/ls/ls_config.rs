//! The options of `ls`.
//!
//! Reference: <https://man7.org/linux/man-pages/man1/ls.1.html>

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Display;

pub enum Format {
    /// The default.
    Columns,

    /// `-1`: one file per line.
    OneLine,

    /// `-l`: the long format.
    Long,

    /// `-m`: a list with commas.
    Commas,

    /// `-x`: lines instead of columns.
    Across,
}

impl Display for Format {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Format::Columns => write!(f, "Columns"),
            Format::OneLine => write!(f, "OneLine"),
            Format::Long => write!(f, "Long"),
            Format::Commas => write!(f, "Commas"),
            Format::Across => write!(f, "Across"),
        }
    }
}

pub enum Files {
    /// The default: no entries that start with `.`.
    Normal,

    /// `-A`, `--almost-all`: all entries except `.` and `..`.
    AlmostAll,

    /// `-a`, `--all`: all entries.
    All,
}

impl Display for Files {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Files::Normal => write!(f, "Normal"),
            Files::AlmostAll => write!(f, "AlmostAll"),
            Files::All => write!(f, "All"),
        }
    }
}

pub struct LsConfig {
    pub format: Format,
    files: Files,
}

impl Display for LsConfig {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "LsConfig {{ format: {}, files: {} }}",
            self.format, self.files
        )
    }
}

#[expect(dead_code, reason = "ls does not parse its options yet")]
impl LsConfig {
    pub fn new() -> LsConfig {
        LsConfig {
            format: Format::Columns,
            files: Files::Normal,
        }
    }

    pub fn from_args(args: Vec<&str>) -> LsConfig {
        let mut format = Format::Columns;
        let mut files = Files::Normal;

        let args = preprocess_args(args);

        for arg in args {
            match arg.as_str() {
                "-1" => format = Format::OneLine,
                "-l" => format = Format::Long,
                "-m" => format = Format::Commas,
                "-x" => format = Format::Across,
                "-A" | "--almost-all" => files = Files::AlmostAll,
                "-a" | "--all" => files = Files::All,
                _ => {}
            }
        }

        LsConfig { format, files }
    }
}

/// Splits arguments such as `-la` into single flags, and drops the arguments
/// that are not flags.
fn preprocess_args(args: Vec<&str>) -> Vec<String> {
    let mut new_args: Vec<String> = Vec::new();

    for arg in args {
        if arg.starts_with('-') {
            if arg.len() > 2 && !arg.starts_with("--") {
                for c in arg.chars().skip(1) {
                    new_args.push(format!("-{}", c).to_string());
                }
            } else {
                new_args.push(arg.to_string());
            }
        } else {
            // TODO: Support file names.
        }
    }

    new_args
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn options() {
        for (args, expected) in [
            (vec!["--all"], "Columns, files: All"),
            (vec!["--almost-all"], "Columns, files: AlmostAll"),
            (vec!["-la"], "Long, files: All"),
            (vec!["-1", "-A", "dir"], "OneLine, files: AlmostAll"),
        ] {
            let config = LsConfig::from_args(args.clone()).to_string();
            assert_eq!(
                config,
                format!("LsConfig {{ format: {expected} }}"),
                "{args:?}"
            );
        }
    }
}
