//! The superblock: identity and state of the whole array, stored on every member.
//!
//! Every member carries the full member table, so the array can be
//! reassembled from the disks alone. Each member stores two copies (A and B);
//! [`choose_copy`] picks the valid one with the higher generation.
//!
//! # Layout (16 KiB)
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `PARITAS\0` |
//! | 8 | 4 | format version (1) |
//! | 12 | 4 | superblock size (16384) |
//! | 16 | 16 | array UUID |
//! | 32 | 16 | this member's UUID |
//! | 48 | 8 | generation |
//! | 56 | 8 | region size in bytes |
//! | 64 | 4 | flags (bit 0: clean) |
//! | 68 | 4 | member count |
//! | 72 | 4 | logical block size of the served devices (0: not recorded, by versions before 0.9) |
//! | 76 | 52 | reserved, zero |
//! | 128 | 40 × count | member table |
//! | … | | zero |
//! | 16380 | 4 | CRC32C of bytes 0–16379 |
//!
//! Member table entry (40 bytes):
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 16 | member UUID |
//! | 16 | 1 | role (0 = data, 1 = parity) |
//! | 17 | 1 | state (see [`MemberState`]) |
//! | 18 | 2 | slot (data) or parity row |
//! | 20 | 4 | reserved, zero |
//! | 24 | 8 | data region size in bytes |
//! | 32 | 8 | progress checkpoint in bytes |

use super::crc32c::crc32c;
use super::{FormatError, Reader, Uuid, Writer, check_region_size, invalid};
use crate::coefficients::{MAX_DATA_SLOTS, MAX_PARITY};
use crate::recovery::Member;
use std::collections::BTreeSet;

/// Size of one superblock copy.
pub const SUPERBLOCK_SIZE: usize = 16 * 1024;

/// Magic bytes at the start of every superblock.
pub const MAGIC: [u8; 8] = *b"PARITAS\0";

/// The format version of an array with parity.
pub const FORMAT_VERSION: u32 = 1;

/// The format version of an array that has no parity disk (yet). Nothing
/// else differs: it is there so that a Paritas that knows of parity only
/// (before 1.1.0) refuses the array rather than misjudge it. With its first
/// parity disk an array is of [`FORMAT_VERSION`].
pub const FORMAT_VERSION_ALONE: u32 = 2;

/// Most members an array can have.
pub const MAX_MEMBERS: usize = MAX_DATA_SLOTS + MAX_PARITY;

const HEADER_LEN: usize = 128;
const ENTRY_LEN: usize = 40;
const CRC_OFFSET: usize = SUPERBLOCK_SIZE - 4;
const FLAG_CLEAN: u32 = 1;

const _: () = assert!(HEADER_LEN + MAX_MEMBERS * ENTRY_LEN <= CRC_OFFSET);

/// The state of one member.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MemberState {
    /// In service and up to date.
    Active,
    /// Failed or absent. A missing data disk is emulated from parity if enough survives.
    Missing,
    /// Being rebuilt from the other members. Below the checkpoint it is up to date.
    Rebuilding,
    /// A new data disk being folded into parity. Below the checkpoint parity includes it.
    FoldingIn,
    /// A data disk being folded out of parity. Below the checkpoint parity excludes it.
    FoldingOut,
    /// A data disk that failed while folding in. Below the checkpoint parity
    /// includes it, so its data there can be emulated; above, its data is lost.
    MissingFoldingIn,
    /// A data disk that failed while folding out. At and above the checkpoint
    /// parity includes it, so its data there can be emulated; below, its data is lost.
    MissingFoldingOut,
}

impl MemberState {
    fn to_byte(self) -> u8 {
        match self {
            MemberState::Active => 0,
            MemberState::Missing => 1,
            MemberState::Rebuilding => 2,
            MemberState::FoldingIn => 3,
            MemberState::FoldingOut => 4,
            MemberState::MissingFoldingIn => 5,
            MemberState::MissingFoldingOut => 6,
        }
    }

    fn from_byte(b: u8) -> Option<MemberState> {
        Some(match b {
            0 => MemberState::Active,
            1 => MemberState::Missing,
            2 => MemberState::Rebuilding,
            3 => MemberState::FoldingIn,
            4 => MemberState::FoldingOut,
            5 => MemberState::MissingFoldingIn,
            6 => MemberState::MissingFoldingOut,
            _ => return None,
        })
    }

