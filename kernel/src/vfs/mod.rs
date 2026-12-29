//! The interface between the kernel and the file systems.
//!
//! A file system implements [`SimpleFileSystem`], or [`FileSystem`] if it needs
//! its own file handles.

pub mod path;
#[cfg(test)]
pub mod read_only_test;
pub mod tempfs;
#[cfg(test)]
pub mod writable_test;

use crate::block::block_error::BlockError;
use crate::user_program::syscall::{self, Errno};
use alloc::{borrow::Cow, string::String, vec::Vec};

pub type INodeNum = u32;
pub type Path = str;
pub type OwnedPath = String;

/// An open file, directory or symbolic link.
///
/// The kernel must call [`FileSystem::release`] after it drops the last handle
/// of an inode.
pub trait FileHandle: core::fmt::Debug + Send + Sync {
    fn inode(&self) -> INodeNum;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A directory entry or an inode does not exist.
    NotFound,
    /// The operation needs a directory.
    NotDirectory,
    /// The operation does not work on a directory.
    IsDirectory,
    /// The device has no space left.
    NoSpace,
    /// The file has too many hard links.
    TooManyLinks,
    /// The directory is not empty.
    NotEmpty,
    /// The destination exists.
    Exists,
    /// The file system does not support the operation.
    Unsupported,
    /// The file system is read only.
    ReadOnlyFS,
    /// The process has too many open file descriptors.
    TooManyOpenFiles,
    /// The file descriptor is not open, or not open for this operation.
    BadFd,
    /// Something refers to the file system, so it can't be unmounted.
    FileSystemInUse,
    /// The offset is not valid.
    BadOffset,
    /// The file has no offset.
    IllegalSeek,
    /// No file system is mounted on the directory.
    NotMounted,
    /// The operation needs a symbolic link.
    NotLink,
    /// The path has too many symbolic links.
    TooManyLevelsOfLinks,
    /// The source and the destination are in different file systems.
    HardLinkBetweenFileSystems,
    /// The pipe has no open read end.
    PipeClosed,
    /// The buffer is too small for the result.
    BufferTooSmall,
    /// A file name or a symbolic link is too long.
    NameTooLong,
    /// An argument is not valid.
    InvalidArgument,
    /// An I/O error that is not from a block device.
    Io,
    /// The block device under the file system failed.
    Block(BlockError),
    /// The data on the device is not valid. The text says what is wrong.
    Corrupt(&'static str),
    /// The device has no valid file system of the type to mount. The text says
    /// what is wrong.
    BadFileSystem(&'static str),
    /// The kernel has not enough free memory.
    OutOfMemory,
    /// The operation is not permitted.
    NotPermitted,
    /// The file is not open for this access.
    AccessDenied,
    /// The kernel has no memory left.
    NoMemory,
}

impl From<BlockError> for Error {
    fn from(error: BlockError) -> Self {
        match error {
            // The block number comes from the data of the file system.
            BlockError::SectorOutOfBounds => {
                Self::Corrupt("a block number is past the end of the device")
            }
            BlockError::ReadOnly => Self::ReadOnlyFS,
            _ => Self::Block(error),
        }
    }
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NotFound => write!(f, "not found"),
            Self::NotDirectory => write!(f, "not a directory"),
            Self::IsDirectory => write!(f, "is a directory"),
            Self::NoSpace => write!(f, "no space left on device"),
            Self::TooManyLinks => write!(f, "too many hard links to file"),
            Self::NotEmpty => write!(f, "directory not empty"),
            Self::Exists => write!(f, "destination already exists"),
            Self::Unsupported => write!(f, "unsupported operation"),
            Self::ReadOnlyFS => write!(f, "read-only file system"),
            Self::TooManyOpenFiles => write!(f, "too many open files"),
            Self::BadFd => write!(f, "bad file descriptor"),
            Self::FileSystemInUse => write!(f, "file system in use"),
            Self::BadOffset => write!(f, "seek to bad offset"),
            Self::IllegalSeek => write!(f, "illegal seek"),
            Self::NotMounted => write!(f, "not mounted"),
            Self::NotLink => write!(f, "not a link"),
            Self::TooManyLevelsOfLinks => write!(f, "too many levels of symbolic links"),
            Self::HardLinkBetweenFileSystems => {
                write!(f, "hard link between different file systems")
            }
            Self::PipeClosed => write!(f, "write to closed pipe"),
            Self::BufferTooSmall => write!(f, "buffer too small"),
            Self::NameTooLong => write!(f, "name too long"),
            Self::InvalidArgument => write!(f, "invalid argument"),
            Self::Io => write!(f, "I/O error"),
            Self::Block(error) => write!(f, "{error}"),
            Self::Corrupt(what) => write!(f, "corrupt file system: {what}"),
            Self::BadFileSystem(what) => write!(f, "bad file system: {what}"),
            Self::OutOfMemory => write!(f, "out of memory"),
            Self::NotPermitted => write!(f, "operation not permitted"),
            Self::AccessDenied => write!(f, "permission denied"),
            Self::NoMemory => write!(f, "out of memory"),
        }
    }
}

