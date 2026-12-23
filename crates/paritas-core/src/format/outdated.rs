//! The out-of-date record (design doc §2.3).
//!
//! For each member that dropped out of the array, the units (runs of
//! regions) where its contents may no longer match the rest of the array:
//! where it was written, or would have been, while it was missing, and
//! where a write was under way when it dropped out. When its disk comes
//! back, only those units have to be rebuilt; everywhere else it is up to
//! date. A member without an entry is out of date everywhere.
//!
//! The record is kept on every present parity disk, like the dirty bitmap,
//! in two slots written alternately, each with a sequence number: slot
//! `sequence % 2` gets the next write, and [`choose_slot`] picks the valid
//! slot with the higher sequence.
//!
//! It also stores the superblock generation it was written with. The array
//! rewrites it after every superblock change, so a record whose generation
//! is older than the array's superblock missed a change (it was written by
//! software that did not keep it, or the parity disks holding it were
//! gone) and must not be trusted.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PRTSOODR` |
//! | 8 | 4 | format version (1) |
//! | 12 | 4 | entry count |
//! | 16 | 16 | array UUID |
//! | 32 | 8 | sequence |
//! | 40 | 8 | superblock generation |
//! | 48 | 8 | unit size in bytes (a power of two, at least the region size) |
//! | 56 | 8 | unit count |
//! | 64 | (16 + 8 × ⌈units / 64⌉) × entries | entries: member UUID, then bits as little-endian u64 words; bit *i* of word *w* is unit 64*w* + *i* |
//! | … | 4 | CRC32C of everything before it |

use super::crc32c::crc32c;
use super::{FormatError, Reader, Uuid, Writer, check_region_size, invalid};
use std::collections::BTreeMap;

/// Magic bytes at the start of a record slot.
pub const MAGIC: [u8; 8] = *b"PRTSOODR";

/// The record format version this code reads and writes.
pub const VERSION: u32 = 1;

/// Offsets of the two record slots in the metadata partition: in the unused
/// space after superblock copy A, and before copy B.
pub const SLOT_OFFSETS: [u64; 2] = [32 << 10, 15 << 20];

/// Size of each record slot.
pub const SLOT_BYTES: u64 = 960 << 10;

/// Most members tracked at once. A member that drops out while this many
/// are tracked gets no entry, and must be rebuilt in full if it returns.
pub const MAX_ENTRIES: usize = 16;

const HEADER_LEN: usize = 64;

/// The in-memory record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutOfDate {
    array_uuid: Uuid,
    sequence: u64,
    generation: u64,
    unit: u64,
    units: u64,
    entries: BTreeMap<Uuid, Vec<u64>>,
}

impl OutOfDate {
    /// An empty record covering `covered_bytes`, with units of the smallest
    /// power-of-two multiple of `region_size` at which [`MAX_ENTRIES`]
    /// entries fit in a slot.
    pub fn new(
        array_uuid: Uuid,
        region_size: u64,
        covered_bytes: u64,
    ) -> Result<Self, FormatError> {
        check_region_size(region_size)?;
        let mut unit = region_size;
        while encoded_len(MAX_ENTRIES, covered_bytes.div_ceil(unit)) > SLOT_BYTES as usize {
            unit *= 2;
        }
        check_region_size(unit)?;
        Ok(OutOfDate {
            array_uuid,
            sequence: 0,
            generation: 0,
            unit,
            units: covered_bytes.div_ceil(unit),
            entries: BTreeMap::new(),
        })
    }

    /// Bytes per unit.
    pub fn unit(&self) -> u64 {
        self.unit
    }

    /// Number of units covered.
    pub fn units(&self) -> u64 {
        self.units
    }

    /// The sequence number of the last encoded (or decoded) copy.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// The superblock generation the record was last written with.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Sets the superblock generation stored with the next write.
    pub fn set_generation(&mut self, generation: u64) {
        self.generation = generation;
    }

    /// Whether the record has an entry for `member`.
    pub fn tracks(&self, member: Uuid) -> bool {
        self.entries.contains_key(&member)
    }

    /// The members with entries.
    pub fn members(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.entries.keys().copied()
    }

    /// Whether there are no entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Starts an entry for `member`, up to date everywhere. Returns false
    /// (and adds nothing) if [`MAX_ENTRIES`] members are already tracked.
    /// An existing entry is kept as it is.
    pub fn track(&mut self, member: Uuid) -> bool {
        if self.entries.contains_key(&member) {
            return true;
        }
        if self.entries.len() == MAX_ENTRIES {
            return false;
        }
        self.entries
            .insert(member, vec![0; self.units.div_ceil(64) as usize]);
        true
    }

    /// Drops `member`'s entry.
    pub fn forget(&mut self, member: Uuid) {
        self.entries.remove(&member);
    }

