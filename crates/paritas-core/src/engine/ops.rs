//! Long-running member operations (design doc §7–8).
//!
//! Rebuild, fold-in, fold-out and parity check all work the same way: the
//! daemon repeatedly takes the next region-sized step, runs it under a stripe
//! lock, then advances and persists the checkpoint. Steps run while the
//! array is in use; [`ArrayView`] keeps reads and writes correct on both
//! sides of the checkpoint.
//!
//! # Crash safety
//!
//! A step must be treated like a write: **mark its range dirty in the
//! bitmap, and persist the bitmap, before running it.** After a crash, dirty
//! regions are resynchronised ([`CheckPolicy::RewriteParity`]) using the last
//! persisted checkpoint before the operation resumes. This matters for
//! folding, which XORs a disk into or out of parity: repeating a fold step
//! without the resync would undo it. Rebuild steps are naturally idempotent.
//!
//! # Starting and finishing
//!
//! [`start_rebuild`], [`start_fold_in`], [`start_parity_add`] and
//! [`start_fold_out`] change the
//! member table; [`advance`] moves the checkpoint and, at the end, completes
//! the operation. Each change must be persisted as a new superblock
//! generation. These functions check the operation's own preconditions;
//! [`Superblock::validate`] checks the whole table before it is written.

use super::ArrayView;
use super::exec::{ExecError, MemberIo, reconstruct_all};
use crate::coefficients::{MAX_DATA_SLOTS, MAX_PARITY, coefficient};
use crate::format::Uuid;
use crate::format::superblock::{MemberEntry, MemberState, Superblock};
use crate::gf;
use crate::parity;
use crate::recovery::Member;
use std::collections::BTreeMap;
use std::fmt;
use std::ops::Range;

/// Why an operation could not be started or advanced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OpError {
    /// The member is not in the array.
    NotInArray(Member),
    /// The member is not in the state the operation needs.
    WrongState {
        /// The member.
        member: Member,
        /// Its current state.
        state: MemberState,
    },
    /// The data slot is already in use or out of range.
    SlotUnavailable(usize),
    /// The parity row is already in use, out of range, or not the next one.
    RowUnavailable(usize),
    /// The replacement disk is too small.
    TooSmall {
        /// Bytes needed.
        needed: u64,
        /// Bytes offered.
        offered: u64,
    },
    /// The checkpoint would move backwards, past the end, or off a region boundary.
    BadCheckpoint(u64),
}

impl fmt::Display for OpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OpError::NotInArray(m) => write!(f, "{m} is not in the array"),
            OpError::WrongState { member, state } => {
                write!(f, "{member} is {state:?}, which does not allow this")
            }
            OpError::SlotUnavailable(s) => write!(f, "data slot {s} is in use or out of range"),
            OpError::RowUnavailable(r) => write!(
                f,
                "parity row {r} is in use, out of range, or not the next one"
            ),
            OpError::TooSmall { needed, offered } => {
                write!(f, "disk offers {offered} bytes but {needed} are needed")
            }
            OpError::BadCheckpoint(c) => write!(f, "invalid checkpoint {c}"),
        }
    }
}

impl std::error::Error for OpError {}

fn entry_mut(sb: &mut Superblock, member: Member) -> Result<&mut MemberEntry, OpError> {
    sb.members
        .iter_mut()
        .find(|e| e.member == member)
        .ok_or(OpError::NotInArray(member))
}

/// Starts rebuilding a missing member onto a new disk.
///
/// `disk_bytes` is the new disk's data region size. A data disk keeps its
/// existing size (the filesystem's size); growing it is a separate step. A
/// parity disk takes the new size, which may be larger (a parity swap).
pub fn start_rebuild(
    sb: &mut Superblock,
    member: Member,
    new_uuid: Uuid,
    disk_bytes: u64,
) -> Result<(), OpError> {
    let e = entry_mut(sb, member)?;
    if e.state != MemberState::Missing {
        return Err(OpError::WrongState {
            member,
            state: e.state,
        });
    }
    if disk_bytes < e.data_region_bytes {
        return Err(OpError::TooSmall {
            needed: e.data_region_bytes,
            offered: disk_bytes,
        });
    }
    e.uuid = new_uuid;
    e.state = MemberState::Rebuilding;
    e.checkpoint = 0;
    if let Member::Parity(_) = member {
        e.data_region_bytes = disk_bytes;
    }
    Ok(())
}

/// Starts folding a new data disk into the array in slot `slot`.
pub fn start_fold_in(
    sb: &mut Superblock,
    slot: usize,
    uuid: Uuid,
    data_region_bytes: u64,
) -> Result<(), OpError> {
    let member = Member::Data(slot);
    if slot >= MAX_DATA_SLOTS || sb.members.iter().any(|e| e.member == member) {
        return Err(OpError::SlotUnavailable(slot));
    }
    sb.members.push(MemberEntry {
        uuid,
        member,
        state: MemberState::FoldingIn,
        data_region_bytes,
        checkpoint: 0,
    });
    Ok(())
}