impl core::error::Error for Error {}

impl From<Error> for Errno {
    fn from(error: Error) -> Self {
        match error {
            Error::NotFound => Errno::ENOENT,
            Error::NotDirectory => Errno::ENOTDIR,
            Error::IsDirectory => Errno::EISDIR,
            Error::NoSpace => Errno::ENOSPC,
            Error::TooManyLinks => Errno::EMLINK,
            Error::NotEmpty => Errno::ENOTEMPTY,
            Error::Exists => Errno::EEXIST,
            Error::Unsupported => Errno::EIO,
            Error::ReadOnlyFS => Errno::EROFS,
            Error::TooManyOpenFiles => Errno::EMFILE,
            Error::BadFd => Errno::EBADF,
            Error::FileSystemInUse => Errno::EBUSY,
            Error::BadOffset => Errno::EINVAL,
            Error::IllegalSeek => Errno::ESPIPE,
            Error::NotMounted => Errno::EINVAL,
            Error::NotLink => Errno::EINVAL,
            Error::TooManyLevelsOfLinks => Errno::ELOOP,
            Error::HardLinkBetweenFileSystems => Errno::EXDEV,
            Error::PipeClosed => Errno::EPIPE,
            Error::BufferTooSmall => Errno::EINVAL,
            Error::NameTooLong => Errno::ENAMETOOLONG,
            Error::InvalidArgument => Errno::EINVAL,
            Error::Io | Error::Corrupt(_) => Errno::EIO,
            Error::BadFileSystem(_) => Errno::EINVAL,
            Error::OutOfMemory => Errno::ENOMEM,
            Error::Block(error) => error.into(),
            Error::NotPermitted => Errno::EPERM,
            Error::AccessDenied => Errno::EACCES,
            Error::NoMemory => Errno::ENOMEM,
        }
    }
}

pub type Result<T> = core::result::Result<T, Error>;

/// The longest name of a directory entry, in bytes (as on Linux).
pub const NAME_MAX: usize = 255;

/// The longest target of a symbolic link, in bytes (as on Linux).
pub const SYMLINK_MAX: usize = 4095;

/// Checks that `name` can be the name of a directory entry: it is not empty,
/// not `.` or `..`, has no `/` and is at most [`NAME_MAX`] bytes long.
pub fn check_name(name: &Path) -> Result<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(Error::InvalidArgument);
    }
    if name.len() > NAME_MAX {
        return Err(Error::NameTooLong);
    }
    Ok(())
}

/// The information that `stat` returns.
#[derive(Debug, Clone)]
pub struct FileInfo {
    pub r#type: INodeType,
    pub inode: INodeNum,
    /// The size in bytes.
    pub size: u64,
    /// The number of hard links.
    pub nlink: u32,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum INodeType {
    /// A regular file.
    File,
    /// A symbolic link.
    Link,
    Directory,
}

impl INodeType {
    /// The type in `d_type` of a directory entry.
    pub fn dirent_type(self) -> u8 {
        match self {
            Self::File => syscall::DT_REG,
            Self::Link => syscall::DT_LNK,
            Self::Directory => syscall::DT_DIR,
        }
    }

    /// The type and the permissions in `st_mode`. KidneyOS has no permissions:
    /// everything is allowed.
    pub fn mode(self) -> u32 {
        match self {
            Self::File => syscall::S_IFREG | 0o755,
            Self::Link => syscall::S_IFLNK | 0o777,
            Self::Directory => syscall::S_IFDIR | 0o755,
        }
    }
}

/// A directory entry in [`DirEntries`].
#[derive(Debug, Clone, Copy)]
pub struct RawDirEntry {
    pub r#type: INodeType,
    pub inode: INodeNum,
    /// The offset of the name in [`DirEntries::filenames`].
    pub name: usize,
}

/// A directory entry.
#[derive(Debug, Clone)]
pub struct DirEntry<'a> {
    pub r#type: INodeType,
    pub inode: INodeNum,
    pub name: Cow<'a, str>,
}

