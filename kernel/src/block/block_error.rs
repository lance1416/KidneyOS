use crate::user_program::syscall::Errno;
use core::error::Error;
use core::fmt::{self, Display, Formatter};

/// The error of a block device operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockError {
    /// The requested block device was not found.
    DeviceNotFound,
    /// The sector is past the end of the device.
    SectorOutOfBounds,
    /// The buffer is not `BLOCK_SECTOR_SIZE` bytes long.
    BufferInvalid,
    /// The device reported an error for a read.
    ReadError,
    /// The device reported an error for a write.
    WriteError,
    /// The device did not answer in time.
    Timeout,
    /// The device may not be written (for example, a partition of another
    /// operating system).
    ReadOnly,
    /// The partition table has no free entry.
    PartitionTableFull,
    /// The operation is not supported for this device or partition type.
    Unsupported,
}

impl Display for BlockError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::DeviceNotFound => "block device not found",
            Self::SectorOutOfBounds => "sector past the end of the block device",
            Self::BufferInvalid => "buffer is not one sector long",
            Self::ReadError => "error reading from the block device",
            Self::WriteError => "error writing to the block device",
            Self::Timeout => "the block device did not answer in time",
            Self::ReadOnly => "the block device is read-only",
            Self::PartitionTableFull => "the partition table is full",
            Self::Unsupported => "operation not supported by the block device",
        })
    }
}

impl Error for BlockError {}

impl From<BlockError> for Errno {
    fn from(error: BlockError) -> Self {
        match error {
            BlockError::DeviceNotFound => Errno::ENODEV,
            BlockError::SectorOutOfBounds | BlockError::BufferInvalid => Errno::EINVAL,
            BlockError::ReadError | BlockError::WriteError | BlockError::Timeout => Errno::EIO,
            BlockError::ReadOnly => Errno::EROFS,
            BlockError::PartitionTableFull => Errno::ENOSPC,
            BlockError::Unsupported => Errno::EINVAL,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;

    #[test]
    fn errors_have_a_message_and_an_errno() {
        assert_eq!(
            BlockError::Timeout.to_string(),
            "the block device did not answer in time"
        );
        assert_eq!(Errno::from(BlockError::Timeout), Errno::EIO);
        assert_eq!(Errno::from(BlockError::ReadOnly), Errno::EROFS);
        assert_eq!(Errno::from(BlockError::DeviceNotFound), Errno::ENODEV);
    }
}