/// Adds a new parity row `row`, the next after the existing ones, on a new
/// disk with a data region of `data_region_bytes`. It starts `rebuilding`
/// from zero, as a replaced parity disk does: computed from the data disks
/// in the background, and covering nothing until then. It must be at least
/// as large as every data disk.
pub fn start_parity_add(
    sb: &mut Superblock,
    row: usize,
    uuid: Uuid,
    data_region_bytes: u64,
) -> Result<(), OpError> {
    let rows = sb
        .members
        .iter()
        .filter(|e| matches!(e.member, Member::Parity(_)))
        .count();
    let member = Member::Parity(row);
    if row >= MAX_PARITY || row != rows || sb.members.iter().any(|e| e.member == member) {
        return Err(OpError::RowUnavailable(row));
    }
    let largest_data = sb
        .members
        .iter()
        .filter(|e| matches!(e.member, Member::Data(_)))
        .map(|e| e.data_region_bytes)
        .max()
        .unwrap_or(0);
    if data_region_bytes < largest_data {
        return Err(OpError::TooSmall {
            needed: largest_data,
            offered: data_region_bytes,
        });
    }
    sb.members.push(MemberEntry {
        uuid,
        member,
        state: MemberState::Rebuilding,
        data_region_bytes,
        checkpoint: 0,
    });
    Ok(())
}

/// Starts folding data slot `slot` out of the array. Its filesystem stays
/// intact. A missing disk can be taken out too (see [`leave_step`]): what
/// was on it, emulated until then, is given up.
pub fn start_fold_out(sb: &mut Superblock, slot: usize) -> Result<(), OpError> {
    let member = Member::Data(slot);
    let e = entry_mut(sb, member)?;
    e.state = match e.state {
        MemberState::Active => MemberState::FoldingOut,
        MemberState::Missing => MemberState::MissingFoldingOut,
        state => return Err(OpError::WrongState { member, state }),
    };
    e.checkpoint = 0;
    Ok(())
}

/// Whether a member in this state has an operation that can go on.
fn in_progress(state: MemberState) -> bool {
    matches!(
        state,
        MemberState::Rebuilding
            | MemberState::FoldingIn
            | MemberState::FoldingOut
            | MemberState::MissingFoldingOut
    )
}

/// The next range to process for `member`'s operation: one region from its
/// checkpoint, or `None` if it has no operation in progress or is missing
/// (other than one being taken out: see [`leave_step`]).
pub fn next_step(view: &ArrayView, member: Member, region_size: u64) -> Option<Range<u64>> {
    let e = view.entry(member)?;
    (in_progress(e.state) && e.checkpoint < e.data_region_bytes)
        .then(|| e.checkpoint..(e.checkpoint + region_size).min(e.data_region_bytes))
}

/// Whether an operation is still running after [`advance`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Progress {
    /// More steps remain.
    InProgress,
    /// The operation finished. The member is active, or removed after a fold-out.
    Done,
}

/// Moves `member`'s checkpoint to `to` after a step completed, finishing the
/// operation if `to` is the end of its data region.
pub fn advance(sb: &mut Superblock, member: Member, to: u64) -> Result<Progress, OpError> {
    let region_size = sb.region_size;
    let e = entry_mut(sb, member)?;
    if !in_progress(e.state) {
        return Err(OpError::WrongState {
            member,
            state: e.state,
        });
    }
    let end = e.data_region_bytes;
    if to <= e.checkpoint || to > end || (to != end && to % region_size != 0) {
        return Err(OpError::BadCheckpoint(to));
    }
    if to < end {
        e.checkpoint = to;
        return Ok(Progress::InProgress);
    }
    if matches!(
        e.state,
        MemberState::FoldingOut | MemberState::MissingFoldingOut
    ) {
        sb.members.retain(|e| e.member != member);
    } else {
        e.state = MemberState::Active;
        e.checkpoint = 0;
    }
    Ok(Progress::Done)
}

/// Why a step failed.
#[derive(Debug, PartialEq, Eq)]
pub enum StepError<E> {
    /// A member read or write failed.
    Io(E),
    /// Too many members are lost to reconstruct this range.
    Unrecoverable(Range<u64>),
    /// The member is not in a state this step applies to.
    WrongState(Member),
}

impl<E> From<ExecError<E>> for StepError<E> {
    fn from(e: ExecError<E>) -> Self {
        match e {
            ExecError::Io(e) => StepError::Io(e),
            ExecError::Unavailable(r) => StepError::Unrecoverable(r),
        }
    }
}

fn read_vec<I: MemberIo>(
    io: &mut I,
    m: Member,
    r: &Range<u64>,
) -> Result<Vec<u8>, StepError<I::Error>> {
    let mut buf = vec![0u8; (r.end - r.start) as usize];
    io.read(m, r.start, &mut buf).map_err(StepError::Io)?;
    Ok(buf)
}

/// Rebuilds `range` of one or more rebuilding members (data or parity) from
/// the others, reading each source once. Every member must be rebuilding,
/// and `range` must be its next step (see [`next_step`]), so the same range
/// for all of them.
pub fn rebuild_step<I: MemberIo>(
    io: &mut I,
    view: &ArrayView,
    members: &[Member],
    range: Range<u64>,
) -> Result<(), StepError<I::Error>> {
    for &member in members {
        if view.entry(member).map(|e| e.state) != Some(MemberState::Rebuilding) {
            return Err(StepError::WrongState(member));
        }
    }
    reconstruct_range(io, view, members, range)
}

