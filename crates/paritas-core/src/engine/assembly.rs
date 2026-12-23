//! Assembling the array from the superblocks found on disks.
//!
//! At start-up the daemon scans every disk with a Paritas metadata partition,
//! chooses each disk's superblock copy, and passes the results here. The
//! newest generation is authoritative. Each disk is then classified:
//!
//! - **present:** listed in the authoritative member table and not marked
//!   missing there, so its contents are current. If its own superblock is
//!   older (a crash interrupted a superblock update), it is also listed in
//!   [`Assembly::behind`] and its superblock should be rewritten;
//! - **stale:** marked missing in the authoritative table. The array carried
//!   on without it, so its contents cannot be trusted and it must be rebuilt;
//! - **foreign:** from another array, or no longer in this array's table.
//!
//! Members in the table that were not found are **missing**.
//!
//! This relies on one rule for the engine: **a member is marked missing in a
//! persisted superblock before any write proceeds without it.** A disk whose
//! newest table entry is not missing has therefore received every write.

use super::ArrayView;
use crate::format::Uuid;
use crate::format::superblock::{MemberState, Superblock};
use crate::recovery::Member;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// A disk found at start-up, with its chosen superblock.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found<D> {
    /// How the caller identifies the disk, e.g. a device path.
    pub disk: D,
    /// The superblock chosen from the disk's two copies.
    pub superblock: Superblock,
}

/// The assembled array.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assembly<D> {
    /// The newest superblock found.
    pub superblock: Superblock,
    /// Current members, by role, with the disk each was found on.
    pub present: BTreeMap<Member, D>,
    /// Members marked missing in the newest table but found: out of date,
    /// not to be used as-is.
    pub stale: BTreeMap<Member, D>,
    /// Present members whose superblock is older than the newest; rewrite it.
    pub behind: Vec<Member>,
    /// Members in the table that were not found.
    pub missing: Vec<Member>,
    /// Disks from another array, or not in this array's table.
    pub foreign: Vec<D>,
}

/// How well protected the assembled array is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Health {
    /// Data slots that are missing or stale (emulated from parity, if possible).
    pub unavailable_data: Vec<usize>,
    /// Parity rows that are missing or stale.
    pub unavailable_parity: Vec<usize>,
    /// Members being rebuilt. Past its checkpoint a rebuilding member is not
    /// yet usable, so until the rebuild finishes it counts against redundancy.
    pub rebuilding: Vec<Member>,
    /// How many more disks can fail without losing data, in the worst part
    /// of the array (rebuilding members count as unavailable). Zero means
    /// unprotected; `None` means data is already lost.
    pub spare_redundancy: Option<usize>,
}

/// Why the array could not be assembled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AssemblyError {
    /// No Paritas disks (of the requested array) were found.
    NothingFound,
    /// Disks from several arrays were found and none was requested.
    MultipleArrays(Vec<Uuid>),
    /// Two disks claim the same member UUID (for example, a cloned disk).
    DuplicateDisk(Uuid),
    /// Two superblocks of the newest generation disagree.
    Conflict {
        /// The generation in question.
        generation: u64,
    },
}

impl fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AssemblyError::NothingFound => f.write_str("no array disks found"),
            AssemblyError::MultipleArrays(ids) => {
                write!(f, "disks from {} arrays found; choose one", ids.len())
            }
            AssemblyError::DuplicateDisk(u) => write!(f, "two disks claim member UUID {u}"),
            AssemblyError::Conflict { generation } => write!(
                f,
                "disks disagree about the array's state at generation {generation}"
            ),
        }
    }
}

impl std::error::Error for AssemblyError {}

/// The array-wide part of a superblock, ignoring which disk it is stored on.
fn shared_state(sb: &Superblock) -> (Uuid, u64, u64, bool, Vec<String>) {
    let mut members: Vec<String> = sb.members.iter().map(|m| format!("{m:?}")).collect();
    members.sort();
    (
        sb.array_uuid,
        sb.generation,
        sb.region_size,
        sb.clean,
        members,
    )
}

