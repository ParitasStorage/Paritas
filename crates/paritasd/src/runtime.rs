//! A started array: start-up, crash resync, member operations, and stop.
//!
//! # Start-up (design doc §2, §5)
//!
//! 1. Assemble from the disks found, and open every present member
//!    exclusively, checking it is still the disk that was probed.
//! 2. Repair damaged primary GPTs.
//! 3. Write the next superblock generation to every present member: not
//!    clean, with every member that was not found marked missing. This
//!    happens before any write to the array, so a member is always marked
//!    missing before writes proceed without it. Writing both copies also
//!    repairs damaged or out-of-date superblocks.
//! 4. Load the dirty bitmap from the parity disks. After a clean stop it is
//!    cleared; after an unclean one it says which regions need their parity
//!    resynchronised, and if no parity disk has a usable bitmap, every
//!    region does. The bitmap is then written to both slots of every parity
//!    disk, so they all agree.
//!
//! # Steps and crash safety
//!
//! Resync, operations and checks work region by region. A region is marked
//! dirty, and the bitmap persisted, before anything in it is written; after
//! the region's writes are flushed (and, for an operation, the new
//! checkpoint persisted), the bit is cleared in memory and reaches the disks
//! with the next bitmap write.

use crate::array::{inspect, write_superblocks};
use crate::chunkio::ChunkIo;
use crate::member::{MemberDisk, flush_parallel};
use crate::scan::Probe;
use crate::{Error, Result};
use paritas_core::engine::ArrayView;
use paritas_core::engine::assembly::{Health, health_of};
use paritas_core::engine::ops::{
    CheckPolicy, CheckReport, Progress, StepError, advance, check_step, fold_step, next_step,
    rebuild_step,
};
use paritas_core::format::Uuid;
use paritas_core::format::bitmap::DirtyBitmap;
use paritas_core::format::superblock::{MemberState, Superblock};
use paritas_core::recovery::Member;
use std::collections::BTreeMap;
use std::ops::Range;
use std::path::PathBuf;

/// Largest single read or write a step issues to one member.
const CHUNK: u64 = 4 << 20;

/// How to start an array.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Which array, if disks from several are present.
    pub array: Option<Uuid>,
}

/// What happened at start-up.
#[derive(Debug)]
pub struct StartReport {
    /// Whether the array had been stopped cleanly.
    pub was_clean: bool,
    /// Whether no usable bitmap was found after an unclean stop, so every
    /// region must be resynchronised.
    pub bitmap_lost: bool,
    /// Regions whose parity must be resynchronised.
    pub dirty_regions: u64,
    /// Members marked missing at this start (they were not found).
    pub newly_missing: Vec<Member>,
    /// Members found but out of date; they must be rebuilt.
    pub stale: Vec<(Member, PathBuf)>,
    /// Metadata repaired on each disk.
    pub repaired: Vec<(PathBuf, String)>,
    /// Disks that looked like members but could not be used.
    pub unusable: Vec<(PathBuf, Error)>,
    /// Protection after start.
    pub health: Health,
}

/// What one call to [`Array::step`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepReport {
    /// The members that progressed (several if rebuilt together).
    pub members: Vec<Member>,
    /// Their operation.
    pub state: MemberState,
    /// Where this step started, in bytes.
    pub from: u64,
    /// The checkpoint reached, in bytes.
    pub reached: u64,
    /// The size of their data region: the operation ends there.
    pub total: u64,
    /// Whether the operation finished.
    pub done: bool,
}

/// Default amount of an operation done between checkpoints.
const DEFAULT_STEP_BYTES: u64 = 512 << 20;

/// A started array.
#[derive(Debug)]
pub struct Array {
    sb: Superblock,
    disks: BTreeMap<Member, MemberDisk>,
    bitmap: DirtyBitmap,
    step_bytes: u64,
}

