//! Carrying out read and write plans.
//!
//! [`execute_read`] and [`execute_write`] perform plans from [`super::plan`]
//! through any [`MemberIo`]. This is a straightforward synchronous executor:
//! the daemon can use it directly to begin with, and tests use it with an
//! in-memory array. Ordering for crash consistency (persisting the dirty
//! bitmap first) and stripe locking are the caller's job.

use super::plan::{OldData, ReadSegment, ReadSource, WriteMethod, WriteSegment};
use crate::coefficients::coefficient;
use crate::recovery::{Member, RecoveryPlan};
use crate::{parity, region};
use std::fmt;
use std::ops::Range;

/// Block access to member data regions.
pub trait MemberIo {
    /// The I/O error type.
    type Error;
    /// Reads `buf.len()` bytes of `member`'s data region from `offset`.
    fn read(&mut self, member: Member, offset: u64, buf: &mut [u8]) -> Result<(), Self::Error>;
    /// Writes `data` to `member`'s data region at `offset`.
    fn write(&mut self, member: Member, offset: u64, data: &[u8]) -> Result<(), Self::Error>;
}

/// Why executing a plan failed.
#[derive(Debug, PartialEq, Eq)]
pub enum ExecError<E> {
    /// A member read or write failed.
    Io(E),
    /// The plan marks this range as unrecoverable.
    Unavailable(Range<u64>),
}

impl<E: fmt::Display> fmt::Display for ExecError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::Io(e) => write!(f, "I/O error: {e}"),
            ExecError::Unavailable(r) => {
                write!(f, "bytes {}..{} cannot be reconstructed", r.start, r.end)
            }
        }
    }
}

impl<E: fmt::Debug + fmt::Display> std::error::Error for ExecError<E> {}

fn read_vec<I: MemberIo>(
    io: &mut I,
    member: Member,
    range: &Range<u64>,
) -> Result<Vec<u8>, ExecError<I::Error>> {
    let mut buf = vec![0u8; (range.end - range.start) as usize];
    io.read(member, range.start, &mut buf)
        .map_err(ExecError::Io)?;
    Ok(buf)
}

/// Reconstructs `target`'s bytes in `range` using `plan`.
pub(crate) fn reconstruct<I: MemberIo>(
    io: &mut I,
    plan: &RecoveryPlan,
    target: Member,
    range: &Range<u64>,
) -> Result<Vec<u8>, ExecError<I::Error>> {
    let mut outputs = reconstruct_all(io, plan, range)?;
    let index = plan
        .lost()
        .iter()
        .position(|&m| m == target)
        .expect("target is among the plan's lost members");
    Ok(outputs.swap_remove(index))
}

/// Reconstructs every lost member of `plan` over `range`, reading each
/// source once. Outputs are in the order of [`RecoveryPlan::lost`].
pub(crate) fn reconstruct_all<I: MemberIo>(
    io: &mut I,
    plan: &RecoveryPlan,
    range: &Range<u64>,
) -> Result<Vec<Vec<u8>>, ExecError<I::Error>> {
    let sources = plan
        .sources()
        .iter()
        .map(|&m| Ok((m, read_vec(io, m, range)?)))
        .collect::<Result<Vec<_>, _>>()?;
    let len = (range.end - range.start) as usize;
    let mut outputs: Vec<Vec<u8>> = plan.lost().iter().map(|_| vec![0u8; len]).collect();
    let mut out: Vec<&mut [u8]> = outputs.iter_mut().map(Vec::as_mut_slice).collect();
    plan.recover(
        |m| {
            sources
                .iter()
                .find(|(s, _)| *s == m)
                .map(|(_, b)| b.as_slice())
                .expect("plan source was read")
        },
        &mut out,
    );
    Ok(outputs)
}

/// Reads data slot `slot` according to `plan`, which must cover exactly the
/// range starting at `start` with length `out.len()`.
pub fn execute_read<I: MemberIo>(
    io: &mut I,
    slot: usize,
    plan: &[ReadSegment],
    start: u64,
    out: &mut [u8],
) -> Result<(), ExecError<I::Error>> {
    let target = Member::Data(slot);
    for seg in plan {
        let dst = &mut out[(seg.range.start - start) as usize..(seg.range.end - start) as usize];
        match &seg.source {
            ReadSource::Direct => io
                .read(target, seg.range.start, dst)
                .map_err(ExecError::Io)?,
            ReadSource::Reconstruct(p) => {
                dst.copy_from_slice(&reconstruct(io, p, target, &seg.range)?)
            }
            ReadSource::Unavailable => return Err(ExecError::Unavailable(seg.range.clone())),
        }
    }
    Ok(())
}