/// Rebuilds `range` of `members` (data or parity) from the others, in any
/// state: they are treated as lost, and every other member as `view` says.
/// For bringing back a member that is out of date in `range` only.
pub fn reconstruct_range<I: MemberIo>(
    io: &mut I,
    view: &ArrayView,
    members: &[Member],
    range: Range<u64>,
) -> Result<(), StepError<I::Error>> {
    for seg in view.segments(range) {
        let plan = view
            .reconstruction_of_all(members, seg.start)
            .ok_or_else(|| StepError::Unrecoverable(seg.clone()))?;
        let outputs = reconstruct_all(io, &plan, &seg)?;
        for (lost, bytes) in plan.lost().iter().zip(&outputs) {
            if members.contains(lost) {
                io.write(*lost, seg.start, bytes).map_err(StepError::Io)?;
            }
        }
    }
    Ok(())
}

/// Folds `range` of a folding data disk into (or out of) every valid parity
/// row: `parity ^= c · data`. The same operation does both, because the
/// checkpoint's meaning flips the disk's membership either way.
pub fn fold_step<I: MemberIo>(
    io: &mut I,
    view: &ArrayView,
    slot: usize,
    range: Range<u64>,
) -> Result<(), StepError<I::Error>> {
    let member = Member::Data(slot);
    if !matches!(
        view.entry(member).map(|e| e.state),
        Some(MemberState::FoldingIn | MemberState::FoldingOut)
    ) {
        return Err(StepError::WrongState(member));
    }
    for seg in view.segments(range) {
        let rows: Vec<usize> = view
            .parity_rows()
            .filter(|&r| view.readable(Member::Parity(r), seg.start))
            .collect();
        if rows.is_empty() {
            continue;
        }
        let data = read_vec(io, member, &seg)?;
        for row in rows {
            let mut p = read_vec(io, Member::Parity(row), &seg)?;
            parity::apply_delta(&mut p, coefficient(row, slot), &data);
            io.write(Member::Parity(row), seg.start, &p)
                .map_err(StepError::Io)?;
        }
    }
    Ok(())
}

/// Takes `range` of a missing data disk out of parity: every valid parity
/// row is computed anew from the other data disks. As it does not build on
/// what parity holds, repeating it (after a crash part-way) does no harm,
/// and it puts right parity that was in doubt there. Every other data disk
/// in parity there must be readable.
pub fn leave_step<I: MemberIo>(
    io: &mut I,
    view: &ArrayView,
    slot: usize,
    range: Range<u64>,
) -> Result<(), StepError<I::Error>> {
    let member = Member::Data(slot);
    if view.entry(member).map(|e| e.state) != Some(MemberState::MissingFoldingOut) {
        return Err(StepError::WrongState(member));
    }
    for seg in view.segments(range) {
        let others: Vec<usize> = view
            .data_slots()
            .filter(|&s| s != slot && view.in_parity(s, seg.start))
            .collect();
        if others
            .iter()
            .any(|&s| !view.readable(Member::Data(s), seg.start))
        {
            return Err(StepError::Unrecoverable(seg));
        }
        let rows: Vec<usize> = view
            .parity_rows()
            .filter(|&r| view.readable(Member::Parity(r), seg.start))
            .collect();
        let mut parity = vec![vec![0u8; (seg.end - seg.start) as usize]; rows.len()];
        for s in others {
            let data = read_vec(io, Member::Data(s), &seg)?;
            for (row, p) in rows.iter().zip(&mut parity) {
                parity::apply_delta(p, coefficient(*row, s), &data);
            }
        }
        for (row, p) in rows.iter().zip(&parity) {
            io.write(Member::Parity(*row), seg.start, p)
                .map_err(StepError::Io)?;
        }
    }
    Ok(())
}

/// What a parity check does about mismatches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckPolicy {
    /// Count and attribute mismatches; change nothing.
    Report,
    /// Rewrite parity to match the data. Used to resync dirty regions after a crash.
    RewriteParity,
    /// Repair the member identified as corrupt where possible (data or
    /// parity); elsewhere rewrite parity to match the data.
    Repair,
}

/// What a parity check found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// Bytes of offset range checked against at least one parity row.
    pub checked: u64,
    /// Offsets where stored parity disagreed with the data.
    pub mismatched: u64,
    /// Mismatched offsets attributed to a single corrupt member.
    pub attributed: BTreeMap<Member, u64>,
    /// Mismatched offsets that could not be attributed.
    pub unattributed: u64,
    /// Ranges that could not be checked because data disks in parity there
    /// are unreadable.
    pub skipped: Vec<Range<u64>>,
    /// Where the mismatches are, the first [`MOST_PLACES`] places, and the
    /// member each points to. Those close together are one.
    pub places: Vec<(Range<u64>, Option<Member>)>,
    /// Whether there are more places than those.
    pub more_places: bool,
}

/// The most places of mismatches a report names.
pub const MOST_PLACES: usize = 128;
/// Mismatches no further apart than this (a filesystem's block) are at one
/// place.
const SAME_PLACE: u64 = 4096;

impl CheckReport {
    /// Notes that `range` does not match, and which member that points to.
    fn note(&mut self, range: Range<u64>, who: Option<Member>) {
        // Members alternate where several are wrong at once.
        let near = self.places.iter_mut().rev().take(4).find(|(r, w)| {
            *w == who && range.start >= r.start && range.start <= r.end + SAME_PLACE
        });
        if let Some((r, _)) = near {
            r.end = r.end.max(range.end);
        } else if self.places.len() < MOST_PLACES {
            self.places.push((range, who));
        } else {
            self.more_places = true;
        }
    }

    /// Adds another report's counts to this one.
    pub fn merge(&mut self, other: CheckReport) {
        self.checked += other.checked;
        self.mismatched += other.mismatched;
        self.unattributed += other.unattributed;
        for (m, n) in other.attributed {
            *self.attributed.entry(m).or_default() += n;
        }
        self.skipped.extend(other.skipped);
        for (range, who) in other.places {
            self.note(range, who);
        }
        self.more_places |= other.more_places;
    }
}