    /// Marks every unit overlapping `[offset, offset + len)` out of date for
    /// `member`, if it has an entry. Returns whether that changed anything,
    /// meaning the record must be persisted before the write proceeds.
    pub fn mark(&mut self, member: Uuid, offset: u64, len: u64) -> bool {
        let unit = self.unit;
        let units = self.units;
        let Some(words) = self.entries.get_mut(&member) else {
            return false;
        };
        if len == 0 {
            return false;
        }
        let first = offset / unit;
        let last = ((offset + len - 1) / unit).min(units - 1);
        let mut changed = false;
        for u in first..=last {
            let (w, bit) = split(u);
            changed |= words[w] & bit == 0;
            words[w] |= bit;
        }
        changed
    }

    /// Marks unit `unit` up to date for `member`.
    pub fn clear(&mut self, member: Uuid, unit: u64) {
        if let Some(words) = self.entries.get_mut(&member) {
            let (w, bit) = split(unit);
            words[w] &= !bit;
        }
    }

    /// Whether `member` has an entry and unit `unit` is out of date in it.
    pub fn is_out_of_date(&self, member: Uuid, unit: u64) -> bool {
        self.entries.get(&member).is_some_and(|words| {
            let (w, bit) = split(unit);
            words.get(w).is_some_and(|&word| word & bit != 0)
        })
    }

    /// `member`'s out-of-date units, in ascending order (none without an entry).
    pub fn out_of_date(&self, member: Uuid) -> Vec<u64> {
        let Some(words) = self.entries.get(&member) else {
            return Vec::new();
        };
        words
            .iter()
            .enumerate()
            .flat_map(|(w, &word)| {
                (0..64)
                    .filter(move |i| word & (1 << i) != 0)
                    .map(move |i| w as u64 * 64 + i)
            })
            .collect()
    }

    /// Bumps the sequence number and encodes the record.
    ///
    /// Returns the slot (0 or 1) to write it to and the bytes to write.
    pub fn encode_next(&mut self) -> (usize, Vec<u8>) {
        self.sequence += 1;
        let len = encoded_len(self.entries.len(), self.units);
        let mut buf = vec![0u8; len];
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(VERSION);
        w.u32(self.entries.len() as u32);
        w.bytes(&self.array_uuid.0);
        w.u64(self.sequence);
        w.u64(self.generation);
        w.u64(self.unit);
        w.u64(self.units);
        w.seek(HEADER_LEN);
        for (uuid, words) in &self.entries {
            w.bytes(&uuid.0);
            for &word in words {
                w.u64(word);
            }
        }
        let crc = crc32c(&buf[..len - 4]);
        buf[len - 4..].copy_from_slice(&crc.to_le_bytes());
        ((self.sequence % 2) as usize, buf)
    }

