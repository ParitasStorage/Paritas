//! The lost-bytes record: bytes of data disks that could not be rebuilt.
//!
//! When a rebuild meets an unreadable block that the remaining members
//! cannot reconstruct (more of them are unavailable there than parity
//! covers), the bytes there are lost: the unreadable disk's, and those of
//! every data disk that was being rebuilt or emulated from parity there.
//! Rather than stop the rebuild, they are recorded here, the stripe is made
//! consistent (the unreadable block is overwritten), and the rebuild goes
//! on. Until a write covers them, reads of lost bytes fail with an I/O
//! error, so that nobody takes them for data; and they are never
//! "corrected" from parity, which no longer describes them.
//!
//! It is kept on every present member, in two slots written alternately,
//! each with a sequence number; the valid copy with the highest sequence
//! on any disk of the array wins.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PRTSLOST` |
//! | 8 | 4 | format version (1) |
//! | 12 | 4 | range count |
//! | 16 | 16 | array UUID |
//! | 32 | 8 | sequence |
//! | 40 | 24 | reserved, zero |
//! | 64 | 24 × ranges | ranges: data slot (u32), reserved (u32), start, end (bytes of its data region) |
//! | … | 4 | CRC32C of everything before it |

use super::crc32c::crc32c;
use super::{FormatError, Reader, Uuid, Writer, invalid};
use std::collections::BTreeMap;
use std::ops::Range;

/// Magic bytes at the start of a record slot.
pub const MAGIC: [u8; 8] = *b"PRTSLOST";

/// The record format version this code reads and writes.
pub const VERSION: u32 = 1;

/// Offsets of the two record slots in the metadata partition: after
/// superblock copy A, and after out-of-date record slot 1.
pub const SLOT_OFFSETS: [u64; 2] = [16 << 10, (15 << 20) + (960 << 10)];

/// Size of each record slot.
pub const SLOT_BYTES: u64 = 16 << 10;

const HEADER_LEN: usize = 64;
const RANGE_LEN: usize = 24;

/// Most ranges recorded. Past this many, a disk has lost too much to go
/// on: the rebuild stops there instead.
pub const MAX_RANGES: usize = (SLOT_BYTES as usize - HEADER_LEN - 4) / RANGE_LEN;

/// The record: lost byte ranges of each data slot, merged and sorted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lost {
    sequence: u64,
    ranges: BTreeMap<usize, Vec<Range<u64>>>,
}

impl Lost {
    /// An empty record.
    pub fn new() -> Lost {
        Lost::default()
    }

    /// The sequence number of the last encoded (or decoded) copy.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Whether nothing is lost.
    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Ranges recorded, all slots together.
    pub fn len(&self) -> usize {
        self.ranges.values().map(Vec::len).sum()
    }

    /// Each slot's lost ranges.
    pub fn slots(&self) -> &BTreeMap<usize, Vec<Range<u64>>> {
        &self.ranges
    }

    /// `slot`'s lost ranges.
    pub fn of(&self, slot: usize) -> &[Range<u64>] {
        self.ranges.get(&slot).map_or(&[], Vec::as_slice)
    }

    /// Whether any byte of `range` of `slot` is lost.
    pub fn overlaps(&self, slot: usize, range: &Range<u64>) -> bool {
        self.of(slot)
            .iter()
            .any(|r| r.start < range.end && range.start < r.end)
    }

    /// Records `range` of `slot` lost. Returns whether that changed
    /// anything; fails, changing nothing, if the record would be full.
    pub fn add(&mut self, slot: usize, range: Range<u64>) -> Result<bool, FormatError> {
        if range.is_empty()
            || self
                .of(slot)
                .iter()
                .any(|r| r.start <= range.start && range.end <= r.end)
        {
            return Ok(false);
        }
        let mut list = self.of(slot).to_vec();
        list.push(range);
        let merged = merge(list);
        if self.len() - self.of(slot).len() + merged.len() > MAX_RANGES {
            return Err(invalid(format!("more than {MAX_RANGES} lost ranges")));
        }
        self.ranges.insert(slot, merged);
        Ok(true)
    }

