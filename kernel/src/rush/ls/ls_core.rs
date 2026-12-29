use crate::rush::files::{read_dir, with_file};
use crate::rush::ls::ls_config::LsConfig;
use crate::system::root_filesystem;
use crate::vfs::{INodeType, Result};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use kidneyos_shared::{console, eprintln, println};

/// Lists the files and directories in `args`, or else the working directory.
pub fn ls(args: &[&str]) {
    let mut config = match LsConfig::from_args(args) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("rush: ls: {error}");
            return;
        }
    };
    if config.paths.is_empty() {
        config.paths.push(".");
    }
    for path in &config.paths {
        match list(path, &config) {
            Ok(lines) => {
                if config.paths.len() > 1 {
                    println!("{path}:");
                }
                console::write_bytes(lines.as_bytes());
            }
            Err(error) => eprintln!("rush: ls: {path}: {error}"),
        }
    }
}

/// The lines for `path`: one for each entry of a directory, or one for a file.
fn list(path: &str, config: &LsConfig) -> Result<String> {
    // Read the names first, so that only one file is open at a time.
    let names: Option<Vec<String>> = with_file(path, |file| {
        let info = root_filesystem().lock().fstat(file)?;
        match info.r#type {
            INodeType::Directory => read_dir(file).map(Some),
            _ => Ok(None),
        }
    })?;
    let Some(names) = names else {
        return Ok(line(path, path, config));
    };
    Ok(names
        .iter()
        .filter(|name| config.files.shows(name))
        .map(|name| line(name, &format!("{path}/{name}"), config))
        .collect())
}

/// The line for the file `name` at `path`. The long format shows the target of a
/// symbolic link, or `?` for a link without one.
fn line(name: &str, path: &str, config: &LsConfig) -> String {
    if !config.long {
        return format!("{name}\n");
    }
    match with_file(path, |file| root_filesystem().lock().fstat(file)) {
        Ok(info) => {
            let r#type = match info.r#type {
                INodeType::File => '-',
                INodeType::Directory => 'd',
                INodeType::Link => 'l',
            };
            format!("{type} {:>10} {name}\n", info.size)
        }
        Err(_) => format!("? {:>10} {name}\n", '?'),
    }
}

kernel_test! {
    /// `ls` lists a directory in order, a file, and the error for other paths.
    fn ls_lists_files() {
        use crate::fs;
        use crate::fs::fs_manager::OpenOptions;
        use crate::vfs::Error;

        let list = |path, args: &[&str]| {
            list(path, &LsConfig::from_args(args).expect("the options are valid"))
        };
        let root_fs = root_filesystem();
        let root = root_fs.lock().get_root().expect("the root is mounted");
        for dir in ["/rush_ls", "/rush_ls/dir"] {
            root_fs.lock().mkdir(root, dir).expect("the directory is new");
        }
        let files = ["/rush_ls/b", "/rush_ls/a", "/rush_ls/.hidden"];
        for path in files {
            let file = root_fs
                .lock()
                .open(root, path, OpenOptions::CREATE)
                .expect("the file is new");
            assert_eq!(fs::write(&file, b"123"), Ok(3));
            root_fs.lock().close(file).expect("the file is open");
        }

        assert_eq!(list("/rush_ls", &[]).as_deref(), Ok("a\nb\ndir\n"));
        assert_eq!(list("/rush_ls", &["-A"]).as_deref(), Ok(".hidden\na\nb\ndir\n"));
        assert_eq!(list("/rush_ls/a", &["-l"]).as_deref(), Ok("-          3 /rush_ls/a\n"));
        let long = list("/rush_ls", &["-l"]).expect("the directory exists");
        assert!(long.starts_with("-          3 a\n-          3 b\nd "), "{long}");
        assert_eq!(list("/rush_ls/c", &[]), Err(Error::NotFound));

        for path in files {
            root_fs.lock().unlink(root, path).expect("the file exists");
        }
        for dir in ["/rush_ls/dir", "/rush_ls"] {
            root_fs.lock().rmdir(root, dir).expect("the directory is empty");
        }
    }
}
