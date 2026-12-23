//! The dirty-region bitmap (design doc §5).
//!
//! One bit per region of the parity data region. A region's bit is set, and
//! the bitmap persisted to every parity disk, before the first write to that
//! region; it is cleared lazily once the region is idle and flushed. After an
//! unclean stop, only dirty regions need their parity recomputed.
//!
//! The bitmap is stored in two slots that are written alternately, each with
//! a sequence number: slot `sequence % 2` gets the next write. A write torn
//! by power loss leaves the other slot intact, and [`choose_slot`] picks the
//! valid slot with the higher sequence.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PRTSBMAP` |
//! | 8 | 4 | format version (1) |
//! | 12 | 4 | reserved, zero |
//! | 16 | 16 | array UUID |
//! | 32 | 8 | sequence |
//! | 40 | 8 | region size in bytes |
//! | 48 | 8 | region count |
//! | 56 | 8 | reserved, zero |
//! | 64 | 8 × ⌈count / 64⌉ | bits, as little-endian u64 words; bit *i* of word *w* is region 64*w* + *i* |
//! | … | 4 | CRC32C of everything before it |

use super::crc32c::crc32c;
use super::{BITMAP_SLOT_BYTES, FormatError, Reader, Uuid, Writer, check_region_size, invalid};

/// Magic bytes at the start of a bitmap slot.
pub const MAGIC: [u8; 8] = *b"PRTSBMAP";

/// The bitmap format version this code reads and writes.
pub const VERSION: u32 = 1;

const HEADER_LEN: usize = 64;

/// Most regions a bitmap slot can hold.
pub const MAX_REGIONS: u64 = ((BITMAP_SLOT_BYTES as usize - HEADER_LEN - 4) / 8 * 64) as u64;

/// The in-memory dirty-region bitmap.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirtyBitmap {
    array_uuid: Uuid,
    sequence: u64,
    region_size: u64,
    region_count: u64,
    words: Vec<u64>,
}

impl DirtyBitmap {
    /// A clean bitmap covering `covered_bytes` (the largest parity data region).
    pub fn new(
        array_uuid: Uuid,
        region_size: u64,
        covered_bytes: u64,
    ) -> Result<Self, FormatError> {
        check_region_size(region_size)?;
        let region_count = covered_bytes.div_ceil(region_size);
        Self::check_count(region_count, region_size)?;
        Ok(DirtyBitmap {
            array_uuid,
            sequence: 0,
            region_size,
            region_count,
            words: vec![0; words_for(region_count)],
        })
    }

    fn check_count(region_count: u64, region_size: u64) -> Result<(), FormatError> {
        if region_count > MAX_REGIONS {
            return Err(invalid(format!(
                "{region_count} regions of {region_size} bytes exceed the bitmap limit of {MAX_REGIONS}; use a larger region size"
            )));
        }
        Ok(())
    }

    /// The array this bitmap belongs to.
    pub fn array_uuid(&self) -> Uuid {
        self.array_uuid
    }

    /// The sequence number of the last encoded (or decoded) copy.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Bytes per region.
    pub fn region_size(&self) -> u64 {
        self.region_size
    }

    /// Number of regions covered.
    pub fn region_count(&self) -> u64 {
        self.region_count
    }

    /// The region containing byte `offset`.
    pub fn region_of(&self, offset: u64) -> u64 {
        offset / self.region_size
    }

    /// Marks every region overlapping `[offset, offset + len)` dirty.
    ///
    /// Returns `true` if any region was newly marked, meaning the bitmap must
    /// be persisted before the write proceeds.
    ///
    /// # Panics
    /// If the range extends past the covered regions.
    pub fn mark(&mut self, offset: u64, len: u64) -> bool {
        if len == 0 {
            return false;
        }
        let end = offset.checked_add(len).expect("range overflows");
        let first = self.region_of(offset);
        let last = self.region_of(end - 1);
        assert!(last < self.region_count, "range past the end of the bitmap");
        let mut changed = false;
        for region in first..=last {
            let (w, bit) = split(region);
            changed |= self.words[w] & bit == 0;
            self.words[w] |= bit;
        }
        changed
    }

    /// Covers `covered_bytes`, if that is more than it does: the new regions
    /// are clean. For a parity disk changed for a larger one.
    pub fn grow(&mut self, covered_bytes: u64) -> Result<(), FormatError> {
        let count = covered_bytes.div_ceil(self.region_size);
        Self::check_count(count, self.region_size)?;
        if count > self.region_count {
            self.region_count = count;
            self.words.resize(words_for(count), 0);
        }
        Ok(())
    }

    /// Marks every region dirty, for an unclean start with no usable bitmap.
    pub fn mark_all(&mut self) {
        self.words.fill(!0);
        self.mask_tail();
    }

    /// Clears one region.
    ///
    /// # Panics
    /// If `region` is out of range.
    pub fn clear(&mut self, region: u64) {
        assert!(region < self.region_count, "region out of range");
        let (w, bit) = split(region);
        self.words[w] &= !bit;
    }

    /// Clears every region, at clean stop.
    pub fn clear_all(&mut self) {
        self.words.fill(0);
    }

