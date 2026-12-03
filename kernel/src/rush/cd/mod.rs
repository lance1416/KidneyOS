use crate::system::root_filesystem;
use crate::threading::process;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use kidneyos_shared::eprintln;

pub fn cd(args: Vec<&str>) {
    // TODO: Use the home directory of the user.
    let home_dir = "/";

    let path: String = if args.is_empty() {
        home_dir.to_string()
    } else if args.len() > 1 {
        eprintln!("rush: cd: too many arguments");
        return;
    } else {
        let new_path = args[0].to_string();
        let cd_path: String;

        if new_path.starts_with('/') {
            cd_path = new_path.to_string();
        } else if let Some(stripped) = new_path.strip_prefix("~/") {
            cd_path = home_dir.to_string() + stripped;
        } else {
            let curr_path = process::current().pcb.lock().cwd.path.clone();
            cd_path = curr_path + "/" + &new_path;
        }

        let ret = resolve_path(cd_path.clone());
        if ret.is_err() {
            eprintln!("rush: cd: {}: No such file or directory", new_path);
            return;
        }
        ret.expect("checked is_err above")
    };

    // `chdir` reads the file system, so it runs without the PCB lock.
    let me = process::current();
    let mut cwd = me.pcb.lock().cwd.clone();
    match root_filesystem().lock().chdir(&mut cwd, &path) {
        Ok(()) => me.pcb.lock().cwd = cwd,
        Err(_) => eprintln!("rush: cd: No such file or directory"),
    }
}

/// Removes `.`, `..` and empty components from an absolute path. The result ends
/// with `/`.
fn resolve_path(path: String) -> Result<String, String> {
    let error = Err("No such file or directory".to_string());

    let mut resolved_path = String::new();
    let mut resolved_parts = Vec::new();

    let path_parts = path.split('/').collect::<Vec<&str>>();
    for part in path_parts {
        match part {
            "" => {}
            "." => {}
            ".." => {
                if !resolved_parts.is_empty() {
                    resolved_parts.pop();
                }
            }
            _ => {
                if part.contains('~') {
                    return error;
                }
                resolved_parts.push(part);
            }
        }
    }

    resolved_path.push('/');
    for part in resolved_parts {
        resolved_path.push_str(part);
        resolved_path.push('/');
    }

    Ok(resolved_path)
}

kernel_test! {
    /// A relative path starts at the working directory.
    fn relative_path() {
        let fs = root_filesystem();
        let root = fs.lock().get_root().expect("the root is mounted");
        for dir in ["/rush_cd", "/rush_cd/sub"] {
            fs.lock().mkdir(root, dir).expect("the directory is new");
        }
        cd(alloc::vec!["/rush_cd"]);
        cd(alloc::vec!["sub"]);
        let path = process::current().pcb.lock().cwd.path.clone();
        assert_eq!(path, "/rush_cd/sub");
        cd(alloc::vec![]);
        for dir in ["/rush_cd/sub", "/rush_cd"] {
            fs.lock().rmdir(root, dir).expect("the directory is empty");
        }
    }
}