/// Writes `data` to data slot `slot` according to `plan`, which must cover
/// exactly the range starting at `start` with length `data.len()`.
///
/// Within each segment all reads happen before any write, so a failed read
/// leaves that segment unchanged.
pub fn execute_write<I: MemberIo>(
    io: &mut I,
    slot: usize,
    plan: &[WriteSegment],
    start: u64,
    data: &[u8],
) -> Result<(), ExecError<I::Error>> {
    let target = Member::Data(slot);
    for seg in plan {
        let range = &seg.range;
        let new = &data[(range.start - start) as usize..(range.end - start) as usize];
        let write_data = match &seg.method {
            WriteMethod::DataOnly => true,
            WriteMethod::ReadModifyWrite {
                old,
                parity_rows,
                write_data,
            } => {
                let mut delta = match old {
                    OldData::Read => read_vec(io, target, range)?,
                    OldData::Reconstruct(p) => reconstruct(io, p, target, range)?,
                };
                region::xor_into(&mut delta, new);
                let mut updated = Vec::with_capacity(parity_rows.len());
                for &row in parity_rows {
                    let mut p = read_vec(io, Member::Parity(row), range)?;
                    parity::apply_delta(&mut p, coefficient(row, slot), &delta);
                    updated.push((row, p));
                }
                for (row, p) in updated {
                    io.write(Member::Parity(row), range.start, &p)
                        .map_err(ExecError::Io)?;
                }
                *write_data
            }
            WriteMethod::ReconstructWrite {
                others,
                parity_rows,
                write_data,
            } => {
                let other_data = others
                    .iter()
                    .map(|&s| read_vec(io, Member::Data(s), range))
                    .collect::<Result<Vec<_>, _>>()?;
                for &row in parity_rows {
                    let mut p = vec![0u8; new.len()];
                    for (&s, d) in others.iter().zip(&other_data) {
                        region::mul_add_into(&mut p, d, coefficient(row, s));
                    }
                    region::mul_add_into(&mut p, new, coefficient(row, slot));
                    io.write(Member::Parity(row), range.start, &p)
                        .map_err(ExecError::Io)?;
                }
                *write_data
            }
        };
        if write_data {
            io.write(target, range.start, new).map_err(ExecError::Io)?;
        }
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::engine::ArrayView;
    use crate::engine::plan::WriteMode;
    use crate::format::superblock::{MemberEntry, MemberState};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    /// The test's own model of the rules in design doc §6–7, written
    /// independently of `ArrayView` so the simulation does not trust the code
    /// it is testing.
    fn model_entry(entries: &[MemberEntry], m: Member) -> Option<&MemberEntry> {
        entries.iter().find(|e| e.member == m)
    }

    /// Whether data slot `s` is included in parity at `o`.
    pub(crate) fn model_in_parity(entries: &[MemberEntry], s: usize, o: u64) -> bool {
        let Some(e) = model_entry(entries, Member::Data(s)) else {
            return false;
        };
        if o >= e.data_region_bytes {
            return false;
        }
        match e.state {
            MemberState::FoldingIn | MemberState::MissingFoldingIn => o < e.checkpoint,
            MemberState::FoldingOut | MemberState::MissingFoldingOut => o >= e.checkpoint,
            _ => true,
        }
    }

    /// Whether member `m` holds correct bytes at `o`.
    pub(crate) fn model_readable(entries: &[MemberEntry], m: Member, o: u64) -> bool {
        let Some(e) = model_entry(entries, m) else {
            return false;
        };
        if o >= e.data_region_bytes {
            return false;
        }
        match e.state {
            MemberState::Missing
            | MemberState::MissingFoldingIn
            | MemberState::MissingFoldingOut => false,
            MemberState::Rebuilding => o < e.checkpoint,
            _ => true,
        }
    }

    /// An in-memory array. `physical` is what each member disk holds;
    /// `logical` is what each data slot should read as.
    #[derive(Debug)]
    pub(crate) struct MemArray {
        pub(crate) view: ArrayView,
        pub(crate) entries: Vec<MemberEntry>,
        pub(crate) physical: BTreeMap<Member, Vec<u8>>,
        pub(crate) logical: BTreeMap<usize, Vec<u8>>,
    }

    impl MemberIo for BTreeMap<Member, Vec<u8>> {
        type Error = String;
        fn read(&mut self, m: Member, offset: u64, buf: &mut [u8]) -> Result<(), String> {
            let disk = self.get(&m).ok_or(format!("{m} not present"))?;
            let o = offset as usize;
            buf.copy_from_slice(disk.get(o..o + buf.len()).ok_or("read past end")?);
            Ok(())
        }
        fn write(&mut self, m: Member, offset: u64, data: &[u8]) -> Result<(), String> {
            let disk = self.get_mut(&m).ok_or(format!("{m} not present"))?;
            let o = offset as usize;
            disk.get_mut(o..o + data.len())
                .ok_or("write past end")?
                .copy_from_slice(data);
            Ok(())
        }
    }

    impl MemArray {
        /// Builds physical contents consistent with `logical` and the member
        /// states. Unreadable bytes hold garbage, so any plan that wrongly
        /// relies on them produces wrong results.
        pub(crate) fn new(
            entries: Vec<MemberEntry>,
            logical: BTreeMap<usize, Vec<u8>>,
        ) -> MemArray {
            let view = ArrayView::from_entries(entries.iter().copied());
            let mut physical = BTreeMap::new();
            for e in &entries {
                let size = e.data_region_bytes as usize;
                let bytes: Vec<u8> = (0..size)
                    .map(|o| {
                        let o64 = o as u64;
                        if !model_readable(&entries, e.member, o64) {
                            return 0xEE ^ (o as u8);
                        }
                        match e.member {
                            Member::Data(s) => logical[&s][o],
                            Member::Parity(r) => view
                                .data_slots()
                                .filter(|&s| model_in_parity(&entries, s, o64))
                                .fold(0, |acc, s| {
                                    acc ^ crate::gf::mul(coefficient(r, s), logical[&s][o])
                                }),
                        }
                    })
                    .collect();
                if !e.state.is_missing() {
                    physical.insert(e.member, bytes);
                }
            }
            MemArray {
                view,
                entries,
                physical,
                logical,
            }
        }

        /// Replaces the member table, e.g. after an operation changes states.
        pub(crate) fn set_entries(&mut self, entries: Vec<MemberEntry>) {
            self.view = ArrayView::from_entries(entries.iter().copied());
            self.entries = entries;
        }

        /// Every slot reads back its logical contents wherever it is
        /// recoverable, and every valid parity byte is consistent.
        pub(crate) fn check(&mut self) -> Result<(), String> {
            let slots: Vec<usize> = self.view.data_slots().collect();
            for &s in &slots {
                let len = self.logical[&s].len() as u64;
                let plan = self.view.plan_read(s, 0..len).map_err(|e| e.to_string())?;
                for seg in &plan {
                    let mut buf = vec![0u8; (seg.range.end - seg.range.start) as usize];
                    match execute_read(
                        &mut self.physical,
                        s,
                        std::slice::from_ref(seg),
                        seg.range.start,
                        &mut buf,
                    ) {
                        Ok(()) => {
                            let want =
                                &self.logical[&s][seg.range.start as usize..seg.range.end as usize];
                            if buf != want {
                                return Err(format!(
                                    "slot {s} {:?} reads wrong ({:?})",
                                    seg.range, seg.source
                                ));
                            }
                        }
                        Err(ExecError::Unavailable(r)) => {
                            if model_readable(&self.entries, Member::Data(s), r.start) {
                                return Err(format!(
                                    "slot {s} {r:?} readable but reported unavailable"
                                ));
                            }
                        }
                        Err(e) => return Err(format!("slot {s}: {e:?}")),
                    }
                }
            }
            for r in self.view.parity_rows().collect::<Vec<_>>() {
                let Some(p) = self.physical.get(&Member::Parity(r)) else {
                    continue;
                };
                for (o, &byte) in p.iter().enumerate() {
                    let o64 = o as u64;
                    if !model_readable(&self.entries, Member::Parity(r), o64) {
                        continue;
                    }
                    let want = slots
                        .iter()
                        .filter(|&&s| model_in_parity(&self.entries, s, o64))
                        .fold(0, |acc, &s| {
                            acc ^ crate::gf::mul(coefficient(r, s), self.logical[&s][o])
                        });
                    if byte != want {
                        return Err(format!("parity row {r} byte {o} inconsistent"));
                    }
                }
            }
            Ok(())
        }

        pub(crate) fn write(
            &mut self,
            slot: usize,
            start: u64,
            data: &[u8],
            mode: WriteMode,
            spinning: u64,
        ) -> Result<(), String> {
            let range = start..start + data.len() as u64;
            let spin = |m: Member| match m {
                Member::Data(s) => spinning >> (s % 64) & 1 == 1,
                Member::Parity(_) => true,
            };
            match self.view.plan_write(slot, range.clone(), mode, spin) {
                Ok(plan) => {
                    execute_write(&mut self.physical, slot, &plan, start, data)
                        .map_err(|e| format!("{e:?}"))?;
                    self.logical.get_mut(&slot).unwrap()[range.start as usize..range.end as usize]
                        .copy_from_slice(data);
                    Ok(())
                }
                // Refused writes must leave everything unchanged; check() verifies that.
                Err(crate::engine::plan::PlanError::Unrecoverable { .. }) => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }

    pub(crate) fn entry(
        member: Member,
        size: u64,
        state: MemberState,
        checkpoint: u64,
    ) -> MemberEntry {
        crate::engine::tests::entry(member, size, state, checkpoint)
    }

    /// A random array: 1–6 data disks in scattered slots with mixed sizes,
    /// 0–4 parity rows, and every member in a random state.
    pub(crate) fn random_array() -> impl Strategy<Value = MemArray> {
        let slots = proptest::sample::subsequence((0..12usize).collect::<Vec<_>>(), 1..=6);
        let rows = proptest::sample::subsequence((0..6usize).collect::<Vec<_>>(), 0..=4);
        (slots, rows, any::<u64>())
            .prop_flat_map(|(slots, rows, seed)| {
                let n = slots.len();
                let sizes = proptest::collection::vec(20u64..120, n);
                let states = proptest::collection::vec((0u8..10, 0u64..120), n + rows.len());
                (Just(slots), Just(rows), sizes, states, Just(seed))
            })
            .prop_map(|(slots, rows, sizes, states, seed)| {
                let parity_size = sizes.iter().copied().max().unwrap() + 7;
                let pick = |(kind, cp): (u8, u64), size: u64, data: bool| match kind {
                    0 => (MemberState::Missing, 0),
                    4 if data => (MemberState::MissingFoldingIn, cp % (size + 1)),
                    5 if data => (MemberState::MissingFoldingOut, cp % (size + 1)),
                    1 => (MemberState::Rebuilding, cp % (size + 1)),
                    2 if data => (MemberState::FoldingIn, cp % (size + 1)),
                    3 if data => (MemberState::FoldingOut, cp % (size + 1)),
                    _ => (MemberState::Active, 0),
                };
                let mut entries = Vec::new();
                let mut logical = BTreeMap::new();
                for (i, (&s, &size)) in slots.iter().zip(&sizes).enumerate() {
                    let (state, cp) = pick(states[i], size, true);
                    entries.push(entry(Member::Data(s), size, state, cp));
                    logical.insert(
                        s,
                        (0..size)
                            .map(|o| (o * 37 + s as u64 * 101 + seed) as u8)
                            .collect(),
                    );
                }
                for (i, &r) in rows.iter().enumerate() {
                    let (state, cp) = pick(states[slots.len() + i], parity_size, false);
                    entries.push(entry(Member::Parity(r), parity_size, state, cp));
                }
                MemArray::new(entries, logical)
            })
    }

    pub(crate) fn mode(n: u8) -> WriteMode {
        [
            WriteMode::Auto,
            WriteMode::ReadModifyWrite,
            WriteMode::ReconstructWrite,
        ][n as usize % 3]
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// The engine's central property: whatever the members' states,
        /// after any sequence of writes every slot reads back what was
        /// written (wherever it is recoverable) and all valid parity is
        /// consistent.
        #[test]
        fn simulation(
            mut array in random_array(),
            writes in proptest::collection::vec((any::<prop::sample::Index>(), 0u64..120, 1u64..60, any::<u8>(), any::<u8>(), any::<u64>()), 0..12),
        ) {
            prop_assert_eq!(array.check(), Ok(()));
            let slots: Vec<usize> = array.view.data_slots().collect();
            for (pick, start, len, fill, m, spinning) in writes {
                let slot = slots[pick.index(slots.len())];
                let size = array.logical[&slot].len() as u64;
                let start = start % size;
                let len = len.min(size - start);
                let data: Vec<u8> = (0..len).map(|i| fill.wrapping_add(i as u8 * 3)).collect();
                prop_assert_eq!(array.write(slot, start, &data, mode(m), spinning), Ok(()));
                prop_assert_eq!(array.check(), Ok(()));
            }
        }
    }

    #[test]
    fn degraded_write_then_read() {
        use MemberState::*;
        let logical: BTreeMap<usize, Vec<u8>> =
            [(0, vec![1u8; 50]), (1, vec![2u8; 50]), (2, vec![3u8; 30])].into();
        let mut array = MemArray::new(
            vec![
                entry(Member::Data(0), 50, Missing, 0),
                entry(Member::Data(1), 50, Missing, 0),
                entry(Member::Data(2), 30, Active, 0),
                entry(Member::Parity(0), 50, Active, 0),
                entry(Member::Parity(1), 50, Active, 0),
            ],
            logical,
        );
        array.check().unwrap();
        // Two disks missing: writes to them go to parity only, and read back.
        array.write(0, 10, &[9; 30], WriteMode::Auto, !0).unwrap();
        array
            .write(1, 0, &[8; 50], WriteMode::ReconstructWrite, !0)
            .unwrap();
        array.write(2, 5, &[7; 20], WriteMode::Auto, !0).unwrap();
        array.check().unwrap();
        assert_eq!(&array.logical[&0][10..40], &[9; 30]);
    }
}
