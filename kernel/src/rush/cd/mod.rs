use crate::system::root_filesystem;
use crate::threading::process;
use alloc::borrow::Cow;
use alloc::format;
use kidneyos_shared::eprintln;

/// Changes the working directory. The home directory is `/`.
pub fn cd(args: &[&str]) {
    let path: Cow<str> = match *args {
        [] | ["~"] => "/".into(),
        [path] => match path.strip_prefix("~/") {
            Some(rest) => format!("/{rest}").into(),
            None => path.into(),
        },
        _ => {
            eprintln!("rush: cd: too many arguments");
            return;
        }
    };

    // `chdir` reads the file system, so it runs without the PCB lock.
    let me = process::current();
    let mut cwd = me.pcb.lock().cwd.clone();
    match root_filesystem().lock().chdir(&mut cwd, &path) {
        Ok(()) => me.pcb.lock().cwd = cwd,
        Err(error) => eprintln!("rush: cd: {path}: {error}"),
    }
}

kernel_test! {
    /// A relative path starts at the working directory.
    fn relative_path() {
        use crate::rush::env::current_dir;

        let fs = root_filesystem();
        let root = fs.lock().get_root().expect("the root is mounted");
        for dir in ["/rush_cd", "/rush_cd/sub"] {
            fs.lock().mkdir(root, dir).expect("the directory is new");
        }
        cd(&["/rush_cd"]);
        cd(&["sub"]);
        assert_eq!(current_dir(), "/rush_cd/sub");
        cd(&["./.."]);
        assert_eq!(current_dir(), "/rush_cd");
        cd(&["~/rush_cd/sub"]);
        assert_eq!(current_dir(), "/rush_cd/sub");
        cd(&["none"]);
        assert_eq!(current_dir(), "/rush_cd/sub", "an error changes nothing");
        cd(&[]);
        for dir in ["/rush_cd/sub", "/rush_cd"] {
            fs.lock().rmdir(root, dir).expect("the directory is empty");
        }
    }
}