    /// Whether `region` is dirty.
    ///
    /// # Panics
    /// If `region` is out of range.
    pub fn is_dirty(&self, region: u64) -> bool {
        assert!(region < self.region_count, "region out of range");
        let (w, bit) = split(region);
        self.words[w] & bit != 0
    }

    /// Number of dirty regions.
    pub fn dirty_count(&self) -> u64 {
        self.words.iter().map(|w| w.count_ones() as u64).sum()
    }

    /// The dirty regions, in ascending order.
    pub fn dirty_regions(&self) -> impl Iterator<Item = u64> + '_ {
        self.words.iter().enumerate().flat_map(|(w, &word)| {
            let mut bits = word;
            std::iter::from_fn(move || {
                if bits == 0 {
                    return None;
                }
                let i = bits.trailing_zeros() as u64;
                bits &= bits - 1;
                Some(w as u64 * 64 + i)
            })
        })
    }

    /// Bumps the sequence number and encodes the bitmap.
    ///
    /// Returns the slot (0 or 1) to write it to and the bytes to write. The
    /// slot alternates, so the previous copy survives a torn write.
    pub fn encode_next(&mut self) -> (usize, Vec<u8>) {
        self.sequence += 1;
        let len = HEADER_LEN + self.words.len() * 8 + 4;
        let mut buf = vec![0u8; len];
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(VERSION);
        w.skip(4);
        w.bytes(&self.array_uuid.0);
        w.u64(self.sequence);
        w.u64(self.region_size);
        w.u64(self.region_count);
        w.seek(HEADER_LEN);
        for &word in &self.words {
            w.u64(word);
        }
        let crc = crc32c(&buf[..len - 4]);
        buf[len - 4..].copy_from_slice(&crc.to_le_bytes());
        ((self.sequence % 2) as usize, buf)
    }

    /// Decodes a bitmap slot. `buf` may be the whole slot; bytes after the
    /// bitmap are ignored. Fails if the bitmap belongs to another array.
    pub fn decode(buf: &[u8], array_uuid: Uuid) -> Result<DirtyBitmap, FormatError> {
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
        r.skip(4);
        let uuid = Uuid(r.array());
        let sequence = r.u64();
        let region_size = r.u64();
        let region_count = r.u64();
        check_region_size(region_size)?;
        Self::check_count(region_count, region_size)?;

        let words = words_for(region_count);
        let len = HEADER_LEN + words * 8 + 4;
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
                "bitmap belongs to array {uuid}, expected {array_uuid}"
            )));
        }

        r.seek(HEADER_LEN);
        let mut bitmap = DirtyBitmap {
            array_uuid: uuid,
            sequence,
            region_size,
            region_count,
            words: (0..words).map(|_| r.u64()).collect(),
        };
        let before = bitmap.words.last().copied();
        bitmap.mask_tail();
        if bitmap.words.last().copied() != before {
            return Err(invalid("bits set past the last region"));
        }
        Ok(bitmap)
    }

    /// Clears bits past the last region in the final word.
    fn mask_tail(&mut self) {
        let used = self.region_count % 64;
        if used != 0 {
            if let Some(last) = self.words.last_mut() {
                *last &= (1u64 << used) - 1;
            }
        }
    }
}

/// Chooses between the two bitmap slots: the valid one with the higher
/// sequence. Fails if neither is valid, returning slot 0's error. The caller
/// should then treat every region as dirty if the array stopped uncleanly.
pub fn choose_slot(
    slot0: &[u8],
    slot1: &[u8],
    array_uuid: Uuid,
) -> Result<DirtyBitmap, FormatError> {
    match (
        DirtyBitmap::decode(slot0, array_uuid),
        DirtyBitmap::decode(slot1, array_uuid),
    ) {
        (Ok(a), Ok(b)) => Ok(if b.sequence > a.sequence { b } else { a }),
        (Ok(a), Err(_)) => Ok(a),
        (Err(_), Ok(b)) => Ok(b),
        (Err(e), Err(_)) => Err(e),
    }
}

fn words_for(regions: u64) -> usize {
    regions.div_ceil(64) as usize
}

