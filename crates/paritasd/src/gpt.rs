//! GPT partition tables (UEFI specification, chapter 5).
//!
//! Only what Paritas needs: writing a fresh table with a protective MBR, and
//! reading any valid table, falling back to the backup header if the primary
//! is damaged. Tables are always written with 128 entries of 128 bytes.

use crate::device::BlockDevice;
use crate::{Error, Result};
use paritas_core::format::Uuid;

const SIGNATURE: &[u8; 8] = b"EFI PART";
const REVISION: u32 = 0x0001_0000;
const HEADER_SIZE: u32 = 92;
const ENTRY_COUNT: u32 = 128;
const ENTRY_SIZE: u32 = 128;
const ENTRY_ARRAY_BYTES: u64 = ENTRY_COUNT as u64 * ENTRY_SIZE as u64;
/// Largest entry array accepted when reading.
const MAX_ENTRY_ARRAY_BYTES: u64 = 1 << 20;

/// One partition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Partition {
    /// Its 1-based number, as Linux names it (`sdb1`, `sdb2`, …).
    pub number: u32,
    /// Partition type GUID.
    pub type_guid: Uuid,
    /// Unique partition GUID.
    pub unique_guid: Uuid,
    /// First logical block.
    pub first_lba: u64,
    /// Last logical block, inclusive.
    pub last_lba: u64,
    /// Partition name.
    pub name: String,
}

impl Partition {
    /// Byte offset of the partition on the disk.
    pub fn offset(&self, block_size: u32) -> u64 {
        // What a disk says may be anything: past every disk, then.
        self.first_lba.saturating_mul(block_size as u64)
    }

    /// Size in bytes.
    pub fn len(&self, block_size: u32) -> u64 {
        // None at all if it ends before it begins.
        self.last_lba
            .saturating_add(1)
            .saturating_sub(self.first_lba)
            .saturating_mul(block_size as u64)
    }
}

/// A partition table read from a disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gpt {
    /// Disk GUID.
    pub disk_guid: Uuid,
    /// Logical block size the table was read with.
    pub block_size: u32,
    /// First block partitions may use.
    pub first_usable_lba: u64,
    /// Last block partitions may use.
    pub last_usable_lba: u64,
    /// Used entries, in table order.
    pub partitions: Vec<Partition>,
    /// Whether the primary header and entries were valid. If not, the table
    /// was read from the backup and should be rewritten.
    pub primary_valid: bool,
}

/// Where a table's structures go on a disk of a given size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// Logical block size.
    pub block_size: u32,
    /// Last block on the disk.
    pub last_lba: u64,
    /// First block partitions may use.
    pub first_usable_lba: u64,
    /// Last block partitions may use.
    pub last_usable_lba: u64,
}

impl Geometry {
    /// The geometry of a disk of `size` bytes with `block_size`-byte blocks.
    pub fn new(size: u64, block_size: u32) -> Option<Geometry> {
        let bs = block_size as u64;
        let entry_blocks = ENTRY_ARRAY_BYTES.div_ceil(bs);
        let blocks = size / bs;
        // MBR, two headers, two entry arrays, and at least one usable block.
        if blocks < 3 + 2 * entry_blocks + 1 {
            return None;
        }
        let last_lba = blocks - 1;
        Some(Geometry {
            block_size,
            last_lba,
            first_usable_lba: 2 + entry_blocks,
            last_usable_lba: last_lba - entry_blocks - 1,
        })
    }

    fn entry_blocks(&self) -> u64 {
        ENTRY_ARRAY_BYTES.div_ceil(self.block_size as u64)
    }
}

/// Converts a UUID from its string byte order to GPT's on-disk order, in
/// which the first three fields are little-endian. The conversion is its own inverse.
fn swap_guid(u: Uuid) -> [u8; 16] {
    let mut b = u.0;
    b[0..4].reverse();
    b[4..6].reverse();
    b[6..8].reverse();
    b
}

fn read_guid(b: &[u8]) -> Uuid {
    Uuid(swap_guid(Uuid(b.try_into().unwrap())))
}