    /// Records `range` of `slot` as good again (written). Returns whether
    /// that changed anything.
    pub fn remove(&mut self, slot: usize, range: &Range<u64>) -> bool {
        let Some(list) = self.ranges.get_mut(&slot) else {
            return false;
        };
        if !list
            .iter()
            .any(|r| r.start < range.end && range.start < r.end)
        {
            return false;
        }
        let kept: Vec<Range<u64>> = list
            .iter()
            .flat_map(|r| {
                [
                    r.start..r.end.min(range.start),
                    r.start.max(range.end)..r.end,
                ]
            })
            .filter(|r| !r.is_empty())
            .collect();
        if kept.is_empty() {
            self.ranges.remove(&slot);
        } else {
            *list = kept;
        }
        true
    }

    /// Forgets everything lost on `slot` (its disk was replaced, or
    /// trusted as it is).
    pub fn forget(&mut self, slot: usize) -> bool {
        self.ranges.remove(&slot).is_some()
    }

    /// Bumps the sequence number and encodes the record for `array_uuid`.
    /// Returns the slot (0 or 1) to write it to and the bytes to write.
    pub fn encode_next(&mut self, array_uuid: Uuid) -> (usize, Vec<u8>) {
        self.sequence += 1;
        let count = self.len();
        let len = HEADER_LEN + count * RANGE_LEN + 4;
        let mut buf = vec![0u8; len];
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(VERSION);
        w.u32(count as u32);
        w.bytes(&array_uuid.0);
        w.u64(self.sequence);
        w.seek(HEADER_LEN);
        for (&slot, list) in &self.ranges {
            for r in list {
                w.u32(slot as u32);
                w.u32(0);
                w.u64(r.start);
                w.u64(r.end);
            }
        }
        let crc = crc32c(&buf[..len - 4]);
        buf[len - 4..].copy_from_slice(&crc.to_le_bytes());
        ((self.sequence % 2) as usize, buf)
    }

    /// Decodes a record slot. `buf` may be the whole slot. Fails if the
    /// record is not valid or belongs to another array.
    pub fn decode(buf: &[u8], array_uuid: Uuid) -> Result<Lost, FormatError> {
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
        if count > MAX_RANGES {
            return Err(invalid(format!("lost-bytes record with {count} ranges")));
        }
        let uuid = Uuid(r.array());
        let sequence = r.u64();
        let len = HEADER_LEN + count * RANGE_LEN + 4;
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
                "lost-bytes record belongs to array {uuid}, expected {array_uuid}"
            )));
        }
        r.seek(HEADER_LEN);
        let mut ranges: BTreeMap<usize, Vec<Range<u64>>> = BTreeMap::new();
        for _ in 0..count {
            let slot = r.u32() as usize;
            let _ = r.u32();
            let (start, end) = (r.u64(), r.u64());
            if start >= end {
                return Err(invalid("an empty lost range"));
            }
            ranges.entry(slot).or_default().push(start..end);
        }
        for list in ranges.values_mut() {
            *list = merge(std::mem::take(list));
        }
        Ok(Lost { sequence, ranges })
    }
}

/// Chooses the newest valid copy among `copies` (slots read from any
/// member); an empty record if none is valid (the array never lost bytes,
/// or was made before the record existed).
pub fn choose(copies: &[Vec<u8>], array_uuid: Uuid) -> Lost {
    copies
        .iter()
        .filter_map(|c| Lost::decode(c, array_uuid).ok())
        .max_by_key(|l| l.sequence)
        .unwrap_or_default()
}