fn split(region: u64) -> (usize, u64) {
    ((region / 64) as usize, 1u64 << (region % 64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::DEFAULT_REGION_SIZE;
    use proptest::prelude::*;

    const MIB: u64 = 1 << 20;
    const ARRAY: Uuid = Uuid([0x33; 16]);

    fn bitmap(regions: u64) -> DirtyBitmap {
        DirtyBitmap::new(ARRAY, MIB, regions * MIB).unwrap()
    }

    #[test]
    fn sizes() {
        // 20 TB at 64 MiB regions ≈ 298,024 regions ≈ 37 KiB.
        let b = DirtyBitmap::new(ARRAY, DEFAULT_REGION_SIZE, 20_000_000_000_000).unwrap();
        assert_eq!(b.region_count(), 298_024);
        let mut b = b;
        assert_eq!(b.encode_next().1.len(), 64 + 4657 * 8 + 4);
        // Partial last region is still covered.
        assert_eq!(bitmap(0).region_count(), 0);
        assert_eq!(
            DirtyBitmap::new(ARRAY, MIB, MIB + 1)
                .unwrap()
                .region_count(),
            2
        );
        // Too many regions for a slot.
        assert!(DirtyBitmap::new(ARRAY, MIB, (MAX_REGIONS + 1) * MIB).is_err());
        assert!(DirtyBitmap::new(ARRAY, MIB, MAX_REGIONS * MIB).is_ok());
    }

    #[test]
    fn marking() {
        let mut b = bitmap(200);
        assert!(!b.mark(5 * MIB, 0), "empty range");
        assert!(b.mark(5 * MIB, 1));
        assert!(!b.mark(5 * MIB + 100, 10), "already dirty");
        assert!(b.mark(63 * MIB + 1, MIB), "spans regions 63 and 64");
        assert_eq!(b.dirty_regions().collect::<Vec<_>>(), vec![5, 63, 64]);
        assert_eq!(b.dirty_count(), 3);
        b.clear(63);
        assert!(!b.is_dirty(63) && b.is_dirty(64));
        assert!(b.mark(199 * MIB, MIB), "last region");
        b.clear_all();
        assert_eq!(b.dirty_count(), 0);
    }

    #[test]
    #[should_panic(expected = "past the end")]
    fn marking_past_end_panics() {
        bitmap(10).mark(9 * MIB, MIB + 1);
    }

    #[test]
    fn mark_all_stays_in_range() {
        let mut b = bitmap(70);
        b.mark_all();
        assert_eq!(b.dirty_count(), 70);
        let (_, buf) = b.encode_next();
        assert_eq!(DirtyBitmap::decode(&buf, ARRAY).unwrap(), b);
    }

    #[test]
    fn slots_alternate_and_newest_wins() {
        let mut b = bitmap(100);
        b.mark(0, 1);
        let (s1, first) = b.encode_next();
        b.mark(50 * MIB, 1);
        let (s2, second) = b.encode_next();
        assert_ne!(s1, s2);
        let mut slots = [Vec::new(), Vec::new()];
        slots[s1] = first.clone();
        slots[s2] = second.clone();
        assert_eq!(choose_slot(&slots[0], &slots[1], ARRAY).unwrap(), b);

        // Tear the newer copy: the older one is used.
        slots[s2][70] ^= 0xFF;
        let chosen = choose_slot(&slots[0], &slots[1], ARRAY).unwrap();
        assert_eq!(chosen.dirty_regions().collect::<Vec<_>>(), vec![0]);

        // Both torn: error.
        slots[s1][70] ^= 0xFF;
        assert!(choose_slot(&slots[0], &slots[1], ARRAY).is_err());
    }

    #[test]
    fn decode_accepts_whole_slot_and_rejects_others() {
        let mut b = bitmap(100);
        b.mark(7 * MIB, 1);
        let (_, mut buf) = b.encode_next();
        let exact = buf.clone();
        buf.resize(4096, 0xAB);
        assert_eq!(DirtyBitmap::decode(&buf, ARRAY).unwrap(), b);
        assert!(matches!(
            DirtyBitmap::decode(&exact, Uuid([0x44; 16])),
            Err(FormatError::Invalid(_))
        ));
        assert!(DirtyBitmap::decode(&exact[..exact.len() - 1], ARRAY).is_err());
    }

    #[test]
    fn every_single_byte_corruption_is_detected() {
        let mut b = bitmap(1000);
        b.mark(123 * MIB, 40 * MIB);
        let (_, buf) = b.encode_next();
        for i in 0..buf.len() {
            let mut bad = buf.clone();
            bad[i] ^= 0x01;
            assert!(
                DirtyBitmap::decode(&bad, ARRAY).is_err(),
                "flip at byte {i} not detected"
            );
        }
    }

    #[test]
    fn rejects_bits_past_end() {
        let mut b = bitmap(10);
        let (_, mut buf) = b.encode_next();
        buf[HEADER_LEN + 1] = 0x04; // bit 10: past the end
        let len = buf.len();
        let crc = crc32c(&buf[..len - 4]);
        buf[len - 4..].copy_from_slice(&crc.to_le_bytes());
        assert!(matches!(
            DirtyBitmap::decode(&buf, ARRAY),
            Err(FormatError::Invalid(msg)) if msg.contains("past the last region")
        ));
    }

    proptest! {
        #[test]
        fn round_trip(regions in 0u64..2000, marks in proptest::collection::vec((0u64..2000, 0u64..5), 0..50)) {
            let mut b = bitmap(regions);
            let mut expected = std::collections::BTreeSet::new();
            for (start, len) in marks {
                if regions > 0 && start + len <= regions {
                    b.mark(start * MIB, len * MIB);
                    expected.extend(start..start + len);
                }
            }
            prop_assert_eq!(b.dirty_regions().collect::<Vec<_>>(), expected.iter().copied().collect::<Vec<_>>());
            let (_, buf) = b.encode_next();
            prop_assert_eq!(DirtyBitmap::decode(&buf, ARRAY).unwrap(), b);
        }
    }
}