/// A directory entry that owns its name.
pub type OwnedDirEntry = DirEntry<'static>;

impl DirEntry<'_> {
    pub fn to_owned(&self) -> OwnedDirEntry {
        OwnedDirEntry {
            r#type: self.r#type,
            inode: self.inode,
            name: Cow::Owned(String::from(self.name.as_ref())),
        }
    }
}

pub struct DirIterator<'a> {
    entries: &'a DirEntries,
    it: alloc::slice::Iter<'a, RawDirEntry>,
}

impl<'a> Iterator for DirIterator<'a> {
    type Item = DirEntry<'a>;
    fn next(&mut self) -> Option<DirEntry<'a>> {
        let raw = self.it.next()?;
        Some(DirEntry {
            inode: raw.inode,
            r#type: raw.r#type,
            name: Cow::Borrowed(self.entries.get_filename(raw.name)),
        })
    }
}

/// The entries of a directory.
#[derive(Debug, Default)]
pub struct DirEntries {
    pub entries: Vec<RawDirEntry>,
    /// The names of all entries, each with a NUL byte.
    pub filenames: String,
}

impl DirEntries {
    pub fn new() -> Self {
        Self::default()
    }
    /// The name at the offset `name` (see [`RawDirEntry::name`]).
    pub fn get_filename(&self, name: usize) -> &str {
        let s = &self.filenames[name..];
        &s[..s.find('\0').unwrap_or(s.len())]
    }
    pub fn add(&mut self, inode: INodeNum, r#type: INodeType, name: &str) {
        let name_id = self.filenames.len();
        self.filenames.push_str(name);
        self.filenames.push('\0');
        self.entries.push(RawDirEntry {
            inode,
            r#type,
            name: name_id,
        });
    }
    /// The entries, sorted by name.
    #[cfg(test)]
    pub fn to_sorted_vec(&self) -> Vec<OwnedDirEntry> {
        let mut entries: Vec<OwnedDirEntry> = self.into_iter().map(|e| e.to_owned()).collect();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        entries
    }
}

impl<'a> IntoIterator for &'a DirEntries {
    type IntoIter = DirIterator<'a>;
    type Item = DirEntry<'a>;
    fn into_iter(self) -> Self::IntoIter {
        DirIterator {
            entries: self,
            it: self.entries.iter(),
        }
    }
}