    /// Whether this state uses the progress checkpoint.
    pub fn has_checkpoint(self) -> bool {
        matches!(
            self,
            MemberState::Rebuilding
                | MemberState::FoldingIn
                | MemberState::FoldingOut
                | MemberState::MissingFoldingIn
                | MemberState::MissingFoldingOut
        )
    }

    /// Whether the disk is absent or failed.
    pub fn is_missing(self) -> bool {
        matches!(
            self,
            MemberState::Missing | MemberState::MissingFoldingIn | MemberState::MissingFoldingOut
        )
    }

    /// Whether this is a state only a data disk can be in.
    pub fn is_folding(self) -> bool {
        matches!(
            self,
            MemberState::FoldingIn
                | MemberState::FoldingOut
                | MemberState::MissingFoldingIn
                | MemberState::MissingFoldingOut
        )
    }

    /// The state a member in this state moves to when its disk fails.
    pub fn on_failure(self) -> MemberState {
        match self {
            MemberState::FoldingIn | MemberState::MissingFoldingIn => MemberState::MissingFoldingIn,
            MemberState::FoldingOut | MemberState::MissingFoldingOut => {
                MemberState::MissingFoldingOut
            }
            _ => MemberState::Missing,
        }
    }
}

/// One member in the member table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemberEntry {
    /// The member disk's UUID.
    pub uuid: Uuid,
    /// Its role and position: data slot or parity row.
    pub member: Member,
    /// Its state.
    pub state: MemberState,
    /// Size of its data region (partition 2) in bytes.
    pub data_region_bytes: u64,
    /// Progress of the operation named by `state`, in bytes from the start
    /// of the data region. Zero unless [`MemberState::has_checkpoint`].
    pub checkpoint: u64,
}

/// The decoded superblock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Superblock {
    /// The array's UUID, the same on every member.
    pub array_uuid: Uuid,
    /// The UUID of the member this copy is stored on.
    pub member_uuid: Uuid,
    /// Incremented on every array state change. The highest wins.
    pub generation: u64,
    /// Region size for dirty tracking and checkpoints.
    pub region_size: u64,
    /// Set at clean stop, cleared at start.
    pub clean: bool,
    /// The logical block size of the devices the array serves, which its
    /// filesystems were made for: at least that of every disk. 0 if it was
    /// not recorded, by a version before 0.9.
    pub block_size: u32,
    /// Every member of the array.
    pub members: Vec<MemberEntry>,
}

impl Superblock {
    /// The entry for the member this superblock is stored on.
    ///
    /// # Panics
    /// If the superblock is invalid (see [`validate`](Self::validate)).
    pub fn this_member(&self) -> &MemberEntry {
        self.members
            .iter()
            .find(|m| m.uuid == self.member_uuid)
            .expect("validated superblock lists its own member")
    }

    /// Checks every rule of the format.
    pub fn validate(&self) -> Result<(), FormatError> {
        let bs = self.block_size;
        if bs != 0 && !(bs.is_power_of_two() && (512..=4096).contains(&bs)) {
            return Err(invalid(format!("block size {bs}")));
        }
        if self.array_uuid.is_nil() {
            return Err(invalid("array UUID is nil"));
        }
        check_region_size(self.region_size)?;
        if self.members.is_empty() || self.members.len() > MAX_MEMBERS {
            return Err(invalid(format!(
                "{} members (must be 1 to {MAX_MEMBERS})",
                self.members.len()
            )));
        }

        let mut uuids = BTreeSet::new();
        let mut positions = BTreeSet::new();
        for m in &self.members {
            if m.uuid.is_nil() {
                return Err(invalid(format!("{} has a nil UUID", m.member)));
            }
            if !uuids.insert(m.uuid) {
                return Err(invalid(format!("member UUID {} appears twice", m.uuid)));
            }
            if !positions.insert(m.member) {
                return Err(invalid(format!("{} appears twice", m.member)));
            }
            match m.member {
                Member::Data(s) if s >= MAX_DATA_SLOTS => {
                    return Err(invalid(format!("data slot {s} out of range")));
                }
                Member::Parity(r) if r >= MAX_PARITY => {
                    return Err(invalid(format!("parity row {r} out of range")));
                }
                Member::Parity(_) if m.state.is_folding() => {
                    return Err(invalid(format!("{} cannot be folding", m.member)));
                }
                _ => {}
            }
            if m.data_region_bytes == 0 {
                return Err(invalid(format!("{} has an empty data region", m.member)));
            }
            if m.state.has_checkpoint() {
                let aligned = m.checkpoint % self.region_size == 0;
                if m.checkpoint > m.data_region_bytes
                    || !(aligned || m.checkpoint == m.data_region_bytes)
                {
                    return Err(invalid(format!(
                        "{} checkpoint {} is past the end or not region-aligned",
                        m.member, m.checkpoint
                    )));
                }
            } else if m.checkpoint != 0 {
                return Err(invalid(format!(
                    "{} has a checkpoint but is not rebuilding or folding",
                    m.member
                )));
            }
        }
        if !uuids.contains(&self.member_uuid) {
            return Err(invalid("this member is not in the member table"));
        }

        // ADR 0002, rule 4: no data disk larger than the smallest parity disk.
        let smallest_parity = self
            .members
            .iter()
            .filter(|m| matches!(m.member, Member::Parity(_)))
            .map(|m| m.data_region_bytes)
            .min();
        if let Some(limit) = smallest_parity {
            if let Some(big) = self
                .members
                .iter()
                .find(|m| matches!(m.member, Member::Data(_)) && m.data_region_bytes > limit)
            {
                return Err(invalid(format!(
                    "{} ({} bytes) is larger than the smallest parity disk ({limit} bytes)",
                    big.member, big.data_region_bytes
                )));
            }
        }
        Ok(())
    }