fn step_error(e: StepError<Error>) -> Error {
    match e {
        StepError::Io(e) => e,
        StepError::Unrecoverable(r) => Error::State(format!(
            "bytes {}..{} cannot be reconstructed: too many members are unavailable",
            r.start, r.end
        )),
        StepError::WrongState(m) => Error::State(format!("{m} is not in a state for this step")),
    }
}

/// Splits a range into pieces of at most [`CHUNK`] bytes.
fn chunks(range: Range<u64>) -> impl Iterator<Item = Range<u64>> {
    (range.start..range.end)
        .step_by(CHUNK as usize)
        .map(move |s| s..(s + CHUNK).min(range.end))
}

/// The largest parity data region: what the bitmap covers.
fn covered_bytes(sb: &Superblock) -> u64 {
    sb.members
        .iter()
        .filter(|m| matches!(m.member, Member::Parity(_)))
        .map(|m| m.data_region_bytes)
        .max()
        .unwrap_or(0)
}

impl Array {
    /// Starts the array from probe results (see the module documentation).
    pub fn start(
        probes: Vec<(PathBuf, Probe)>,
        options: &StartOptions,
    ) -> Result<(Array, StartReport)> {
        let (inspection, unusable) = inspect(probes, options.array);
        let inspection = inspection?;
        let assembly = inspection.assembly;
        let health = assembly.health();
        if health.spare_redundancy.is_none() {
            return Err(Error::State(format!(
                "not starting: data slots {:?} are unavailable and parity cannot cover them",
                health.unavailable_data
            )));
        }

        let next = assembly.next_superblock();
        let mut repaired = inspection.needs_repair;
        let mut disks = BTreeMap::new();
        for (&member, path) in &assembly.present {
            let mut disk = MemberDisk::open(path, true)?;
            let (own, _) = disk.read_superblock()?;
            let entry = next.members.iter().find(|e| e.member == member).unwrap();
            if own.array_uuid != next.array_uuid || own.member_uuid != entry.uuid {
                return Err(Error::State(format!(
                    "{} changed since it was scanned; scan again",
                    path.display()
                )));
            }
            disk.check_against(&own)?;
            if disk.gpt_needs_repair() {
                disk.repair_gpt()?;
            }
            disks.insert(member, disk);
        }
        repaired.retain(|(path, _)| assembly.present.values().any(|p| p == path));

        let newly_missing = next
            .members
            .iter()
            .filter(|e| {
                e.state.is_missing()
                    && assembly
                        .superblock
                        .members
                        .iter()
                        .any(|old| old.member == e.member && !old.state.is_missing())
            })
            .map(|e| e.member)
            .collect();

        let was_clean = assembly.was_clean();
        let region_size = next.region_size;
        let covered = covered_bytes(&next);
        let fresh = DirtyBitmap::new(next.array_uuid, region_size, covered)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let found = disks
            .iter()
            .filter(|(m, _)| matches!(m, Member::Parity(_)))
            .filter_map(|(_, d)| d.read_bitmap(next.array_uuid).ok())
            .filter(|b| b.region_size() == region_size && b.region_count() == fresh.region_count())
            .max_by_key(|b| b.sequence());
        let mut bitmap_lost = false;
        let bitmap = match (was_clean, found) {
            (true, found) => {
                let mut b = found.unwrap_or(fresh);
                b.clear_all();
                b
            }
            (false, Some(b)) => b,
            (false, None) => {
                bitmap_lost = true;
                let mut b = fresh;
                b.mark_all();
                b
            }
        };

        let mut array = Array {
            sb: next,
            disks,
            bitmap,
            step_bytes: 0,
        };
        array.set_step_bytes(DEFAULT_STEP_BYTES);
        array.write_superblock()?;
        array.persist_bitmap()?;
        array.persist_bitmap()?;

        let report = StartReport {
            was_clean,
            bitmap_lost,
            dirty_regions: array.bitmap.dirty_count(),
            newly_missing,
            stale: assembly.stale.into_iter().collect(),
            repaired,
            unusable,
            health: health_of(&array.sb),
        };
        Ok((array, report))
    }