/// A file system.
///
/// The caller must make sure that:
///
/// - `parent` and `dir` are directories
/// - the `file` of `read`, `write` and `truncate` is a regular file
/// - `name` passes [`check_name`]
pub trait FileSystem: Sized + Sync + Send {
    type FileHandle: FileHandle;
    /// The inode of the root directory.
    fn root(&self) -> INodeNum;
    /// Opens a file, directory or symbolic link. Returns [`Error::NotFound`] if
    /// `inode` does not exist.
    fn open(&mut self, inode: INodeNum) -> Result<Self::FileHandle>;
    /// Creates a regular file, or opens it if it exists.
    fn create(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<Self::FileHandle>;
    /// Creates a directory. Returns [`Error::Exists`] if `name` exists.
    fn mkdir(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<INodeNum>;
    /// Removes the entry of a file or symbolic link. The file system must keep
    /// the inode until [`Self::release`].
    fn unlink(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<()>;
    /// Removes an empty directory. The file system must keep the inode until
    /// [`Self::release`].
    fn rmdir(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<()>;
    /// Reads all entries of a directory.
    fn readdir(&mut self, dir: &mut Self::FileHandle) -> Result<DirEntries>;
    /// Tells the file system that nothing refers to `inode`. The file system
    /// deletes the inode if it has no links left.
    ///
    /// The caller must not use a handle of `inode` from before this call.
    fn release(&mut self, inode: INodeNum);
    /// Reads from `file` at `offset`, and returns the number of bytes read.
    fn read(&mut self, file: &mut Self::FileHandle, offset: u64, buf: &mut [u8]) -> Result<usize>;
    /// Writes to `file` at `offset`, and returns the number of bytes written.
    fn write(&mut self, file: &mut Self::FileHandle, offset: u64, buf: &[u8]) -> Result<usize>;
    /// The information of a file, directory or symbolic link.
    fn stat(&mut self, file: &Self::FileHandle) -> Result<FileInfo>;
    /// Creates a hard link to `source`. Returns [`Error::Exists`] if `name`
    /// exists.
    fn link(
        &mut self,
        source: &mut Self::FileHandle,
        parent: &mut Self::FileHandle,
        name: &Path,
    ) -> Result<()>;
    /// Creates a symbolic link to the path `link`, which must not be empty.
    /// Returns [`Error::Exists`] if `name` exists.
    fn symlink(
        &mut self,
        link: &Path,
        parent: &mut Self::FileHandle,
        name: &Path,
    ) -> Result<INodeNum>;
    /// Moves an entry. If `dest_name` exists, the entry replaces it, and the file
    /// system must keep the replaced inode until [`Self::release`].
    ///
    /// The caller makes sure that a replaced entry is of the same kind (an empty
    /// directory for a directory, something else for anything else), and that a
    /// directory doesn't move into itself. Without support for this method, the
    /// kernel renames files with [`Self::link`] and [`Self::unlink`].
    fn rename(
        &mut self,
        source_parent: &mut Self::FileHandle,
        source_name: &Path,
        dest_parent: &mut Self::FileHandle,
        dest_name: &Path,
    ) -> Result<()>;
    /// Reads the target of a symbolic link into `buf`, and returns it. Returns
    /// `None` if `buf` is smaller than the link's [`FileInfo::size`].
    fn readlink<'a>(
        &mut self,
        link: &mut Self::FileHandle,
        buf: &'a mut [u8],
    ) -> Result<Option<&'a Path>>;
    /// Sets the size of `file`. New bytes are 0.
    fn truncate(&mut self, file: &mut Self::FileHandle, size: u64) -> Result<()>;
    /// Writes all earlier changes to the disk. The other methods can leave
    /// changes in memory.
    fn sync(&mut self) -> Result<()>;
}

/// A file system that keeps no state in its file handles.
///
/// The methods have the same contract as those of [`FileSystem`]. Most default
/// implementations return [`Error::Unsupported`].
#[expect(
    unused_variables,
    reason = "the default implementations do not use their parameters"
)]
pub trait SimpleFileSystem: Sized + Send + Sync {
    fn root(&self) -> INodeNum;
    fn open(&mut self, inode: INodeNum) -> Result<()> {
        Ok(())
    }
    fn create(&mut self, parent: INodeNum, name: &Path) -> Result<INodeNum> {
        Err(Error::Unsupported)
    }
    fn mkdir(&mut self, parent: INodeNum, name: &Path) -> Result<INodeNum> {
        Err(Error::Unsupported)
    }
    fn unlink(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn rmdir(&mut self, parent: INodeNum, name: &Path) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn readdir(&mut self, dir: INodeNum) -> Result<DirEntries> {
        Err(Error::Unsupported)
    }
    fn release(&mut self, inode: INodeNum) {}
    fn read(&mut self, file: INodeNum, offset: u64, buf: &mut [u8]) -> Result<usize> {
        Err(Error::Unsupported)
    }
    fn write(&mut self, file: INodeNum, offset: u64, buf: &[u8]) -> Result<usize> {
        Err(Error::Unsupported)
    }
    fn stat(&mut self, file: INodeNum) -> Result<FileInfo> {
        Err(Error::Unsupported)
    }
    fn link(&mut self, source: INodeNum, parent: INodeNum, name: &Path) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn symlink(&mut self, link: &Path, parent: INodeNum, name: &Path) -> Result<INodeNum> {
        Err(Error::Unsupported)
    }
    fn rename(
        &mut self,
        source_parent: INodeNum,
        source_name: &Path,
        dest_parent: INodeNum,
        dest_name: &Path,
    ) -> Result<()> {
        Err(Error::Unsupported)
    }
    /// The target of a symbolic link.
    fn readlink(&mut self, link: INodeNum) -> Result<String> {
        Err(Error::Unsupported)
    }
    /// Implements [`FileSystem::readlink`]. Override it to avoid the allocation
    /// of [`SimpleFileSystem::readlink`].
    fn readlink_no_alloc<'a>(
        &mut self,
        link: INodeNum,
        buf: &'a mut [u8],
    ) -> Result<Option<&'a str>> {
        let contents = self.readlink(link)?;
        if buf.len() < contents.len() {
            return Ok(None);
        }
        let buf = &mut buf[..contents.len()];
        buf.copy_from_slice(contents.as_bytes());
        Ok(Some(core::str::from_utf8(buf).expect(
            "should be UTF-8 since it was copied from a string",
        )))
    }
    fn truncate(&mut self, file: INodeNum, size: u64) -> Result<()> {
        Err(Error::Unsupported)
    }
    fn sync(&mut self) -> Result<()> {
        Ok(())
    }
}