/// Assembles an array from the disks found. If `array` is given, disks from
/// other arrays are treated as foreign; otherwise all disks must belong to one.
pub fn assemble<D>(
    found: Vec<Found<D>>,
    array: Option<Uuid>,
) -> Result<Assembly<D>, AssemblyError> {
    let array = match array {
        Some(a) => a,
        None => {
            let ids: BTreeSet<Uuid> = found.iter().map(|f| f.superblock.array_uuid).collect();
            match ids.len() {
                0 => return Err(AssemblyError::NothingFound),
                1 => *ids.first().unwrap(),
                _ => return Err(AssemblyError::MultipleArrays(ids.into_iter().collect())),
            }
        }
    };

    let (ours, theirs): (Vec<_>, Vec<_>) = found
        .into_iter()
        .partition(|f| f.superblock.array_uuid == array);
    let mut foreign: Vec<D> = theirs.into_iter().map(|f| f.disk).collect();
    let newest = ours
        .iter()
        .map(|f| f.superblock.generation)
        .max()
        .ok_or(AssemblyError::NothingFound)?;

    let mut seen = BTreeSet::new();
    for f in &ours {
        if !seen.insert(f.superblock.member_uuid) {
            return Err(AssemblyError::DuplicateDisk(f.superblock.member_uuid));
        }
    }
    let authoritative = ours
        .iter()
        .find(|f| f.superblock.generation == newest)
        .map(|f| f.superblock.clone())
        .unwrap();
    if ours
        .iter()
        .filter(|f| f.superblock.generation == newest)
        .any(|f| shared_state(&f.superblock) != shared_state(&authoritative))
    {
        return Err(AssemblyError::Conflict { generation: newest });
    }

    let mut present = BTreeMap::new();
    let mut stale = BTreeMap::new();
    let mut behind = Vec::new();
    for f in ours {
        let entry = authoritative
            .members
            .iter()
            .find(|m| m.uuid == f.superblock.member_uuid);
        match entry {
            None => foreign.push(f.disk),
            Some(e) if e.state.is_missing() => {
                stale.insert(e.member, f.disk);
            }
            Some(e) => {
                if f.superblock.generation < newest {
                    behind.push(e.member);
                }
                present.insert(e.member, f.disk);
            }
        }
    }
    behind.sort_unstable();
    let missing = authoritative
        .members
        .iter()
        .map(|m| m.member)
        .filter(|m| !present.contains_key(m) && !stale.contains_key(m))
        .collect();

    Ok(Assembly {
        superblock: authoritative,
        present,
        stale,
        behind,
        missing,
        foreign,
    })
}

impl<D> Assembly<D> {
    /// Whether the array was stopped cleanly last time. If not, dirty regions
    /// need their parity resynchronised.
    pub fn was_clean(&self) -> bool {
        self.superblock.clean
    }

    /// The superblock to write to every present member when starting the
    /// array: next generation, not clean, and every member that is not
    /// present marked missing ([`on_failure`](crate::format::superblock::MemberState::on_failure)). `member_uuid` is
    /// left as found; set it per disk when writing.
    pub fn next_superblock(&self) -> Superblock {
        let mut sb = self.superblock.clone();
        sb.generation += 1;
        sb.clean = false;
        for m in &mut sb.members {
            if !self.present.contains_key(&m.member) {
                let state = m.state.on_failure();
                if !state.has_checkpoint() {
                    m.checkpoint = 0;
                }
                m.state = state;
            }
        }
        sb
    }

    /// The array's protection level after starting.
    pub fn health(&self) -> Health {
        health_of(&self.next_superblock())
    }
}