    /// The current superblock.
    pub fn superblock(&self) -> &Superblock {
        &self.sb
    }

    /// Where each present member is.
    pub fn devices(&self) -> impl Iterator<Item = (Member, &std::path::Path)> {
        self.disks.iter().map(|(&m, d)| (m, d.path()))
    }

    /// Regions still to resynchronise.
    pub fn dirty_regions(&self) -> u64 {
        self.bitmap.dirty_count()
    }

    /// Current protection.
    pub fn health(&self) -> Health {
        health_of(&self.sb)
    }

    /// Writes the current superblock (its generation unchanged) to every present member.
    fn write_superblock(&self) -> Result<()> {
        let targets: Vec<(&MemberDisk, Uuid)> = self
            .disks
            .iter()
            .filter_map(|(m, d)| {
                let e = self.sb.members.iter().find(|e| e.member == *m)?;
                Some((d, e.uuid))
            })
            .collect();
        write_superblocks(&targets, &self.sb)
    }

    /// Records a change to the superblock: next generation, written everywhere.
    fn commit_superblock(&mut self) -> Result<()> {
        self.sb.generation += 1;
        self.write_superblock()
    }

    /// Writes the bitmap to the next slot of every present parity disk, durably.
    fn persist_bitmap(&mut self) -> Result<()> {
        let (slot, bytes) = self.bitmap.encode_next();
        let parity: Vec<&MemberDisk> = self
            .disks
            .iter()
            .filter(|(m, _)| matches!(m, Member::Parity(_)))
            .map(|(_, d)| d)
            .collect();
        for d in &parity {
            d.write_bitmap(slot, &bytes)?;
        }
        flush_parallel(parity)
    }

    fn flush_all(&self) -> Result<()> {
        flush_parallel(self.disks.values())
    }

    fn region_range(&self, region: u64) -> Range<u64> {
        let rs = self.sb.region_size;
        region * rs..((region + 1) * rs).min(covered_bytes(&self.sb))
    }

    /// Marks a range dirty, persisting the bitmap if that changed it.
    fn mark(&mut self, range: &Range<u64>) -> Result<()> {
        if self.bitmap.mark(range.start, range.end - range.start) {
            self.persist_bitmap()?;
        }
        Ok(())
    }

    /// Members a check (or resync) reads at `offset`: data disks in parity
    /// there, and valid parity rows.
    fn check_sources(&self, view: &ArrayView, offset: u64) -> Vec<Member> {
        view.data_slots()
            .filter(|&s| view.in_parity(s, offset) && view.readable(Member::Data(s), offset))
            .map(Member::Data)
            .chain(
                view.parity_rows()
                    .map(Member::Parity)
                    .filter(|&m| view.readable(m, offset)),
            )
            .collect()
    }

    /// Checks one region chunk by chunk, with parallel reads and writes.
    fn check_region(
        &self,
        view: &ArrayView,
        range: Range<u64>,
        policy: CheckPolicy,
    ) -> Result<CheckReport> {
        let mut report = CheckReport::default();
        for chunk in chunks(range) {
            let mut io = ChunkIo::new(&self.disks);
            io.prefetch(self.check_sources(view, chunk.start), &chunk)?;
            report.merge(check_step(&mut io, view, chunk, policy).map_err(step_error)?);
            io.flush_writes()?;
        }
        Ok(report)
    }

    /// Recomputes parity in every dirty region, from the data. `progress` is
    /// called with (regions done, regions in total).
    pub fn resync(&mut self, mut progress: impl FnMut(u64, u64)) -> Result<CheckReport> {
        let regions: Vec<u64> = self.bitmap.dirty_regions().collect();
        let total = regions.len() as u64;
        let mut report = CheckReport::default();
        let view = ArrayView::new(&self.sb);
        for (done, &region) in regions.iter().enumerate() {
            report.merge(self.check_region(
                &view,
                self.region_range(region),
                CheckPolicy::RewriteParity,
            )?);
            self.flush_all()?;
            self.bitmap.clear(region);
            progress(done as u64 + 1, total);
        }
        if total > 0 {
            self.persist_bitmap()?;
        }
        Ok(report)
    }