    /// Whether the array has a parity disk, be it missing or not computed
    /// yet.
    pub fn has_parity(&self) -> bool {
        self.members
            .iter()
            .any(|m| matches!(m.member, Member::Parity(_)))
    }

    /// Encodes one superblock copy, after validating it.
    pub fn encode(&self) -> Result<Vec<u8>, FormatError> {
        self.validate()?;
        let mut members = self.members.clone();
        members.sort_by_key(|m| m.member);

        let mut buf = vec![0u8; SUPERBLOCK_SIZE];
        let mut w = Writer::new(&mut buf);
        w.bytes(&MAGIC);
        w.u32(if self.has_parity() {
            FORMAT_VERSION
        } else {
            FORMAT_VERSION_ALONE
        });
        w.u32(SUPERBLOCK_SIZE as u32);
        w.bytes(&self.array_uuid.0);
        w.bytes(&self.member_uuid.0);
        w.u64(self.generation);
        w.u64(self.region_size);
        w.u32(if self.clean { FLAG_CLEAN } else { 0 });
        w.u32(members.len() as u32);
        w.u32(self.block_size);
        w.seek(HEADER_LEN);
        for m in &members {
            let (role, index) = match m.member {
                Member::Data(s) => (0u8, s),
                Member::Parity(r) => (1u8, r),
            };
            w.bytes(&m.uuid.0);
            w.u8(role);
            w.u8(m.state.to_byte());
            w.u16(index as u16);
            w.skip(4);
            w.u64(m.data_region_bytes);
            w.u64(m.checkpoint);
        }
        let crc = crc32c(&buf[..CRC_OFFSET]);
        buf[CRC_OFFSET..].copy_from_slice(&crc.to_le_bytes());
        Ok(buf)
    }