/// The protection level of an array described by `sb`.
pub fn health_of(sb: &Superblock) -> Health {
    let view = ArrayView::new(sb);
    let state = |m: Member| view.entry(m).map(|e| e.state);
    let missing = |m: Member| state(m).is_some_and(MemberState::is_missing);
    let unavailable_data: Vec<usize> = view
        .data_slots()
        .filter(|&s| missing(Member::Data(s)))
        .collect();
    let unavailable_parity: Vec<usize> = view
        .parity_rows()
        .filter(|&r| missing(Member::Parity(r)))
        .collect();
    let rebuilding: Vec<Member> = view
        .data_slots()
        .map(Member::Data)
        .chain(view.parity_rows().map(Member::Parity))
        .filter(|&m| state(m) == Some(MemberState::Rebuilding))
        .collect();
    let rebuilding_parity = rebuilding
        .iter()
        .filter(|m| matches!(m, Member::Parity(_)))
        .count();
    let rebuilding_data = rebuilding.len() - rebuilding_parity;
    let parity_left = view.parity_rows().count() - unavailable_parity.len() - rebuilding_parity;
    let spare_redundancy = parity_left.checked_sub(unavailable_data.len() + rebuilding_data);
    Health {
        unavailable_data,
        unavailable_parity,
        rebuilding,
        spare_redundancy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::format::superblock::{MemberEntry, MemberState};

    fn uuid(n: u8) -> Uuid {
        Uuid([n; 16])
    }

    /// Array 0xAA: data slots 0–2, P, Q; disk n has member UUID n.
    fn superblock(on: u8, generation: u64) -> Superblock {
        let members = [
            Member::Data(0),
            Member::Data(1),
            Member::Data(2),
            Member::Parity(0),
            Member::Parity(1),
        ]
        .iter()
        .enumerate()
        .map(|(n, &member)| MemberEntry {
            uuid: uuid(n as u8 + 1),
            member,
            state: MemberState::Active,
            data_region_bytes: 1 << 30,
            checkpoint: 0,
        })
        .collect();
        Superblock {
            array_uuid: uuid(0xAA),
            member_uuid: uuid(on),
            generation,
            region_size: 64 << 20,
            clean: true,
            block_size: 0,
            members,
        }
    }

    fn found(disk: &'static str, sb: Superblock) -> Found<&'static str> {
        Found {
            disk,
            superblock: sb,
        }
    }

    fn healthy() -> Vec<Found<&'static str>> {
        (1..=5)
            .map(|n| {
                found(
                    ["", "sda", "sdb", "sdc", "sdd", "sde"][n as usize],
                    superblock(n, 7),
                )
            })
            .collect()
    }

    #[test]
    fn all_present() {
        let a = assemble(healthy(), None).unwrap();
        assert_eq!(a.present.len(), 5);
        assert!(a.stale.is_empty() && a.missing.is_empty() && a.foreign.is_empty());
        assert!(a.was_clean());
        let next = a.next_superblock();
        assert_eq!((next.generation, next.clean), (8, false));
        assert_eq!(a.health().spare_redundancy, Some(2));
    }

    #[test]
    fn missing_disks() {
        let mut disks = healthy();
        disks.remove(1); // Data(1) not found
        disks.remove(2); // P not found
        let a = assemble(disks, None).unwrap();
        assert_eq!(a.missing, vec![Member::Data(1), Member::Parity(0)]);
        let next = a.next_superblock();
        let state = |m| next.members.iter().find(|e| e.member == m).unwrap().state;
        assert_eq!(state(Member::Data(1)), MemberState::Missing);
        assert_eq!(state(Member::Parity(0)), MemberState::Missing);
        assert_eq!(state(Member::Data(0)), MemberState::Active);
        let h = a.health();
        assert_eq!(h.unavailable_data, vec![1]);
        assert_eq!(h.unavailable_parity, vec![0]);
        assert_eq!(h.spare_redundancy, Some(0));
    }

    #[test]
    fn rebuilding_counts_against_redundancy() {
        let mut disks = healthy();
        for d in &mut disks {
            for m in &mut d.superblock.members {
                if m.member == Member::Parity(1) || m.member == Member::Data(0) {
                    m.state = MemberState::Rebuilding;
                }
            }
        }
        let h = assemble(disks, None).unwrap().health();
        assert_eq!(h.rebuilding, vec![Member::Data(0), Member::Parity(1)]);
        assert!(h.unavailable_data.is_empty() && h.unavailable_parity.is_empty());
        assert_eq!(h.spare_redundancy, Some(0));
    }

    /// A crash during a superblock update leaves some disks a generation
    /// behind. They received every write, so they are present, not stale.
    #[test]
    fn interrupted_superblock_update() {
        let mut disks = healthy();
        disks[3].superblock = superblock(4, 6);
        let a = assemble(disks, None).unwrap();
        assert!(a.stale.is_empty());
        assert_eq!(a.present.len(), 5);
        assert_eq!(a.behind, vec![Member::Parity(0)]);
    }

    #[test]
    fn folding_disk_keeps_its_checkpoint_when_missing() {
        let mut disks = healthy();
        for d in &mut disks {
            d.superblock.members[2].state = MemberState::FoldingIn;
            d.superblock.members[2].checkpoint = 128 << 20;
        }
        disks.remove(2); // Data(2) not found
        let next = assemble(disks, None).unwrap().next_superblock();
        let e = next
            .members
            .iter()
            .find(|e| e.member == Member::Data(2))
            .unwrap();
        assert_eq!(
            (e.state, e.checkpoint),
            (MemberState::MissingFoldingIn, 128 << 20)
        );
        next.validate().unwrap();
    }

    #[test]
    fn returning_disk_stays_missing() {
        // The newest table already lists Data(0) as missing; the disk is back
        // with an old superblock. It must not be trusted.
        let mut disks = healthy();
        for d in &mut disks {
            d.superblock.members[0].state = MemberState::Missing;
            d.superblock.generation = 9;
        }
        disks[0].superblock = superblock(1, 7);
        let a = assemble(disks, None).unwrap();
        assert!(a.stale.contains_key(&Member::Data(0)));
        assert_eq!(a.health().unavailable_data, vec![0]);
    }

    #[test]
    fn data_lost() {
        let disks: Vec<_> = healthy().into_iter().skip(3).collect(); // only P and Q
        let a = assemble(disks, None).unwrap();
        assert_eq!(a.health().spare_redundancy, None);
    }

    #[test]
    fn foreign_and_multiple_arrays() {
        let mut other = superblock(9, 1);
        other.array_uuid = uuid(0xBB);
        other.members[0].uuid = uuid(9);
        let mut disks = healthy();
        disks.push(found("sdz", other));
        assert_eq!(
            assemble(disks.clone(), None),
            Err(AssemblyError::MultipleArrays(vec![uuid(0xAA), uuid(0xBB)]))
        );
        let a = assemble(disks, Some(uuid(0xAA))).unwrap();
        assert_eq!(a.foreign, vec!["sdz"]);

        // A disk of this array that is no longer in its table.
        let mut disks = healthy();
        disks.push(found("sdy", superblock(42, 3)));
        assert_eq!(assemble(disks, None).unwrap().foreign, vec!["sdy"]);
    }

    #[test]
    fn errors() {
        assert_eq!(
            assemble::<&str>(vec![], None),
            Err(AssemblyError::NothingFound)
        );
        assert_eq!(
            assemble(healthy(), Some(uuid(0xCC))),
            Err(AssemblyError::NothingFound)
        );
        let mut disks = healthy();
        disks.push(found("clone", superblock(1, 7)));
        assert_eq!(
            assemble(disks, None),
            Err(AssemblyError::DuplicateDisk(uuid(1)))
        );
        let mut disks = healthy();
        disks[4].superblock.clean = false;
        assert_eq!(
            assemble(disks, None),
            Err(AssemblyError::Conflict { generation: 7 })
        );
    }
}
