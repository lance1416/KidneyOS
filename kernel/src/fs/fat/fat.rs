use crate::block::block_core::{BLOCK_SECTOR_SIZE, Block};
use crate::fs::fat::{FatType, error};
use crate::vfs::Result;
use alloc::{collections::BTreeSet, vec, vec::Vec};
use zerocopy::IntoBytes;

/// File Allocation Table
///
/// Lists the clusters which are allocated or free,
/// and maintains linked lists of clusters for files.
pub struct Fat {
    r#type: FatType,
    data: Vec<u32>,
    /// Clusters below this number (and from 2) are valid.
    cluster_count: u32,
}

#[derive(Clone, Copy)]
enum FatEntry {
    /// Indicates a cluster is free
    Free,
    /// Indicates a cluster is the last one for a file.
    Eof,
    /// Indicates a defective cluster
    Defective,
    /// Indicates a cluster is not the last one for a file, and includes an index to the next cluster.
    HasNext(u32),
}

impl core::fmt::Debug for Fat {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "<FAT type={:?} length={}>", self.r#type, self.data.len())
    }
}

impl Fat {
    pub fn new(
        device: &mut Block,
        cluster_count: u32,
        r#type: FatType,
        sectors: core::ops::Range<u32>,
    ) -> Result<Self> {
        // read the FAT from disk.
        let mut data = vec![
            0u32;
            ((sectors.end - sectors.start) * (super::BLOCK_SECTOR_SIZE_U32 / 4))
                as usize
        ];
        for (i, sector) in sectors.enumerate() {
            device.read(
                sector,
                data[i * (BLOCK_SECTOR_SIZE / 4)..(i + 1) * (BLOCK_SECTOR_SIZE / 4)].as_mut_bytes(),
            )?;
        }

        #[cfg(target_endian = "big")]
        // FAT entries are stored in little endian
        for entry in data.iter_mut() {
            *entry = entry.swap_bytes();
        }

        let fat_entry_count = u32::try_from(data.len()).expect("FAT length was computed from u32")
            * if r#type == FatType::Fat16 { 2 } else { 1 };
        if fat_entry_count < cluster_count {
            return error!("FAT size is too small");
        }
        let fat = Self {
            data,
            r#type,
            cluster_count,
        };
        // the first two FAT entries are reserved
        for i in 2..cluster_count {
            if let FatEntry::HasNext(n) = fat.entry(i)
                && (n < 2 || n >= cluster_count)
            {
                return error!("invalid entry in FAT");
            }
        }
        Ok(fat)
    }
    /// The clusters of the file that starts at `first_cluster`, in order. An
    /// empty file has none and starts at cluster 0.
    pub fn clusters_for_file(&self, first_cluster: u32) -> Result<Vec<u32>> {
        if first_cluster == 0 {
            return Ok(vec![]);
        }
        if first_cluster < 2 || first_cluster >= self.cluster_count {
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
                // in theory, this should just need to test for 0xfffffff, but
                // mkfs.vfat sets FAT[2] to 0xffffff8 for some reason.
                // according to the spec, 0xffffff8-0xffffffe:
                // "should not be used. May be interpreted as an allocated cluster and the final cluster in the file"
                0xFFF_FFF8..=0xFFF_FFFF => FatEntry::Eof,
                x => FatEntry::HasNext(x),
            },
        }
    }

    /// Get cluster after `cluster` in file.
    ///
    /// Returns `Ok(None)` if `cluster` is the last one in the file.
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
