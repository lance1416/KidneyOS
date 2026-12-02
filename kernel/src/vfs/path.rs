//! Path resolution: from a path string to a file in the tree of mounted file
//! systems.
//!
//! The resolver is iterative, so a chain of symbolic links does not grow the
//! kernel stack, and it follows at most [`MAX_SYMLINKS`] links per path
//! (more is [`Error::TooManyLevelsOfLinks`], `ELOOP`). It knows nothing about
//! the kernel's mount table or dentry cache: it asks a [`Namespace`] for
//! them, so it can be tested on the host with a model namespace.

use crate::vfs::{Error, INodeNum, NAME_MAX, Path, Result};
use alloc::string::String;

/// The most symbolic links that one path resolution follows (as on Linux).
pub const MAX_SYMLINKS: usize = 40;

/// A place in the tree: a mounted file system and an inode in it.
pub type Location<FsId> = (FsId, INodeNum);

/// The tree of mounted file systems, as the resolver sees it.
pub trait Namespace {
    /// Names one mounted file system.
    type FsId: Copy + Eq;
    /// The root directory of the whole tree (`/`).
    fn root(&self) -> Result<Location<Self::FsId>>;
    /// The root inode of the file system `fs`.
    fn fs_root(&self, fs: Self::FsId) -> INodeNum;
    /// The directory that `fs` is mounted on, or `None` for the root file
    /// system.
    fn mount_point(&self, fs: Self::FsId) -> Option<Location<Self::FsId>>;
    /// The file system mounted on the directory `dir` of `fs`, if any.
    fn mounted_at(&self, fs: Self::FsId, dir: INodeNum) -> Option<Self::FsId>;
    /// The inode of the entry `name` in the directory `dir` of `fs`.
    ///
    /// `name` is a single component: never empty, never `.` and without
    /// `/`; it can be `..`, which is never asked for the root of `fs`.
    /// Returns [`Error::NotDirectory`] if `dir` is not a directory.
    fn lookup(&mut self, fs: Self::FsId, dir: INodeNum, name: &Path) -> Result<INodeNum>;
    /// If `inode` is a symbolic link, appends its target to `target` and
    /// returns `true`; otherwise returns `false`.
    fn read_link(&mut self, fs: Self::FsId, inode: INodeNum, target: &mut String) -> Result<bool>;
    /// Whether `inode` of `fs` is a directory.
    fn is_directory(&mut self, fs: Self::FsId, inode: INodeNum) -> Result<bool>;
}

/// Whether [`resolve`] follows a symbolic link in the last component of the
/// path. (Links in the other components are always followed.)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FollowLast {
    /// Follow it, as `open` and `stat` do.
    Yes,
    /// Don't follow it, as `lstat`, `readlink` and `unlink` do. A trailing
    /// `/` still makes the last link followed, as on Linux.
    No,
}

/// Resolves `path`, relative to `cwd` unless it starts with `/`.
///
/// Errors: [`Error::NotFound`] for an empty path or a missing component,
/// [`Error::NotDirectory`] if a component other than the last is not a
/// directory (or the last one is not and the path ends with `/`), [`Error::NameTooLong`] for a component longer than
/// [`NAME_MAX`], [`Error::TooManyLevelsOfLinks`] after more than
/// [`MAX_SYMLINKS`] links, and any error of the [`Namespace`].
pub fn resolve<N: Namespace>(
    ns: &mut N,
    cwd: Location<N::FsId>,
    path: &Path,
    follow_last: FollowLast,
) -> Result<Location<N::FsId>> {
    if path.is_empty() {
        return Err(Error::NotFound);
    }
    let root = ns.root()?;
    let mut at = if path.starts_with('/') { root } else { cwd };
    // What is left of the path. It is only copied when a link is followed.
    let mut owned = String::new();
    let mut rest: &str = path;
    let mut links = 0;
    let mut target = String::new();
    loop {
        let trimmed = rest.trim_start_matches('/');
        let (component, after) = trimmed.split_at(trimmed.find('/').unwrap_or(trimmed.len()));
        if component.is_empty() {
            return Ok(at);
        }
        let is_last = after.trim_start_matches('/').is_empty();
        if component == "." {
            if !ns.is_directory(at.0, at.1)? {
                return Err(Error::NotDirectory);
            }
            rest = after;
            continue;
        }
        if component.len() > NAME_MAX {
            return Err(Error::NameTooLong);
        }
        if component == ".." {
            if at != root {
                // Leave every file system whose root we are at: `..` of a
                // mounted root is the parent of its mount point.
                while at.1 == ns.fs_root(at.0) {
                    match ns.mount_point(at.0) {
                        Some(mount_point) => at = mount_point,
                        None => break,
                    }
                }
                if at != root {
                    at = (at.0, ns.lookup(at.0, at.1, "..")?);
                }
            }
            rest = after;
            continue;
        }
        let child = ns.lookup(at.0, at.1, component)?;
        if let Some(fs) = ns.mounted_at(at.0, child) {
            at = (fs, ns.fs_root(fs));
            rest = after;
            continue;
        }
        let follow = !is_last || follow_last == FollowLast::Yes || !after.is_empty();
        if follow {
            target.clear();
            if ns.read_link(at.0, child, &mut target)? {
                links += 1;
                if links > MAX_SYMLINKS {
                    return Err(Error::TooManyLevelsOfLinks);
                }
                if target.is_empty() {
                    return Err(Error::NotFound);
                }
                if target.starts_with('/') {
                    at = root;
                }
                // The link's target takes the place of the link; `at` stays
                // the directory that contains the link.
                target.push_str(after);
                core::mem::swap(&mut owned, &mut target);
                rest = &owned;
                continue;
            }
        }
        // `name/` names a directory, as on Linux.
        if is_last && !after.is_empty() && !ns.is_directory(at.0, child)? {
            return Err(Error::NotDirectory);
        }
        at = (at.0, child);
        rest = after;
    }
}