    /// Decodes and validates one superblock copy.
    pub fn decode(buf: &[u8]) -> Result<Superblock, FormatError> {
        if buf.len() != SUPERBLOCK_SIZE {
            return Err(FormatError::WrongSize {
                expected: SUPERBLOCK_SIZE,
                found: buf.len(),
            });
        }
        let mut r = Reader::new(buf);
        if r.array::<8>() != MAGIC {
            return Err(FormatError::BadMagic);
        }
        let version = r.u32();
        if ![FORMAT_VERSION, FORMAT_VERSION_ALONE].contains(&version) {
            return Err(FormatError::UnsupportedVersion(version));
        }
        let stored = u32::from_le_bytes(buf[CRC_OFFSET..].try_into().unwrap());
        let computed = crc32c(&buf[..CRC_OFFSET]);
        if stored != computed {
            return Err(FormatError::Checksum { stored, computed });
        }
        let size = r.u32();
        if size as usize != SUPERBLOCK_SIZE {
            return Err(invalid(format!("superblock size field is {size}")));
        }
        let array_uuid = Uuid(r.array());
        let member_uuid = Uuid(r.array());
        let generation = r.u64();
        let region_size = r.u64();
        let flags = r.u32();
        if flags & !FLAG_CLEAN != 0 {
            return Err(invalid(format!("unknown flags {flags:#x}")));
        }
        let count = r.u32() as usize;
        if count > MAX_MEMBERS {
            return Err(invalid(format!(
                "member count {count} exceeds {MAX_MEMBERS}"
            )));
        }
        let block_size = r.u32();
        r.seek(HEADER_LEN);
        let mut members = Vec::with_capacity(count);
        for _ in 0..count {
            let uuid = Uuid(r.array());
            let role = r.u8();
            let state_byte = r.u8();
            let index = r.u16() as usize;
            r.skip(4);
            let data_region_bytes = r.u64();
            let checkpoint = r.u64();
            let member = match role {
                0 => Member::Data(index),
                1 => Member::Parity(index),
                _ => return Err(invalid(format!("unknown member role {role}"))),
            };
            let state = MemberState::from_byte(state_byte)
                .ok_or_else(|| invalid(format!("unknown member state {state_byte}")))?;
            members.push(MemberEntry {
                uuid,
                member,
                state,
                data_region_bytes,
                checkpoint,
            });
        }
        let sb = Superblock {
            array_uuid,
            member_uuid,
            generation,
            region_size,
            clean: flags & FLAG_CLEAN != 0,
            block_size,
            members,
        };
        sb.validate()?;
        Ok(sb)
    }
}

/// Which superblock copies on a member need rewriting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CopyStatus {
    /// Both copies are valid and identical.
    BothCurrent,
    /// Copy A is invalid or older; rewrite it from the chosen superblock.
    RepairA,
    /// Copy B is invalid or older; rewrite it from the chosen superblock.
    RepairB,
}