/// Sorts ranges and merges those that overlap or touch.
fn merge(mut list: Vec<Range<u64>>) -> Vec<Range<u64>> {
    list.sort_by_key(|r| r.start);
    let mut out: Vec<Range<u64>> = Vec::with_capacity(list.len());
    for r in list {
        match out.last_mut() {
            Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
            _ => out.push(r),
        }
    }
    out
}

#[cfg(test)]
// Lists of ranges often have one element.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const A: Uuid = Uuid([7; 16]);

    #[test]
    fn add_remove_merge() {
        let mut l = Lost::new();
        assert!(l.add(1, 100..200).unwrap());
        assert!(!l.add(1, 120..150).unwrap(), "already lost");
        assert!(l.add(1, 200..300).unwrap());
        assert_eq!(l.of(1), [100..300], "touching ranges merge");
        assert!(l.add(2, 0..10).unwrap());
        assert!(l.overlaps(1, &(299..400)));
        assert!(!l.overlaps(1, &(300..400)));
        assert!(!l.overlaps(3, &(0..1000)));
        assert!(l.remove(1, &(150..160)));
        assert_eq!(l.of(1), [100..150, 160..300]);
        assert!(!l.remove(1, &(150..160)), "nothing lost there");
        assert!(l.remove(2, &(0..10)));
        assert!(l.of(2).is_empty());
        assert_eq!(l.slots().len(), 1);
        assert!(l.forget(1));
        assert!(l.is_empty());
    }

    #[test]
    fn full() {
        let mut l = Lost::new();
        for i in 0..MAX_RANGES as u64 {
            l.add(0, i * 10..i * 10 + 1).unwrap();
        }
        assert!(l.add(0, 1_000_000..1_000_001).is_err());
        assert_eq!(l.len(), MAX_RANGES, "unchanged");
        assert!(l.add(0, 0..1).is_ok(), "already lost: fits");
    }

    #[test]
    fn round_trip_and_choose() {
        let mut l = Lost::new();
        l.add(0, 4096..8192).unwrap();
        l.add(3, 0..512).unwrap();
        let (slot, bytes) = l.encode_next(A);
        assert_eq!(slot, 1);
        assert!(bytes.len() as u64 <= SLOT_BYTES);
        let back = Lost::decode(&bytes, A).unwrap();
        assert_eq!(back, l);
        assert!(
            Lost::decode(&bytes, Uuid([8; 16])).is_err(),
            "another array"
        );
        let mut bad = bytes.clone();
        bad[70] ^= 1;
        assert!(Lost::decode(&bad, A).is_err(), "checksum");
        l.remove(0, &(0..u64::MAX));
        let (_, newer) = l.encode_next(A);
        let zeros = vec![0u8; SLOT_BYTES as usize];
        assert_eq!(
            choose(&[bytes.clone(), newer.clone(), zeros.clone()], A).of(0),
            []
        );
        assert_eq!(
            choose(&[bytes.clone(), zeros.clone()], A).of(0),
            [4096..8192]
        );
        assert!(
            choose(&[zeros], A).is_empty(),
            "never written: nothing lost"
        );
    }

    proptest! {
        /// Made-up contents behind a right checksum are refused or read, and
        /// never panic.
        #[test]
        fn garbage_never_panics(
            mut bytes in proptest::collection::vec(any::<u8>(), 4096),
            count in 0u32..200,
        ) {
            bytes[..8].copy_from_slice(&MAGIC);
            bytes[8..12].copy_from_slice(&VERSION.to_le_bytes());
            bytes[12..16].copy_from_slice(&count.to_le_bytes());
            bytes[16..32].copy_from_slice(&A.0);
            let len = HEADER_LEN + count as usize * RANGE_LEN + 4;
            if len <= bytes.len() {
                let crc = crc32c(&bytes[..len - 4]);
                bytes[len - 4..len].copy_from_slice(&crc.to_le_bytes());
            }
            let _ = Lost::decode(&bytes, A);
        }
    }
}
