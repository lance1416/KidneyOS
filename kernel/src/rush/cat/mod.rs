use crate::fs;
use crate::rush::files::with_file;
use crate::vfs::Result;
use alloc::vec;
use kidneyos_shared::{console, eprintln};

/// Prints the files `paths`.
pub fn cat(paths: &[&str]) {
    if paths.is_empty() {
        eprintln!("rush: cat: missing file name");
    }
    for path in paths {
        if let Err(error) = read(path, console::write_bytes) {
            eprintln!("rush: cat: {path}: {error}");
        }
    }
}

/// Passes the contents of the file `path` to `output`, in parts.
fn read(path: &str, mut output: impl FnMut(&[u8])) -> Result<()> {
    with_file(path, |file| {
        let mut buf = vec![0; 4096];
        loop {
            match fs::read(file, &mut buf)? {
                0 => return Ok(()),
                size => output(&buf[..size]),
            }
        }
    })
}

kernel_test! {
    /// `cat` gives all bytes of a file, and the error for a directory.
    fn cat_reads_the_whole_file() {
        use crate::fs::fs_manager::OpenOptions;
        use crate::system::root_filesystem;
        use crate::vfs::Error;
        use alloc::vec::Vec;

        let contents: Vec<u8> = (0..=u8::MAX).cycle().take(10_000).collect();
        let fs = root_filesystem();
        let root = fs.lock().get_root().expect("the root is mounted");
        let file = fs
            .lock()
            .open(root, "/rush_cat", OpenOptions::CREATE)
            .expect("the file is new");
        assert_eq!(fs::write(&file, &contents), Ok(contents.len()));
        fs.lock().close(file).expect("the file is open");

        let mut output = vec![];
        read("/rush_cat", |part| output.extend_from_slice(part)).expect("the file exists");
        assert!(output == contents);
        assert_eq!(read("/", |_| {}), Err(Error::IsDirectory));
        fs.lock().unlink(root, "/rush_cat").expect("the file exists");
        assert_eq!(read("/rush_cat", |_| {}), Err(Error::NotFound));
    }
}
