//! The on-disk format (design doc §2).
//!
//! Every member disk has a GPT partition table with two partitions:
//!
//! 1. **Metadata** (16 MiB, type [`METADATA_PARTITION_TYPE`]), laid out as:
//!
//!    | Offset | Size | Contents |
//!    |---|---|---|
//!    | 0 | 16 KiB | Superblock, copy A |
//!    | 16 KiB | 16 KiB | Lost-bytes record, slot 0 |
//!    | 32 KiB | 960 KiB | Out-of-date record, slot 0 (parity disks only) |
//!    | 992 KiB | 4 KiB | Filling record, slot 0 (a disk that is to become a member only) |
//!    | 1 MiB | 7 MiB | Dirty-region bitmap, slot 0 (parity disks only) |
//!    | 8 MiB | 7 MiB | Dirty-region bitmap, slot 1 (parity disks only) |
//!    | 15 MiB | 960 KiB | Out-of-date record, slot 1 (parity disks only) |
//!    | 15 MiB + 960 KiB | 16 KiB | Lost-bytes record, slot 1 |
//!    | 15 MiB + 976 KiB | 4 KiB | Filling record (on a member: growing record), slot 1 |
//!    | 16 MiB − 16 KiB | 16 KiB | Superblock, copy B |
//!
//! 2. **Data region**: the rest of the disk. On a data disk it holds the
//!    filesystem directly; on a parity disk, raw parity.
//!
//! All integers are little-endian. Every structure ends with a CRC32C.

pub mod bitmap;
pub mod crc32c;
pub mod filling;
pub mod growing;
pub mod lost;
pub mod outdated;
pub mod superblock;

use std::fmt;

/// Size of the metadata partition.
pub const METADATA_PARTITION_BYTES: u64 = 16 << 20;

/// Offset of superblock copy A in the metadata partition.
pub const SUPERBLOCK_A_OFFSET: u64 = 0;

/// Offset of superblock copy B in the metadata partition.
pub const SUPERBLOCK_B_OFFSET: u64 = METADATA_PARTITION_BYTES - superblock::SUPERBLOCK_SIZE as u64;

/// Offsets of the two bitmap slots in the metadata partition.
pub const BITMAP_SLOT_OFFSETS: [u64; 2] = [1 << 20, 8 << 20];

/// Size of each bitmap slot.
pub const BITMAP_SLOT_BYTES: u64 = 7 << 20;

/// GPT partition type GUID of the Paritas metadata partition.
pub const METADATA_PARTITION_TYPE: Uuid = Uuid([
    0x2d, 0x2b, 0xa8, 0x67, 0xff, 0xb4, 0x45, 0x05, 0xbd, 0xfd, 0xd3, 0x80, 0xb8, 0xdb, 0xa6, 0xdc,
]);

/// GPT partition type GUID of a parity disk's data region (raw parity, no filesystem).
pub const PARITY_PARTITION_TYPE: Uuid = Uuid([
    0x99, 0x25, 0x2c, 0x02, 0xa7, 0xd9, 0x42, 0xef, 0xbf, 0xe1, 0xe5, 0x1c, 0x48, 0x71, 0x51, 0x32,
]);

/// GPT partition type GUID of a data disk's data region: the standard Linux
/// filesystem type, so the disk can be mounted on any Linux machine.
pub const LINUX_FILESYSTEM_PARTITION_TYPE: Uuid = Uuid([
    0x0f, 0xc6, 0x3d, 0xaf, 0x84, 0x83, 0x47, 0x72, 0x8e, 0x79, 0x3d, 0x69, 0xd8, 0x47, 0x7d, 0xe4,
]);

/// Byte offset of the metadata partition from the start of the disk.
pub const METADATA_PARTITION_OFFSET: u64 = 1 << 20;

/// Byte offset of the data region partition from the start of the disk.
pub const DATA_PARTITION_OFFSET: u64 = METADATA_PARTITION_OFFSET + METADATA_PARTITION_BYTES;

/// The data region's size is rounded down to a multiple of this, so disks of
/// the same size always get the same data region size.
pub const DATA_PARTITION_ALIGN: u64 = 1 << 20;