/// CRC-32 (IEEE 802.3, reflected), as GPT uses.
fn crc32(data: &[u8]) -> u32 {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *e = c;
        }
        t
    });
    !data.iter().fold(!0u32, |c, &b| {
        table[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8)
    })
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn le64(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

fn encode_entries(partitions: &[Partition]) -> Vec<u8> {
    let mut buf = vec![0u8; ENTRY_ARRAY_BYTES as usize];
    for p in partitions {
        let at = (p.number as usize - 1) * ENTRY_SIZE as usize;
        let e = &mut buf[at..at + ENTRY_SIZE as usize];
        e[0..16].copy_from_slice(&swap_guid(p.type_guid));
        e[16..32].copy_from_slice(&swap_guid(p.unique_guid));
        e[32..40].copy_from_slice(&p.first_lba.to_le_bytes());
        e[40..48].copy_from_slice(&p.last_lba.to_le_bytes());
        for (i, unit) in p.name.encode_utf16().take(36).enumerate() {
            e[56 + 2 * i..58 + 2 * i].copy_from_slice(&unit.to_le_bytes());
        }
    }
    buf
}

fn encode_header(g: &Geometry, disk_guid: Uuid, primary: bool, entries_crc: u32) -> Vec<u8> {
    let mut h = vec![0u8; g.block_size as usize];
    let (my_lba, alternate_lba, entries_lba) = if primary {
        (1, g.last_lba, 2)
    } else {
        (g.last_lba, 1, g.last_lba - g.entry_blocks())
    };
    h[0..8].copy_from_slice(SIGNATURE);
    h[8..12].copy_from_slice(&REVISION.to_le_bytes());
    h[12..16].copy_from_slice(&HEADER_SIZE.to_le_bytes());
    h[24..32].copy_from_slice(&my_lba.to_le_bytes());
    h[32..40].copy_from_slice(&alternate_lba.to_le_bytes());
    h[40..48].copy_from_slice(&g.first_usable_lba.to_le_bytes());
    h[48..56].copy_from_slice(&g.last_usable_lba.to_le_bytes());
    h[56..72].copy_from_slice(&swap_guid(disk_guid));
    h[72..80].copy_from_slice(&entries_lba.to_le_bytes());
    h[80..84].copy_from_slice(&ENTRY_COUNT.to_le_bytes());
    h[84..88].copy_from_slice(&ENTRY_SIZE.to_le_bytes());
    h[88..92].copy_from_slice(&entries_crc.to_le_bytes());
    let crc = crc32(&h[..HEADER_SIZE as usize]);
    h[16..20].copy_from_slice(&crc.to_le_bytes());
    h
}

fn protective_mbr(g: &Geometry) -> Vec<u8> {
    let mut m = vec![0u8; g.block_size as usize];
    let e = &mut m[446..462];
    e[1..4].copy_from_slice(&[0x00, 0x02, 0x00]); // CHS start
    e[4] = 0xEE;
    e[5..8].copy_from_slice(&[0xFF, 0xFF, 0xFF]); // CHS end
    e[8..12].copy_from_slice(&1u32.to_le_bytes());
    e[12..16].copy_from_slice(&(g.last_lba.min(u32::MAX as u64) as u32).to_le_bytes());
    m[510] = 0x55;
    m[511] = 0xAA;
    m
}

/// Writes a new partition table: protective MBR, primary and backup headers
/// and entry arrays. Partitions must fit the usable area, not overlap, and be
/// numbered 1 to 128. The backup is durable before the primary is touched;
/// the primary is not until the caller flushes.
pub fn write(dev: &BlockDevice, disk_guid: Uuid, partitions: &[Partition]) -> Result<()> {
    let g = Geometry::new(dev.size(), dev.logical_block_size())
        .ok_or_else(|| Error::Invalid(format!("{}: too small for a GPT", dev.path().display())))?;
    check_partitions(&g, partitions).map_err(|why| Error::layout(dev.path(), why))?;

    let bs = g.block_size as u64;
    let entries = encode_entries(partitions);
    let entries_crc = crc32(&entries);
    let padded = |mut v: Vec<u8>| {
        v.resize((v.len() as u64).next_multiple_of(bs) as usize, 0);
        v
    };
    let entries = padded(entries);

    // Backup first, then primary, so a write torn by power loss leaves one
    // valid table: with a flush between them, or the disk could write some of
    // both first.
    dev.write_at(&entries, (g.last_lba - g.entry_blocks()) * bs)?;
    dev.write_at(
        &encode_header(&g, disk_guid, false, entries_crc),
        g.last_lba * bs,
    )?;
    dev.flush()?;
    dev.write_at(&entries, 2 * bs)?;
    dev.write_at(&encode_header(&g, disk_guid, true, entries_crc), bs)?;
    dev.write_at(&protective_mbr(&g), 0)
}

fn check_partitions(g: &Geometry, partitions: &[Partition]) -> std::result::Result<(), String> {
    let mut sorted: Vec<&Partition> = partitions.iter().collect();
    sorted.sort_by_key(|p| p.first_lba);
    let mut numbers = std::collections::BTreeSet::new();
    for (i, p) in sorted.iter().enumerate() {
        if !(1..=ENTRY_COUNT).contains(&p.number) || !numbers.insert(p.number) {
            return Err(format!("bad or repeated partition number {}", p.number));
        }
        if p.first_lba < g.first_usable_lba
            || p.last_lba > g.last_usable_lba
            || p.first_lba > p.last_lba
        {
            return Err(format!("partition {} is outside the usable area", p.number));
        }
        if i > 0 && sorted[i - 1].last_lba >= p.first_lba {
            return Err(format!("partition {} overlaps another", p.number));
        }
        if p.type_guid.is_nil() {
            return Err(format!("partition {} has a nil type", p.number));
        }
    }
    Ok(())
}

/// Reads the partition table. Returns `None` if the disk has no valid GPT.
pub fn read(dev: &BlockDevice) -> Result<Option<Gpt>> {
    let bs = dev.logical_block_size();
    let Some(g) = Geometry::new(dev.size(), bs) else {
        return Ok(None);
    };
    if let Some(gpt) = read_one(dev, &g, 1)? {
        return Ok(Some(gpt));
    }
    Ok(read_one(dev, &g, g.last_lba)?.map(|gpt| Gpt {
        primary_valid: false,
        ..gpt
    }))
}

/// Reads and checks the header at `lba` and its entries. `None` if invalid.
fn read_one(dev: &BlockDevice, g: &Geometry, lba: u64) -> Result<Option<Gpt>> {
    let bs = g.block_size as u64;
    let mut h = vec![0u8; bs as usize];
    dev.read_at(&mut h, lba * bs)?;
    let header_size = le32(&h, 12);
    if &h[0..8] != SIGNATURE || !(HEADER_SIZE..=g.block_size).contains(&header_size) {
        return Ok(None);
    }
    let stored = le32(&h, 16);
    h[16..20].fill(0);
    if crc32(&h[..header_size as usize]) != stored || le64(&h, 24) != lba {
        return Ok(None);
    }
    let first_usable_lba = le64(&h, 40);
    let last_usable_lba = le64(&h, 48);
    let entries_lba = le64(&h, 72);
    let count = le32(&h, 80) as u64;
    let size = le32(&h, 84) as u64;
    let array_bytes = count * size;
    if size < 128
        || !size.is_power_of_two()
        || array_bytes > MAX_ENTRY_ARRAY_BYTES
        || last_usable_lba > g.last_lba
        || first_usable_lba > last_usable_lba
        || entries_lba > g.last_lba
        || array_bytes.div_ceil(bs) > g.last_lba + 1 - entries_lba
    {
        return Ok(None);
    }
    let mut entries = vec![0u8; (array_bytes.div_ceil(bs) * bs) as usize];
    dev.read_at(&mut entries, entries_lba * bs)?;
    let entries = &entries[..array_bytes as usize];
    if crc32(entries) != le32(&h, 88) {
        return Ok(None);
    }

    let partitions = entries
        .chunks_exact(size as usize)
        .enumerate()
        .filter(|(_, e)| e[0..16].iter().any(|&b| b != 0))
        .map(|(i, e)| {
            let units: Vec<u16> = e[56..128]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            Partition {
                number: i as u32 + 1,
                type_guid: read_guid(&e[0..16]),
                unique_guid: read_guid(&e[16..32]),
                first_lba: le64(e, 32),
                last_lba: le64(e, 40),
                name: String::from_utf16_lossy(&units),
            }
        })
        .collect();
    Ok(Some(Gpt {
        disk_guid: read_guid(&h[56..72]),
        block_size: g.block_size,
        first_usable_lba,
        last_usable_lba,
        partitions,
        primary_valid: true,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;

    fn guid(n: u8) -> Uuid {
        Uuid([n, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, n])
    }

    #[test]
    fn crc32_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn guid_byte_order() {
        // The Linux filesystem type GUID as it appears on disk.
        let on_disk = [
            0xAF, 0x3D, 0xC6, 0x0F, 0x83, 0x84, 0x72, 0x47, 0x8E, 0x79, 0x3D, 0x69, 0xD8, 0x47,
            0x7D, 0xE4,
        ];
        assert_eq!(
            read_guid(&on_disk),
            paritas_core::format::LINUX_FILESYSTEM_PARTITION_TYPE
        );
    }

    fn sample(g: &Geometry) -> Vec<Partition> {
        vec![
            Partition {
                number: 1,
                type_guid: guid(1),
                unique_guid: guid(2),
                first_lba: g.first_usable_lba,
                last_lba: g.first_usable_lba + 9,
                name: "first".into(),
            },
            Partition {
                number: 2,
                type_guid: guid(3),
                unique_guid: guid(4),
                first_lba: g.first_usable_lba + 10,
                last_lba: g.last_usable_lba,
                name: "second, with a longer name".into(),
            },
        ]
    }

    #[test]
    fn round_trip_and_backup() {
        for bs in [512, 4096] {
            let disk = TempDisk::new(8 << 20);
            let dev = disk.open(true).with_file_block_size(bs);
            let g = Geometry::new(dev.size(), bs).unwrap();
            write(&dev, guid(9), &sample(&g)).unwrap();
            let gpt = read(&dev).unwrap().unwrap();
            assert!(gpt.primary_valid);
            assert_eq!(gpt.disk_guid, guid(9));
            assert_eq!(gpt.partitions, sample(&g));
            assert_eq!(gpt.first_usable_lba, g.first_usable_lba);

            // Damage the primary header: the backup is used.
            dev.write_at(&vec![0xFF; bs as usize], bs as u64).unwrap();
            let gpt = read(&dev).unwrap().unwrap();
            assert!(!gpt.primary_valid);
            assert_eq!(gpt.partitions, sample(&g));

            // Damage the backup entries too: no table.
            let backup_entries = (g.last_lba - g.entry_blocks()) * bs as u64;
            dev.write_at(&vec![0xFF; bs as usize], backup_entries)
                .unwrap();
            assert_eq!(read(&dev).unwrap(), None);
        }
    }

    #[test]
    fn rejects_bad_partitions() {
        let disk = TempDisk::new(8 << 20);
        let dev = disk.open(true);
        let g = Geometry::new(dev.size(), 512).unwrap();
        let mut p = sample(&g);
        p[1].first_lba = p[0].last_lba;
        assert!(write(&dev, guid(9), &p).is_err());
        let mut p = sample(&g);
        p[1].last_lba = g.last_usable_lba + 1;
        assert!(write(&dev, guid(9), &p).is_err());
        let mut p = sample(&g);
        p[1].number = 1;
        assert!(write(&dev, guid(9), &p).is_err());
        assert_eq!(read(&dev).unwrap(), None);
    }

    /// Tables whose checksums are right, with made-up places and sizes, as
    /// someone could write on a disk to be plugged in.
    #[test]
    fn hostile_tables() {
        let disk = TempDisk::new(8 << 20);
        let dev = disk.open(true);
        let g = Geometry::new(dev.size(), 512).unwrap();
        // As a member of an array has them, so that the rest is read too.
        let mut parts = sample(&g);
        parts[0].type_guid = paritas_core::format::METADATA_PARTITION_TYPE;
        write(&dev, guid(9), &parts).unwrap();
        let mut whole = vec![0u8; 34 * 512];
        dev.read_at(&mut whole, 0).unwrap();
        dev.write_at(&[0; 512], g.last_lba * 512).unwrap();
        for seed in 0..crate::hostile::rounds() {
            let mut dice = crate::hostile::Dice::new(seed + 1);
            let mut t = whole.clone();
            for _ in 0..=dice.below(3) {
                let n = dice.number().to_le_bytes();
                match dice.below(3) {
                    // The header: usable blocks, the entries' place, how many
                    // and how large.
                    0 => {
                        let at = 512 + [40, 48, 72][dice.below(3)];
                        t[at..at + 8].copy_from_slice(&n);
                    }
                    1 => {
                        let at = 512 + [12, 80, 84][dice.below(3)];
                        t[at..at + 4].copy_from_slice(&n[..4]);
                    }
                    // A partition's blocks.
                    _ => {
                        let at = 1024 + dice.below(2) * 128 + [32, 40][dice.below(2)];
                        t[at..at + 8].copy_from_slice(&n);
                    }
                }
            }
            let entries = crc32(&t[1024..1024 + 128 * 128]);
            t[512 + 88..512 + 92].copy_from_slice(&entries.to_le_bytes());
            let size = (le32(&t, 512 + 12) as usize).clamp(92, 512);
            t[512 + 16..512 + 20].fill(0);
            let header = crc32(&t[512..512 + size]);
            t[512 + 16..512 + 20].copy_from_slice(&header.to_le_bytes());
            dev.write_at(&t, 0).unwrap();
            let _ = read(&dev);
            // And what is made of it: whether it is a member of an array.
            let _ = crate::scan::probe(dev.path());
        }
    }

    #[test]
    fn blank_disk_has_no_table() {
        let disk = TempDisk::new(8 << 20);
        assert_eq!(read(&disk.open(false)).unwrap(), None);
    }
}