/// Chooses between a member's two superblock copies: the valid one with the
/// higher generation. Fails only if neither copy is valid, returning copy A's error.
pub fn choose_copy(a: &[u8], b: &[u8]) -> Result<(Superblock, CopyStatus), FormatError> {
    match (Superblock::decode(a), Superblock::decode(b)) {
        (Ok(sa), Ok(sb)) => {
            if sa == sb {
                Ok((sa, CopyStatus::BothCurrent))
            } else if sb.generation > sa.generation {
                Ok((sb, CopyStatus::RepairA))
            } else {
                // Same generation but different contents should not happen;
                // A is written first, so prefer it.
                Ok((sa, CopyStatus::RepairB))
            }
        }
        (Ok(sa), Err(_)) => Ok((sa, CopyStatus::RepairB)),
        (Err(_), Ok(sb)) => Ok((sb, CopyStatus::RepairA)),
        (Err(ea), Err(_)) => Err(ea),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const GIB: u64 = 1 << 30;

    fn uuid(n: u8) -> Uuid {
        let mut b = [0u8; 16];
        b[0] = 0xA0;
        b[15] = n;
        Uuid(b)
    }

    fn entry(n: u8, member: Member, size: u64) -> MemberEntry {
        MemberEntry {
            uuid: uuid(n),
            member,
            state: MemberState::Active,
            data_region_bytes: size,
            checkpoint: 0,
        }
    }

    /// 3 data disks of mixed sizes, P and Q.
    fn sample() -> Superblock {
        Superblock {
            array_uuid: Uuid([0x11; 16]),
            member_uuid: uuid(1),
            generation: 42,
            region_size: crate::format::DEFAULT_REGION_SIZE,
            clean: true,
            block_size: 4096,
            members: vec![
                entry(1, Member::Data(0), 4000 * GIB),
                entry(2, Member::Data(1), 8000 * GIB),
                entry(3, Member::Data(5), 12000 * GIB),
                entry(4, Member::Parity(0), 12000 * GIB),
                entry(5, Member::Parity(1), 14000 * GIB),
            ],
        }
    }

    fn sorted(mut sb: Superblock) -> Superblock {
        sb.members.sort_by_key(|m| m.member);
        sb
    }

    #[test]
    fn round_trip() {
        let sb = sample();
        let buf = sb.encode().unwrap();
        assert_eq!(buf.len(), SUPERBLOCK_SIZE);
        assert_eq!(&buf[..8], b"PARITAS\0");
        assert_eq!(Superblock::decode(&buf).unwrap(), sorted(sb));
    }

    #[test]
    fn this_member() {
        let sb = sample();
        assert_eq!(sb.this_member().member, Member::Data(0));
    }

    #[test]
    fn largest_table_fits() {
        let mut sb = sample();
        sb.members = (0..MAX_DATA_SLOTS)
            .map(Member::Data)
            .chain((0..MAX_PARITY).map(Member::Parity))
            .enumerate()
            .map(|(n, member)| {
                let mut e = entry(0, member, GIB);
                e.uuid.0[1] = (n >> 8) as u8;
                e.uuid.0[2] = n as u8;
                e
            })
            .collect();
        sb.member_uuid = sb.members[0].uuid;
        let buf = sb.encode().unwrap();
        assert_eq!(Superblock::decode(&buf).unwrap(), sorted(sb));
    }

    #[test]
    fn every_single_byte_corruption_is_detected() {
        let buf = sample().encode().unwrap();
        for i in 0..SUPERBLOCK_SIZE {
            let mut bad = buf.clone();
            bad[i] ^= 0x01;
            assert!(
                Superblock::decode(&bad).is_err(),
                "flip at byte {i} not detected"
            );
        }
    }

    #[test]
    fn header_errors() {
        let buf = sample().encode().unwrap();
        assert_eq!(
            Superblock::decode(&buf[..100]),
            Err(FormatError::WrongSize {
                expected: SUPERBLOCK_SIZE,
                found: 100
            })
        );
        let mut bad = buf.clone();
        bad[0] = b'X';
        assert_eq!(Superblock::decode(&bad), Err(FormatError::BadMagic));
        let mut bad = buf.clone();
        bad[8] = 3;
        assert_eq!(
            Superblock::decode(&bad),
            Err(FormatError::UnsupportedVersion(3))
        );
        // Without parity it is of a version of its own.
        let mut alone = sample();
        alone
            .members
            .retain(|m| matches!(m.member, Member::Data(_)));
        alone.member_uuid = alone.members[0].uuid;
        let alone_buf = alone.encode().unwrap();
        assert_eq!((buf[8], alone_buf[8]), (1, 2));
        assert_eq!(Superblock::decode(&alone_buf).unwrap(), alone);
        let mut bad = buf;
        bad[48] ^= 1;
        assert!(matches!(
            Superblock::decode(&bad),
            Err(FormatError::Checksum { .. })
        ));
    }

    fn rejects(change: impl FnOnce(&mut Superblock), why: &str) {
        let mut sb = sample();
        change(&mut sb);
        match sb.encode() {
            Err(FormatError::Invalid(msg)) => {
                assert!(msg.contains(why), "expected '{why}', got '{msg}'")
            }
            other => panic!("expected Invalid('{why}'), got {other:?}"),
        }
    }

    #[test]
    fn validation_rules() {
        rejects(|s| s.array_uuid = Uuid::NIL, "array UUID is nil");
        rejects(|s| s.region_size = 3 << 20, "region size");
        rejects(|s| s.members.clear(), "0 members");
        rejects(|s| s.members[1].uuid = Uuid::NIL, "nil UUID");
        rejects(|s| s.members[1].uuid = uuid(1), "appears twice");
        rejects(|s| s.members[1].member = Member::Data(0), "appears twice");
        rejects(
            |s| s.members[1].member = Member::Data(MAX_DATA_SLOTS),
            "out of range",
        );
        rejects(
            |s| s.members[3].member = Member::Parity(MAX_PARITY),
            "out of range",
        );
        rejects(
            |s| s.members[3].state = MemberState::FoldingIn,
            "cannot be folding",
        );
        rejects(|s| s.members[1].data_region_bytes = 0, "empty data region");
        rejects(
            |s| s.members[1].checkpoint = 64 << 20,
            "not rebuilding or folding",
        );
        rejects(
            |s| {
                s.members[1].state = MemberState::Rebuilding;
                s.members[1].checkpoint = (64 << 20) + 1;
            },
            "region-aligned",
        );
        rejects(
            |s| {
                s.members[1].state = MemberState::Rebuilding;
                s.members[1].checkpoint = 9000 * GIB;
            },
            "past the end",
        );
        rejects(|s| s.member_uuid = uuid(99), "not in the member table");
        rejects(
            |s| s.members[2].data_region_bytes = 12001 * GIB,
            "larger than the smallest parity disk",
        );
    }

    #[test]
    fn checkpoint_rules() {
        let mut sb = sample();
        sb.members[1].state = MemberState::Rebuilding;
        sb.members[1].checkpoint = 128 << 20; // region-aligned
        assert!(sb.validate().is_ok());
        sb.members[1].checkpoint = sb.members[1].data_region_bytes; // complete
        assert!(sb.validate().is_ok());
        sb.members[3].state = MemberState::Rebuilding; // parity can rebuild
        assert!(sb.validate().is_ok());
    }

    #[test]
    fn choosing_copies() {
        let old = sample();
        let mut new = sample();
        new.generation += 1;
        new.clean = false;
        let (old_buf, new_buf) = (old.encode().unwrap(), new.encode().unwrap());
        let mut torn = new_buf.clone();
        torn[5000] ^= 0xFF;

        let pick = |a: &[u8], b: &[u8]| choose_copy(a, b).map(|(sb, st)| (sb.generation, st));
        assert_eq!(pick(&new_buf, &new_buf), Ok((43, CopyStatus::BothCurrent)));
        assert_eq!(pick(&old_buf, &new_buf), Ok((43, CopyStatus::RepairA)));
        assert_eq!(pick(&new_buf, &old_buf), Ok((43, CopyStatus::RepairB)));
        assert_eq!(pick(&torn, &old_buf), Ok((42, CopyStatus::RepairA)));
        assert_eq!(pick(&old_buf, &torn), Ok((42, CopyStatus::RepairB)));
        assert!(pick(&torn, &torn).is_err());
    }

    fn arbitrary_superblock() -> impl Strategy<Value = Superblock> {
        let slots = proptest::sample::subsequence((0..MAX_DATA_SLOTS).collect::<Vec<_>>(), 0..20);
        let rows = proptest::sample::subsequence((0..MAX_PARITY).collect::<Vec<_>>(), 0..=6);
        (
            slots,
            rows,
            any::<u64>(),
            any::<bool>(),
            20u32..=30,
            any::<u64>(),
        )
            .prop_filter("need a member", |(s, r, ..)| !s.is_empty() || !r.is_empty())
            .prop_map(|(slots, rows, generation, clean, region_shift, seed)| {
                let region_size = 1u64 << region_shift;
                let parity_size = 16 * GIB + (seed % 1000) * region_size;
                let members: Vec<MemberEntry> = slots
                    .iter()
                    .map(|&s| Member::Data(s))
                    .chain(rows.iter().map(|&r| Member::Parity(r)))
                    .enumerate()
                    .map(|(n, member)| {
                        let mut e = entry(n as u8, member, parity_size);
                        e.uuid.0[1] = (seed >> (n % 64)) as u8;
                        e.uuid.0[2] = n as u8;
                        if let Member::Data(_) = member {
                            e.data_region_bytes = parity_size - (n as u64 % 7) * region_size;
                            if n % 3 == 1 {
                                e.state = MemberState::FoldingIn;
                                e.checkpoint = (n as u64 % 4) * region_size;
                            }
                        }
                        e
                    })
                    .collect();
                Superblock {
                    array_uuid: Uuid([0x22; 16]),
                    member_uuid: members[0].uuid,
                    generation,
                    region_size,
                    clean,
                    block_size: 4096,
                    members,
                }
            })
    }

    proptest! {
        #[test]
        fn arbitrary_round_trip(sb in arbitrary_superblock()) {
            let buf = sb.encode().unwrap();
            prop_assert_eq!(Superblock::decode(&buf).unwrap(), sorted(sb));
        }

        /// Random contents behind a valid magic, version and checksum reach
        /// the field validation, which must reject or accept without panicking.
        #[test]
        fn garbage_never_panics(
            mut bytes in proptest::collection::vec(any::<u8>(), SUPERBLOCK_SIZE),
            count in 0u32..300,
        ) {
            bytes[..8].copy_from_slice(&MAGIC);
            bytes[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
            bytes[12..16].copy_from_slice(&(SUPERBLOCK_SIZE as u32).to_le_bytes());
            bytes[68..72].copy_from_slice(&count.to_le_bytes());
            let crc = crc32c(&bytes[..CRC_OFFSET]);
            bytes[CRC_OFFSET..].copy_from_slice(&crc.to_le_bytes());
            let _ = Superblock::decode(&bytes);
        }
    }
}