/// Which member a mismatch at one offset points to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Diagnosis {
    /// One parity row is wrong.
    Parity(usize),
    /// One data disk is wrong; XOR this value into it to correct it.
    Data(usize, u8),
    /// No single member explains the mismatch.
    Unknown,
}

/// Diagnoses one mismatched offset from its syndromes: `syndromes[i]` is
/// stored ⊕ expected for parity row `rows[i]`, over data slots `slots`.
///
/// Assumes at most one member is corrupt at this offset. One wrong parity
/// row shows as a single non-zero syndrome. One wrong data byte, off by `e`,
/// shows as `syndrome_r = c(r, j) · e` in every row; with two or more rows
/// that identifies `j` (ADR 0004 makes the coefficients distinct).
pub fn diagnose(rows: &[usize], syndromes: &[u8], slots: &[usize]) -> Diagnosis {
    let nonzero: Vec<usize> = (0..rows.len()).filter(|&i| syndromes[i] != 0).collect();
    if rows.len() < 2 || nonzero.is_empty() {
        return Diagnosis::Unknown;
    }
    if nonzero.len() == 1 {
        return Diagnosis::Parity(rows[nonzero[0]]);
    }
    if nonzero.len() != rows.len() {
        return Diagnosis::Unknown;
    }
    let mut found = None;
    for &j in slots {
        let e = gf::div(syndromes[0], coefficient(rows[0], j));
        if rows
            .iter()
            .zip(syndromes)
            .all(|(&r, &s)| gf::mul(coefficient(r, j), e) == s)
        {
            if found.is_some() {
                return Diagnosis::Unknown;
            }
            found = Some((j, e));
        }
    }
    found.map_or(Diagnosis::Unknown, |(j, e)| Diagnosis::Data(j, e))
}

