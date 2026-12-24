//! The filling record: on a disk that is being filled to take a member's
//! place, how far it holds what the member does.
//!
//! While a member's disk is changed for another, the new disk has the two
//! partitions of a member and no superblock: nothing depends on it, and to
//! the array it is not there. This record, in the metadata partition, lets
//! the copy go on after a restart. It names the member's disk, and the
//! superblock generation it goes with: if the array was started, or anything
//! else about it changed, without the new disk being written to as well,
//! the generations differ, and the copy cannot be used.
//!
//! Everything below `reached` was made durable before the record was
//! written. After an unclean stop, what was being written to the member then
//! may be missing: the dirty-region bitmap says where.
//!
//! It has two slots written alternately, each with a sequence number; the
//! valid one with the highest wins. It is erased when the disk becomes the
//! member, or the change is given up.
//!
//! # Layout
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PRTSFILL` |
//! | 8 | 4 | format version (1) |
//! | 12 | 2 | role of the member: 0 data, 1 parity |
//! | 14 | 2 | its slot or row |
//! | 16 | 16 | array UUID |
//! | 32 | 16 | UUID of the member's disk |
//! | 48 | 16 | UUID of this filling, new for each |
//! | 64 | 8 | sequence |
//! | 72 | 8 | superblock generation |
//! | 80 | 8 | reached: bytes of the data region filled |
//! | 88 | 8 | bytes to fill: the data region's size |
//! | 96 | 28 | reserved, zero |
//! | 124 | 4 | CRC32C of everything before it |

use super::crc32c::crc32c;
use super::{FormatError, Reader, Uuid, Writer, invalid};
use crate::coefficients::{MAX_DATA_SLOTS, MAX_PARITY};
use crate::recovery::Member;

/// Magic bytes at the start of a record slot.
pub const MAGIC: [u8; 8] = *b"PRTSFILL";

/// The record format version this code reads and writes.
pub const VERSION: u32 = 1;

/// Offsets of the two record slots in the metadata partition: after
/// out-of-date record slot 0, and after lost-bytes record slot 1.
pub const SLOT_OFFSETS: [u64; 2] = [992 << 10, (15 << 20) + (976 << 10)];

/// Size of each record slot.
pub const SLOT_BYTES: u64 = 4 << 10;

const LEN: usize = 128;

/// The record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Filling {
    /// The array.
    pub array_uuid: Uuid,
    /// The member whose disk is changed.
    pub member: Member,
    /// The disk it has.
    pub member_uuid: Uuid,
    /// This filling, new for each.
    pub uuid: Uuid,
    /// Of the copy written last.
    pub sequence: u64,
    /// The superblock generation it goes with.
    pub generation: u64,
    /// Bytes of the data region filled.
    pub reached: u64,
    /// Bytes to fill.
    pub total: u64,
}

impl Filling {
    /// Bumps the sequence number and encodes the record. Returns the slot
    /// (0 or 1) to write it to and the bytes to write: a whole slot.
    pub fn encode_next(&mut self) -> (usize, Vec<u8>) {
        self.sequence += 1;
        let mut buf = vec![0u8; SLOT_BYTES as usize];
        let (role, index) = match self.member {
            Member::Data(s) => (0u16, s),
            Member::Parity(r) => (1u16, r),
        };
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(VERSION);
        w.u16(role);
        w.u16(index as u16);
        w.bytes(&self.array_uuid.0);
        w.bytes(&self.member_uuid.0);
        w.bytes(&self.uuid.0);
        w.u64(self.sequence);
        w.u64(self.generation);
        w.u64(self.reached);
        w.u64(self.total);
        let crc = crc32c(&buf[..LEN - 4]);
        buf[LEN - 4..LEN].copy_from_slice(&crc.to_le_bytes());
        ((self.sequence % 2) as usize, buf)
    }

    /// Decodes a record slot.
    pub fn decode(buf: &[u8]) -> Result<Filling, FormatError> {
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
        let (role, index) = (r.u16(), r.u16() as usize);
        let member = match role {
            0 if index < MAX_DATA_SLOTS => Member::Data(index),
            1 if index < MAX_PARITY => Member::Parity(index),
            _ => {
                return Err(invalid(format!(
                    "no member with role {role}, index {index}"
                )));
            }
        };
        let filling = Filling {
            array_uuid: Uuid(r.array()),
            member,
            member_uuid: Uuid(r.array()),
            uuid: Uuid(r.array()),
            sequence: r.u64(),
            generation: r.u64(),
            reached: r.u64(),
            total: r.u64(),
        };
        if filling.reached > filling.total {
            return Err(invalid("filled further than there is to fill"));
        }
        Ok(filling)
    }
}

/// Chooses the newest valid copy, if there is one.
pub fn choose(slots: &[Vec<u8>]) -> Option<Filling> {
    slots
        .iter()
        .filter_map(|s| Filling::decode(s).ok())
        .max_by_key(|f| f.sequence)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn some() -> Filling {
        Filling {
            array_uuid: Uuid([7; 16]),
            member: Member::Parity(1),
            member_uuid: Uuid([8; 16]),
            uuid: Uuid([9; 16]),
            sequence: 0,
            generation: 41,
            reached: 5 << 30,
            total: 8 << 40,
        }
    }

    #[test]
    fn round_trip_and_choose() {
        let mut f = some();
        let (first, old) = f.encode_next();
        assert_eq!(old.len() as u64, SLOT_BYTES);
        assert_eq!(Filling::decode(&old).unwrap(), f);
        f.reached += 1;
        let (second, new) = f.encode_next();
        assert_ne!(first, second);
        let zeros = vec![0u8; SLOT_BYTES as usize];
        assert_eq!(choose(&[old.clone(), new.clone()]), Some(f));
        // Torn, the one before it is there still.
        let mut torn = new;
        torn[80] ^= 1;
        assert_eq!(choose(&[old, torn]).unwrap().reached, 5 << 30);
        assert_eq!(choose(&[zeros.clone(), zeros]), None);
        f.reached = f.total + 1;
        assert!(Filling::decode(&f.encode_next().1).is_err());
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
            let _ = Filling::decode(&bytes);
        }
    }
}
