//! The checks that every writable file system must pass.

use crate::vfs::{Error, INodeNum, INodeType, SimpleFileSystem};

/// The names in the directory `dir`, sorted.
fn names(fs: &mut impl SimpleFileSystem, dir: INodeNum) -> Vec<String> {
    let entries = fs.readdir(dir).unwrap().to_sorted_vec();
    entries.iter().map(|entry| entry.name.to_string()).collect()
}

/// The inode and the type of the entry `name` of the directory `dir`.
fn entry(fs: &mut impl SimpleFileSystem, dir: INodeNum, name: &str) -> (INodeNum, INodeType) {
    let entries = fs.readdir(dir).unwrap();
    let entry = entries.into_iter().find(|entry| entry.name == name);
    let entry = entry.unwrap_or_else(|| panic!("no entry {name}"));
    (entry.inode, entry.r#type)
}

fn write_all(fs: &mut impl SimpleFileSystem, file: INodeNum, mut offset: u64, mut data: &[u8]) {
    while !data.is_empty() {
        let n = fs.write(file, offset, data).unwrap();
        assert!(n > 0, "write made no progress at offset {offset}");
        offset += n as u64;
        data = &data[n..];
    }
}

/// Reads all of `file`, and checks its size.
fn read_all(fs: &mut impl SimpleFileSystem, file: INodeNum) -> Vec<u8> {
    let mut data = Vec::new();
    let mut buffer = [0; 1000];
    loop {
        let n = fs.read(file, data.len() as u64, &mut buffer).unwrap();
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buffer[..n]);
    }
    assert_eq!(fs.stat(file).unwrap().size, data.len() as u64);
    data
}

/// `len` bytes that are different for each `seed`.
fn pattern(seed: usize, len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from((i * 31 + i / 251 + seed) % 256).unwrap())
        .collect()
}

/// Creates, changes and deletes files and directories in `fs`, whose root
/// directory must be empty. It needs 200 KiB and 40 inodes.
///
/// It does not test `rename`, which is optional.
///
/// `reopen` opens the file system again after a `sync`, and the changes must
/// still be there. For a file system in memory, it returns its argument.
pub fn writable_test<F: SimpleFileSystem>(mut fs: F, reopen: impl Fn(F) -> F) {
    let root = fs.root();
    assert_eq!(names(&mut fs, root), [""; 0], "the root must be empty");

    // Files.
    let small = fs.create(root, "small").unwrap();
    assert_eq!(read_all(&mut fs, small), b"");
    write_all(&mut fs, small, 0, b"hello, world");
    write_all(&mut fs, small, 7, b"disk!");
    assert_eq!(read_all(&mut fs, small), b"hello, disk!");
    assert_eq!(fs.create(root, "small"), Ok(small), "create opens the file");
    assert_eq!(read_all(&mut fs, small), b"hello, disk!");

    let large = fs.create(root, "large").unwrap();
    let mut contents = pattern(1, 100_000);
    write_all(&mut fs, large, 0, &contents);
    let middle = pattern(2, 9_000);
    write_all(&mut fs, large, 4_000, &middle);
    contents[4_000..13_000].copy_from_slice(&middle);
    assert_eq!(read_all(&mut fs, large), contents);

    // The space before the offset is filled with zeroes.
    let gap = fs.create(root, "gap").unwrap();
    write_all(&mut fs, gap, 0, b"start");
    write_all(&mut fs, gap, 10_000, b"end");
    let mut with_gap = b"start".to_vec();
    with_gap.resize(10_000, 0);
    with_gap.extend_from_slice(b"end");
    assert_eq!(read_all(&mut fs, gap), with_gap);

    // Bytes that `truncate` cuts off don't come back.
    fs.truncate(large, 5_000).unwrap();
    fs.truncate(large, 9_000).unwrap();
    contents.truncate(5_000);
    contents.resize(9_000, 0);
    assert_eq!(read_all(&mut fs, large), contents);

    // Directories.
    let dir = fs.mkdir(root, "dir").unwrap();
    assert_eq!(names(&mut fs, dir), [""; 0]);
    assert_eq!(fs.mkdir(root, "dir"), Err(Error::Exists));
    assert_eq!(fs.mkdir(root, "small"), Err(Error::Exists));
    let inner = fs.create(dir, "inner").unwrap();
    write_all(&mut fs, inner, 0, b"inner file");
    assert_eq!(fs.rmdir(root, "dir"), Err(Error::NotEmpty));
    assert_eq!(fs.rmdir(root, "small"), Err(Error::NotDirectory));
    assert_eq!(fs.unlink(root, "dir"), Err(Error::IsDirectory));
    assert_eq!(fs.unlink(root, "missing"), Err(Error::NotFound));
    assert_eq!(fs.rmdir(root, "missing"), Err(Error::NotFound));

    // The changes are still there after the file system is opened again.
    fs.sync().unwrap();
    let mut fs = reopen(fs);
    assert_eq!(names(&mut fs, root), ["dir", "gap", "large", "small"]);
    let (small, r#type) = entry(&mut fs, root, "small");
    assert_eq!(r#type, INodeType::File);
    assert_eq!(read_all(&mut fs, small), b"hello, disk!");
    let (large, _) = entry(&mut fs, root, "large");
    assert_eq!(read_all(&mut fs, large), contents);
    let (gap, _) = entry(&mut fs, root, "gap");
    assert_eq!(read_all(&mut fs, gap), with_gap);
    let (dir, r#type) = entry(&mut fs, root, "dir");
    assert_eq!(r#type, INodeType::Directory);
    let (inner, _) = entry(&mut fs, dir, "inner");
    assert_eq!(read_all(&mut fs, inner), b"inner file");

    // An unlinked file stays readable until it is released.
    fs.unlink(dir, "inner").unwrap();
    assert_eq!(names(&mut fs, dir), [""; 0]);
    assert_eq!(read_all(&mut fs, inner), b"inner file");
    fs.release(inner);
    assert!(fs.open(inner).is_err(), "the released inode is free");
    fs.rmdir(root, "dir").unwrap();
    fs.release(dir);
    for (name, file) in [("small", small), ("large", large), ("gap", gap)] {
        fs.unlink(root, name).unwrap();
        fs.release(file);
    }
    assert_eq!(names(&mut fs, root), [""; 0]);

    // More data and files than fit, unless `release` frees the space.
    for round in 0..100 {
        let file = fs.create(root, "again").unwrap();
        let contents = pattern(round, 100_000);
        write_all(&mut fs, file, 0, &contents);
        assert_eq!(read_all(&mut fs, file), contents, "round {round}");
        fs.unlink(root, "again").unwrap();
        fs.release(file);
    }

    // A directory larger than one block.
    let expected: Vec<String> = (0..30).map(|i| format!("file{i:02}")).collect();
    for name in &expected {
        fs.create(root, name).unwrap();
    }
    fs.sync().unwrap();
    let mut fs = reopen(fs);
    assert_eq!(names(&mut fs, root), expected);
    for name in &expected {
        let (file, _) = entry(&mut fs, root, name);
        fs.unlink(root, name).unwrap();
        fs.release(file);
    }
    assert_eq!(names(&mut fs, root), [""; 0]);
}