/// Checks (and, per `policy`, corrects) parity over `range`.
pub fn check_step<I: MemberIo>(
    io: &mut I,
    view: &ArrayView,
    range: Range<u64>,
    policy: CheckPolicy,
) -> Result<CheckReport, StepError<I::Error>> {
    let mut report = CheckReport::default();
    for seg in view.segments(range) {
        let at = seg.start;
        let slots: Vec<usize> = view
            .data_slots()
            .filter(|&s| view.in_parity(s, at))
            .collect();
        if slots.iter().any(|&s| !view.readable(Member::Data(s), at)) {
            report.skipped.push(seg);
            continue;
        }
        let rows: Vec<usize> = view
            .parity_rows()
            .filter(|&r| view.readable(Member::Parity(r), at))
            .collect();
        if rows.is_empty() {
            continue;
        }
        report.checked += seg.end - seg.start;

        let mut data: Vec<Vec<u8>> = slots
            .iter()
            .map(|&s| read_vec(io, Member::Data(s), &seg))
            .collect::<Result<_, _>>()?;
        let stored: Vec<Vec<u8>> = rows
            .iter()
            .map(|&r| read_vec(io, Member::Parity(r), &seg))
            .collect::<Result<_, _>>()?;
        let len = (seg.end - seg.start) as usize;
        let expected = |data: &[Vec<u8>]| -> Vec<Vec<u8>> {
            rows.iter()
                .map(|&r| {
                    let coeffs: Vec<u8> = slots.iter().map(|&s| coefficient(r, s)).collect();
                    let refs: Vec<&[u8]> = data.iter().map(Vec::as_slice).collect();
                    let mut out = vec![0u8; len];
                    parity::compute_row(&coeffs, &refs, &mut out);
                    out
                })
                .collect()
        };
        let mut want = expected(&data);

        let mut data_changed = vec![false; slots.len()];
        let mut syndromes = vec![0u8; rows.len()];
        for i in 0..len {
            for (k, s) in syndromes.iter_mut().enumerate() {
                *s = stored[k][i] ^ want[k][i];
            }
            if syndromes.iter().all(|&s| s == 0) {
                continue;
            }
            report.mismatched += 1;
            let found = diagnose(&rows, &syndromes, &slots);
            let here = at + i as u64;
            let who = match found {
                Diagnosis::Parity(r) => Some(Member::Parity(r)),
                Diagnosis::Data(j, _) => Some(Member::Data(j)),
                Diagnosis::Unknown => None,
            };
            report.note(here..here + 1, who);
            match found {
                Diagnosis::Parity(r) => {
                    *report.attributed.entry(Member::Parity(r)).or_default() += 1
                }
                Diagnosis::Data(j, e) => {
                    *report.attributed.entry(Member::Data(j)).or_default() += 1;
                    if policy == CheckPolicy::Repair {
                        let k = slots.iter().position(|&s| s == j).unwrap();
                        data[k][i] ^= e;
                        data_changed[k] = true;
                    }
                }
                Diagnosis::Unknown => report.unattributed += 1,
            }
        }

        if policy == CheckPolicy::Report {
            continue;
        }
        for (k, &s) in slots.iter().enumerate() {
            if data_changed[k] {
                io.write(Member::Data(s), at, &data[k])
                    .map_err(StepError::Io)?;
            }
        }
        if data_changed.iter().any(|&c| c) {
            want = expected(&data);
        }
        for (k, &r) in rows.iter().enumerate() {
            if stored[k] != want[k] {
                io.write(Member::Parity(r), at, &want[k])
                    .map_err(StepError::Io)?;
            }
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::exec::tests::{MemArray, mode, random_array};
    use crate::engine::tests::entry;
    use proptest::prelude::*;

    fn superblock(members: Vec<MemberEntry>, region_size: u64) -> Superblock {
        Superblock {
            array_uuid: Uuid([9; 16]),
            member_uuid: members[0].uuid,
            generation: 1,
            region_size,
            clean: false,
            block_size: 0,
            members,
        }
    }

    fn uuid(n: u8) -> Uuid {
        Uuid([0xF0, n, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7])
    }

    #[test]
    fn places_of_mismatches() {
        let (d1, p) = (Some(Member::Data(1)), Some(Member::Parity(0)));
        let mut r = CheckReport::default();
        // Close together they are one place, each member its own.
        for at in [100, 101, 3000, 9000] {
            r.note(at..at + 1, d1);
            r.note(at..at + 1, p);
        }
        let places = [
            (100..3001, d1),
            (100..3001, p),
            (9000..9001, d1),
            (9000..9001, p),
        ];
        assert_eq!(r.places, places);
        // Another report going on at the end of this one.
        let mut next = CheckReport::default();
        next.note(9500..9501, p);
        next.note(50_000..50_001, None);
        r.merge(next);
        assert_eq!(r.places[3], (9000..9501, p));
        assert_eq!(r.places.len(), 5);
        // Only so many are named.
        for n in 0..200 {
            r.note(n * 100_000 + 1_000_000..n * 100_000 + 1_000_001, None);
        }
        assert!(r.places.len() == MOST_PLACES && r.more_places);
    }

    #[test]
    fn starting_operations() {
        use MemberState::*;
        let mut sb = superblock(
            vec![
                entry(Member::Data(0), 100, Active, 0),
                entry(Member::Data(1), 100, Missing, 0),
                entry(Member::Parity(0), 120, Missing, 0),
            ],
            16,
        );
        assert_eq!(
            start_rebuild(&mut sb, Member::Data(0), uuid(1), 100),
            Err(OpError::WrongState {
                member: Member::Data(0),
                state: Active
            })
        );
        assert_eq!(
            start_rebuild(&mut sb, Member::Data(1), uuid(1), 99),
            Err(OpError::TooSmall {
                needed: 100,
                offered: 99
            })
        );
        start_rebuild(&mut sb, Member::Data(1), uuid(1), 500).unwrap();
        let e = sb.members[1];
        assert_eq!(
            (e.state, e.uuid, e.data_region_bytes),
            (Rebuilding, uuid(1), 100)
        );
        // A parity disk takes the new, larger size.
        start_rebuild(&mut sb, Member::Parity(0), uuid(2), 200).unwrap();
        assert_eq!(sb.members[2].data_region_bytes, 200);

        assert_eq!(
            start_fold_in(&mut sb, 0, uuid(3), 50),
            Err(OpError::SlotUnavailable(0))
        );
        assert_eq!(
            start_fold_in(&mut sb, MAX_DATA_SLOTS, uuid(3), 50),
            Err(OpError::SlotUnavailable(MAX_DATA_SLOTS))
        );
        start_fold_in(&mut sb, 7, uuid(3), 50).unwrap();
        // A new parity row: the next one only, and as large as every data disk.
        assert_eq!(
            start_parity_add(&mut sb, 2, uuid(4), 200),
            Err(OpError::RowUnavailable(2))
        );
        assert_eq!(
            start_parity_add(&mut sb, 0, uuid(4), 200),
            Err(OpError::RowUnavailable(0))
        );
        assert_eq!(
            start_parity_add(&mut sb, 1, uuid(4), 99),
            Err(OpError::TooSmall {
                needed: 100,
                offered: 99
            })
        );
        start_parity_add(&mut sb, 1, uuid(4), 100).unwrap();
        let q = sb.members.last().unwrap();
        assert_eq!(
            (q.member, q.state, q.checkpoint, q.data_region_bytes),
            (Member::Parity(1), Rebuilding, 0, 100)
        );
        start_fold_out(&mut sb, 0).unwrap();
        assert_eq!(
            start_fold_out(&mut sb, 7),
            Err(OpError::WrongState {
                member: Member::Data(7),
                state: FoldingIn
            })
        );
    }

    #[test]
    fn advancing() {
        use MemberState::*;
        let mut sb = superblock(
            vec![
                entry(Member::Data(0), 40, FoldingOut, 0),
                entry(Member::Data(1), 40, Rebuilding, 0),
                entry(Member::Parity(0), 40, Active, 0),
            ],
            16,
        );
        let view = ArrayView::new(&sb);
        assert_eq!(next_step(&view, Member::Data(1), 16), Some(0..16));
        assert_eq!(next_step(&view, Member::Parity(0), 16), None);
        assert_eq!(
            advance(&mut sb, Member::Data(1), 10),
            Err(OpError::BadCheckpoint(10))
        );
        assert_eq!(
            advance(&mut sb, Member::Data(1), 48),
            Err(OpError::BadCheckpoint(48))
        );
        assert_eq!(
            advance(&mut sb, Member::Data(1), 32),
            Ok(Progress::InProgress)
        );
        assert_eq!(
            advance(&mut sb, Member::Data(1), 16),
            Err(OpError::BadCheckpoint(16))
        );
        assert_eq!(
            next_step(&ArrayView::new(&sb), Member::Data(1), 16),
            Some(32..40)
        );
        assert_eq!(advance(&mut sb, Member::Data(1), 40), Ok(Progress::Done));
        assert_eq!(sb.members[1].state, Active);
        assert_eq!(advance(&mut sb, Member::Data(0), 40), Ok(Progress::Done));
        assert!(
            sb.members.iter().all(|e| e.member != Member::Data(0)),
            "fold-out removes"
        );
        assert!(matches!(
            advance(&mut sb, Member::Parity(0), 16),
            Err(OpError::WrongState { .. })
        ));
    }

    #[test]
    fn diagnosis() {
        let rows = [0, 1, 2];
        let slots = [0, 3, 9];
        let synd = |j: usize, e: u8| -> Vec<u8> {
            rows.iter()
                .map(|&r| gf::mul(coefficient(r, j), e))
                .collect()
        };
        assert_eq!(
            diagnose(&rows, &synd(3, 0x5A), &slots),
            Diagnosis::Data(3, 0x5A)
        );
        assert_eq!(diagnose(&rows, &[0, 7, 0], &slots), Diagnosis::Parity(1));
        // Two data errors at once do not look like any single member.
        let two: Vec<u8> = synd(0, 1)
            .iter()
            .zip(synd(9, 2))
            .map(|(a, b)| a ^ b)
            .collect();
        assert_eq!(diagnose(&rows, &two, &slots), Diagnosis::Unknown);
        // With one parity row nothing can be attributed.
        assert_eq!(diagnose(&[0], &[4], &slots), Diagnosis::Unknown);
    }

    #[derive(Debug, Clone, Copy)]
    enum Kind {
        Rebuild,
        FoldIn,
        FoldOut,
        /// Taking a missing disk out.
        Leave,
    }

    /// Starts an operation of `kind` if the array has a suitable member.
    fn start(array: &mut MemArray, sb: &mut Superblock, kind: Kind, seed: u64) -> Option<Member> {
        let pick = |v: Vec<Member>| (!v.is_empty()).then(|| v[seed as usize % v.len()]);
        let member = match kind {
            Kind::Rebuild => {
                let missing: Vec<Member> = sb
                    .members
                    .iter()
                    .filter(|e| e.state == MemberState::Missing)
                    .map(|e| e.member)
                    .collect();
                match pick(missing) {
                    Some(m) => m,
                    None => {
                        // Fail a healthy disk so there is something to rebuild.
                        let m = pick(
                            sb.members
                                .iter()
                                .filter(|e| e.state == MemberState::Active)
                                .map(|e| e.member)
                                .collect(),
                        )?;
                        sb.members.iter_mut().find(|e| e.member == m).unwrap().state =
                            MemberState::Missing;
                        array.physical.remove(&m);
                        m
                    }
                }
            }
            Kind::FoldIn => {
                let slot =
                    (0..12).find(|s| sb.members.iter().all(|e| e.member != Member::Data(*s)))?;
                Member::Data(slot)
            }
            Kind::Leave => {
                // A missing disk; a healthy one fails if there is none.
                let of = |state| {
                    sb.members
                        .iter()
                        .filter(|e| e.state == state && matches!(e.member, Member::Data(_)))
                        .map(|e| e.member)
                        .collect::<Vec<_>>()
                };
                let missing = of(MemberState::Missing);
                if missing.is_empty() {
                    let m = pick(of(MemberState::Active))?;
                    sb.members.iter_mut().find(|e| e.member == m).unwrap().state =
                        MemberState::Missing;
                    array.physical.remove(&m);
                    m
                } else {
                    pick(missing)?
                }
            }
            Kind::FoldOut => pick(
                sb.members
                    .iter()
                    .filter(|e| {
                        e.state == MemberState::Active && matches!(e.member, Member::Data(_))
                    })
                    .map(|e| e.member)
                    .collect(),
            )?,
        };
        let garbage = |n: u64| {
            (0..n)
                .map(|i| (i as u8).wrapping_mul(29) ^ 0xC3)
                .collect::<Vec<u8>>()
        };
        match (kind, member) {
            (Kind::Rebuild, m) => {
                let size = sb
                    .members
                    .iter()
                    .find(|e| e.member == m)
                    .unwrap()
                    .data_region_bytes;
                let new_size = if matches!(m, Member::Parity(_)) {
                    size + seed % 9
                } else {
                    size
                };
                start_rebuild(sb, m, uuid(200), new_size).unwrap();
                array.physical.insert(m, garbage(new_size));
            }
            (Kind::FoldIn, Member::Data(slot)) => {
                let limit = sb
                    .members
                    .iter()
                    .filter(|e| matches!(e.member, Member::Parity(_)))
                    .map(|e| e.data_region_bytes)
                    .min()
                    .unwrap_or(120);
                let size = 1 + seed % limit;
                start_fold_in(sb, slot, uuid(201), size).unwrap();
                let content: Vec<u8> = (0..size).map(|i| (i * 13 + seed) as u8).collect();
                array.physical.insert(member, content.clone());
                array.logical.insert(slot, content);
            }
            (Kind::FoldOut | Kind::Leave, Member::Data(slot)) => start_fold_out(sb, slot).unwrap(),
            _ => unreachable!(),
        }
        array.set_entries(sb.members.clone());
        Some(member)
    }

    type Write = (prop::sample::Index, u64, u64, u8, u8, u64);

    fn random_write(array: &mut MemArray, w: &Write) -> Result<(), String> {
        let (pick, start, len, fill, m, spinning) = *w;
        let slots: Vec<usize> = array.view.data_slots().collect();
        if slots.is_empty() {
            return Ok(());
        }
        let slot = slots[pick.index(slots.len())];
        let size = array.logical[&slot].len() as u64;
        let start = start % size;
        let len = len.min(size - start);
        let data: Vec<u8> = (0..len).map(|i| fill.wrapping_add(i as u8 * 5)).collect();
        array.write(slot, start, &data, mode(m), spinning)
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// Runs a rebuild, fold-in or fold-out to completion on a random
        /// array, with random writes between steps. After every step and
        /// write, every slot must read back correctly and valid parity must
        /// be consistent.
        #[test]
        fn operations_with_concurrent_writes(
            mut array in random_array(),
            kind in prop_oneof![
                Just(Kind::Rebuild), Just(Kind::FoldIn), Just(Kind::FoldOut), Just(Kind::Leave)
            ],
            region in prop_oneof![Just(1u64), Just(4), Just(16), Just(64)],
            seed: u64,
            // The step after which the disk being folded out fails.
            fails_at in 0usize..12,
            writes in proptest::collection::vec(
                (any::<prop::sample::Index>(), 0u64..120, 1u64..40, any::<u8>(), any::<u8>(), any::<u64>()),
                0..40,
            ),
        ) {
            let mut sb = superblock(array.entries.clone(), region);
            let Some(member) = start(&mut array, &mut sb, kind, seed) else { return Ok(()) };
            prop_assert_eq!(array.check(), Ok(()));
            let mut writes = writes.iter().cycle().take(writes.len().max(1) * 3);
            let mut kind = kind;
            for step in 0.. {
                let under_way = sb.members.iter().any(|e| e.member == member);
                if matches!(kind, Kind::FoldOut) && step == fails_at && under_way {
                    let e = sb.members.iter_mut().find(|e| e.member == member).unwrap();
                    e.state = e.state.on_failure();
                    array.physical.remove(&member);
                    array.set_entries(sb.members.clone());
                    prop_assert_eq!(array.check(), Ok(()));
                    kind = Kind::Leave;
                }
                if let Some(w) = writes.next() {
                    prop_assert_eq!(random_write(&mut array, w), Ok(()));
                }
                let Some(range) = next_step(&array.view, member, region) else { break };
                let result = match member {
                    Member::Data(slot) if matches!(kind, Kind::Leave) => {
                        // Twice, as after a crash before its checkpoint.
                        leave_step(&mut array.physical, &array.view, slot, range.clone()).and_then(
                            |()| leave_step(&mut array.physical, &array.view, slot, range.clone()),
                        )
                    }
                    Member::Data(slot) if !matches!(kind, Kind::Rebuild) => {
                        fold_step(&mut array.physical, &array.view, slot, range.clone())
                    }
                    _ => rebuild_step(&mut array.physical, &array.view, &[member], range.clone()),
                };
                match result {
                    Ok(()) => {}
                    // Too many other members are lost: a correct refusal.
                    Err(StepError::Unrecoverable(_)) => return Ok(()),
                    Err(e) => return Err(TestCaseError::fail(format!("{e:?}"))),
                }
                let done = advance(&mut sb, member, range.end).unwrap();
                if done == Progress::Done {
                    if let (Kind::FoldOut, Member::Data(slot)) = (kind, member) {
                        // The removed disk's filesystem is intact.
                        let disk = array.physical.remove(&member).unwrap();
                        prop_assert_eq!(&disk, &array.logical[&slot]);
                        array.logical.remove(&slot);
                    }
                    if let (Kind::Leave, Member::Data(slot)) = (kind, member) {
                        array.logical.remove(&slot);
                    }
                }
                array.set_entries(sb.members.clone());
                prop_assert_eq!(array.check(), Ok(()));
            }
            if let (Kind::Rebuild, Member::Data(slot)) = (kind, member) {
                prop_assert_eq!(&array.physical[&member], &array.logical[&slot], "rebuilt disk matches");
            }
        }

        /// Rebuilds several members at once: every missing member plus a few
        /// failed at random, with members whose next steps coincide rebuilt
        /// in one pass. After every step and write, every slot must read back
        /// correctly and valid parity must be consistent.
        #[test]
        fn several_members_rebuilt_in_one_pass(
            mut array in random_array(),
            region in prop_oneof![Just(1u64), Just(4), Just(16), Just(64)],
            fail in proptest::collection::vec(any::<prop::sample::Index>(), 0..3),
            writes in proptest::collection::vec(
                (any::<prop::sample::Index>(), 0u64..120, 1u64..40, any::<u8>(), any::<u8>(), any::<u64>()),
                0..20,
            ),
        ) {
            let mut sb = superblock(array.entries.clone(), region);
            for f in &fail {
                let active: Vec<Member> = sb.members.iter()
                    .filter(|e| e.state == MemberState::Active)
                    .map(|e| e.member)
                    .collect();
                if active.is_empty() {
                    break;
                }
                let m = active[f.index(active.len())];
                sb.members.iter_mut().find(|e| e.member == m).unwrap().state = MemberState::Missing;
                array.physical.remove(&m);
            }
            let missing: Vec<Member> = sb.members.iter()
                .filter(|e| e.state == MemberState::Missing)
                .map(|e| e.member)
                .collect();
            if missing.is_empty() {
                return Ok(());
            }
            for (i, &m) in missing.iter().enumerate() {
                let size = sb.members.iter().find(|e| e.member == m).unwrap().data_region_bytes;
                start_rebuild(&mut sb, m, uuid(200 + i as u8), size).unwrap();
                array.physical.insert(m, vec![0xA5; size as usize]);
            }
            array.set_entries(sb.members.clone());
            prop_assert_eq!(array.check(), Ok(()));
            let mut writes = writes.iter().cycle().take(writes.len().max(1) * 4);
            let mut grouped = false;
            loop {
                if let Some(w) = writes.next() {
                    prop_assert_eq!(random_write(&mut array, w), Ok(()));
                }
                let steps: Vec<(Member, Range<u64>)> = missing.iter()
                    .filter_map(|&m| Some((m, next_step(&array.view, m, region)?)))
                    .collect();
                let Some((_, range)) = steps.first().cloned() else { break };
                let group: Vec<Member> = steps.iter()
                    .filter(|(_, r)| *r == range)
                    .map(|(m, _)| *m)
                    .collect();
                grouped |= group.len() > 1;
                match rebuild_step(&mut array.physical, &array.view, &group, range.clone()) {
                    Ok(()) => {}
                    Err(StepError::Unrecoverable(_)) => return Ok(()),
                    Err(e) => return Err(TestCaseError::fail(format!("{e:?}"))),
                }
                for &m in &group {
                    advance(&mut sb, m, range.end).unwrap();
                }
                array.set_entries(sb.members.clone());
                prop_assert_eq!(array.check(), Ok(()));
            }
            for m in missing {
                if let Member::Data(slot) = m {
                    prop_assert_eq!(&array.physical[&m], &array.logical[&slot], "rebuilt disk matches");
                }
            }
            let _ = grouped;
        }

        /// A crash after a fold step ran but before its checkpoint was
        /// persisted. Resyncing the dirty range with the old checkpoint, then
        /// redoing the step, leaves the array consistent.
        #[test]
        fn crash_during_fold_is_recovered_by_resync(
            mut array in random_array(),
            out in any::<bool>(),
            seed: u64,
        ) {
            let mut sb = superblock(array.entries.clone(), 8);
            let kind = if out { Kind::FoldOut } else { Kind::FoldIn };
            let Some(member @ Member::Data(slot)) = start(&mut array, &mut sb, kind, seed) else { return Ok(()) };
            let range = next_step(&array.view, member, 8).unwrap();
            fold_step(&mut array.physical, &array.view, slot, range.clone()).unwrap();
            // Crash: the checkpoint did not advance. Resync, then redo.
            let report = check_step(&mut array.physical, &array.view, range.clone(), CheckPolicy::RewriteParity).unwrap();
            if !report.skipped.is_empty() {
                return Ok(()); // degraded: the write hole of design doc §5
            }
            prop_assert_eq!(array.check(), Ok(()));
            fold_step(&mut array.physical, &array.view, slot, range.clone()).unwrap();
            advance(&mut sb, member, range.end).unwrap();
            array.set_entries(sb.members.clone());
            prop_assert_eq!(array.check(), Ok(()));
        }

        /// Corrupting one member of a healthy array: Report attributes every
        /// mismatch to it when there are 2+ parity rows, and Repair restores
        /// every disk exactly.
        #[test]
        fn check_finds_and_repairs_single_member_corruption(
            sizes in proptest::collection::vec(10u64..80, 1..6),
            rows in 1usize..=4,
            victim in any::<prop::sample::Index>(),
            corrupt in proptest::collection::vec((any::<prop::sample::Index>(), 1u8..=255), 1..20),
        ) {
            use MemberState::Active;
            let parity_size = sizes.iter().max().unwrap() + 3;
            let mut entries: Vec<MemberEntry> = sizes
                .iter()
                .enumerate()
                .map(|(s, &n)| entry(Member::Data(s * 3), n, Active, 0))
                .collect();
            entries.extend((0..rows).map(|r| entry(Member::Parity(r), parity_size, Active, 0)));
            let logical = sizes
                .iter()
                .enumerate()
                .map(|(s, &n)| (s * 3, (0..n).map(|i| (i * 7 + s as u64 * 41) as u8).collect()))
                .collect();
            let mut array = MemArray::new(entries.clone(), logical);
            let original = array.physical.clone();

            let target = entries[victim.index(entries.len())].member;
            let mut hit = std::collections::BTreeSet::new();
            {
                let disk = array.physical.get_mut(&target).unwrap();
                for (pos, flip) in &corrupt {
                    let i = pos.index(disk.len());
                    disk[i] ^= flip;
                    hit.insert(i);
                }
            }
            let hit: Vec<usize> = hit.into_iter().filter(|&i| array.physical[&target][i] != original[&target][i]).collect();
            let full = 0..parity_size;
            let report = check_step(&mut array.physical, &array.view, full.clone(), CheckPolicy::Report).unwrap();
            let counted = hit.len() as u64;
            prop_assert_eq!(report.mismatched, counted);
            if rows >= 2 {
                prop_assert_eq!(report.attributed.get(&target).copied().unwrap_or(0), counted);
                check_step(&mut array.physical, &array.view, full.clone(), CheckPolicy::Repair).unwrap();
                prop_assert_eq!(&array.physical, &original);
            } else {
                check_step(&mut array.physical, &array.view, full.clone(), CheckPolicy::Repair).unwrap();
                let after = check_step(&mut array.physical, &array.view, full, CheckPolicy::Report).unwrap();
                prop_assert_eq!(after.mismatched, 0);
            }
        }
    }
}
