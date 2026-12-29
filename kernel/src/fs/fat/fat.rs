use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
use crate::fs::fat::{FatType, error};
use crate::mem::frame::can_grow;
use crate::vfs::{Error, Result};
use alloc::{collections::BTreeSet, vec, vec::Vec};
use zerocopy::IntoBytes;

/// The file allocation table, which links the clusters of each file.
pub struct Fat {
    r#type: FatType,
    data: Vec<u32>,
    /// The clusters are `2..cluster_end`.
    cluster_end: u32,
}

#[derive(Clone, Copy)]
enum FatEntry {
    /// The cluster is free.
    Free,
    /// The cluster is the last one of a file.
    Eof,
    /// The cluster is defective.
    Defective,
    /// The next cluster of the file.
    HasNext(u32),
}

impl core::fmt::Debug for Fat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "<FAT type={:?} length={}>", self.r#type, self.data.len())
    }
}

impl Fat {
    /// Reads the entries up to `cluster_end`, which are in `sectors` of `device`,
    /// and checks them.
    pub fn new(
        device: &Block,
        cluster_end: u32,
        r#type: FatType,
        sectors: core::ops::Range<u32>,
    ) -> Result<Self> {
        let len = sectors.len() * (BLOCK_SECTOR_SIZE / size_of::<u32>());
        if !can_grow(len * size_of::<u32>()) {
            return Err(Error::OutOfMemory);
        }
        let mut data: Vec<u32> = Vec::new();
        data.try_reserve_exact(len)
            .map_err(|_| Error::OutOfMemory)?;
        data.resize(len, 0);
        for (i, sector) in sectors.enumerate() {
            device.read(
                sector,
                data[i * (BLOCK_SECTOR_SIZE / 4)..(i + 1) * (BLOCK_SECTOR_SIZE / 4)].as_mut_bytes(),
            )?;
        }

        #[cfg(target_endian = "big")]
        // FAT entries are little-endian.
        for entry in data.iter_mut() {
            *entry = entry.swap_bytes();
        }

        let fat = Self {
            data,
            r#type,
            cluster_end,
        };
        // The first two entries are reserved.
        for i in 2..cluster_end {
            if let FatEntry::HasNext(n) = fat.entry(i)
                && (n < 2 || n >= cluster_end)
            {
                return error!("invalid entry in FAT");
            }
        }
        Ok(fat)
    }
    pub fn r#type(&self) -> FatType {
        self.r#type
    }
    /// The clusters of the file that starts at `first_cluster`, in order. An
    /// empty file starts at cluster 0.
    pub fn clusters_for_file(&self, first_cluster: u32) -> Result<Vec<u32>> {
        if first_cluster == 0 {
            return Ok(vec![]);
        }
        if first_cluster < 2 || first_cluster >= self.cluster_end {
            return error!("file starts at invalid cluster");
        }
        let mut v = vec![first_cluster];
        let mut set = BTreeSet::new();
        let mut cluster = first_cluster;
        set.insert(cluster);
        while let Some(c) = self.next_cluster(cluster)? {
            cluster = c;
            v.push(cluster);
            if !set.insert(cluster) {
                return error!("cluster loop in FAT");
            }
        }
        Ok(v)
    }
    fn entry(&self, i: u32) -> FatEntry {
        match self.r#type {
            FatType::Fat16 => {
                let first_half = if cfg!(target_endian = "little") { 0 } else { 1 };
                #[expect(
                    clippy::cast_possible_truncation,
                    reason = "a FAT16 entry is one 16-bit half of a u32"
                )]
                let raw_entry = if i % 2 == first_half {
                    self.data[i as usize / 2] as u16
                } else {
                    (self.data[i as usize / 2] >> 16) as u16
                };
                match raw_entry {
                    0 => FatEntry::Free,
                    0xFFF7 => FatEntry::Defective,
                    0xFFF8..=0xFFFF => FatEntry::Eof,
                    x => FatEntry::HasNext(x.into()),
                }
            }
            FatType::Fat32 => match self.data[i as usize] & 0xFFF_FFFF {
                0 => FatEntry::Free,
                0xFFF_FFF7 => FatEntry::Defective,
                // The end mark is 0xFFF_FFFF, but mkfs.vfat also writes
                // 0xFFF_FFF8.
                0xFFF_FFF8..=0xFFF_FFFF => FatEntry::Eof,
                x => FatEntry::HasNext(x),
            },
        }
    }

    /// The cluster after `cluster` in its file, or `None` if it is the last one.
    pub fn next_cluster(&self, cluster: u32) -> Result<Option<u32>> {
        match self.entry(cluster) {
            FatEntry::Eof => Ok(None),
            FatEntry::HasNext(n) => Ok(Some(n)),
            FatEntry::Defective => {
                error!("defective cluster referenced in file")
            }
            FatEntry::Free => {
                error!("free cluster referenced in file")
            }
        }
    }
}