    /// Whether any operation (rebuild, fold-in, fold-out) can make progress.
    pub fn has_operations(&self) -> bool {
        !self.pending().is_empty()
    }

    /// Present members with an operation in progress, and their next region.
    fn pending(&self) -> Vec<(Member, Range<u64>)> {
        let view = ArrayView::new(&self.sb);
        self.sb
            .members
            .iter()
            .map(|e| e.member)
            .filter(|m| self.disks.contains_key(m))
            .filter_map(|m| Some((m, next_step(&view, m, self.sb.region_size)?)))
            .collect()
    }

    /// How much an operation step covers before its checkpoint is persisted.
    pub fn step_bytes(&self) -> u64 {
        self.step_bytes
    }

    /// Sets how much an operation step covers before its checkpoint is
    /// persisted. Rounded to whole regions; at least one region.
    pub fn set_step_bytes(&mut self, bytes: u64) {
        let rs = self.sb.region_size;
        self.step_bytes = (bytes / rs).max(1) * rs;
    }

    /// Runs the next step of the pending operations and persists the new
    /// checkpoint. Members rebuilding from the same checkpoint with the
    /// same size (such as the parity disks of a new array) are rebuilt
    /// together, reading the other members once. Returns `None` if no
    /// operation can make progress.
    pub fn step(&mut self) -> Result<Option<StepReport>> {
        let pending = self.pending();
        // The operation furthest behind goes first, so members rebuilding at
        // different checkpoints catch up and are then rebuilt together.
        let Some((first, first_range)) = pending.iter().min_by_key(|(_, r)| r.start).cloned()
        else {
            return Ok(None);
        };
        let view = ArrayView::new(&self.sb);
        let entry = *view.entry(first).unwrap();
        let state = entry.state;
        let total = entry.data_region_bytes;
        let members: Vec<Member> = if state == MemberState::Rebuilding {
            pending
                .iter()
                .filter(|(m, r)| {
                    let e = view.entry(*m).unwrap();
                    *r == first_range
                        && e.state == MemberState::Rebuilding
                        && e.data_region_bytes == total
                })
                .map(|(m, _)| *m)
                .collect()
        } else {
            vec![first]
        };
        // Stop at the next checkpoint of another operation, to meet it there.
        let meet = pending
            .iter()
            .map(|(_, r)| r.start)
            .filter(|&c| c > first_range.start)
            .min()
            .unwrap_or(u64::MAX);
        let range = first_range.start..(first_range.start + self.step_bytes).min(total).min(meet);

        self.mark(&range)?;
        for chunk in chunks(range.clone()) {
            let mut io = ChunkIo::new(&self.disks);
            match (state, first) {
                (MemberState::Rebuilding, _) => {
                    let mut sources = Vec::new();
                    for seg in view.segments(chunk.clone()) {
                        if let Some(plan) = view.reconstruction_of_all(&members, seg.start) {
                            sources.extend_from_slice(plan.sources());
                        }
                    }
                    sources.sort_unstable();
                    sources.dedup();
                    io.prefetch(sources, &chunk)?;
                    rebuild_step(&mut io, &view, &members, chunk)
                }
                (MemberState::FoldingIn | MemberState::FoldingOut, Member::Data(slot)) => {
                    let parity = view
                        .parity_rows()
                        .map(Member::Parity)
                        .filter(|&m| view.readable(m, chunk.start));
                    io.prefetch(std::iter::once(first).chain(parity), &chunk)?;
                    fold_step(&mut io, &view, slot, chunk)
                }
                _ => Err(StepError::WrongState(first)),
            }
            .map_err(step_error)?;
            io.flush_writes()?;
        }
        self.flush_all()?;
        let mut done = false;
        for &m in &members {
            done = advance(&mut self.sb, m, range.end).map_err(|e| Error::State(e.to_string()))?
                == Progress::Done;
        }
        self.commit_superblock()?;
        for &m in &members {
            if !self.sb.members.iter().any(|e| e.member == m) {
                // Folded out: no longer a member.
                self.disks.remove(&m);
            }
        }
        // Nothing else writes to the array yet, so these regions are clean now.
        let rs = self.sb.region_size;
        for region in range.start / rs..range.end.div_ceil(rs) {
            self.bitmap.clear(region);
        }
        Ok(Some(StepReport {
            members,
            state,
            from: range.start,
            reached: range.end,
            total,
            done,
        }))
    }