/// Default region size for dirty tracking and progress checkpoints.
pub const DEFAULT_REGION_SIZE: u64 = 64 << 20;

/// Smallest allowed region size.
pub const MIN_REGION_SIZE: u64 = 1 << 20;

/// Largest allowed region size.
pub const MAX_REGION_SIZE: u64 = 1 << 30;

/// A 128-bit identifier for an array or a member disk.
///
/// Generating random UUIDs needs OS randomness, so it happens outside this crate.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    /// The all-zero UUID, never valid for an array or member.
    pub const NIL: Uuid = Uuid([0; 16]);

    /// Whether this is the all-zero UUID.
    pub fn is_nil(&self) -> bool {
        *self == Uuid::NIL
    }
}

impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, b) in self.0.iter().enumerate() {
            if matches!(i, 4 | 6 | 8 | 10) {
                f.write_str("-")?;
            }
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Uuid({self})")
    }
}

/// Why on-disk data could not be decoded or encoded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FormatError {
    /// The buffer is not the expected size.
    WrongSize {
        /// Expected size in bytes.
        expected: usize,
        /// Actual size in bytes.
        found: usize,
    },
    /// The magic bytes do not match; this is not a Paritas structure.
    BadMagic,
    /// Written by a format version this code does not understand.
    UnsupportedVersion(u32),
    /// The checksum does not match: the data is corrupt or torn.
    Checksum {
        /// Checksum stored on disk.
        stored: u32,
        /// Checksum computed over the data.
        computed: u32,
    },
    /// The structure decodes but breaks a rule of the format.
    Invalid(String),
}

impl fmt::Display for FormatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FormatError::WrongSize { expected, found } => {
                write!(f, "expected {expected} bytes, found {found}")
            }
            FormatError::BadMagic => f.write_str("not a Paritas structure (bad magic)"),
            FormatError::UnsupportedVersion(v) => write!(f, "unsupported format version {v}"),
            FormatError::Checksum { stored, computed } => write!(
                f,
                "checksum mismatch (stored {stored:08x}, computed {computed:08x})"
            ),
            FormatError::Invalid(why) => write!(f, "invalid: {why}"),
        }
    }
}

impl std::error::Error for FormatError {}

pub(crate) fn invalid(why: impl Into<String>) -> FormatError {
    FormatError::Invalid(why.into())
}

/// Little-endian writer over a fixed buffer.
pub(crate) struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    pub(crate) fn new(buf: &'a mut [u8]) -> Self {
        Writer { buf, pos: 0 }
    }
    pub(crate) fn bytes(&mut self, b: &[u8]) {
        self.buf[self.pos..self.pos + b.len()].copy_from_slice(b);
        self.pos += b.len();
    }
    pub(crate) fn u8(&mut self, v: u8) {
        self.bytes(&[v]);
    }
    pub(crate) fn u16(&mut self, v: u16) {
        self.bytes(&v.to_le_bytes());
    }
    pub(crate) fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    pub(crate) fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    pub(crate) fn skip(&mut self, n: usize) {
        self.pos += n;
    }
    pub(crate) fn seek(&mut self, pos: usize) {
        self.pos = pos;
    }
}

/// Little-endian reader over a fixed buffer. Callers check sizes first.
pub(crate) struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Reader { buf, pos: 0 }
    }
    pub(crate) fn array<const N: usize>(&mut self) -> [u8; N] {
        let out: [u8; N] = self.buf[self.pos..self.pos + N].try_into().unwrap();
        self.pos += N;
        out
    }
    pub(crate) fn u8(&mut self) -> u8 {
        self.array::<1>()[0]
    }
    pub(crate) fn u16(&mut self) -> u16 {
        u16::from_le_bytes(self.array())
    }
    pub(crate) fn u32(&mut self) -> u32 {
        u32::from_le_bytes(self.array())
    }
    pub(crate) fn u64(&mut self) -> u64 {
        u64::from_le_bytes(self.array())
    }
    pub(crate) fn skip(&mut self, n: usize) {
        self.pos += n;
    }
    pub(crate) fn seek(&mut self, pos: usize) {
        self.pos = pos;
    }
}