/// The file handle of a [`SimpleFileSystem`].
#[derive(Clone, Copy)]
pub struct SimpleFileHandle(INodeNum);
impl core::fmt::Debug for SimpleFileHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "FileHandle({})", self.0)
    }
}

impl FileHandle for SimpleFileHandle {
    fn inode(&self) -> INodeNum {
        self.0
    }
}

impl<F: SimpleFileSystem> FileSystem for F {
    type FileHandle = SimpleFileHandle;
    fn root(&self) -> INodeNum {
        SimpleFileSystem::root(self)
    }
    fn open(&mut self, inode: INodeNum) -> Result<Self::FileHandle> {
        SimpleFileSystem::open(self, inode)?;
        Ok(SimpleFileHandle(inode))
    }
    fn create(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<Self::FileHandle> {
        SimpleFileSystem::create(self, parent.0, name).map(SimpleFileHandle)
    }
    fn mkdir(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<INodeNum> {
        SimpleFileSystem::mkdir(self, parent.0, name)
    }
    fn unlink(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<()> {
        SimpleFileSystem::unlink(self, parent.0, name)
    }
    fn rmdir(&mut self, parent: &mut Self::FileHandle, name: &Path) -> Result<()> {
        SimpleFileSystem::rmdir(self, parent.0, name)
    }
    fn readdir(&mut self, dir: &mut Self::FileHandle) -> Result<DirEntries> {
        SimpleFileSystem::readdir(self, dir.0)
    }
    fn release(&mut self, inode: INodeNum) {
        SimpleFileSystem::release(self, inode)
    }
    fn read(&mut self, file: &mut Self::FileHandle, offset: u64, buf: &mut [u8]) -> Result<usize> {
        SimpleFileSystem::read(self, file.0, offset, buf)
    }
    fn write(&mut self, file: &mut Self::FileHandle, offset: u64, buf: &[u8]) -> Result<usize> {
        SimpleFileSystem::write(self, file.0, offset, buf)
    }
    fn stat(&mut self, file: &Self::FileHandle) -> Result<FileInfo> {
        SimpleFileSystem::stat(self, file.0)
    }
    fn link(
        &mut self,
        source: &mut Self::FileHandle,
        parent: &mut Self::FileHandle,
        name: &Path,
    ) -> Result<()> {
        SimpleFileSystem::link(self, source.0, parent.0, name)
    }
    fn symlink(
        &mut self,
        link: &Path,
        parent: &mut Self::FileHandle,
        name: &Path,
    ) -> Result<INodeNum> {
        SimpleFileSystem::symlink(self, link, parent.0, name)
    }
    fn rename(
        &mut self,
        source_parent: &mut Self::FileHandle,
        source_name: &Path,
        dest_parent: &mut Self::FileHandle,
        dest_name: &Path,
    ) -> Result<()> {
        SimpleFileSystem::rename(self, source_parent.0, source_name, dest_parent.0, dest_name)
    }
    fn readlink<'a>(
        &mut self,
        link: &mut Self::FileHandle,
        buf: &'a mut [u8],
    ) -> Result<Option<&'a Path>> {
        SimpleFileSystem::readlink_no_alloc(self, link.0, buf)
    }
    fn truncate(&mut self, file: &mut Self::FileHandle, size: u64) -> Result<()> {
        SimpleFileSystem::truncate(self, file.0, size)
    }
    fn sync(&mut self) -> Result<()> {
        SimpleFileSystem::sync(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_errors_keep_their_kind() {
        assert_eq!(Errno::from(Error::from(BlockError::Timeout)), Errno::EIO);
        assert_eq!(
            Errno::from(Error::from(BlockError::DeviceNotFound)),
            Errno::ENODEV
        );
        assert_eq!(Error::from(BlockError::ReadOnly), Error::ReadOnlyFS);
        assert!(matches!(
            Error::from(BlockError::SectorOutOfBounds),
            Error::Corrupt(_)
        ));
        assert_eq!(
            Error::from(BlockError::ReadError).to_string(),
            "error reading from the block device"
        );
    }

    #[test]
    fn not_permitted_is_eperm() {
        assert_eq!(Errno::from(Error::NotPermitted), Errno::EPERM);
    }
}
