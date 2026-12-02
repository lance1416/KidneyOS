//! CHS (cylinder, head, sector) addresses in partition table entries, with
//! the geometry Pintos uses: 16 heads and 63 sectors per track.

use crate::block::block_core::BlockSector;

const HEADS: u32 = 16;
const SECTORS_PER_TRACK: u32 = 63;
/// The largest cylinder that a CHS address can hold (10 bits).
const MAX_CYLINDER: u32 = 1023;

/// Converts a CHS address to an LBA address.
#[cfg(test)]
pub(crate) fn chs_to_lba(cylinder: u16, head: u8, sector: u8) -> BlockSector {
    (u32::from(cylinder) * HEADS + u32::from(head)) * SECTORS_PER_TRACK + u32::from(sector) - 1
}

/// Converts an LBA address to a CHS address (cylinder, head, sector). An
/// address past the last cylinder becomes the largest CHS address, as is
/// usual (the LBA fields of the entry are what counts).
pub(crate) fn lba_to_chs(lba: BlockSector) -> (u16, u8, u8) {
    let cylinder = lba / (HEADS * SECTORS_PER_TRACK);
    if cylinder > MAX_CYLINDER {
        return (1023, 15, 63);
    }
    let head = lba / SECTORS_PER_TRACK % HEADS;
    let sector = lba % SECTORS_PER_TRACK + 1;
    let narrow = "fits: bounded by MAX_CYLINDER, HEADS and SECTORS_PER_TRACK";
    (
        u16::try_from(cylinder).expect(narrow),
        u8::try_from(head).expect(narrow),
        u8::try_from(sector).expect(narrow),
    )
}

/// Encodes a CHS address as the 3 bytes of a partition table entry: the
/// head, then the sector in bits 0-5 with bits 8-9 of the cylinder in bits
/// 6-7, then bits 0-7 of the cylinder.
pub(crate) fn chs_to_bytes((cylinder, head, sector): (u16, u8, u8)) -> [u8; 3] {
    let [low, high] = cylinder.to_le_bytes();
    [head, (sector & 0x3F) | ((high & 0x03) << 6), low]
}

/// Decodes the 3 bytes of a CHS address in a partition table entry.
pub(crate) fn chs_from_bytes([head, sector, low]: [u8; 3]) -> (u16, u8, u8) {
    let cylinder = u16::from_le_bytes([low, sector >> 6]);
    (cylinder, head, sector & 0x3F)
}

#[test]
fn test_chs_to_lba() {
    // Values taken from:
    // https://en.wikipedia.org/wiki/Logical_block_addressing#CHS_conversion

    assert_eq!(chs_to_lba(0, 0, 1), 0);
    assert_eq!(chs_to_lba(0, 0, 2), 1);
    assert_eq!(chs_to_lba(0, 0, 3), 2);
    assert_eq!(chs_to_lba(0, 0, 63), 62);
    assert_eq!(chs_to_lba(0, 1, 1), 63);
    assert_eq!(chs_to_lba(0, 15, 1), 945);
    assert_eq!(chs_to_lba(0, 15, 63), 1007);
    assert_eq!(chs_to_lba(1, 0, 1), 1008);
    assert_eq!(chs_to_lba(1, 0, 63), 1070);
    assert_eq!(chs_to_lba(1, 1, 1), 1071);
    assert_eq!(chs_to_lba(1, 1, 63), 1133);
    assert_eq!(chs_to_lba(1, 2, 1), 1134);
    assert_eq!(chs_to_lba(1, 15, 63), 2015);
    assert_eq!(chs_to_lba(2, 0, 1), 2016);
    assert_eq!(chs_to_lba(15, 15, 63), 16127);
    assert_eq!(chs_to_lba(16, 0, 1), 16128);
    assert_eq!(chs_to_lba(31, 15, 63), 32255);
    assert_eq!(chs_to_lba(32, 0, 1), 32256);
}

#[test]
fn test_lba_to_chs() {
    // Values taken from:
    // https://en.wikipedia.org/wiki/Logical_block_addressing#CHS_conversion

    assert_eq!(lba_to_chs(0), (0, 0, 1));
    assert_eq!(lba_to_chs(1), (0, 0, 2));
    assert_eq!(lba_to_chs(2), (0, 0, 3));
    assert_eq!(lba_to_chs(62), (0, 0, 63));
    assert_eq!(lba_to_chs(63), (0, 1, 1));
    assert_eq!(lba_to_chs(945), (0, 15, 1));
    assert_eq!(lba_to_chs(1007), (0, 15, 63));
    assert_eq!(lba_to_chs(1008), (1, 0, 1));
    assert_eq!(lba_to_chs(1070), (1, 0, 63));
    assert_eq!(lba_to_chs(1071), (1, 1, 1));
    assert_eq!(lba_to_chs(1133), (1, 1, 63));
    assert_eq!(lba_to_chs(1134), (1, 2, 1));
    assert_eq!(lba_to_chs(2015), (1, 15, 63));
    assert_eq!(lba_to_chs(2016), (2, 0, 1));
    assert_eq!(lba_to_chs(16127), (15, 15, 63));
    assert_eq!(lba_to_chs(16128), (16, 0, 1));
    assert_eq!(lba_to_chs(32255), (31, 15, 63));
    assert_eq!(lba_to_chs(32256), (32, 0, 1));
}

#[test]
fn test_lba_to_chs_saturates() {
    assert_eq!(lba_to_chs(1024 * 16 * 63 - 1), (1023, 15, 63));
    assert_eq!(lba_to_chs(1024 * 16 * 63), (1023, 15, 63));
    assert_eq!(lba_to_chs(u32::MAX), (1023, 15, 63));
}

#[test]
fn test_chs_bytes() {
    assert_eq!(chs_to_bytes((0, 0, 1)), [0, 1, 0]);
    // Cylinder 0x3AB: bits 8-9 (0b11) go to the top of the sector byte.
    assert_eq!(chs_to_bytes((0x3AB, 7, 63)), [7, 0xC0 | 63, 0xAB]);
    assert_eq!(chs_from_bytes([7, 0xC0 | 63, 0xAB]), (0x3AB, 7, 63));
}