    /// Decodes a record slot. `buf` may be the whole slot; bytes after the
    /// record are ignored. Fails if the record belongs to another array.
    pub fn decode(buf: &[u8], array_uuid: Uuid) -> Result<OutOfDate, FormatError> {
        if buf.len() < HEADER_LEN + 4 {
            return Err(FormatError::WrongSize {
                expected: HEADER_LEN + 4,
                found: buf.len(),
            });
        }
        let mut r = Reader::new(buf);
        if r.array::<8>() != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let version = r.u32();
        if version != VERSION {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let count = r.u32() as usize;
        let uuid = Uuid(r.array());
        let sequence = r.u64();
        let generation = r.u64();
        let unit = r.u64();
        let units = r.u64();
        check_region_size(unit)?;
        if count > MAX_ENTRIES || units == 0 || units > (SLOT_BYTES * 8) {
            return Err(invalid(format!(
                "out-of-date record with {count} entries of {units} units"
            )));
        }
        let len = encoded_len(count, units);
        if buf.len() < len {
            return Err(FormatError::WrongSize {
                expected: len,
                found: buf.len(),
            });
        }
        let stored = u32::from_le_bytes(buf[len - 4..len].try_into().unwrap());
        let computed = crc32c(&buf[..len - 4]);
        if stored != computed {
            return Err(FormatError::Checksum { stored, computed });
        }
        if uuid != array_uuid {
            return Err(invalid(format!(
                "out-of-date record belongs to array {uuid}, expected {array_uuid}"
            )));
        }
        r.seek(HEADER_LEN);
        let words = units.div_ceil(64) as usize;
        let mut entries = BTreeMap::new();
        for _ in 0..count {
            let member = Uuid(r.array());
            let mut bits: Vec<u64> = (0..words).map(|_| r.u64()).collect();
            let used = units % 64;
            if used != 0 {
                let last = bits.last_mut().unwrap();
                if *last >> used != 0 {
                    return Err(invalid("bits set past the last unit"));
                }
            }
            if entries.insert(member, std::mem::take(&mut bits)).is_some() {
                return Err(invalid(format!("member {member} listed twice")));
            }
        }
        Ok(OutOfDate {
            array_uuid: uuid,
            sequence,
            generation,
            unit,
            units,
            entries,
        })
    }
}

/// Chooses between the two record slots: the valid one with the higher
/// sequence. Fails if neither is valid, returning slot 0's error.
pub fn choose_slot(slot0: &[u8], slot1: &[u8], array_uuid: Uuid) -> Result<OutOfDate, FormatError> {
    match (
        OutOfDate::decode(slot0, array_uuid),
        OutOfDate::decode(slot1, array_uuid),
    ) {
        (Ok(a), Ok(b)) => Ok(if b.sequence > a.sequence { b } else { a }),
        (Ok(a), Err(_)) => Ok(a),
        (Err(_), Ok(b)) => Ok(b),
        (Err(e), Err(_)) => Err(e),
    }
}

fn encoded_len(entries: usize, units: u64) -> usize {
    HEADER_LEN + entries * (16 + units.div_ceil(64) as usize * 8) + 4
}

fn split(unit: u64) -> (usize, u64) {
    ((unit / 64) as usize, 1u64 << (unit % 64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const MIB: u64 = 1 << 20;
    const ARRAY: Uuid = Uuid([7; 16]);
    const A: Uuid = Uuid([1; 16]);
    const B: Uuid = Uuid([2; 16]);

    #[test]
    fn marks_and_round_trips() {
        let mut r = OutOfDate::new(ARRAY, MIB, 100 * MIB + 5).unwrap();
        assert_eq!((r.unit(), r.units()), (MIB, 101));
        assert!(!r.mark(A, 0, 10), "no entry: nothing recorded");
        assert!(r.track(A));
        assert!(r.track(B));
        assert!(r.mark(A, MIB - 1, 2));
        assert!(!r.mark(A, MIB, 1), "already marked");
        assert!(r.mark(B, 100 * MIB, 5));
        assert_eq!(r.out_of_date(A), vec![0, 1]);
        assert_eq!(r.out_of_date(B), vec![100]);
        r.clear(A, 0);
        assert!(!r.is_out_of_date(A, 0));
        assert!(r.is_out_of_date(A, 1));
        r.set_generation(42);

        let (slot, bytes) = r.encode_next();
        assert_eq!(slot, 1);
        let mut padded = bytes.clone();
        padded.resize(SLOT_BYTES as usize, 0);
        assert_eq!(OutOfDate::decode(&padded, ARRAY).unwrap(), r);
        assert!(OutOfDate::decode(&padded, A).is_err(), "other array");

        let (_, newer) = r.clone().encode_next();
        let chosen = choose_slot(&newer, &bytes, ARRAY).unwrap();
        assert_eq!(chosen.sequence(), 2);
        let mut torn = newer.clone();
        torn[70] ^= 1;
        assert_eq!(choose_slot(&torn, &bytes, ARRAY).unwrap().sequence(), 1);
        assert_eq!(chosen.generation(), 42);
    }

    #[test]
    fn limits() {
        let mut r = OutOfDate::new(ARRAY, MIB, 10 * MIB).unwrap();
        for i in 0..MAX_ENTRIES {
            assert!(r.track(Uuid([i as u8 + 10; 16])));
        }
        assert!(!r.track(A), "full");
        assert!(r.track(Uuid([10; 16])), "already tracked");
        r.forget(Uuid([10; 16]));
        assert!(r.track(A));
        // A large array at a small region size gets larger units, so that
        // every entry still fits.
        let big = OutOfDate::new(ARRAY, MIB, 20 << 40).unwrap();
        assert!(big.unit() > MIB);
        assert!(encoded_len(MAX_ENTRIES, big.units()) <= SLOT_BYTES as usize);
        let mut full = big.clone();
        for i in 0..MAX_ENTRIES {
            full.track(Uuid([i as u8; 16]));
        }
        assert!(full.encode_next().1.len() <= SLOT_BYTES as usize);
    }

    proptest! {
        /// Made-up contents behind a right checksum are refused or read, and
        /// never panic.
        #[test]
        fn garbage_never_panics(
            mut bytes in proptest::collection::vec(any::<u8>(), 4096),
            count in 0u32..40,
        ) {
            bytes[..8].copy_from_slice(&MAGIC);
            bytes[8..12].copy_from_slice(&VERSION.to_le_bytes());
            bytes[12..16].copy_from_slice(&count.to_le_bytes());
            bytes[16..32].copy_from_slice(&ARRAY.0);
            // Units of 64 KiB to 4 MiB, and few enough to fit.
            let unit = 1u64 << (16 + bytes[60] % 7);
            let units = u64::from(bytes[61]) + 1;
            bytes[48..56].copy_from_slice(&unit.to_le_bytes());
            bytes[56..64].copy_from_slice(&units.to_le_bytes());
            let len = encoded_len(count as usize, units);
            if len <= bytes.len() {
                let crc = crc32c(&bytes[..len - 4]);
                bytes[len - 4..len].copy_from_slice(&crc.to_le_bytes());
            }
            let _ = OutOfDate::decode(&bytes, ARRAY);
        }
    }
}
