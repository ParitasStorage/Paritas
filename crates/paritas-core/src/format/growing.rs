//! The growing record: on a data disk whose unused end is being zeroed, for
//! its data region to grow into, how far that is.
//!
//! A data disk larger than the smallest parity disk is used as far as that.
//! Once parity is larger, the rest is filled with zeros, which add nothing to
//! parity, while the array is used; the data region is made larger at the
//! next start. Nothing reads or writes there meanwhile, and the member
//! table's size is what counts: this record says only what a start may add.
//!
//! Everything below `reached` was made durable before the record was
//! written. It names the disk by its member's UUID, which is new whenever a
//! disk is made a member, so that a record is never taken for another
//! disk's.
//!
//! It has two slots written alternately, each with a sequence number; the
//! valid one with the highest wins. They are those of the
//! [filling record](super::filling), which only a disk that is no member
//! yet has; the magic tells them apart.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PRTSGROW` |
//! | 8 | 4 | format version (1) |
//! | 12 | 4 | reserved, zero |
//! | 16 | 16 | array UUID |
//! | 32 | 16 | UUID of the disk's member |
//! | 48 | 8 | sequence |
//! | 56 | 8 | bytes of the data region as it was |
//! | 64 | 8 | reached: up to there, it is zeros |
//! | 72 | 8 | bytes of the data region as it is to be |
//! | 80 | 44 | reserved, zero |
//! | 124 | 4 | CRC32C of everything before it |

use super::crc32c::crc32c;
use super::filling::SLOT_BYTES;
use super::{FormatError, Reader, Uuid, Writer, invalid};

/// Magic bytes at the start of a record slot.
pub const MAGIC: [u8; 8] = *b"PRTSGROW";

/// The record format version this code reads and writes.
pub const VERSION: u32 = 1;

const LEN: usize = 128;

/// The record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Growing {
    /// The array.
    pub array_uuid: Uuid,
    /// The disk.
    pub member_uuid: Uuid,
    /// Of the copy written last.
    pub sequence: u64,
    /// Bytes of its data region when it was begun.
    pub was: u64,
    /// From there up to here, the disk holds zeros.
    pub reached: u64,
    /// Bytes of the data region as it is to be.
    pub total: u64,
}

impl Growing {
    /// Bumps the sequence number and encodes the record. Returns the slot
    /// (0 or 1) to write it to and the bytes to write: a whole slot.
    pub fn encode_next(&mut self) -> (usize, Vec<u8>) {
        self.sequence += 1;
        let mut buf = vec![0u8; SLOT_BYTES as usize];
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(VERSION);
        w.u32(0);
        w.bytes(&self.array_uuid.0);
        w.bytes(&self.member_uuid.0);
        w.u64(self.sequence);
        w.u64(self.was);
        w.u64(self.reached);
        w.u64(self.total);
        let crc = crc32c(&buf[..LEN - 4]);
        buf[LEN - 4..LEN].copy_from_slice(&crc.to_le_bytes());
        ((self.sequence % 2) as usize, buf)
    }

    /// Decodes a record slot.
    pub fn decode(buf: &[u8]) -> Result<Growing, FormatError> {
        if buf.len() < LEN {
            return Err(FormatError::WrongSize {
                expected: LEN,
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
        let stored = u32::from_le_bytes(buf[LEN - 4..LEN].try_into().unwrap());
        let computed = crc32c(&buf[..LEN - 4]);
        if stored != computed {
            return Err(FormatError::Checksum { stored, computed });
        }
        r.u32();
        let growing = Growing {
            array_uuid: Uuid(r.array()),
            member_uuid: Uuid(r.array()),
            sequence: r.u64(),
            was: r.u64(),
            reached: r.u64(),
            total: r.u64(),
        };
        if growing.was > growing.reached || growing.reached > growing.total {
            return Err(invalid("zeroed where there is nothing to zero"));
        }
        Ok(growing)
    }
}

/// Chooses the newest valid copy, if there is one.
pub fn choose(slots: &[Vec<u8>]) -> Option<Growing> {
    slots
        .iter()
        .filter_map(|s| Growing::decode(s).ok())
        .max_by_key(|g| g.sequence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn some() -> Growing {
        Growing {
            array_uuid: Uuid([7; 16]),
            member_uuid: Uuid([8; 16]),
            sequence: 0,
            was: 4 << 40,
            reached: 5 << 40,
            total: 8 << 40,
        }
    }

    #[test]
    fn round_trip_and_choose() {
        let mut g = some();
        let (first, old) = g.encode_next();
        assert_eq!(old.len() as u64, SLOT_BYTES);
        assert_eq!(Growing::decode(&old).unwrap(), g);
        g.reached += 1;
        let (second, new) = g.encode_next();
        assert_ne!(first, second);
        let zeros = vec![0u8; SLOT_BYTES as usize];
        assert_eq!(choose(&[old.clone(), new.clone()]), Some(g));
        // Torn, the one before it is there still.
        let mut torn = new;
        torn[64] ^= 1;
        assert_eq!(choose(&[old, torn]).unwrap().reached, 5 << 40);
        assert_eq!(choose(&[zeros.clone(), zeros]), None);
        for (was, reached, total) in [(3, 2, 4), (1, 5, 4)] {
            let mut bad = Growing {
                was,
                reached,
                total,
                ..some()
            };
            assert!(Growing::decode(&bad.encode_next().1).is_err());
        }
    }

    /// The two records that share the slots are not taken for each other.
    #[test]
    fn it_is_no_filling_record() {
        let (_, bytes) = some().encode_next();
        assert!(super::super::filling::Filling::decode(&bytes).is_err());
    }

    proptest! {
        /// Made-up contents behind a right checksum are refused or read, and
        /// never panic.
        #[test]
        fn garbage_never_panics(mut bytes in proptest::collection::vec(any::<u8>(), LEN)) {
            bytes[..8].copy_from_slice(&MAGIC);
            bytes[8..12].copy_from_slice(&VERSION.to_le_bytes());
            let crc = crc32c(&bytes[..LEN - 4]);
            bytes[LEN - 4..].copy_from_slice(&crc.to_le_bytes());
            if let Ok(g) = Growing::decode(&bytes) {
                prop_assert!(g.was <= g.reached && g.reached <= g.total);
            }
        }
    }
}