/// Checks a region size: a power of two within the allowed range.
pub fn check_region_size(region_size: u64) -> Result<(), FormatError> {
    if !region_size.is_power_of_two() || !(MIN_REGION_SIZE..=MAX_REGION_SIZE).contains(&region_size)
    {
        return Err(invalid(format!(
            "region size {region_size} must be a power of two from {MIN_REGION_SIZE} to {MAX_REGION_SIZE}"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits() {
        assert!(SUPERBLOCK_A_OFFSET + superblock::SUPERBLOCK_SIZE as u64 <= BITMAP_SLOT_OFFSETS[0]);
        assert!(BITMAP_SLOT_OFFSETS[0] + BITMAP_SLOT_BYTES <= BITMAP_SLOT_OFFSETS[1]);
        assert!(BITMAP_SLOT_OFFSETS[1] + BITMAP_SLOT_BYTES <= SUPERBLOCK_B_OFFSET);
        use outdated::{SLOT_BYTES, SLOT_OFFSETS};
        assert!(SUPERBLOCK_A_OFFSET + superblock::SUPERBLOCK_SIZE as u64 <= SLOT_OFFSETS[0]);
        assert!(SLOT_OFFSETS[0] + SLOT_BYTES <= BITMAP_SLOT_OFFSETS[0]);
        assert!(BITMAP_SLOT_OFFSETS[1] + BITMAP_SLOT_BYTES <= SLOT_OFFSETS[1]);
        assert!(SLOT_OFFSETS[1] + SLOT_BYTES <= SUPERBLOCK_B_OFFSET);
        let lost = lost::SLOT_OFFSETS;
        assert!(SUPERBLOCK_A_OFFSET + superblock::SUPERBLOCK_SIZE as u64 <= lost[0]);
        assert!(lost[0] + lost::SLOT_BYTES <= SLOT_OFFSETS[0]);
        assert!(SLOT_OFFSETS[1] + SLOT_BYTES <= lost[1]);
        let filling = filling::SLOT_OFFSETS;
        assert!(SLOT_OFFSETS[0] + SLOT_BYTES <= filling[0]);
        assert!(filling[0] + filling::SLOT_BYTES <= BITMAP_SLOT_OFFSETS[0]);
        assert!(lost[1] + lost::SLOT_BYTES <= filling[1]);
        assert!(filling[1] + filling::SLOT_BYTES <= SUPERBLOCK_B_OFFSET);
        assert_eq!(
            SUPERBLOCK_B_OFFSET + superblock::SUPERBLOCK_SIZE as u64,
            METADATA_PARTITION_BYTES
        );
        // Everything 4 KiB aligned for direct I/O.
        for off in [
            SUPERBLOCK_A_OFFSET,
            SUPERBLOCK_B_OFFSET,
            BITMAP_SLOT_OFFSETS[0],
            BITMAP_SLOT_OFFSETS[1],
            lost[0],
            lost[1],
            filling[0],
            filling[1],
        ] {
            assert_eq!(off % 4096, 0);
        }
    }

    #[test]
    fn uuid_display() {
        assert_eq!(
            METADATA_PARTITION_TYPE.to_string(),
            "2d2ba867-ffb4-4505-bdfd-d380b8dba6dc"
        );
        assert_eq!(
            PARITY_PARTITION_TYPE.to_string(),
            "99252c02-a7d9-42ef-bfe1-e51c48715132"
        );
        assert_eq!(
            LINUX_FILESYSTEM_PARTITION_TYPE.to_string(),
            "0fc63daf-8483-4772-8e79-3d69d8477de4"
        );
    }

    #[test]
    fn region_sizes() {
        assert!(check_region_size(DEFAULT_REGION_SIZE).is_ok());
        assert!(check_region_size(MIN_REGION_SIZE).is_ok());
        assert!(check_region_size(MAX_REGION_SIZE).is_ok());
        assert!(check_region_size(MIN_REGION_SIZE / 2).is_err());
        assert!(check_region_size(MAX_REGION_SIZE * 2).is_err());
        assert!(check_region_size(3 << 20).is_err());
    }
}