    /// Checks parity over the whole array. Unless `policy` only reports,
    /// each region is marked dirty before it may be written. `progress` is
    /// called with (bytes done, bytes in total).
    pub fn check(
        &mut self,
        policy: CheckPolicy,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<CheckReport> {
        let total = covered_bytes(&self.sb);
        let regions = total.div_ceil(self.sb.region_size);
        let mut report = CheckReport::default();
        for region in 0..regions {
            let range = self.region_range(region);
            if policy != CheckPolicy::Report {
                self.mark(&range)?;
            }
            let view = ArrayView::new(&self.sb);
            report.merge(self.check_region(&view, range.clone(), policy)?);
            if policy != CheckPolicy::Report {
                self.flush_all()?;
                self.bitmap.clear(region);
            }
            progress(range.end, total);
        }
        if policy != CheckPolicy::Report {
            self.persist_bitmap()?;
        }
        Ok(report)
    }

    /// Stops the array cleanly: flushes every member, clears the bitmap, and
    /// writes a clean superblock.
    pub fn stop(mut self) -> Result<Superblock> {
        self.flush_all()?;
        self.bitmap.clear_all();
        self.persist_bitmap()?;
        self.sb.clean = true;
        self.commit_superblock()?;
        Ok(self.sb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::array::{CreateSpec, create};
    use crate::device::tests::TempDisk;
    use crate::scan::probe_all;

    const MIB: u64 = 1 << 20;

    /// GF(2⁸) multiply, bit by bit (independent of `paritas_core::gf`).
    fn gf_mul(mut a: u8, mut b: u8) -> u8 {
        let mut p = 0u8;
        while b != 0 {
            if b & 1 != 0 {
                p ^= a;
            }
            let carry = a & 0x80 != 0;
            a <<= 1;
            if carry {
                a ^= 0x1D;
            }
            b >>= 1;
        }
        p
    }

    /// Test array: P and Q of 40 MiB, data disks of 39, 30 and 20 MiB.
    struct Rig {
        disks: Vec<TempDisk>,
    }

    impl Rig {
        fn new() -> Rig {
            let disks: Vec<TempDisk> = [40, 40, 39, 30, 20]
                .iter()
                .map(|&s| TempDisk::new(s * MIB))
                .collect();
            create(&CreateSpec {
                parity: vec![disks[0].path.clone(), disks[1].path.clone()],
                data: disks[2..].iter().map(|d| d.path.clone()).collect(),
                region_size: MIB,
            })
            .unwrap();
            // Fill the data disks with distinct patterns.
            for (k, d) in disks[2..].iter().enumerate() {
                let m = MemberDisk::open(&d.path, true).unwrap();
                let len = m.layout().data_bytes;
                let mut x = 0x1234_5678u32.wrapping_mul(k as u32 + 1);
                let data: Vec<u8> = (0..len)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        x as u8
                    })
                    .collect();
                m.write_data(&data, 0).unwrap();
                m.flush().unwrap();
            }
            Rig { disks }
        }

        fn paths(&self, skip: &[usize]) -> Vec<PathBuf> {
            (0..self.disks.len())
                .filter(|i| !skip.contains(i))
                .map(|i| self.disks[i].path.clone())
                .collect()
        }

        fn start(&self, skip: &[usize]) -> (Array, StartReport) {
            Array::start(probe_all(&self.paths(skip)), &StartOptions::default()).unwrap()
        }

        fn read(&self, i: usize) -> Vec<u8> {
            let m = MemberDisk::open(&self.disks[i].path, false).unwrap();
            let mut buf = vec![0u8; m.layout().data_bytes as usize];
            m.read_data(&mut buf, 0).unwrap();
            buf
        }

        /// Checks P = ⊕ Dᵢ and Q = ⊕ 2ⁱ·Dᵢ everywhere, independently of the engine.
        fn assert_parity(&self) {
            let p = self.read(0);
            let q = self.read(1);
            let mut want_p = vec![0u8; p.len()];
            let mut want_q = vec![0u8; q.len()];
            for slot in 0..3 {
                let d = self.read(2 + slot);
                let c = (0..slot).fold(1u8, |c, _| gf_mul(c, 2));
                for (i, &b) in d.iter().enumerate() {
                    want_p[i] ^= b;
                    want_q[i] ^= gf_mul(c, b);
                }
            }
            assert!(p == want_p, "P is wrong");
            assert!(q == want_q, "Q is wrong");
        }

        /// Inverts 4 KiB of a parity disk.
        fn corrupt_parity(&self, i: usize, offset: u64) {
            let m = MemberDisk::open(&self.disks[i].path, true).unwrap();
            let mut buf = vec![0u8; 4096];
            m.read_data(&mut buf, offset).unwrap();
            buf.iter_mut().for_each(|b| *b = !*b);
            m.write_data(&buf, offset).unwrap();
            m.flush().unwrap();
        }
    }

    fn run_to_completion(array: &mut Array) {
        while array.step().unwrap().is_some() {}
        assert!(!array.has_operations());
    }

    #[test]
    fn build_parity_then_clean_restart() {
        let rig = Rig::new();
        let (mut array, report) = rig.start(&[]);
        assert!(report.was_clean && !report.bitmap_lost);
        assert_eq!(report.dirty_regions, 0);
        assert_eq!(report.health.spare_redundancy, Some(0));
        array.set_step_bytes(5 * MIB);
        let first = array.step().unwrap().unwrap();
        assert_eq!(first.members, vec![Member::Parity(0), Member::Parity(1)]);
        assert_eq!(
            (first.reached, first.total, first.done),
            (5 * MIB, 22 * MIB, false)
        );
        run_to_completion(&mut array);
        assert_eq!(array.health().spare_redundancy, Some(2));
        let generation = array.stop().unwrap().generation;
        rig.assert_parity();

        let (mut array, report) = rig.start(&[]);
        assert!(report.was_clean);
        assert_eq!(array.superblock().generation, generation + 1);
        assert!(!array.has_operations());
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        assert_eq!(check.checked, 22 * MIB);
        array.stop().unwrap();
    }

    #[test]
    fn lagging_rebuild_catches_up_then_joins() {
        let rig = Rig::new();
        let (mut array, _) = rig.start(&[]);
        array.set_step_bytes(3 * MIB);
        // Parity P alone gets ahead (as after a crash with an older version).
        let sb = &mut array.sb;
        sb.members
            .iter_mut()
            .find(|e| e.member == Member::Parity(0))
            .unwrap()
            .checkpoint = 0;
        let view = ArrayView::new(&array.sb);
        let mut io = ChunkIo::new(&array.disks);
        rebuild_step(&mut io, &view, &[Member::Parity(0)], 0..2 * MIB).unwrap();
        io.flush_writes().unwrap();
        advance(&mut array.sb, Member::Parity(0), 2 * MIB).unwrap();

        let s = array.step().unwrap().unwrap();
        assert_eq!(
            (s.members.clone(), s.from, s.reached),
            (vec![Member::Parity(1)], 0, 2 * MIB)
        );
        let s = array.step().unwrap().unwrap();
        assert_eq!(s.members, vec![Member::Parity(0), Member::Parity(1)]);
        assert_eq!((s.from, s.reached), (2 * MIB, 5 * MIB));
        run_to_completion(&mut array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn unclean_stop_resyncs_dirty_regions() {
        let rig = Rig::new();
        let (mut array, _) = rig.start(&[]);
        run_to_completion(&mut array);
        // A write was in flight in region 5 at power loss: marked dirty,
        // parity half-updated.
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        rig.corrupt_parity(1, 5 * MIB);

        let (mut array, report) = rig.start(&[]);
        assert!(!report.was_clean && !report.bitmap_lost);
        assert_eq!(report.dirty_regions, 1);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 8192);
        assert_eq!(array.dirty_regions(), 0);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn lost_bitmap_resyncs_everything() {
        let rig = Rig::new();
        let (mut array, _) = rig.start(&[]);
        run_to_completion(&mut array);
        drop(array);
        rig.corrupt_parity(0, 20 * MIB);
        for i in [0, 1] {
            let m = MemberDisk::open(&rig.disks[i].path, true).unwrap();
            for slot in paritas_core::format::BITMAP_SLOT_OFFSETS {
                m.device()
                    .zero(m.layout().metadata_offset + slot, MIB)
                    .unwrap();
            }
        }
        let (mut array, report) = rig.start(&[]);
        assert!(!report.was_clean && report.bitmap_lost);
        assert_eq!(report.dirty_regions, 22);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 4096);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn crash_during_rebuild_resumes() {
        let rig = Rig::new();
        let (mut array, _) = rig.start(&[]);
        array.set_step_bytes(MIB);
        for _ in 0..7 {
            array.step().unwrap();
        }
        // Crash while rebuilding region 7: marked dirty, half written.
        array.mark(&(7 * MIB..8 * MIB)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 7 * MIB);

        let (mut array, report) = rig.start(&[]);
        assert!(!report.was_clean);
        for row in [0, 1] {
            let p = array
                .superblock()
                .members
                .iter()
                .find(|e| e.member == Member::Parity(row))
                .unwrap();
            assert_eq!((p.state, p.checkpoint), (MemberState::Rebuilding, 7 * MIB));
        }
        array.resync(|_, _| {}).unwrap();
        run_to_completion(&mut array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn missing_disk_is_marked_then_stale() {
        let rig = Rig::new();
        let (mut array, _) = rig.start(&[]);
        run_to_completion(&mut array);
        array.stop().unwrap();

        // Data disk 3 (slot 1) absent at start.
        let (array, report) = rig.start(&[3]);
        assert_eq!(report.newly_missing, vec![Member::Data(1)]);
        assert_eq!(report.health.unavailable_data, vec![1]);
        assert_eq!(report.health.spare_redundancy, Some(1));
        array.stop().unwrap();

        // It comes back, but the array carried on without it.
        let (array, report) = rig.start(&[]);
        assert!(report.newly_missing.is_empty());
        assert_eq!(report.stale.len(), 1);
        assert_eq!(report.stale[0].0, Member::Data(1));
        array.stop().unwrap();

        // Three disks gone: more than parity covers, so it does not start.
        let e =
            Array::start(probe_all(&rig.paths(&[2, 3, 4])), &StartOptions::default()).unwrap_err();
        assert!(e.to_string().contains("not starting"), "{e}");
    }

    #[test]
    fn repairs_metadata_at_start() {
        let rig = Rig::new();
        let path = &rig.disks[3].path;
        let m = MemberDisk::open(path, true).unwrap();
        m.device().write_at(&[0xFF; 512], 512).unwrap(); // primary GPT header
        m.device()
            .write_at(&[0xFF; 512], m.layout().metadata_offset)
            .unwrap(); // superblock A
        m.flush().unwrap();
        drop(m);
        let (array, report) = rig.start(&[]);
        assert_eq!(report.repaired.len(), 2);
        array.stop().unwrap();
        match crate::scan::probe(path) {
            Probe::Member {
                copies,
                gpt_needs_repair,
                ..
            } => {
                assert_eq!(
                    copies,
                    paritas_core::format::superblock::CopyStatus::BothCurrent
                );
                assert!(!gpt_needs_repair);
            }
            other => panic!("{other:?}"),
        }
    }
}