/// Splits `path` into the directory part and the last component, ignoring
/// trailing slashes: `"a/b/"` is `("a", "b")`, `"/a"` is `("/", "a")`, `"a"`
/// is `(".", "a")`. The last component is empty only for `/` (or `""`).
pub fn split_last(path: &Path) -> (&Path, &Path) {
    let path = match path.trim_end_matches('/') {
        "" if path.starts_with('/') => return ("/", ""),
        trimmed => trimmed,
    };
    match path.rfind('/') {
        None => (".", path),
        Some(slash) => {
            let dir = path[..slash].trim_end_matches('/');
            (if dir.is_empty() { "/" } else { dir }, &path[slash + 1..])
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::vec::Vec;

    enum Node {
        Dir {
            parent: INodeNum,
            entries: BTreeMap<String, INodeNum>,
        },
        File,
        Link(String),
    }

    struct ModelFs {
        nodes: BTreeMap<INodeNum, Node>,
        mount_point: Option<Location<usize>>,
        mounts: BTreeMap<INodeNum, usize>,
    }

    /// A tree of model file systems. File system 0 is `/`; every file
    /// system's root is inode 1.
    #[derive(Default)]
    struct Model {
        fss: Vec<ModelFs>,
        lookups: usize,
    }

    impl Model {
        fn new() -> Self {
            let mut model = Self::default();
            model.add_fs(None);
            model
        }
        fn add_fs(&mut self, mount_point: Option<Location<usize>>) -> usize {
            let mut nodes = BTreeMap::new();
            nodes.insert(
                1,
                Node::Dir {
                    parent: 1,
                    entries: BTreeMap::new(),
                },
            );
            self.fss.push(ModelFs {
                nodes,
                mount_point,
                mounts: BTreeMap::new(),
            });
            let id = self.fss.len() - 1;
            if let Some((fs, dir)) = mount_point {
                self.fss[fs].mounts.insert(dir, id);
            }
            id
        }
        fn add(&mut self, fs: usize, dir: INodeNum, name: &str, node: Node) -> INodeNum {
            let nodes = &mut self.fss[fs].nodes;
            let inode = INodeNum::try_from(nodes.len()).unwrap() + 1;
            let node = match node {
                Node::Dir { entries, .. } => Node::Dir {
                    parent: dir,
                    entries,
                },
                node => node,
            };
            nodes.insert(inode, node);
            let Some(Node::Dir { entries, .. }) = nodes.get_mut(&dir) else {
                panic!("not a directory");
            };
            entries.insert(name.into(), inode);
            inode
        }
        fn dir(&mut self, fs: usize, parent: INodeNum, name: &str) -> INodeNum {
            let entries = BTreeMap::new();
            self.add(fs, parent, name, Node::Dir { parent, entries })
        }
        fn link(&mut self, fs: usize, parent: INodeNum, name: &str, target: &str) -> INodeNum {
            self.add(fs, parent, name, Node::Link(target.into()))
        }
        fn resolve(&mut self, path: &str) -> Result<Location<usize>> {
            resolve(self, (0, 1), path, FollowLast::Yes)
        }
    }

    impl Namespace for Model {
        type FsId = usize;
        fn root(&self) -> Result<Location<usize>> {
            Ok((0, 1))
        }
        fn fs_root(&self, _fs: usize) -> INodeNum {
            1
        }
        fn mount_point(&self, fs: usize) -> Option<Location<usize>> {
            self.fss[fs].mount_point
        }
        fn mounted_at(&self, fs: usize, dir: INodeNum) -> Option<usize> {
            self.fss[fs].mounts.get(&dir).copied()
        }
        fn lookup(&mut self, fs: usize, dir: INodeNum, name: &Path) -> Result<INodeNum> {
            assert!(!name.is_empty() && name != "." && !name.contains('/'));
            assert!(name != ".." || dir != 1, "`..` asked for a root");
            self.lookups += 1;
            match &self.fss[fs].nodes[&dir] {
                Node::Dir { parent, .. } if name == ".." => Ok(*parent),
                Node::Dir { entries, .. } => entries.get(name).copied().ok_or(Error::NotFound),
                _ => Err(Error::NotDirectory),
            }
        }
        fn read_link(&mut self, fs: usize, inode: INodeNum, target: &mut String) -> Result<bool> {
            match &self.fss[fs].nodes[&inode] {
                Node::Link(path) => {
                    target.push_str(path);
                    Ok(true)
                }
                _ => Ok(false),
            }
        }
        fn is_directory(&mut self, fs: usize, inode: INodeNum) -> Result<bool> {
            Ok(matches!(self.fss[fs].nodes[&inode], Node::Dir { .. }))
        }
    }

    #[test]
    fn plain_paths() {
        let mut m = Model::new();
        let a = m.dir(0, 1, "a");
        let b = m.dir(0, a, "b");
        let f = m.add(0, b, "f", Node::File);
        assert_eq!(m.resolve("/").unwrap(), (0, 1));
        assert_eq!(m.resolve("/a/b/f").unwrap(), (0, f));
        assert_eq!(m.resolve("//a///b/./f").unwrap(), (0, f));
        assert_eq!(m.resolve("/a/b/").unwrap(), (0, b));
        assert_eq!(m.resolve("/a/b/..").unwrap(), (0, a));
        assert_eq!(m.resolve("/..").unwrap(), (0, 1));
        assert_eq!(m.resolve("/../../a").unwrap(), (0, a));
        // relative to the working directory
        assert_eq!(
            resolve(&mut m, (0, a), "b/f", FollowLast::Yes).unwrap(),
            (0, f)
        );
        assert_eq!(
            resolve(&mut m, (0, b), "..", FollowLast::Yes).unwrap(),
            (0, a)
        );
        assert_eq!(
            resolve(&mut m, (0, b), ".", FollowLast::Yes).unwrap(),
            (0, b)
        );
    }

    #[test]
    fn errors() {
        let mut m = Model::new();
        let a = m.dir(0, 1, "a");
        m.add(0, a, "f", Node::File);
        assert_eq!(m.resolve(""), Err(Error::NotFound));
        assert_eq!(m.resolve("/missing"), Err(Error::NotFound));
        assert_eq!(m.resolve("/a/missing/x"), Err(Error::NotFound));
        // a regular file used as a directory
        assert_eq!(m.resolve("/a/f/x"), Err(Error::NotDirectory));
        assert_eq!(m.resolve("/a/f/.."), Err(Error::NotDirectory));
        // a trailing `/` on a file, also when a link names the file
        assert_eq!(m.resolve("/a/f/"), Err(Error::NotDirectory));
        assert_eq!(m.resolve("/a/f//"), Err(Error::NotDirectory));
        assert_eq!(m.resolve("/a/f/."), Err(Error::NotDirectory));
        m.link(0, 1, "to_f", "a/f");
        assert_eq!(m.resolve("/to_f/"), Err(Error::NotDirectory));
        assert_eq!(
            resolve(&mut m, (0, 1), "/to_f/", FollowLast::No),
            Err(Error::NotDirectory)
        );
        let long = "x".repeat(NAME_MAX + 1);
        assert_eq!(m.resolve(&long), Err(Error::NameTooLong));
    }

    #[test]
    fn symlinks() {
        let mut m = Model::new();
        let a = m.dir(0, 1, "a");
        let b = m.dir(0, a, "b");
        let f = m.add(0, b, "f", Node::File);
        let abs = m.link(0, 1, "abs", "/a/b");
        let rel = m.link(0, a, "rel", "b/f");
        m.link(0, b, "up", "../..");
        m.link(0, 1, "chain", "abs");
        m.link(0, 1, "empty", "");
        assert_eq!(m.resolve("/abs/f").unwrap(), (0, f));
        assert_eq!(m.resolve("/abs").unwrap(), (0, b));
        // a relative target starts at the directory that holds the link
        assert_eq!(m.resolve("/a/rel").unwrap(), (0, f));
        assert_eq!(m.resolve("/a/b/up/a").unwrap(), (0, a));
        assert_eq!(m.resolve("/chain/f").unwrap(), (0, f));
        assert_eq!(m.resolve("/empty"), Err(Error::NotFound));
        // the last component is not followed when asked so ...
        let no = |m: &mut Model, path| resolve(m, (0, 1), path, FollowLast::No);
        assert_eq!(no(&mut m, "/abs").unwrap(), (0, abs));
        assert_eq!(no(&mut m, "/a/rel").unwrap(), (0, rel));
        // ... unless the path ends in `/`, but the others always are
        assert_eq!(no(&mut m, "/abs/").unwrap(), (0, b));
        assert_eq!(no(&mut m, "/abs/f").unwrap(), (0, f));
    }

    #[test]
    fn symlink_loops() {
        let mut m = Model::new();
        m.link(0, 1, "self", "self");
        m.link(0, 1, "a", "b");
        m.link(0, 1, "b", "a");
        m.link(0, 1, "deep", "/deep/x");
        assert_eq!(m.resolve("/self"), Err(Error::TooManyLevelsOfLinks));
        assert_eq!(m.resolve("/a"), Err(Error::TooManyLevelsOfLinks));
        assert_eq!(m.resolve("/b/c"), Err(Error::TooManyLevelsOfLinks));
        assert_eq!(m.resolve("/deep"), Err(Error::TooManyLevelsOfLinks));
        // the walk stops after MAX_SYMLINKS links, not at a stack limit
        m.lookups = 0;
        let _ = m.resolve("/a");
        assert_eq!(m.lookups, MAX_SYMLINKS + 1);
        // a loop that isn't followed is fine
        assert!(resolve(&mut m, (0, 1), "/self", FollowLast::No).is_ok());
    }

    #[test]
    fn long_chain_within_the_limit() {
        let mut m = Model::new();
        let target = m.add(0, 1, "l0", Node::File);
        for i in 1..=MAX_SYMLINKS {
            m.link(0, 1, &alloc::format!("l{i}"), &alloc::format!("l{}", i - 1));
        }
        let top = alloc::format!("/l{MAX_SYMLINKS}");
        assert_eq!(m.resolve(&top).unwrap(), (0, target));
        m.link(0, 1, "over", &top[1..]);
        assert_eq!(m.resolve("/over"), Err(Error::TooManyLevelsOfLinks));
    }

    #[test]
    fn mounts() {
        let mut m = Model::new();
        let mnt = m.dir(0, 1, "mnt");
        let usb = m.add_fs(Some((0, mnt)));
        let docs = m.dir(usb, 1, "docs");
        let deep = m.dir(usb, docs, "deep");
        // a file system mounted on a directory of another mounted one
        let inner = m.add_fs(Some((usb, deep)));
        let x = m.add(inner, 1, "x", Node::File);
        m.link(usb, 1, "out", "../..");
        m.link(usb, 1, "abs", "/mnt/docs");

        assert_eq!(m.resolve("/mnt").unwrap(), (usb, 1));
        assert_eq!(m.resolve("/mnt/docs").unwrap(), (usb, docs));
        assert_eq!(m.resolve("/mnt/docs/deep/x").unwrap(), (inner, x));
        // `..` across a mount point goes to the parent of the mount point
        assert_eq!(m.resolve("/mnt/..").unwrap(), (0, 1));
        assert_eq!(m.resolve("/mnt/docs/..").unwrap(), (usb, 1));
        assert_eq!(m.resolve("/mnt/docs/deep/..").unwrap(), (usb, docs));
        assert_eq!(m.resolve("/mnt/docs/deep/../../..").unwrap(), (0, 1));
        assert_eq!(
            resolve(&mut m, (inner, 1), "../../..", FollowLast::Yes).unwrap(),
            (0, 1)
        );
        // links inside a mounted file system
        assert_eq!(m.resolve("/mnt/out").unwrap(), (0, 1));
        assert_eq!(m.resolve("/mnt/abs/deep").unwrap(), (inner, 1));
    }

    #[test]
    fn split_last_cases() {
        assert_eq!(split_last("/"), ("/", ""));
        assert_eq!(split_last("///"), ("/", ""));
        assert_eq!(split_last(""), (".", ""));
        assert_eq!(split_last("a"), (".", "a"));
        assert_eq!(split_last("a/"), (".", "a"));
        assert_eq!(split_last("/a"), ("/", "a"));
        assert_eq!(split_last("//a"), ("/", "a"));
        assert_eq!(split_last("/a/b"), ("/a", "b"));
        assert_eq!(split_last("a//b//"), ("a", "b"));
        assert_eq!(split_last("../x"), ("..", "x"));
    }
}
