//! A started array: start-up, I/O, crash resync, member operations, and stop.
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
//! # Concurrency
//!
//! An [`Array`] is shared between threads: the I/O handlers of the array
//! devices, a background operation, and the bitmap cleaner. Three locks,
//! always taken in this order:
//!
//! 1. **Range locks** on parity offsets. Parity at offset X depends on every
//!    data disk at X, so writes, degraded reads, operation steps and checks
//!    that overlap must not interleave, even on different data disks.
//!    Requests lock just their bytes; steps, checks and the bitmap cleaner
//!    lock whole regions, so they exclude every request in them.
//! 2. **The tracker**: the dirty bitmap and when each region was last written.
//! 3. **The state**: superblock, view and open disks. Read-locked for I/O;
//!    write-locked to change the superblock (an operation's checkpoint, a
//!    member failing).
//!
//! # Crash safety
//!
//! Before anything in a region is written, the region is marked dirty and
//! the bitmap persisted. Bits are cleared lazily by [`Array::clean_idle`]:
//! a region that has had no writes for a whole cleaning interval is locked,
//! the disks flushed, and its bit cleared.
//!
//! # Member failure
//!
//! An I/O error on a member fails it: the member is marked missing in a
//! persisted superblock, its disk closed, and the request retried without
//! it.
//!
//! # Members coming back (design doc §6.1)
//!
//! An active member that drops out gets an entry in the out-of-date record
//! on the parity disks, seeded with the regions dirty at that moment (a
//! write may have been under way on it). Before any write that leaves a
//! missing member behind (a write to its data slot, or any write while a
//! parity disk is missing), the units it covers are marked in that
//! member's entry and the record persisted, as for the dirty bitmap. When
//! the member's disk is found again at a start, it is brought back by
//! [`Array::bring_back`]: only its out-of-date units are rebuilt from the
//! others. A unit that cannot be rebuilt, because too many members are out
//! of date there at once, is accepted as the disks hold it and its parity
//! recomputed, as after a crash. The record is rewritten with every
//! superblock change and stores the generation; one older than the
//! superblock is not trusted, and members without an entry are rebuilt in
//! full, as before. A write that failed after some of its writes were issued is retried
//! as a reconstruct-write, which recomputes parity from the data rather than
//! from old (possibly already overwritten) contents.
//!
//! # Parity in doubt
//!
//! After an unclean stop, parity is recomputed from the data in the dirty
//! regions ([`Array::resync`]). Where a data disk in parity there is
//! unreadable (missing), that cannot be done: a write may have been under
//! way, so parity there, and the missing disk's data read from it, may be
//! wrong. Such places are marked in the parity disks' own entries of the
//! out-of-date record (kept while they are in use, not only while they
//! are missing), so the record survives the dirty bitmap being cleared,
//! and are recomputed by the next [`Array::resync`] that can read every
//! data disk there ([`Array::parity_in_doubt`] says how much is left).

mod adding;
mod growing;
mod swap;
pub use adding::can_add;
pub use growing::{GrowStep, Growth};
pub use swap::{Swap, SwapStep};

use crate::array::{inspect, write_superblocks};
use crate::chunkio::ChunkIo;
use crate::device::BlockDevice;
use crate::fault::{Fault, Faults};
use crate::member::{MemberDisk, Role, flush_parallel};
use crate::random::uuid_v4;
use crate::scan::Probe;
use crate::{Error, Result};
use paritas_core::engine::ArrayView;
use paritas_core::engine::assembly::health_of as health_of_sb;
use paritas_core::engine::assembly::{Health, health_of};
use paritas_core::engine::exec::{
    ExecError, MemberIo, execute_read, execute_write, reconstruct_all,
};
use paritas_core::engine::locks::RangeLocks;
use paritas_core::engine::ops::{
    CheckPolicy, CheckReport, Progress, StepError, advance, check_step, fold_step, leave_step,
    next_step, rebuild_step, reconstruct_range, start_fold_in, start_fold_out, start_parity_add,
    start_rebuild,
};
use paritas_core::engine::plan::{ReadSource, WriteMode};
use paritas_core::format::Uuid;
use paritas_core::format::bitmap::DirtyBitmap;
use paritas_core::format::filling::Filling;
use paritas_core::format::growing::Growing;
use paritas_core::format::lost::Lost;
use paritas_core::format::outdated::OutOfDate;
use paritas_core::format::superblock::{MemberState, Superblock};
use paritas_core::recovery::Member;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard};

/// Largest single read or write a step issues to one member.
const CHUNK: u64 = 4 << 20;

/// Default amount of an operation done between checkpoints.
const DEFAULT_STEP_BYTES: u64 = 512 << 20;

/// How many times a request is retried after members fail under it, or
/// after a read error is corrected: as many can vanish at once as there can be
/// parity disks, and some more.
const MAX_RETRIES: usize = 3 + paritas_core::coefficients::MAX_PARITY;

/// Read errors corrected on one member before it is failed, as in md: a disk
/// that keeps growing bad sectors is on its way out.
pub const MAX_READ_ERRORS: u64 = 20;

/// Failed data writes retried on one member before it is failed. A write
/// that fails is tried again (after [`WRITE_RETRY_PAUSE`]) unless the disk
/// is gone: a link reset or a brief timeout should not drop protection.
pub const MAX_WRITE_ERRORS: u64 = 10;

/// Times one request retries a failed write to a member before failing it,
/// so that the request can still end well, written without it.
const WRITE_RETRIES_PER_REQUEST: usize = 2;

/// The pause before retrying a failed write, so a resetting link has time
/// to come back.
const WRITE_RETRY_PAUSE: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(1)
} else {
    std::time::Duration::from_millis(500)
};

/// A member I/O that takes longer than this is counted as slow: a disk
/// that answers, but slowly, which usually means it is retrying bad
/// sectors or its link is failing. One that does not answer at all is
/// given up on later (see [`crate::deadline`]), and fails the disk.
/// (Shorter in tests.)
pub const SLOW_IO: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_millis(50)
} else {
    std::time::Duration::from_secs(10)
};

/// Slow I/Os seen on one member since start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SlowIo {
    /// How many.
    pub count: u64,
    /// The slowest, in milliseconds.
    pub worst_ms: u64,
    /// How many times it was slow for a while: those within
    /// [`SLOW_SPELL`] of the first are one time.
    pub times: u64,
    /// When the last of those began.
    began: Option<std::time::Instant>,
}

/// Slow requests this close together have one cause, most likely: many files
/// written at once to a flash stick, or a disk waking up.
pub const SLOW_SPELL: std::time::Duration = std::time::Duration::from_secs(600);

impl SlowIo {
    /// Counts one that took `took`, ended at `now`.
    fn add(&mut self, took: std::time::Duration, now: std::time::Instant) {
        self.count += 1;
        self.worst_ms = self.worst_ms.max(took.as_millis() as u64);
        if self
            .began
            .is_none_or(|at| now.duration_since(at) >= SLOW_SPELL)
        {
            self.times += 1;
            self.began = Some(now);
        }
    }
}

/// A disk added to the array (see [`Array::add_data_disk`] and
/// [`Array::add_parity_disk`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Added {
    /// Its place in the array.
    pub member: Member,
    /// The size of its data region, in bytes.
    pub data_bytes: u64,
    /// Bytes of the disk left unused beyond it: on a disk larger than the
    /// array can use (a data disk larger than the smallest parity disk).
    pub unused: u64,
    /// Whether the array has no parity disk, so that nothing protects it.
    pub alone: bool,
}

impl Added {
    /// The same, for a disk added while the array is used.
    pub fn words_while_served(&self, disk: &std::path::Path) -> String {
        let words = self.words(disk, None);
        words.replace("the array is starting, and ", "")
    }

    /// How it is told, for one added while the array was stopped: what it
    /// became, what happens next, and any part of it left unused;
    /// `start_error` if the array did not start.
    pub fn words(&self, disk: &std::path::Path, start_error: Option<String>) -> String {
        let added = self;
        let name = crate::names::member_name(added.member);
        let next = match added.member {
            paritas_core::recovery::Member::Data(_) if added.alone => format!(
                "{name} can be formatted and used (nothing protects it until a parity disk is added)"
            ),
            paritas_core::recovery::Member::Data(_) => format!(
                "{name} is folded into parity in the background (it can be formatted and used \
             meanwhile)"
            ),
            paritas_core::recovery::Member::Parity(_) => format!(
                "{name} is computed from the data disks in the background (until it is done, the \
             array survives no more failures than before)"
            ),
        };
        let unused = if added.unused > 0 {
            format!(
                ". It uses {} of its {}: {}",
                crate::notify::human_bytes(added.data_bytes),
                crate::notify::human_bytes(added.data_bytes + added.unused),
                match added.member {
                    paritas_core::recovery::Member::Data(_) =>
                        "no more than the smallest parity disk; the rest is unused until parity is \
                     on larger disks",
                    paritas_core::recovery::Member::Parity(_) =>
                        "as much as the largest parity disk already in the array",
                }
            )
        } else {
            String::new()
        };
        match start_error {
            None => format!(
                "{} added as {name}; the array is starting, and {next}{unused}",
                disk.display()
            ),
            Some(e) => format!(
                "{} added as {name}, but the array did not start: {e}{unused}",
                disk.display()
            ),
        }
    }
}

/// How to start an array.
#[derive(Clone, Debug, Default)]
pub struct StartOptions {
    /// Which array, if disks from several are present.
    pub array: Option<Uuid>,
    /// How writes update parity. [`WriteMode::Auto`] (the default) means
    /// read-modify-write, which touches only the target and parity disks.
    pub write_mode: WriteMode,
    /// Start even if more disks are unavailable than parity covers: the
    /// other data disks are served, the lost ones cannot be read (see
    /// [`SlotInfo::readable`]) until their disks are back.
    pub allow_lost: bool,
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
    /// Members found but out of date everywhere; they must be rebuilt.
    pub stale: Vec<(Member, PathBuf)>,
    /// Members found out of date in places only, with how many units
    /// (see [`Array::record_unit`]): [`Array::bring_back`] brings them back.
    pub returning: Vec<(Member, PathBuf, u64)>,
    /// Metadata repaired on each disk.
    pub repaired: Vec<(PathBuf, String)>,
    /// Disks that looked like members but could not be used.
    pub unusable: Vec<(PathBuf, Error)>,
    /// The change of a member's disk that goes on (see [`Swap`]).
    pub changing: Option<Swap>,
    /// Data disks that are larger from this start on, with their bytes
    /// before and now (see [`Growth`]).
    pub grown: Vec<(Member, u64, u64)>,
    /// Data disks that were ready to be larger and are not, with why.
    pub not_grown: Vec<(Member, String)>,
    /// Protection after start.
    pub health: Health,
}

/// What [`Array::bring_back`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroughtBack {
    /// Members now back in use.
    pub members: Vec<Member>,
    /// Units rebuilt from the other members.
    pub rebuilt: u64,
    /// Units where too many members were out of date to rebuild them:
    /// accepted as the disks hold them, with parity recomputed. Anything
    /// written to them while their member was missing is lost.
    pub accepted: u64,
    /// Members still out of date somewhere, because parity could not be
    /// recomputed there either (a data disk is missing); they stay missing.
    pub left: Vec<Member>,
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
    /// Why the operation was set aside, if it could not go on (see
    /// [`Array::set_aside`]); other operations carry on meanwhile.
    pub set_aside: Option<String>,
}

/// A data slot served as a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    /// The data slot.
    pub slot: usize,
    /// Its size in bytes.
    pub bytes: u64,
    /// Whether its disk is present (otherwise it is emulated from parity).
    pub present: bool,
    /// Whether it can be read: present, or emulated from parity. False
    /// when more disks are lost than parity covers.
    pub readable: bool,
    /// Whether it is being taken out of the array: not to be used.
    pub leaving: bool,
}

/// Superblock, view and open disks.
#[derive(Debug)]
struct State {
    sb: Superblock,
    view: ArrayView,
    /// Open disks: members in use, and missing members being brought back.
    disks: BTreeMap<Member, MemberDisk>,
    /// Simulated disk failures, for tests.
    faults: Faults,
    /// The out-of-date record. Locked after the state, never before.
    record: Mutex<OutOfDate>,
    /// A copy of the dirty bitmap's bits, for seeding a failing member's
    /// entry in the record (the tracker cannot be locked then).
    dirty: Arc<DirtyMirror>,
    /// Slow I/Os by member, shared with the array.
    slow: Arc<Mutex<BTreeMap<Member, SlowIo>>>,
    /// Bytes of data slots lost (see [`paritas_core::format::lost`]).
    /// Locked after the state, never before.
    lost: Mutex<Lost>,
    /// Why each member failed since start, in words.
    failures: BTreeMap<Member, String>,
    /// Data slots cut off since the start: their disk failed with nothing to
    /// stand in for all of it, so what was written to them last may be gone,
    /// also once the disk is back (see [`Array::cut_off`]).
    cut_off: BTreeSet<usize>,
}

/// The dirty bitmap's bits, readable without the tracker.
#[derive(Debug)]
struct DirtyMirror {
    region_size: u64,
    words: Vec<AtomicU64>,
}

impl DirtyMirror {
    fn of(bitmap: &DirtyBitmap) -> DirtyMirror {
        let words = (0..bitmap.region_count().div_ceil(64))
            .map(|_| AtomicU64::new(0))
            .collect();
        let mirror = DirtyMirror {
            region_size: bitmap.region_size(),
            words,
        };
        for r in bitmap.dirty_regions() {
            mirror.set(r);
        }
        mirror
    }

    // Past the end, where the first parity disk is larger than the data
    // disks were, no request goes.
    fn set(&self, region: u64) {
        if let Some(w) = self.words.get((region / 64) as usize) {
            w.fetch_or(1 << (region % 64), Ordering::SeqCst);
        }
    }

    fn clear(&self, region: u64) {
        if let Some(w) = self.words.get((region / 64) as usize) {
            w.fetch_and(!(1 << (region % 64)), Ordering::SeqCst);
        }
    }

    /// The dirty regions, as byte ranges.
    fn ranges(&self) -> Vec<Range<u64>> {
        let rs = self.region_size;
        self.words
            .iter()
            .enumerate()
            .flat_map(|(w, word)| {
                let bits = word.load(Ordering::SeqCst);
                (0..64u64)
                    .filter(move |i| bits & (1 << i) != 0)
                    .map(move |i| (w as u64 * 64 + i) * rs..(w as u64 * 64 + i + 1) * rs)
            })
            .collect()
    }
}

impl State {
    /// Fails like the disk would, if a fault was injected into a member,
    /// for metadata writes and flushes.
    fn injected_any(&self, members: impl Iterator<Item = Member>) -> Result<()> {
        members
            .into_iter()
            .try_for_each(|m| match self.disks.get(&m) {
                Some(d) => self.faults.check(m, d.path(), true),
                None => Ok(()),
            })
    }

    /// The present member an I/O error came from, if any.
    fn member_of(&self, e: &Error) -> Option<Member> {
        let Error::Io { path, .. } = e else {
            return None;
        };
        self.disks
            .iter()
            .find(|(_, d)| d.path() == path.as_path())
            .map(|(m, _)| *m)
    }

    /// Marks a present member failed and closes its disk, in memory only.
    /// Returns false if it was not present.
    fn mark_failed(&mut self, member: Member, why: &Error) -> bool {
        let held = self.held_slots();
        let Some(disk) = self.disks.remove(&member) else {
            return false;
        };
        let reason = failure_reason(disk.path(), why);
        eprintln!(
            "paritasd: {} failed: {reason}; continuing without it",
            crate::names::member_name(member)
        );
        self.failures.insert(member, reason);
        let entry = self
            .sb
            .members
            .iter_mut()
            .find(|e| e.member == member)
            .expect("present member is in the table");
        let was = entry.state;
        entry.state = entry.state.on_failure();
        if !entry.state.has_checkpoint() {
            entry.checkpoint = 0;
        }
        let uuid = entry.uuid;
        if was == MemberState::Active {
            // From here on, writes that leave it behind are recorded. A
            // write may have been under way on it in any dirty region.
            // (Without parity none does.)
            let record = self.record.get_mut().unwrap();
            if record.track(uuid) && self.sb.has_parity() {
                for r in self.dirty.ranges() {
                    record.mark(uuid, r.start, r.end - r.start);
                }
            }
        }
        self.view = ArrayView::new(&self.sb);
        let still = self.held_slots();
        self.cut_off.extend(held.difference(&still));
        true
    }

    /// The data slots all of whose contents can be read, from their disks or
    /// made from parity.
    fn held_slots(&self) -> BTreeSet<usize> {
        let held = |slot: usize, bytes: u64| {
            self.view
                .plan_read(slot, 0..bytes)
                .is_ok_and(|plan| plan.iter().all(|s| s.source != ReadSource::Unavailable))
        };
        self.sb
            .members
            .iter()
            .filter_map(|e| match e.member {
                Member::Data(slot) => held(slot, e.data_region_bytes).then_some(slot),
                Member::Parity(_) => None,
            })
            .collect()
    }

    /// Whether `member` is in use: its disk is open and it is not missing
    /// (a missing member's disk is open while it is brought back).
    fn in_use(&self, member: Member) -> bool {
        self.disks.contains_key(&member)
            && self
                .sb
                .members
                .iter()
                .any(|e| e.member == member && !e.state.is_missing())
    }

    /// Missing members whose disks are open, to be brought back.
    fn returning(&self) -> Vec<(Member, Uuid)> {
        self.sb
            .members
            .iter()
            .filter(|e| e.state == MemberState::Missing && self.disks.contains_key(&e.member))
            .map(|e| (e.member, e.uuid))
            .collect()
    }

    /// Writes the out-of-date record, with the current generation, to every
    /// present parity disk, durably.
    fn write_record(&self, record: &mut OutOfDate) -> Result<()> {
        let parity: Vec<Member> = self
            .disks
            .keys()
            .copied()
            .filter(|m| matches!(m, Member::Parity(_)))
            .collect();
        self.injected_any(parity.iter().copied())?;
        record.set_generation(self.sb.generation);
        let (slot, bytes) = record.encode_next();
        let disks: Vec<&MemberDisk> = parity.iter().map(|m| &self.disks[m]).collect();
        for d in &disks {
            d.write_outdated(slot, &bytes)?;
        }
        flush_parallel(disks)
    }

    /// Writes the lost-bytes record to every present member, durably.
    fn write_lost(&self, lost: &mut Lost) -> Result<()> {
        self.injected_any(self.disks.keys().copied())?;
        let (slot, bytes) = lost.encode_next(self.sb.array_uuid);
        let disks: Vec<&MemberDisk> = self.disks.values().collect();
        for d in &disks {
            d.write_lost(slot, &bytes)?;
        }
        flush_parallel(disks)
    }

    /// Records that a write to `range` (of data slot `slot`, or of parity
    /// only) leaves missing members behind, persisting the record if that
    /// changed it.
    fn mark_outdated(&self, slot: Option<usize>, range: &Range<u64>) -> Result<()> {
        let mut record = self.record.lock().unwrap();
        let mut changed = false;
        for e in &self.sb.members {
            if e.state != MemberState::Missing {
                continue;
            }
            let behind = match e.member {
                Member::Parity(_) => true,
                Member::Data(s) => Some(s) == slot,
            };
            if behind {
                changed |= record.mark(e.uuid, range.start, range.end - range.start);
            }
        }
        if changed {
            self.write_record(&mut record)?;
        }
        Ok(())
    }

    /// [`State::commit`], failing any member whose superblock cannot be
    /// written, and committing again without it.
    fn commit_dropping_failed(&mut self) -> Result<()> {
        loop {
            let e = match self.commit() {
                Ok(()) => return Ok(()),
                Err(e) => e,
            };
            match self.member_of(&e) {
                Some(m) => {
                    self.mark_failed(m, &e);
                }
                None => return Err(e),
            }
        }
    }

    /// Writes the current superblock (generation unchanged) to every present member.
    fn write_superblock(&self) -> Result<()> {
        self.injected_any(self.disks.keys().copied())?;
        let targets: Vec<(&MemberDisk, Uuid)> = self
            .disks
            .iter()
            .filter_map(|(m, d)| {
                let e = self.sb.members.iter().find(|e| e.member == *m)?;
                Some((d, e.uuid))
            })
            .collect();
        write_superblocks(&targets, &self.sb)?;
        // A disk being filled goes with this generation from here on.
        if let Some(t) = self.disks.values().find_map(MemberDisk::twin) {
            t.write_record(self.sb.generation);
        }
        Ok(())
    }

    /// Records a change to the superblock: next generation, written
    /// everywhere, then the out-of-date record with that generation.
    fn commit(&mut self) -> Result<()> {
        self.sb.generation += 1;
        self.view = ArrayView::new(&self.sb);
        self.write_superblock()?;
        let keep = kept_in_record(&self.sb);
        let mut record = self.record.lock().unwrap();
        let gone: Vec<Uuid> = record.members().filter(|u| !keep.contains(u)).collect();
        for u in gone {
            record.forget(u);
        }
        self.write_record(&mut record)
    }

    fn flush_all(&self) -> Result<()> {
        self.injected_any(self.disks.keys().copied())?;
        flush_parallel(self.disks.values())
    }

    /// Writes an encoded bitmap to every present parity disk, durably.
    fn write_bitmap(&self, slot: usize, bytes: &[u8]) -> Result<()> {
        self.injected_any(
            self.disks
                .keys()
                .copied()
                .filter(|m| matches!(m, Member::Parity(_))),
        )?;
        let parity: Vec<&MemberDisk> = self
            .disks
            .iter()
            .filter(|(m, _)| matches!(m, Member::Parity(_)))
            .map(|(_, d)| d)
            .collect();
        for d in &parity {
            d.write_bitmap(slot, bytes)?;
        }
        flush_parallel(parity)
    }
}

/// The dirty bitmap, and the cleaning interval in which each dirty region
/// was last written.
#[derive(Debug)]
struct Tracker {
    bitmap: DirtyBitmap,
    epoch: u64,
    last_write: BTreeMap<u64, u64>,
}

/// Range locks that callers wait for.
#[derive(Debug, Default)]
struct LockTable {
    held: Mutex<RangeLocks>,
    released: Condvar,
}

struct RangeGuard<'a> {
    table: &'a LockTable,
    range: Range<u64>,
}

impl LockTable {
    fn lock(&self, range: Range<u64>) -> RangeGuard<'_> {
        let mut held = self.held.lock().unwrap();
        while !held.try_lock(range.clone()) {
            held = self.released.wait(held).unwrap();
        }
        RangeGuard { table: self, range }
    }

    fn try_lock(&self, range: Range<u64>) -> Option<RangeGuard<'_>> {
        // Not `then_some`: that would build (and so drop, unlocking) a guard
        // even when the range was not taken.
        let taken = self.held.lock().unwrap().try_lock(range.clone());
        if taken {
            Some(RangeGuard { table: self, range })
        } else {
            None
        }
    }
}

impl Drop for RangeGuard<'_> {
    fn drop(&mut self) {
        self.table.held.lock().unwrap().unlock(self.range.clone());
        self.table.released.notify_all();
    }
}

/// Why a member's disk was failed, in words, from the error that failed it.
fn failure_reason(path: &std::path::Path, why: &Error) -> String {
    // A disk that went away (unplugged, or its cable, hub or controller
    // failed) fails its I/O with whatever the kernel picks, such as "No
    // space left on device": say what happened instead.
    if path.starts_with("/dev") && !path.exists() {
        format!(
            "{} disappeared (unplugged, or its cable, hub or controller failed)",
            path.display()
        )
    } else if why.is_hung() {
        format!(
            "{} stopped answering (a {} had no answer in {} s)",
            path.display(),
            match why {
                Error::Io { action, .. } => action,
                _ => "request",
            },
            crate::deadline::IO_DEADLINE.as_secs()
        )
    } else {
        why.to_string()
    }
}

/// Member I/O for array requests: direct, sequential, and remembering which
/// member an error came from and whether anything was written.
struct RequestIo<'a> {
    state: &'a State,
    disks: &'a BTreeMap<Member, MemberDisk>,
    failed: Option<Member>,
    wrote: bool,
}

impl<'a> RequestIo<'a> {
    fn new(state: &'a State) -> RequestIo<'a> {
        RequestIo {
            state,
            disks: &state.disks,
            failed: None,
            wrote: false,
        }
    }

    /// Reads or writes `member`, noting which member an I/O error came from.
    fn io(
        &mut self,
        member: Member,
        range: Range<u64>,
        write: bool,
        op: impl FnOnce(&MemberDisk) -> Result<()>,
    ) -> Result<()> {
        let disk = self
            .disks
            .get(&member)
            .ok_or_else(|| Error::State(format!("{member} is not present")))?;
        let started = std::time::Instant::now();
        let r = self
            .state
            .faults
            .check_data(member, disk.path(), range, write)
            .and_then(|()| op(disk));
        let took = started.elapsed();
        if took >= SLOW_IO {
            let mut slow = self.state.slow.lock().unwrap();
            let s = slow.entry(member).or_default();
            s.add(took, std::time::Instant::now());
            eprintln!(
                "paritasd: {member}: a {} took {:.1} s",
                if write { "write" } else { "read" },
                took.as_secs_f64()
            );
        }
        if matches!(r, Err(Error::Io { .. })) {
            self.failed = Some(member);
        }
        r
    }
}

impl MemberIo for RequestIo<'_> {
    type Error = Error;
    fn read(&mut self, member: Member, offset: u64, buf: &mut [u8]) -> Result<()> {
        let range = offset..offset + buf.len() as u64;
        self.io(member, range, false, |d| d.read_data(buf, offset))
    }
    fn write(&mut self, member: Member, offset: u64, data: &[u8]) -> Result<()> {
        self.wrote = true;
        let range = offset..offset + data.len() as u64;
        self.io(member, range, true, |d| d.write_data(data, offset))
    }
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

fn exec_error(e: ExecError<Error>) -> Error {
    match e {
        ExecError::Io(e) => e,
        ExecError::Unavailable(r) => Error::State(format!(
            "bytes {}..{} cannot be reconstructed: too many members are unavailable",
            r.start, r.end
        )),
    }
}

/// Splits a range into pieces of at most [`CHUNK`] bytes.
fn chunks(range: Range<u64>) -> impl Iterator<Item = Range<u64>> {
    (range.start..range.end)
        .step_by(CHUNK as usize)
        .map(move |s| s..(s + CHUNK).min(range.end))
}

/// What the bitmap covers: the largest parity data region, or, without
/// parity, the largest data disk's (it is in memory only then).
fn covered_bytes(sb: &Superblock) -> u64 {
    let parity = sb.has_parity();
    sb.members
        .iter()
        .filter(|m| matches!(m.member, Member::Parity(_)) == parity)
        .map(|m| m.data_region_bytes)
        .max()
        .unwrap_or(0)
}

/// How large a data disk's data region can be: the smallest parity disk's,
/// or any size without parity.
fn data_limit(sb: &Superblock) -> u64 {
    sb.members
        .iter()
        .filter(|e| matches!(e.member, Member::Parity(_)))
        .map(|e| e.data_region_bytes)
        .min()
        .unwrap_or(u64::MAX)
}

/// A started array, shareable between threads.
#[derive(Debug)]
pub struct Array {
    state: RwLock<State>,
    tracker: Mutex<Tracker>,
    /// The tracker's bits, shared with the state.
    dirty: Arc<DirtyMirror>,
    locks: LockTable,
    step_bytes: AtomicU64,
    write_mode: WriteMode,
    region_size: u64,
    covered: AtomicU64,
    block_size: u32,
    /// Read errors corrected on each member since start.
    read_errors: Mutex<BTreeMap<Member, u64>>,
    /// Failed writes retried on each member since start.
    write_errors: Mutex<BTreeMap<Member, u64>>,
    /// Slow I/Os on each member since start.
    slow: Arc<Mutex<BTreeMap<Member, SlowIo>>>,
    /// Operations that could not go on, with why.
    set_aside: Mutex<SetAside>,
    /// Data put right from parity that was in doubt there: it may be wrong
    /// (see [`Array::take_doubtful`]).
    doubtful: Mutex<BTreeMap<Member, Vec<Range<u64>>>>,
    /// When it was last recorded how far the change of a disk is.
    swap_recorded: Mutex<std::time::Instant>,
    /// The data disks that are to grow, with how far each is. Locked after
    /// the state, never before, and only for a moment.
    growing: Mutex<BTreeMap<Member, Growing>>,
    /// Held while that is worked on or given up. Locked before the state.
    grow_io: Mutex<()>,
    /// When it was last recorded how far that is.
    grow_recorded: Mutex<std::time::Instant>,
    /// When the array started, and the last file I/O since, in
    /// milliseconds after it plus one (0: none yet): a parity check backs
    /// off while the shares are busy.
    born: std::time::Instant,
    last_io: AtomicU64,
    /// What a start, or a disk coming back, left to do while the array is
    /// served (see [`Array::catch_up`]).
    catch_up: Mutex<CatchUp>,
}

/// Work left to do while the array is served: bringing back members whose
/// disks were found again, and the resync after an unclean stop.
#[derive(Debug, Default)]
struct CatchUp {
    /// The bring-back under way.
    back: Option<BackRun>,
    /// Units that could not be brought up to date in this bring-back.
    stuck: BTreeSet<u64>,
    /// Members given up on, with the superblock generation then and their
    /// disks: not taken back while it is the same, or until another disk is.
    given_up: Vec<(Member, u64, PathBuf)>,
    /// The resync under way.
    resync: Option<ResyncRun>,
    /// The superblock generation when parity last stayed in doubt though all
    /// data could be read, for a read error: it is not tried again while it
    /// is the same.
    still_doubted: Option<u64>,
}

#[derive(Debug, Default)]
struct BackRun {
    done: u64,
    total: u64,
    result: BroughtBack,
}

#[derive(Debug, Default)]
struct ResyncRun {
    /// Record units where parity is in doubt, then dirty regions, left.
    doubted: std::collections::VecDeque<u64>,
    regions: BTreeSet<u64>,
    done: u64,
    total: u64,
    found: CheckReport,
    unclean: bool,
    bitmap_lost: bool,
    dirty_regions: u64,
    doubted_before: u64,
}

/// What [`Array::catch_up`] is doing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CatchingUp {
    /// Bringing back disks that were found again.
    BringingBack,
    /// Recomputing parity where writes were under way at an unclean stop.
    Resyncing,
}

/// What one call to [`Array::catch_up`] did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatchUpEvent {
    /// A piece was done; more is left.
    Step,
    /// The members found again are back, or given up on.
    BroughtBack(BroughtBack),
    /// The resync finished.
    Resynced(Resynced),
}

/// What a resync did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resynced {
    /// What it found and corrected.
    pub found: CheckReport,
    /// Whether it followed an unclean stop (rather than parity left in
    /// doubt by an earlier crash only).
    pub unclean: bool,
    /// Whether no record of the writes survived, so all parity was checked.
    pub bitmap_lost: bool,
    /// Regions being written at the unclean stop.
    pub dirty_regions: u64,
    /// Bytes of parity in doubt before.
    pub doubted_before: u64,
    /// Bytes of parity still in doubt after (a data disk is missing there).
    pub doubted_after: u64,
}

/// How much of a region a report-only check reads under one lock, so
/// that requests there wait for a piece, not for the whole region.
const CHECK_PIECE: u64 = 4 << 20;

/// Operations set aside because they could not go on, so that the others
/// can: kept until a member's state changes (a disk fails, comes back, is
/// replaced, or an operation ends), which may let them go on, or until the
/// next start.
#[derive(Debug, Default)]
struct SetAside {
    /// Every member's state when they were set aside.
    states: Vec<(Member, MemberState)>,
    /// The members, with why.
    members: BTreeMap<Member, String>,
}

/// Members' states, for [`SetAside`].
fn member_states(sb: &Superblock) -> Vec<(Member, MemberState)> {
    sb.members.iter().map(|e| (e.member, e.state)).collect()
}

/// Why a read error could not be corrected.
enum Uncorrected {
    /// The member could not be repaired: fail it.
    FailMember(Error),
    /// Another member, needed to reconstruct, failed: fail that one.
    FailOther(Member, Error),
    /// Too few other members are readable there: the bytes are lost for
    /// now, but failing the member would lose more.
    Unrecoverable(Error),
}

/// Pieces a failing chunk is read in, to locate its unreadable blocks.
const PIECE: u64 = 64 << 10;

/// Most failed reads one correction may make while locating unreadable
/// blocks. A disk that fails more is treated as failing everywhere: on a
/// hard drive each failed read can take seconds.
const MAX_FAILED_READS: usize = 64;

/// Splits a range into pieces of at most `size` bytes.
fn pieces(range: Range<u64>, size: u64) -> impl Iterator<Item = Range<u64>> {
    (range.start..range.end)
        .step_by(size as usize)
        .map(move |s| s..(s + size).min(range.end))
}

/// Finds the unreadable blocks of `member` in `range` (block-aligned),
/// merged where adjacent. Reads each chunk, then the pieces of a failing
/// chunk, then the blocks of a failing piece: an isolated bad sector costs
/// three failed reads.
fn find_unreadable(
    io: &mut RequestIo<'_>,
    member: Member,
    range: Range<u64>,
    block: u64,
) -> Result<Vec<Range<u64>>> {
    let mut failures = 0;
    let mut readable = |r: &Range<u64>| -> Result<bool> {
        let mut buf = vec![0u8; (r.end - r.start) as usize];
        match io.read(member, r.start, &mut buf) {
            Ok(()) => Ok(true),
            Err(e) if e.is_read_error() => {
                failures += 1;
                if failures > MAX_FAILED_READS {
                    return Err(Error::State(format!(
                        "{member}: more than {MAX_FAILED_READS} reads failed while looking \
                         for its unreadable blocks; it is failing as a whole"
                    )));
                }
                Ok(false)
            }
            Err(e) => Err(e),
        }
    };
    let mut bad: Vec<Range<u64>> = Vec::new();
    for chunk in chunks(range) {
        if readable(&chunk)? {
            continue;
        }
        for piece in pieces(chunk, PIECE) {
            if readable(&piece)? {
                continue;
            }
            for b in pieces(piece, block) {
                if !readable(&b)? {
                    match bad.last_mut() {
                        Some(last) if last.end == b.start => last.end = b.end,
                        _ => bad.push(b),
                    }
                }
            }
        }
    }
    Ok(bad)
}

/// The UUIDs of parity members that are not missing: their entries in the
/// out-of-date record hold where parity is in doubt (a missing one's entry
/// says where it is out of date, as for any missing member).
fn parity_uuids(sb: &Superblock) -> Vec<Uuid> {
    sb.members
        .iter()
        .filter(|e| matches!(e.member, Member::Parity(_)) && !e.state.is_missing())
        .map(|e| e.uuid)
        .collect()
}

/// Members whose entries the out-of-date record keeps: missing members,
/// and parity members (whose entries hold where parity is in doubt).
fn kept_in_record(sb: &Superblock) -> BTreeSet<Uuid> {
    sb.members
        .iter()
        .filter(|e| e.state == MemberState::Missing || matches!(e.member, Member::Parity(_)))
        .map(|e| e.uuid)
        .collect()
}

/// The stale members of an assembled array that a start would bring back
/// (see [`Array::bring_back`]): those the out-of-date record on the parity
/// disks tracks, or, without parity, all that were missing, as nothing was
/// written in their place. Reads the record; opens nothing for writing.
pub fn returning_members(
    assembly: &paritas_core::engine::assembly::Assembly<PathBuf>,
) -> Vec<Member> {
    let sb = &assembly.superblock;
    let was_missing = |m: &Member| {
        sb.members
            .iter()
            .any(|e| e.member == *m && e.state == MemberState::Missing)
    };
    if !sb.has_parity() {
        return assembly.stale.keys().copied().filter(was_missing).collect();
    }
    let Ok(fresh) = OutOfDate::new(sb.array_uuid, sb.region_size, covered_bytes(sb)) else {
        return Vec::new();
    };
    let record = assembly
        .present
        .iter()
        .filter(|(m, _)| matches!(m, Member::Parity(_)))
        .filter_map(|(_, path)| {
            MemberDisk::open(path, false)
                .ok()?
                .read_outdated(sb.array_uuid)
                .ok()
        })
        .filter(|r| {
            r.generation() == sb.generation
                && r.unit() == fresh.unit()
                && r.units() == fresh.units()
        })
        .max_by_key(|r| r.sequence());
    let Some(record) = record else {
        return Vec::new();
    };
    assembly
        .stale
        .keys()
        .copied()
        .filter(|m| {
            sb.members
                .iter()
                .any(|e| e.member == *m && e.state == MemberState::Missing && record.tracks(e.uuid))
        })
        .collect()
}

/// [`health_of`] the array as it would be once the members in `returning`
/// are brought back.
pub fn health_with_returning(
    assembly: &paritas_core::engine::assembly::Assembly<PathBuf>,
    returning: &[Member],
) -> Health {
    let mut sb = assembly.next_superblock();
    for e in &mut sb.members {
        if returning.contains(&e.member) {
            e.state = MemberState::Active;
        }
    }
    health_of_sb(&sb)
}

impl Array {
    /// Starts the array from probe results (see the module documentation).
    pub fn start(
        probes: Vec<(PathBuf, Probe)>,
        options: &StartOptions,
    ) -> Result<(Array, StartReport)> {
        let filling: Vec<(PathBuf, Filling)> = probes
            .iter()
            .filter_map(|(path, p)| match p {
                Probe::Filling(f) => Some((path.clone(), *f)),
                _ => None,
            })
            .collect();
        let (inspection, unusable) = inspect(probes, options.array);
        let inspection = inspection?;
        let assembly = inspection.assembly;
        let mut next = assembly.next_superblock();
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
        // Disks whose rest is ready to be used are larger from here on.
        let mut growth = growing::plan(&disks, &mut next, &filling);

        let region_size = next.region_size;
        let covered = covered_bytes(&next);
        // The out-of-date record, if it saw every change up to the newest
        // superblock (see the module documentation).
        let fresh_record = OutOfDate::new(next.array_uuid, region_size, covered)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let mut record = disks
            .iter()
            .filter(|(m, _)| matches!(m, Member::Parity(_)))
            .filter_map(|(_, d)| d.read_outdated(next.array_uuid).ok())
            .filter(|r| {
                r.generation() == assembly.superblock.generation
                    && r.unit() == fresh_record.unit()
                    && r.units() == fresh_record.units()
            })
            .max_by_key(|r| r.sequence())
            .unwrap_or(fresh_record);

        // Stale members with an entry come back: open their disks.
        let mut returning = Vec::new();
        let mut stale = Vec::new();
        for (&member, path) in &assembly.stale {
            let entry = next.members.iter().find(|e| e.member == member).unwrap();
            // Without parity nothing was written in its place while it was
            // away: it is as it should be.
            if !next.has_parity() && entry.state == MemberState::Missing {
                record.track(entry.uuid);
            }
            let usable = entry.state == MemberState::Missing && record.tracks(entry.uuid);
            let opened = usable
                .then(|| -> Result<MemberDisk> {
                    let disk = MemberDisk::open(path, true)?;
                    let (own, _) = disk.read_superblock()?;
                    if own.array_uuid != next.array_uuid || own.member_uuid != entry.uuid {
                        return Err(Error::State(format!(
                            "{} changed since it was scanned",
                            path.display()
                        )));
                    }
                    disk.check_against(&own)?;
                    Ok(disk)
                })
                .and_then(Result::ok);
            match opened {
                Some(disk) => {
                    returning.push((
                        member,
                        path.clone(),
                        record.out_of_date(entry.uuid).len() as u64,
                    ));
                    disks.insert(member, disk);
                }
                None => stale.push((member, path.clone())),
            }
        }

        // Protection once the returning members are back.
        let mut hoped = next.clone();
        for e in &mut hoped.members {
            if returning.iter().any(|(m, _, _)| *m == e.member) {
                e.state = MemberState::Active;
            }
        }
        let health = health_of_sb(&hoped);
        if health.spare_redundancy.is_none() && !options.allow_lost {
            let names: Vec<String> = health
                .unavailable_data
                .iter()
                .map(|&slot| crate::names::member_name(Member::Data(slot)))
                .collect();
            return Err(Error::State(format!(
                "not starting: {} {} unavailable, and parity cannot cover {}; \
                 starting anyway (paritas start --force) serves the other disks",
                crate::names::list(&names),
                if names.len() == 1 { "is" } else { "are" },
                if names.len() == 1 { "it" } else { "them" }
            )));
        }

        let newly_missing: Vec<Member> = next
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
        let fresh = DirtyBitmap::new(next.array_uuid, region_size, covered)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let found = disks
            .iter()
            .filter(|(m, _)| matches!(m, Member::Parity(_)) && assembly.present.contains_key(m))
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
            // No parity that could disagree.
            (false, None) if !next.has_parity() => fresh,
            (false, None) => {
                bitmap_lost = true;
                let mut b = fresh;
                b.mark_all();
                b
            }
        };

        // Members that were active and are now missing are tracked from
        // here, seeded with the regions a write may have been under way in.
        for e in &next.members {
            let was_active = assembly
                .superblock
                .members
                .iter()
                .any(|old| old.member == e.member && old.state == MemberState::Active);
            if !(newly_missing.contains(&e.member) && was_active) || bitmap_lost {
                continue;
            }
            if record.track(e.uuid) {
                for r in bitmap.dirty_regions() {
                    record.mark(e.uuid, r * region_size, region_size);
                }
            }
        }
        let keep = kept_in_record(&next);
        let gone: Vec<Uuid> = record.members().filter(|u| !keep.contains(u)).collect();
        for u in gone {
            record.forget(u);
        }

        // As recorded when the array was made, whichever disks are here. An
        // array of a version that did not record it: as it was served then.
        let block_size = disks
            .values()
            .map(|d| d.device().logical_block_size())
            .max()
            .unwrap_or(512)
            .max(next.block_size);
        next.block_size = block_size;
        let dirty = Arc::new(DirtyMirror::of(&bitmap));
        let slow = Arc::new(Mutex::new(BTreeMap::new()));
        // The newest lost-bytes record on any disk.
        let copies: Vec<Vec<u8>> = disks
            .values()
            .filter_map(|d| d.read_lost_slots().ok())
            .flatten()
            .collect();
        let lost = paritas_core::format::lost::choose(&copies, next.array_uuid);
        // A disk's change goes on: before anything is written to the member.
        for (path, f) in &filling {
            // Without parity, what was written last before a crash is not
            // known, so neither is what the new disk misses.
            let unknown = bitmap_lost || (!was_clean && !next.has_parity());
            if unknown || !swap::goes_on(f, &assembly.superblock, &next) {
                continue;
            }
            let Some(disk) = disks.get_mut(&f.member).filter(|d| d.twin().is_none()) else {
                continue;
            };
            let dirty = bitmap
                .dirty_regions()
                .map(|r| r * region_size..(r + 1) * region_size);
            if let Err(e) = swap::go_on(disk, path, f, dirty) {
                eprintln!("paritasd: {}: {e}", path.display());
            }
        }
        growing::enlarge(&mut disks, &mut next, &mut growth);
        #[cfg(test)]
        growing::tests::cut("partitions");
        let mut state = State {
            view: ArrayView::new(&next),
            sb: next,
            disks,
            faults: Faults::default(),
            record: Mutex::new(record),
            dirty: dirty.clone(),
            slow: slow.clone(),
            lost: Mutex::new(lost),
            failures: BTreeMap::new(),
            cut_off: BTreeSet::new(),
        };
        state.write_superblock()?;
        state.write_record(&mut state.record.lock().unwrap())?;
        #[cfg(test)]
        growing::tests::cut("superblocks");
        let left = growing::settle(&mut state);
        let array = Array {
            state: RwLock::new(state),
            tracker: Mutex::new(Tracker {
                bitmap,
                epoch: 0,
                last_write: BTreeMap::new(),
            }),
            dirty,
            locks: LockTable::default(),
            step_bytes: AtomicU64::new(0),
            write_mode: match options.write_mode {
                WriteMode::Auto => WriteMode::ReadModifyWrite,
                m => m,
            },
            region_size,
            covered: AtomicU64::new(covered),
            block_size,
            read_errors: Mutex::new(BTreeMap::new()),
            write_errors: Mutex::new(BTreeMap::new()),
            slow,
            set_aside: Mutex::new(SetAside::default()),
            doubtful: Mutex::default(),
            swap_recorded: Mutex::new(std::time::Instant::now()),
            growing: Mutex::new(left),
            grow_io: Mutex::default(),
            grow_recorded: Mutex::new(std::time::Instant::now()),
            born: std::time::Instant::now(),
            last_io: AtomicU64::new(0),
            catch_up: Mutex::new(CatchUp::default()),
        };
        array.set_step_bytes(DEFAULT_STEP_BYTES);
        {
            let mut t = array.tracker();
            let state = array.state();
            array.persist(&mut t, &state)?;
            array.persist(&mut t, &state)?;
        }

        let report = StartReport {
            changing: array.swapping(),
            grown: growth.grown,
            not_grown: growth.not_grown,
            was_clean,
            bitmap_lost,
            dirty_regions: array.dirty_regions(),
            newly_missing,
            stale,
            returning,
            repaired,
            unusable,
            health: array.health(),
        };
        Ok((array, report))
    }

    fn state(&self) -> RwLockReadGuard<'_, State> {
        self.state.read().unwrap()
    }

    fn tracker(&self) -> MutexGuard<'_, Tracker> {
        self.tracker.lock().unwrap()
    }

    /// Writes the bitmap to its next slot on every present parity disk.
    fn persist(&self, t: &mut Tracker, state: &State) -> Result<()> {
        let (slot, bytes) = t.bitmap.encode_next();
        state.write_bitmap(slot, &bytes)
    }

    /// Runs `op`; if it fails with an I/O error from a member, fails that
    /// member and runs `op` again without it.
    fn tolerant<T>(&self, op: impl FnMut(&State) -> Result<T>) -> Result<T> {
        self.tolerant_in(None, op)
    }

    /// [`tolerant`](Self::tolerant) for an `op` confined to `range` (which
    /// the caller holds locked): read errors there are corrected instead
    /// (see [`recover`](Self::recover)). Terminates: each retry follows a
    /// failed member or a corrected read error, and both are limited.
    fn tolerant_in<T>(
        &self,
        range: Option<&Range<u64>>,
        mut op: impl FnMut(&State) -> Result<T>,
    ) -> Result<T> {
        for attempt in 0.. {
            let state = self.state();
            let e = match op(&state) {
                Ok(v) => return Ok(v),
                Err(e) => e,
            };
            let member = state.member_of(&e);
            drop(state);
            match (member, range) {
                (Some(m), Some(r)) => self.recover(m, e, r, attempt)?,
                (Some(m), None) => self.fail_member(m, &e)?,
                (None, _) => return Err(e),
            }
        }
        unreachable!("the loop returns")
    }

    /// Deals with `e`, an I/O error from `member` while working on `range`,
    /// which the caller holds locked. A read error is corrected (see
    /// [`correct`](Self::correct)); anything else, or a correction that
    /// fails, fails the member. `Ok` means the work can be tried again.
    ///
    /// `attempt` counts the request's earlier retries: a write is retried
    /// only [`WRITE_RETRIES_PER_REQUEST`] times, then the member is failed.
    fn recover(&self, member: Member, e: Error, range: &Range<u64>, attempt: usize) -> Result<()> {
        if e.is_write_error() && attempt < WRITE_RETRIES_PER_REQUEST {
            return self.retry_write(member, e);
        }
        if !e.is_read_error() {
            return self.fail_member(member, &e);
        }
        match self.correct(member, range) {
            Ok(()) => Ok(()),
            Err(Uncorrected::FailMember(why)) => self.fail_member(member, &why),
            Err(Uncorrected::FailOther(other, why)) => self.fail_member(other, &why),
            Err(Uncorrected::Unrecoverable(why)) => Err(why),
        }
    }

    /// Corrects read errors of `member` in `range`, which the caller holds
    /// locked: finds the unreadable blocks, reconstructs each from the other
    /// members, writes it back (a drive remaps a bad sector when it is
    /// written) and reads it again to check. Readable blocks are left alone.
    ///
    /// Where parity is in doubt after a crash, a data block made from it may
    /// be wrong. There is no better source, so it is written all the same,
    /// and kept for [`take_doubtful`](Self::take_doubtful) to tell.
    ///
    /// Counts against the member's budget of [`MAX_READ_ERRORS`], even if
    /// every block turns out readable (a transient error).
    fn correct(&self, member: Member, range: &Range<u64>) -> std::result::Result<(), Uncorrected> {
        use Uncorrected::*;
        let state = self.state();
        let Some(disk) = state.disks.get(&member) else {
            return Ok(()); // Already failed.
        };
        let block = disk.device().logical_block_size() as u64;
        let end = range.end.min(disk.layout().data_bytes);
        let start = (range.start / block * block).min(end);
        let mut io = RequestIo::new(&state);
        let bad = find_unreadable(&mut io, member, start..end, block).map_err(FailMember)?;

        let mut corrected = 0;
        for seg in bad.iter().flat_map(|b| state.view.segments(b.clone())) {
            if !state.view.readable(member, seg.start) {
                continue; // Nothing reads it there, so nothing needs it.
            }
            let lost = |why: &str| {
                Unrecoverable(Error::State(format!(
                    "{}: bytes {}..{} are unreadable, and cannot be reconstructed: {why}",
                    crate::names::member_name(member),
                    seg.start,
                    seg.end
                )))
            };
            let plan = state
                .view
                .reconstruction_of_all(&[member], seg.start)
                .ok_or_else(|| lost("too few other members are readable there"))?;
            let mut sources = RequestIo::new(&state);
            let mut outputs = match reconstruct_all(&mut sources, &plan, &seg) {
                Ok(o) => o,
                Err(ExecError::Io(e)) if !e.is_read_error() => {
                    return Err(match state.member_of(&e) {
                        Some(other) => FailOther(other, e),
                        None => Unrecoverable(e),
                    });
                }
                Err(e) => return Err(lost(&exec_error(e).to_string())),
            };
            let index = plan.lost().iter().position(|&m| m == member).unwrap();
            let bytes = outputs.swap_remove(index);
            io.write(member, seg.start, &bytes).map_err(FailMember)?;
            let mut back = vec![0u8; bytes.len()];
            io.read(member, seg.start, &mut back).map_err(|e| {
                FailMember(Error::State(format!(
                    "{member}: bytes {}..{} are still unreadable after being rewritten ({e})",
                    seg.start, seg.end
                )))
            })?;
            if back != bytes {
                return Err(FailMember(Error::State(format!(
                    "{member}: bytes {}..{} read back wrong after correction",
                    seg.start, seg.end
                ))));
            }
            corrected += bytes.len();
            if matches!(member, Member::Data(_)) && self.parity_doubted(&state, &seg) {
                eprintln!(
                    "paritasd: {member}: bytes {}..{} were made from parity in doubt since a \
                     crash: they may be wrong",
                    seg.start, seg.end
                );
                let mut doubtful = self.doubtful.lock().unwrap();
                doubtful.entry(member).or_default().push(seg);
            }
        }

        let count = {
            let mut counts = self.read_errors.lock().unwrap();
            let n = counts.entry(member).or_default();
            *n += 1;
            *n
        };
        eprintln!(
            "paritasd: {member}: read error; {corrected} unreadable byte(s) rewritten from parity \
             ({count} read error(s) corrected since start)"
        );
        if count > MAX_READ_ERRORS {
            return Err(FailMember(Error::State(format!(
                "{member}: more than {MAX_READ_ERRORS} read errors"
            ))));
        }
        Ok(())
    }

    /// Deals with a failed data write to `member`: unless its disk is gone
    /// or it has used its budget of [`MAX_WRITE_ERRORS`], waits
    /// [`WRITE_RETRY_PAUSE`] and lets the caller write again (the whole
    /// write, under the same lock, so nothing half-written is left). A disk
    /// that keeps failing, or is gone, is failed.
    fn retry_write(&self, member: Member, e: Error) -> Result<()> {
        if e.is_device_gone() {
            return self.fail_member(member, &e);
        }
        let count = {
            let mut counts = self.write_errors.lock().unwrap();
            let n = counts.entry(member).or_default();
            *n += 1;
            *n
        };
        if count > MAX_WRITE_ERRORS {
            return self.fail_member(
                member,
                &Error::State(format!(
                    "{member}: more than {MAX_WRITE_ERRORS} failed writes ({e})"
                )),
            );
        }
        eprintln!(
            "paritasd: {member}: write failed ({e}); trying again \
             ({count} failed write(s) retried since start)"
        );
        std::thread::sleep(WRITE_RETRY_PAUSE);
        Ok(())
    }

    /// Gives up on the unreadable blocks of `member` in `range` (which the
    /// caller holds locked) that the other members cannot rebuild: records
    /// the bytes lost there (`member`'s if it is a data disk, and every data
    /// disk's that is being rebuilt or emulated there), durably, then
    /// overwrites the unreadable blocks with zeros, which makes the drive
    /// remap them and the stripe readable again, so that the rebuild can go
    /// on. Parity then matches what the disks hold, and the lost bytes read
    /// as errors until written (see [`paritas_core::format::lost`]).
    ///
    /// Returns whether anything was given up (false: every block read, or
    /// the ones that did not can be rebuilt).
    fn lose_unreadable(&self, member: Member, range: &Range<u64>) -> Result<bool> {
        let state = self.state();
        let Some(disk) = state.disks.get(&member) else {
            return Ok(false);
        };
        let block = disk.device().logical_block_size() as u64;
        let end = range.end.min(disk.layout().data_bytes);
        let start = (range.start / block * block).min(end);
        let mut io = RequestIo::new(&state);
        let bad = find_unreadable(&mut io, member, start..end, block)?;
        let view = &state.view;
        let segments: Vec<Range<u64>> = bad
            .iter()
            .flat_map(|b| view.segments(b.clone()))
            .filter(|seg| {
                view.readable(member, seg.start)
                    && view.reconstruction_of_all(&[member], seg.start).is_none()
            })
            .collect();
        if segments.is_empty() {
            return Ok(false);
        }
        let mut lost = state.lost.lock().unwrap();
        let mut slots_lost = BTreeSet::new();
        let mut new = false;
        for seg in &segments {
            let mut slots: Vec<usize> = view
                .data_slots()
                .filter(|&s| {
                    view.in_parity(s, seg.start) && !view.readable(Member::Data(s), seg.start)
                })
                .collect();
            if let Member::Data(s) = member {
                slots.push(s);
            }
            for s in slots {
                new |= lost
                    .add(s, seg.clone())
                    .map_err(|e| Error::State(format!("too many bytes lost ({e})")))?;
                slots_lost.insert(s);
            }
        }
        if !new {
            // Given up on already, and still unreadable after being
            // overwritten: the disk cannot keep data there.
            return Ok(false);
        }
        state.write_lost(&mut lost)?;
        drop(lost);
        let bytes: u64 = segments.iter().map(|s| s.end - s.start).sum();
        eprintln!(
            "paritasd: {}: {bytes} unreadable byte(s) cannot be rebuilt: recorded as lost on {} \
             ({}), and overwritten so that the rebuild can go on",
            crate::names::member_name(member),
            crate::names::list(
                &slots_lost
                    .iter()
                    .map(|&s| crate::names::member_name(Member::Data(s)))
                    .collect::<Vec<_>>()
            ),
            segments
                .iter()
                .map(|s| format!("{}..{}", s.start, s.end))
                .collect::<Vec<_>>()
                .join(", ")
        );
        for seg in &segments {
            io.write(
                member,
                seg.start,
                &vec![0u8; (seg.end - seg.start) as usize],
            )?;
        }
        Ok(true)
    }

    /// Bytes of each data slot lost, as ranges of its data region.
    pub fn lost(&self) -> BTreeMap<usize, Vec<Range<u64>>> {
        self.state().lost.lock().unwrap().slots().clone()
    }

    /// Failed writes retried on each member since start.
    pub fn write_errors(&self) -> BTreeMap<Member, u64> {
        self.write_errors.lock().unwrap().clone()
    }

    /// Why each member that failed since start failed, in words. A member
    /// listed may since have been replaced or brought back.
    pub fn failures(&self) -> BTreeMap<Member, String> {
        self.state().failures.clone()
    }

    /// Slow I/Os on each member since start (see [`SLOW_IO`]).
    pub fn slow_io(&self) -> BTreeMap<Member, SlowIo> {
        self.slow.lock().unwrap().clone()
    }

    /// Read errors corrected on each member since start.
    pub fn read_errors(&self) -> BTreeMap<Member, u64> {
        self.read_errors.lock().unwrap().clone()
    }

    /// A copy of the current superblock.
    pub fn superblock(&self) -> Superblock {
        self.state().sb.clone()
    }

    /// Where each present member is.
    pub fn devices(&self) -> Vec<(Member, PathBuf)> {
        let state = self.state();
        state
            .disks
            .iter()
            .filter(|(m, _)| state.in_use(**m))
            .map(|(&m, d)| (m, d.path().to_path_buf()))
            .collect()
    }

    /// Missing members whose disks are open, being brought back (see
    /// [`Array::catch_up`]).
    pub fn returning_members(&self) -> Vec<Member> {
        self.state()
            .returning()
            .into_iter()
            .map(|(m, _)| m)
            .collect()
    }

    /// The array's UUID, in words.
    pub fn uuid(&self) -> String {
        self.state().sb.array_uuid.to_string()
    }

    /// The data slots, with their sizes.
    pub fn data_slots(&self) -> Vec<SlotInfo> {
        let state = self.state();
        state
            .sb
            .members
            .iter()
            .filter_map(|e| match e.member {
                Member::Data(slot) => Some(SlotInfo {
                    slot,
                    leaving: matches!(
                        e.state,
                        MemberState::FoldingOut | MemberState::MissingFoldingOut
                    ),
                    bytes: e.data_region_bytes,
                    present: state.in_use(e.member),
                    readable: state.in_use(e.member)
                        || state
                            .view
                            .plan_read(slot, 0..e.data_region_bytes.min(4096))
                            .is_ok_and(|plan| {
                                plan.iter().all(|s| s.source != ReadSource::Unavailable)
                            }),
                }),
                Member::Parity(_) => None,
            })
            .collect()
    }

    /// The array devices' block size: the largest logical block size of any
    /// member present at start. It does not change while the array runs;
    /// [`replace`](Self::replace) refuses disks with larger blocks.
    pub fn logical_block_size(&self) -> u32 {
        self.block_size
    }

    /// Regions currently marked dirty.
    pub fn dirty_regions(&self) -> u64 {
        self.tracker().bitmap.dirty_count()
    }

    /// Current protection.
    pub fn health(&self) -> Health {
        health_of(&self.state().sb)
    }

    fn region_range(&self, region: u64) -> Range<u64> {
        let rs = self.region_size;
        region * rs..((region + 1) * rs).min(self.covered())
    }

    /// `range` widened to whole regions (clipped to what the bitmap covers).
    fn whole_regions(&self, range: &Range<u64>) -> Range<u64> {
        let rs = self.region_size;
        range.start / rs * rs
            ..range
                .end
                .div_ceil(rs)
                .saturating_mul(rs)
                .min(self.covered())
    }

    /// Marks a range dirty and records the write, persisting the bitmap if
    /// that changed it. The caller holds a range lock covering `range`.
    fn mark(&self, range: &Range<u64>) -> Result<()> {
        if range.is_empty() {
            return Ok(());
        }
        let mut t = self.tracker();
        let epoch = t.epoch;
        let rs = self.region_size;
        for region in range.start / rs..range.end.div_ceil(rs) {
            t.last_write.insert(region, epoch);
            self.dirty.set(region);
        }
        if t.bitmap.mark(range.start, range.end - range.start) {
            self.tolerant(|state| self.persist(&mut t, state))?;
        }
        Ok(())
    }

    /// Clears the bits of regions entirely covered by `range`, which the
    /// caller holds locked and has flushed. Not persisted until the next
    /// bitmap write. Not while a disk being filled lacks something there:
    /// [`clean_idle`](Self::clean_idle) does it later.
    fn clear_covered(&self, range: &Range<u64>) {
        if !self.twin_settled(range) {
            return;
        }
        let rs = self.region_size;
        let mut t = self.tracker();
        let mut region = range.start.div_ceil(rs);
        while region * rs < range.end {
            if self.region_range(region).end <= range.end {
                t.bitmap.clear(region);
                self.dirty.clear(region);
                t.last_write.remove(&region);
            }
            region += 1;
        }
    }

    /// Sets how much an operation step covers before its checkpoint is
    /// persisted. Rounded to whole regions; at least one region. While the
    /// array devices are served, use one region, since a step locks its
    /// whole range against writes.
    pub fn set_step_bytes(&self, bytes: u64) {
        let rs = self.region_size;
        self.step_bytes
            .store((bytes / rs).max(1) * rs, Ordering::Relaxed);
    }

    /// How much an operation step covers before its checkpoint is persisted.
    pub fn step_bytes(&self) -> u64 {
        self.step_bytes.load(Ordering::Relaxed)
    }

    // ----- I/O -----

    /// Notes that file I/O came now (see [`Array::quiet_for`]).
    fn note_io(&self) {
        let ms = self.born.elapsed().as_millis() as u64 + 1;
        self.last_io.store(ms, Ordering::Relaxed);
    }

    /// How long the array devices have had no read or write (since the
    /// start if none came).
    pub fn quiet_for(&self) -> std::time::Duration {
        let now = self.born.elapsed();
        match self.last_io.load(Ordering::Relaxed) {
            0 => now,
            ms => now.saturating_sub(std::time::Duration::from_millis(ms - 1)),
        }
    }

    /// Reads `buf.len()` bytes of data slot `slot` at `offset`, reconstructing
    /// from parity where its disk is missing.
    pub fn read(&self, slot: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        self.note_io();
        let range = offset..offset + buf.len() as u64;
        if self.state().lost.lock().unwrap().overlaps(slot, &range) {
            return Err(Error::State(format!(
                "{}: bytes {}..{} are lost (they could not be rebuilt): they read as an \
                 error until written again",
                crate::names::member_name(Member::Data(slot)),
                range.start,
                range.end
            )));
        }
        // Direct reads take no range lock. Reconstruction, and correcting a
        // read error, read other members, which must not change underneath.
        let mut lock = None;
        let mut retries = 0;
        loop {
            let state = self.state();
            let plan = state
                .view
                .plan_read(slot, range.clone())
                .map_err(|e| Error::Invalid(e.to_string()))?;
            let direct = plan.iter().all(|s| matches!(s.source, ReadSource::Direct));
            if !direct && lock.is_none() {
                drop(state);
                lock = Some(self.locks.lock(range.clone()));
                continue;
            }
            let mut io = RequestIo::new(&state);
            let result = execute_read(&mut io, slot, &plan, offset, buf);
            let failed = io.failed;
            // Failing a member takes the state lock for writing.
            drop(state);
            match (result, failed) {
                (Ok(()), _) => return Ok(()),
                (Err(e), Some(member)) => {
                    if retries == MAX_RETRIES {
                        return Err(Error::State(format!(
                            "too many members failed during a read ({})",
                            exec_error(e)
                        )));
                    }
                    retries += 1;
                    if lock.is_none() {
                        lock = Some(self.locks.lock(range.clone()));
                    }
                    self.recover(member, exec_error(e), &range, retries - 1)?;
                }
                (Err(e), None) => return Err(exec_error(e)),
            }
        }
    }

    /// Writes `data` to data slot `slot` at `offset`, updating parity. With
    /// `fua`, the write is durable when this returns.
    pub fn write(&self, slot: usize, offset: u64, data: &[u8], fua: bool) -> Result<()> {
        self.note_io();
        let range = offset..offset + data.len() as u64;
        if range.is_empty() {
            return Ok(());
        }
        let _lock = self.locks.lock(range.clone());
        self.mark(&range)?;
        let mut mode = self.write_mode;
        for attempt in 0..=MAX_RETRIES {
            let state = self.state();
            let plan = state
                .view
                .plan_write(slot, range.clone(), mode, |_| true)
                .map_err(|e| Error::State(e.to_string()))?;
            // Planned, so it will be written: record the missing members it
            // leaves behind first.
            if let Err(e) = state.mark_outdated(Some(slot), &range) {
                let Some(member) = state.member_of(&e) else {
                    return Err(e);
                };
                drop(state);
                self.fail_member(member, &e)?;
                continue;
            }
            let mut io = RequestIo::new(&state);
            match execute_write(&mut io, slot, &plan, offset, data) {
                Ok(()) => {
                    // Written: whatever was lost there is data again.
                    let mut lost = state.lost.lock().unwrap();
                    if lost.remove(slot, &range) {
                        if let Err(e) = state.write_lost(&mut lost) {
                            eprintln!(
                                "paritasd: the record of lost bytes could not be saved ({e}); \
                                 bytes just written may read as lost after a restart"
                            );
                        }
                    }
                    drop(lost);
                    drop(state);
                    if fua {
                        self.flush(slot)?;
                    }
                    return Ok(());
                }
                Err(e) => {
                    let Some(member) = io.failed else {
                        return Err(exec_error(e));
                    };
                    let e = exec_error(e);
                    // Within a segment every read comes before any write, so
                    // a read error leaves the array consistent, and the write
                    // can be retried as it was. Any other failure may have
                    // overwritten old contents: recompute parity from the
                    // data instead.
                    if io.wrote && !e.is_read_error() {
                        mode = WriteMode::ReconstructWrite;
                    }
                    drop(state);
                    self.recover(member, e, &range, attempt)?;
                }
            }
        }
        Err(Error::State(
            "too many members failed during a write".into(),
        ))
    }

    /// Makes every completed write to data slot `slot` durable. An error if
    /// it was [cut off](Self::cut_off).
    pub fn flush(&self, slot: usize) -> Result<()> {
        self.flush_members()?;
        if !self.state().cut_off.contains(&slot) {
            return Ok(());
        }
        Err(Error::State(format!(
            "{} went missing: what was written to it last may be lost",
            crate::names::member_name(Member::Data(slot))
        )))
    }

    /// The data slots whose disk went missing while served, with nothing to
    /// stand in for all of it, and whether each is whole again. What was
    /// written to them last may be gone, whichever disk's flush noticed it, so
    /// none of their own succeeds until [`reconnect`](Self::reconnect).
    pub fn cut_off(&self) -> Vec<(usize, bool)> {
        let state = self.state();
        let held = state.held_slots();
        let whole = |s: &usize| (*s, held.contains(s));
        state.cut_off.iter().map(whole).collect()
    }

    /// Data slot `slot` is used anew: nothing that uses it now counts on
    /// what was written before it was cut off.
    pub fn reconnect(&self, slot: usize) {
        self.state.write().unwrap().cut_off.remove(&slot);
    }

    /// Makes what every disk was given durable, failing those that do not.
    fn flush_members(&self) -> Result<()> {
        self.tolerant(|state| state.flush_all())
    }

    /// Fails a member: marks it missing in a persisted superblock and closes
    /// its disk. Does nothing if it is already gone.
    pub fn fail_member(&self, member: Member, why: &Error) -> Result<()> {
        let mut state = self.state.write().unwrap();
        if !state.mark_failed(member, why) {
            return Ok(());
        }
        state.commit_dropping_failed()
    }

    /// Replaces a missing member with a new disk, **destroying the disk's
    /// contents**, and starts rebuilding onto it (design doc §7.1). The disk
    /// may be the member's own stale disk, being re-added.
    ///
    /// The disk is partitioned with a data region of the member's recorded
    /// size; any space beyond it is left unpartitioned (growing is a
    /// separate operation). Its logical block size must not exceed the
    /// array's. The rebuild itself runs in [`step`](Self::step); until it
    /// passes an offset, the member is emulated there, as while missing.
    /// Without parity the new disk is in use at once, empty.
    ///
    /// Safe while the array is in use: the change is committed to every
    /// member's superblock under the state lock, so no request sees it
    /// half-made.
    pub fn replace(&self, member: Member, dev: BlockDevice) -> Result<()> {
        let path = dev.path().to_path_buf();
        let bytes = {
            let state = self.state();
            let Some(entry) = state.sb.members.iter().find(|e| e.member == member) else {
                return Err(Error::State(format!("{member} is not in the array")));
            };
            if entry.state != MemberState::Missing {
                return Err(Error::State(format!(
                    "{member} is {:?}; only a missing member can be replaced",
                    entry.state
                )));
            }
            let canonical = path.canonicalize().ok();
            for (m, d) in state.disks.iter().filter(|(m, _)| **m != member) {
                let same_number = d
                    .device()
                    .device_number()
                    .is_some_and(|n| dev.device_number() == Some(n));
                let same_path = canonical.is_some() && d.path().canonicalize().ok() == canonical;
                if same_number || same_path {
                    return Err(Error::State(format!(
                        "{} is {m} of this array",
                        path.display()
                    )));
                }
            }
            entry.data_region_bytes
        };
        if dev.logical_block_size() > self.block_size {
            return Err(Error::Invalid(format!(
                "{} has {}-byte logical blocks, but the array uses {}-byte blocks; \
                 its filesystems might not mount on the larger size",
                path.display(),
                dev.logical_block_size(),
                self.block_size
            )));
        }
        let disk = MemberDisk::initialise_sized(dev, Role::of(member), Some(bytes))?;

        // Lock order: tracker, then state. Holding the tracker keeps writes
        // from persisting the bitmap until the new parity disk has it too.
        let mut t = self.tracker();
        {
            let mut state = self.state.write().unwrap();
            start_rebuild(&mut state.sb, member, uuid_v4(), bytes)
                .map_err(|e| Error::State(e.to_string()))?;
            if !state.sb.has_parity() {
                // Nothing to make its contents from: it is used as it is.
                advance(&mut state.sb, member, bytes).map_err(|e| Error::State(e.to_string()))?;
            }
            state.faults.clear(member);
            self.read_errors.lock().unwrap().remove(&member);
            state.disks.insert(member, disk);
            state.commit_dropping_failed()?;
        }
        // Both bitmap slots, so the new disk agrees with the others.
        self.tolerant(|state| {
            self.persist(&mut t, state)?;
            self.persist(&mut t, state)
        })?;
        drop(t);
        // The replacement is committed; a stale partition list only matters
        // to other tools, so this is not worth failing over.
        if let Some(d) = self.state().disks.get(&member) {
            if let Err(e) = d.reread_partitions() {
                eprintln!("paritasd: {e}");
            }
        }
        Ok(())
    }

    /// Adds a disk to the array as a new data disk, in the lowest free data
    /// slot, destroying its contents, and returns its member and size. It
    /// is folded into parity in [`step`](Self::step) (design doc §7.2):
    /// until the fold passes an offset, writes there do not update parity
    /// for it, but the disk can be used, and formatted, at once.
    ///
    /// Every member must be active: a rebuild or another fold finishes
    /// first, and missing disks are replaced first. Its data region is the
    /// whole disk, or, on a disk larger than the smallest parity disk, as
    /// large as that: the rest of the disk is left unpartitioned and
    /// unused (a parity disk must be at least as large as every data
    /// disk). Its logical block size must not exceed the array's.
    pub fn add_data_disk(&self, dev: BlockDevice) -> Result<Added> {
        self.add_data_disk_beside(dev, &BTreeSet::new())
    }

    /// [`add_data_disk`](Self::add_data_disk), where other arrays have data
    /// disks in the slots `taken`: this one gets another.
    pub fn add_data_disk_beside(&self, dev: BlockDevice, taken: &BTreeSet<usize>) -> Result<Added> {
        let place = {
            let state = self.state();
            Self::not_there_yet(&state, &dev)?;
            adding::place(&state.sb, self.block_size, &dev, false, taken)?
        };
        let (member, bytes) = (place.member, place.used);
        let Member::Data(slot) = member else {
            unreachable!("a data disk was asked for");
        };
        let disk = MemberDisk::initialise_sized(dev, Role::Data, Some(bytes))?;
        let mut t = self.tracker();
        {
            let mut state = self.state.write().unwrap();
            start_fold_in(&mut state.sb, slot, uuid_v4(), bytes)
                .map_err(|e| Error::State(e.to_string()))?;
            if !state.sb.has_parity() {
                // Nothing to fold it into.
                advance(&mut state.sb, member, bytes).map_err(|e| Error::State(e.to_string()))?;
                // It can be the largest, and be written to at once.
                let covered = covered_bytes(&state.sb);
                let record = OutOfDate::new(state.sb.array_uuid, self.region_size, covered);
                *state.record.lock().unwrap() =
                    record.map_err(|e| Error::Invalid(e.to_string()))?;
                t.bitmap
                    .grow(covered)
                    .map_err(|e| Error::Invalid(e.to_string()))?;
                self.covered.store(covered, Ordering::SeqCst);
            }
            state.faults.clear(member);
            state.disks.insert(member, disk);
            state.commit_dropping_failed()?;
        }
        self.tolerant(|state| self.persist(&mut t, state))?;
        drop(t);
        self.reread_partitions(member);
        Ok(Added {
            member,
            data_bytes: bytes,
            unused: place.whole - bytes,
            alone: !self.superblock().has_parity(),
        })
    }

    /// Adds a disk to the array as a new parity disk, in the next parity
    /// row (Q after P, and so on), destroying its contents, and returns its
    /// member and size. It is computed from the data disks in
    /// [`step`](Self::step), as a replaced parity disk is rebuilt: until it
    /// is done, it covers nothing, and the array survives as many failures
    /// as before.
    ///
    /// Every member must be active. It must be at least as large as every
    /// data disk; a larger one is used only as far as the largest parity
    /// disk is (the dirty-region bitmap covers no more), the rest left
    /// unpartitioned. Its logical block size must not exceed the array's.
    pub fn add_parity_disk(&self, dev: BlockDevice) -> Result<Added> {
        let place = {
            let state = self.state();
            Self::not_there_yet(&state, &dev)?;
            adding::place(&state.sb, self.block_size, &dev, true, &BTreeSet::new())?
        };
        let (member, bytes) = (place.member, place.used);
        let Member::Parity(row) = member else {
            unreachable!("a parity disk was asked for");
        };
        let disk = MemberDisk::initialise_sized(dev, Role::Parity, Some(bytes))?;
        // Lock order: tracker, then state, as in replace.
        let mut t = self.tracker();
        {
            let mut state = self.state.write().unwrap();
            start_parity_add(&mut state.sb, row, uuid_v4(), bytes)
                .map_err(|e| Error::State(e.to_string()))?;
            if row == 0 {
                // What it covers, from now on.
                let covered = covered_bytes(&state.sb);
                let record = OutOfDate::new(state.sb.array_uuid, self.region_size, covered);
                *state.record.lock().unwrap() =
                    record.map_err(|e| Error::Invalid(e.to_string()))?;
                t.bitmap
                    .grow(covered)
                    .map_err(|e| Error::Invalid(e.to_string()))?;
                self.covered.store(covered, Ordering::SeqCst);
            }
            state.faults.clear(member);
            state.disks.insert(member, disk);
            state.commit_dropping_failed()?;
        }
        // Both bitmap slots, so the new disk agrees with the others.
        self.tolerant(|state| {
            self.persist(&mut t, state)?;
            self.persist(&mut t, state)
        })?;
        drop(t);
        self.reread_partitions(member);
        Ok(Added {
            member,
            data_bytes: bytes,
            unused: place.whole - bytes,
            alone: false,
        })
    }

    /// Whether [`take_out`](Self::take_out) would take `member` now, or why
    /// not.
    pub fn can_take_out(&self, member: Member) -> Result<()> {
        Self::leavable(&self.state(), member).map(drop)
    }

    fn leavable(state: &State, member: Member) -> Result<usize> {
        let Member::Data(slot) = member else {
            return Err(Error::Invalid("only data disks can be taken out".into()));
        };
        let others = || state.sb.members.iter().filter(|e| e.member != member);
        if let Some(e) = others().find(|e| e.state != MemberState::Active) {
            return Err(Error::State(format!(
                "{} is {}: a disk can be taken out only while every other one is in use",
                crate::names::member_name(e.member),
                crate::names::state_name(e.state)
            )));
        }
        if !others().any(|e| matches!(e.member, Member::Data(_))) {
            return Err(Error::State(
                "it is the array's only data disk, which has to stay".into(),
            ));
        }
        match state.sb.members.iter().find(|e| e.member == member) {
            Some(e) if matches!(e.state, MemberState::Active | MemberState::Missing) => Ok(slot),
            Some(e) => Err(Error::State(format!(
                "{} is {}: that has to end first",
                crate::names::member_name(member),
                crate::names::state_name(e.state)
            ))),
            None => Err(Error::State(format!(
                "the array has no {}",
                crate::names::member_name(member)
            ))),
        }
    }

    /// Bytes that parity covers, or the largest data disk without it. More
    /// once a disk was added.
    fn covered(&self) -> u64 {
        self.covered.load(Ordering::SeqCst)
    }

    /// Starts taking data disk `member` out of the array: its part of
    /// parity is taken back in [`step`](Self::step) (design doc §7.3), and
    /// then it is no member any more, and its disk an ordinary one with its
    /// filesystem as it was. A missing disk can be taken out as well: what
    /// parity still held of it is given up. Nothing may be written to it
    /// from then on.
    ///
    /// Every other member must be active, and another data disk must stay.
    pub fn take_out(&self, member: Member) -> Result<()> {
        let mut t = self.tracker();
        {
            let mut state = self.state.write().unwrap();
            let slot = Self::leavable(&state, member)?;
            start_fold_out(&mut state.sb, slot).map_err(|e| Error::State(e.to_string()))?;
            state.commit_dropping_failed()?;
        }
        self.tolerant(|state| self.persist(&mut t, state))
    }

    /// Refuses a disk that is a member already.
    fn not_there_yet(state: &State, dev: &BlockDevice) -> Result<()> {
        let path = dev.path();
        let canonical = path.canonicalize().ok();
        for (m, d) in &state.disks {
            let same_number = d
                .device()
                .device_number()
                .is_some_and(|n| dev.device_number() == Some(n));
            let same_path = canonical.is_some() && d.path().canonicalize().ok() == canonical;
            if same_number || same_path {
                return Err(Error::State(format!(
                    "{} is {m} of this array",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn check_block_size(&self, dev: &BlockDevice) -> Result<()> {
        if dev.logical_block_size() > self.block_size {
            return Err(Error::Invalid(format!(
                "{} has {}-byte logical blocks, but the array uses {}-byte blocks; \
                 its filesystems might not mount on the larger size",
                dev.path().display(),
                dev.logical_block_size(),
                self.block_size
            )));
        }
        Ok(())
    }

    /// Has the kernel read a new member's partitions: they only matter to
    /// other tools, so a failure is only logged.
    fn reread_partitions(&self, member: Member) {
        if let Some(d) = self.state().disks.get(&member) {
            if let Err(e) = d.reread_partitions() {
                eprintln!("paritasd: {e}");
            }
        }
    }

    /// Makes every request to `member` fail, as if its disk had failed. For tests.
    #[doc(hidden)]
    pub fn inject_fault(&self, member: Member) {
        self.state().faults.set(member, Fault::All);
    }

    /// Makes the next `count` data writes to `member` fail, then lets
    /// writes succeed again. For tests.
    #[doc(hidden)]
    pub fn inject_transient_write_fault(&self, member: Member, count: u32) {
        self.state()
            .faults
            .set(member, Fault::TransientWrites(count));
    }

    /// Makes every data request to `member` take `delay`. For tests.
    #[doc(hidden)]
    pub fn inject_slow_disk(&self, member: Member, delay: std::time::Duration) {
        self.state().faults.set(member, Fault::Slow(delay));
    }

    /// Makes every I/O to `member`'s disk wait `stall` before it starts,
    /// and gives up on it after `deadline`, as on a disk that hangs (see
    /// [`crate::deadline`]). For tests.
    #[doc(hidden)]
    pub fn inject_hung_disk(
        &self,
        member: Member,
        stall: std::time::Duration,
        deadline: std::time::Duration,
    ) {
        if let Some(d) = self.state().disks.get(&member) {
            d.device().simulate_hang(stall, deadline);
        }
    }

    /// Makes every write to `member` fail, while reads succeed. For tests.
    #[doc(hidden)]
    pub fn inject_write_fault(&self, member: Member) {
        self.state().faults.set(member, Fault::Writes);
    }

    /// Makes reads of `ranges` of `member`'s data region fail, as from bad
    /// sectors. A write repairs the blocks it covers, as a drive remaps them,
    /// unless `sticky`. For tests.
    #[doc(hidden)]
    pub fn inject_bad_blocks(&self, member: Member, ranges: Vec<Range<u64>>, sticky: bool) {
        self.state()
            .faults
            .set(member, Fault::BadBlocks { ranges, sticky });
    }

    /// Clears the bits of dirty regions that have not been written during
    /// the previous cleaning interval, after flushing. Call periodically
    /// (every few seconds); each call starts a new interval. Returns how
    /// many regions were cleared.
    pub fn clean_idle(&self) -> Result<usize> {
        // Regions left to resync keep their bits until they are.
        let resyncing: BTreeSet<u64> = self
            .catch_up
            .lock()
            .unwrap()
            .resync
            .as_ref()
            .map(|r| r.regions.clone())
            .unwrap_or_default();
        let candidates: Vec<u64> = {
            let mut t = self.tracker();
            t.epoch += 1;
            let epoch = t.epoch;
            t.bitmap
                .dirty_regions()
                .filter(|r| t.last_write.get(r).is_none_or(|&w| w + 1 < epoch))
                .filter(|r| !resyncing.contains(r))
                .collect()
        };
        let held: Vec<(u64, RangeGuard<'_>)> = candidates
            .into_iter()
            .filter_map(|r| Some((r, self.locks.try_lock(self.region_range(r))?)))
            .collect();
        if held.is_empty() {
            return Ok(0);
        }
        // Made durable before a bit is cleared. A disk being filled that
        // failed may lack some of it: the bits say so until it is given up.
        self.flush_members()?;
        if self.twin_broken() {
            return Ok(0);
        }
        let held: Vec<_> = held
            .into_iter()
            .filter(|(r, _)| self.twin_settled(&self.region_range(*r)))
            .collect();
        if held.is_empty() {
            return Ok(0);
        }
        // Lock order: tracker, then state.
        let mut t = self.tracker();
        for (region, _) in &held {
            t.bitmap.clear(*region);
            self.dirty.clear(*region);
            t.last_write.remove(region);
        }
        self.tolerant(|state| self.persist(&mut t, state))?;
        Ok(held.len())
    }

    // ----- Resync, checks, operations -----

    /// Members a check (or resync) reads at `offset`: data disks in parity
    /// there, and valid parity rows.
    fn check_sources(view: &ArrayView, offset: u64) -> Vec<Member> {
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

    /// Checks one region (locked by the caller), with parallel reads and
    /// writes. Members that fail are failed, and the region checked again.
    fn check_region(&self, range: Range<u64>, policy: CheckPolicy) -> Result<CheckReport> {
        self.tolerant_in(Some(&range), |state| {
            Self::check_region_once(state, range.clone(), policy)
        })
    }

    fn check_region_once(
        state: &State,
        range: Range<u64>,
        policy: CheckPolicy,
    ) -> Result<CheckReport> {
        let mut report = CheckReport::default();
        for chunk in chunks(range) {
            let mut io = ChunkIo::new(&state.disks, &state.faults);
            io.prefetch(Self::check_sources(&state.view, chunk.start), &chunk)?;
            report.merge(check_step(&mut io, &state.view, chunk, policy).map_err(step_error)?);
            io.flush_writes()?;
        }
        if policy != CheckPolicy::Report {
            state.flush_all()?;
        }
        Ok(report)
    }

    /// Recomputes parity from the data in every dirty region, and where
    /// parity is in doubt (see the module documentation). Where a data disk
    /// is unreadable, parity cannot be recomputed: those ranges are in the
    /// report's `skipped`, and stay (or become) in doubt. `progress` is
    /// called with (regions or units done, in total). While the array is
    /// served, [`plan_resync`](Self::plan_resync) and
    /// [`catch_up`](Self::catch_up) do it in the background instead.
    pub fn resync(&self, mut progress: impl FnMut(u64, u64)) -> Result<CheckReport> {
        self.plan_resync(false, false);
        loop {
            match self.resync_step()? {
                Some(CatchUpEvent::Resynced(done)) => return Ok(done.found),
                None => return Ok(CheckReport::default()),
                _ => {
                    let (done, total) = self.progress_of(CatchingUp::Resyncing);
                    progress(done, total);
                }
            }
        }
    }

    /// Plans a resync of every dirty region and where parity is in doubt,
    /// done by [`catch_up`](Self::catch_up): after an unclean stop
    /// (`unclean`; `bitmap_lost` if no record of the writes survived), or
    /// for parity left in doubt by an earlier crash. Does nothing if there
    /// is nothing to do. Until a region is resynced its bit stays set, so a
    /// crash meanwhile resyncs it again.
    pub fn plan_resync(&self, unclean: bool, bitmap_lost: bool) {
        let regions: BTreeSet<u64> = self.tracker().bitmap.dirty_regions().collect();
        let doubted: std::collections::VecDeque<u64> = {
            let state = self.state();
            let record = state.record.lock().unwrap();
            parity_uuids(&state.sb)
                .into_iter()
                .flat_map(|u| record.out_of_date(u))
                .collect::<BTreeSet<u64>>()
                .into_iter()
                .collect()
        };
        if regions.is_empty() && doubted.is_empty() && !unclean {
            return;
        }
        let doubted_before = self.parity_in_doubt();
        let mut cu = self.catch_up.lock().unwrap();
        cu.resync = Some(ResyncRun {
            total: (regions.len() + doubted.len()) as u64,
            dirty_regions: regions.len() as u64,
            doubted,
            regions,
            unclean,
            bitmap_lost,
            doubted_before,
            ..Default::default()
        });
    }

    /// Plans a resync of where parity is in doubt, now that every data disk
    /// can be read again: one came back, or was rebuilt, while the array was
    /// served. Returns whether there is anything to do.
    pub fn plan_doubted(&self) -> bool {
        if self.parity_in_doubt() == 0
            || self.has_operations()
            || self.catching_up().is_some()
            || !self.health().unavailable_data.is_empty()
        {
            return false;
        }
        let generation = self.state().sb.generation;
        if self.catch_up.lock().unwrap().still_doubted == Some(generation) {
            return false;
        }
        self.plan_resync(false, false);
        true
    }

    /// Does the next piece of what is left to catch up on, while the array
    /// is served: first bringing back members whose disks were found again
    /// (one record unit at a time), then the resync planned by
    /// [`plan_resync`](Self::plan_resync) (one region at a time). Each
    /// piece is locked against requests there only while it is done.
    /// Returns `None` when there is nothing to do.
    pub fn catch_up(&self) -> Result<Option<CatchUpEvent>> {
        if let Some(event) = self.back_step()? {
            return Ok(Some(event));
        }
        self.resync_step()
    }

    /// What [`catch_up`](Self::catch_up) is doing, with (pieces done, in
    /// total), if anything.
    pub fn catching_up(&self) -> Option<(CatchingUp, u64, u64)> {
        if !self.state().returning().is_empty() {
            let (done, total) = self.progress_of(CatchingUp::BringingBack);
            return Some((CatchingUp::BringingBack, done, total));
        }
        self.catch_up
            .lock()
            .unwrap()
            .resync
            .as_ref()
            .map(|r| (CatchingUp::Resyncing, r.done, r.total))
    }

    fn progress_of(&self, what: CatchingUp) -> (u64, u64) {
        let cu = self.catch_up.lock().unwrap();
        match what {
            CatchingUp::BringingBack => cu.back.as_ref().map_or((0, 0), |b| (b.done, b.total)),
            CatchingUp::Resyncing => cu.resync.as_ref().map_or((0, 0), |r| (r.done, r.total)),
        }
    }

    fn resync_step(&self) -> Result<Option<CatchUpEvent>> {
        enum Next {
            Doubted(u64),
            Region(u64),
        }
        let next = {
            let cu = self.catch_up.lock().unwrap();
            let Some(run) = cu.resync.as_ref() else {
                return Ok(None);
            };
            match (run.doubted.front(), run.regions.first()) {
                (Some(&u), _) => Some(Next::Doubted(u)),
                (None, Some(&r)) => Some(Next::Region(r)),
                (None, None) => None,
            }
        };
        match next {
            Some(Next::Doubted(u)) => {
                let unit = self.record_unit();
                let range = u * unit..((u + 1) * unit).min(self.covered());
                let found = {
                    let _lock = self.locks.lock(range.clone());
                    let found = self.check_region(range.clone(), CheckPolicy::RewriteParity)?;
                    if found.skipped.is_empty() {
                        self.tolerant(|state| {
                            let mut record = state.record.lock().unwrap();
                            for uuid in parity_uuids(&state.sb) {
                                record.clear(uuid, u);
                            }
                            state.write_record(&mut record)
                        })?;
                    }
                    found
                };
                let mut cu = self.catch_up.lock().unwrap();
                if let Some(run) = cu.resync.as_mut() {
                    run.doubted.pop_front();
                    run.found.merge(found);
                    run.done += 1;
                }
                Ok(Some(CatchUpEvent::Step))
            }
            Some(Next::Region(region)) => {
                let range = self.region_range(region);
                let found = {
                    let _lock = self.locks.lock(range.clone());
                    let found = self.check_region(range.clone(), CheckPolicy::RewriteParity)?;
                    // Persisted before the region's bit can be cleared.
                    self.doubt_parity(&found.skipped)?;
                    self.clear_covered(&range);
                    found
                };
                let mut cu = self.catch_up.lock().unwrap();
                if let Some(run) = cu.resync.as_mut() {
                    run.regions.remove(&region);
                    run.found.merge(found);
                    run.done += 1;
                }
                Ok(Some(CatchUpEvent::Step))
            }
            None => {
                {
                    let mut t = self.tracker();
                    self.tolerant(|state| self.persist(&mut t, state))?;
                }
                let doubted_after = self.parity_in_doubt();
                let readable = self.health().unavailable_data.is_empty();
                let generation = self.state().sb.generation;
                let mut cu = self.catch_up.lock().unwrap();
                cu.still_doubted = (doubted_after > 0 && readable).then_some(generation);
                let run = cu.resync.take().unwrap_or_default();
                drop(cu);
                Ok(Some(CatchUpEvent::Resynced(Resynced {
                    found: run.found,
                    unclean: run.unclean,
                    bitmap_lost: run.bitmap_lost,
                    dirty_regions: run.dirty_regions,
                    doubted_before: run.doubted_before,
                    doubted_after,
                })))
            }
        }
    }

    /// Whether parity may not agree with the data in `range`: a write was
    /// under way there when the array last went down, and it has not been
    /// made anew since.
    fn parity_doubted(&self, state: &State, range: &Range<u64>) -> bool {
        let overlaps = |first: u64, size: u64| first < range.end && range.start < first + size;
        let unit = self.record_unit();
        {
            let record = state.record.lock().unwrap();
            let mut units = parity_uuids(&state.sb)
                .into_iter()
                .flat_map(|u| record.out_of_date(u));
            if units.any(|u| overlaps(u * unit, unit)) {
                return true;
            }
        }
        let rs = self.region_size;
        let cu = self.catch_up.lock().unwrap();
        cu.resync
            .as_ref()
            .is_some_and(|run| run.regions.iter().any(|r| overlaps(r * rs, rs)))
    }

    /// What data slot `slot` should hold from `offset` on, made from parity and
    /// the other disks: its own disk is not read. An error where they cannot
    /// give it, as while a disk is missing or a rebuild runs.
    pub fn made_from_parity(&self, slot: usize, offset: u64, buf: &mut [u8]) -> Result<()> {
        let range = offset..offset + buf.len() as u64;
        let _lock = self.locks.lock(range.clone());
        let state = self.state();
        let member = Member::Data(slot);
        let mut sources = RequestIo::new(&state);
        for seg in state.view.segments(range) {
            let plan = state
                .view
                .reconstruction_of_all(&[member], seg.start)
                .ok_or_else(|| Error::State("parity does not cover it now".into()))?;
            let outputs = reconstruct_all(&mut sources, &plan, &seg).map_err(exec_error)?;
            let index = plan.lost().iter().position(|&m| m == member).unwrap();
            let (from, to) = ((seg.start - offset) as usize, (seg.end - offset) as usize);
            buf[from..to].copy_from_slice(&outputs[index]);
        }
        Ok(())
    }

    /// Writes `right` to the disk of data slot `slot` at `offset`, where it
    /// holds `wrong`, and leaves parity alone: for bytes that changed on the
    /// disk by themselves, which parity still has as they were. `false` if
    /// the disk holds something else by now; nothing is written then.
    pub fn put_right(&self, slot: usize, offset: u64, wrong: &[u8], right: &[u8]) -> Result<bool> {
        let range = offset..offset + right.len() as u64;
        let _lock = self.locks.lock(range);
        let state = self.state();
        let member = Member::Data(slot);
        if !state.view.readable(member, offset) {
            return Err(Error::State(format!(
                "{} is not in use",
                crate::names::member_name(member)
            )));
        }
        let mut io = RequestIo::new(&state);
        let mut now = vec![0u8; wrong.len()];
        io.read(member, offset, &mut now)?;
        if now != wrong {
            return Ok(false);
        }
        io.write(member, offset, right)?;
        io.read(member, offset, &mut now)?;
        if now != right {
            return Err(Error::State(format!(
                "{} did not keep what was written to it",
                crate::names::member_name(member)
            )));
        }
        Ok(true)
    }

    /// Data put right from parity in doubt since this was last asked: places
    /// of data disks whose contents may be wrong, which nothing can tell
    /// afterwards.
    pub fn take_doubtful(&self) -> BTreeMap<Member, Vec<Range<u64>>> {
        std::mem::take(&mut *self.doubtful.lock().unwrap())
    }

    /// Bytes where parity is in doubt: a crash came while a data disk there
    /// was unreadable, so parity, and that disk's data read from it, may be
    /// wrong until a [`resync`](Self::resync) can read every data disk.
    pub fn parity_in_doubt(&self) -> u64 {
        let state = self.state();
        let record = state.record.lock().unwrap();
        let unit = record.unit();
        parity_uuids(&state.sb)
            .into_iter()
            .flat_map(|u| record.out_of_date(u))
            .collect::<BTreeSet<u64>>()
            .into_iter()
            .map(|u| ((u + 1) * unit).min(self.covered()) - u * unit)
            .sum()
    }

    /// Where parity is in doubt (see [`parity_in_doubt`](Self::parity_in_doubt)),
    /// as byte ranges of the data regions, ends excluded.
    pub fn doubted_ranges(&self) -> Vec<[u64; 2]> {
        let state = self.state();
        let record = state.record.lock().unwrap();
        let unit = record.unit();
        parity_uuids(&state.sb)
            .into_iter()
            .flat_map(|u| record.out_of_date(u))
            .collect::<BTreeSet<u64>>()
            .into_iter()
            .map(|u| [u * unit, ((u + 1) * unit).min(self.covered())])
            .collect()
    }

    /// Bytes of parity a check covers: the largest data region.
    pub fn check_bytes(&self) -> u64 {
        self.covered()
    }

    /// Why a parity check cannot go on now, if it cannot: an operation is
    /// running, or a member is not active (a check would only skip what
    /// it cannot read, and parity is being rebuilt anyway).
    pub fn check_blocked(&self) -> Option<String> {
        if self.has_operations() {
            return Some("a rebuild or fold is running".into());
        }
        let state = self.state();
        let behind: Vec<String> = state
            .sb
            .members
            .iter()
            .filter(|e| e.state != MemberState::Active)
            .map(|e| crate::names::member_name(e.member))
            .collect();
        match behind.len() {
            0 => None,
            1 => Some(format!("{} is not in use", behind[0])),
            _ => Some(format!("{} are not in use", crate::names::list(&behind))),
        }
    }

    /// Checks the region containing `offset` (a step of a check run while
    /// the array is served), and returns the report and where the next
    /// region starts. Unless `policy` only reports, the region is marked
    /// dirty before it may be written.
    pub fn check_at(&self, offset: u64, policy: CheckPolicy) -> Result<(CheckReport, u64)> {
        let range = self.region_range(offset / self.region_size);
        if policy == CheckPolicy::Report {
            // Nothing is written: a piece at a time, so that requests
            // there wait for a piece, not for the whole region.
            let mut report = CheckReport::default();
            let mut at = range.start;
            while at < range.end {
                let piece = at..(at + CHECK_PIECE).min(range.end);
                let _lock = self.locks.lock(piece.clone());
                report.merge(self.check_region(piece.clone(), policy)?);
                at = piece.end;
            }
            return Ok((report, range.end));
        }
        // Writing parity: the region stays locked from its mark to its
        // clearing, so no write slips in between.
        let _lock = self.locks.lock(range.clone());
        self.mark(&range)?;
        let report = self.check_region(range.clone(), policy)?;
        self.clear_covered(&range);
        Ok((report, range.end))
    }

    /// Checks parity over the whole array. Unless `policy` only reports,
    /// each region is marked dirty before it may be written. `progress` is
    /// called with (bytes done, bytes in total).
    pub fn check(
        &self,
        policy: CheckPolicy,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<CheckReport> {
        let regions = self.covered().div_ceil(self.region_size);
        let mut report = CheckReport::default();
        for region in 0..regions {
            let range = self.region_range(region);
            let _lock = self.locks.lock(range.clone());
            if policy != CheckPolicy::Report {
                self.mark(&range)?;
            }
            report.merge(self.check_region(range.clone(), policy)?);
            if policy != CheckPolicy::Report {
                self.clear_covered(&range);
            }
            progress(range.end, self.covered());
        }
        if policy != CheckPolicy::Report {
            let mut t = self.tracker();
            self.tolerant(|state| self.persist(&mut t, state))?;
        }
        Ok(report)
    }

    /// Bytes per unit of the out-of-date record.
    pub fn record_unit(&self) -> u64 {
        self.state().record.lock().unwrap().unit()
    }

    /// Brings back missing members whose disks were found at start (see
    /// [`StartReport::returning`]) or taken back by
    /// [`take_back`](Self::take_back): rebuilds the units where each is out
    /// of date, then puts it back in use. `progress` is called with (units
    /// done, units in total). While the array is served,
    /// [`catch_up`](Self::catch_up) does it in the background instead: until
    /// they are back, those members are emulated.
    pub fn bring_back(&self, mut progress: impl FnMut(u64, u64)) -> Result<BroughtBack> {
        loop {
            match self.back_step()? {
                Some(CatchUpEvent::BroughtBack(done)) => return Ok(done),
                None => return Ok(BroughtBack::default()),
                _ => {
                    let (done, total) = self.progress_of(CatchingUp::BringingBack);
                    progress(done, total);
                }
            }
        }
    }

    /// Brings one out-of-date unit of the returning members up to date, or
    /// once none is left, puts them back in use.
    fn back_step(&self) -> Result<Option<CatchUpEvent>> {
        let (unit, next, left) = {
            let state = self.state();
            let returning = state.returning();
            if returning.is_empty() {
                return Ok(None);
            }
            let record = state.record.lock().unwrap();
            let cu = self.catch_up.lock().unwrap();
            let units: BTreeSet<u64> = returning
                .iter()
                .flat_map(|(_, uuid)| record.out_of_date(*uuid))
                .filter(|u| !cu.stuck.contains(u))
                .collect();
            (record.unit(), units.first().copied(), units.len() as u64)
        };
        {
            let mut cu = self.catch_up.lock().unwrap();
            let run = cu.back.get_or_insert_with(BackRun::default);
            run.total = run.done + left;
        }
        if let Some(u) = next {
            let range = u * unit..((u + 1) * unit).min(self.covered());
            let outcome = {
                let _lock = self.locks.lock(range.clone());
                self.mark(&range)?;
                let outcome = self.tolerant(|state| Self::bring_back_unit(state, u, &range))?;
                self.clear_covered(&range);
                outcome
            };
            let mut cu = self.catch_up.lock().unwrap();
            match outcome {
                Some(true) => cu.back.get_or_insert_with(BackRun::default).result.rebuilt += 1,
                Some(false) => cu.back.get_or_insert_with(BackRun::default).result.accepted += 1,
                None => {
                    cu.stuck.insert(u);
                }
            }
            cu.back.get_or_insert_with(BackRun::default).done += 1;
            return Ok(Some(CatchUpEvent::Step));
        }
        // Nothing left but what could not be done. Writes take the state
        // lock for reading, so none comes between this look and the commit.
        let mut state = self.state.write().unwrap();
        let mut cu = self.catch_up.lock().unwrap();
        let (back, pending) = {
            let record = state.record.lock().unwrap();
            let returning = state.returning();
            let pending = returning
                .iter()
                .flat_map(|(_, uuid)| record.out_of_date(*uuid))
                .any(|u| !cu.stuck.contains(&u));
            let back: Vec<Member> = returning
                .iter()
                .filter(|(_, uuid)| record.out_of_date(*uuid).is_empty())
                .map(|(m, _)| *m)
                .collect();
            (back, pending)
        };
        if pending {
            // Written to meanwhile: go on.
            return Ok(Some(CatchUpEvent::Step));
        }
        for e in &mut state.sb.members {
            if back.contains(&e.member) {
                e.state = MemberState::Active;
                e.checkpoint = 0;
            }
        }
        state.commit_dropping_failed()?;
        let mut done = cu.back.take().map(|b| b.result).unwrap_or_default();
        cu.stuck.clear();
        done.members = back.into_iter().filter(|m| state.in_use(*m)).collect();
        done.left = state.returning().into_iter().map(|(m, _)| m).collect();
        // Those left stay missing: their disks are closed, and tried again
        // once another disk is taken back, or at the next start.
        let generation = state.sb.generation;
        for m in &done.left {
            if let Some(disk) = state.disks.remove(m) {
                let path = disk.path().to_path_buf();
                cu.given_up.push((*m, generation, path));
            }
        }
        Ok(Some(CatchUpEvent::BroughtBack(done)))
    }

    /// Takes back the disk at `path` if it is a missing member's, out of
    /// date only where it was written while missing (the out-of-date record
    /// tracks it): it is opened, and [`catch_up`](Self::catch_up) brings it
    /// back. Returns the member, or `None` if the disk is not such a
    /// member's.
    ///
    /// Those given up before are tried again with it: they may have waited
    /// for this one, as when several come back one after another.
    pub fn take_back(&self, path: &std::path::Path) -> Result<Option<Member>> {
        let taken = self.open_again(path)?;
        if taken.is_some() {
            let given_up = std::mem::take(&mut self.catch_up.lock().unwrap().given_up);
            for (member, _, path) in given_up {
                if let Err(e) = self.open_again(&path) {
                    let name = crate::names::member_name(member);
                    eprintln!("paritasd: {name} is not tried again: {e}");
                }
            }
        }
        Ok(taken)
    }

    /// Opens the disk at `path` if it is that of a missing member that can be
    /// brought back, for [`catch_up`](Self::catch_up) to do that.
    fn open_again(&self, path: &std::path::Path) -> Result<Option<Member>> {
        let (array_uuid, wanted) = {
            let state = self.state();
            let record = state.record.lock().unwrap();
            let generation = state.sb.generation;
            let cu = self.catch_up.lock().unwrap();
            let given_up = &cu.given_up;
            let wanted: Vec<(Member, Uuid)> = state
                .sb
                .members
                .iter()
                .filter(|e| e.state == MemberState::Missing && !state.disks.contains_key(&e.member))
                .filter(|e| record.tracks(e.uuid))
                .filter(|e| {
                    !given_up
                        .iter()
                        .any(|(m, g, _)| *m == e.member && *g == generation)
                })
                .map(|e| (e.member, e.uuid))
                .collect();
            (state.sb.array_uuid, wanted)
        };
        if wanted.is_empty() {
            return Ok(None);
        }
        let disk = MemberDisk::open(path, true)?;
        let (own, _) = disk.read_superblock()?;
        let Some(&(member, _)) = wanted
            .iter()
            .find(|(_, uuid)| own.array_uuid == array_uuid && own.member_uuid == *uuid)
        else {
            return Ok(None);
        };
        disk.check_against(&own)?;
        let mut state = self.state.write().unwrap();
        let still = state
            .sb
            .members
            .iter()
            .any(|e| e.member == member && e.state == MemberState::Missing)
            && !state.disks.contains_key(&member);
        if !still {
            return Ok(None);
        }
        state.faults.clear(member);
        self.read_errors.lock().unwrap().remove(&member);
        state.disks.insert(member, disk);
        Ok(Some(member))
    }

    /// Brings unit `u` (`range`, locked by the caller) of the returning
    /// members up to date: rebuilds those out of date there from the
    /// others, or, if too many are, accepts the data disks as they are and
    /// recomputes parity. Returns whether it was rebuilt, or `None` if it
    /// could not be done (it stays out of date).
    fn bring_back_unit(state: &State, u: u64, range: &Range<u64>) -> Result<Option<bool>> {
        let returning = state.returning();
        let targets: Vec<Member> = {
            let record = state.record.lock().unwrap();
            returning
                .iter()
                .filter(|(_, uuid)| record.is_out_of_date(*uuid, u))
                .map(|(m, _)| *m)
                .collect()
        };
        // As if every returning member were back: those not out of date
        // here are sources.
        let mut sb = state.sb.clone();
        for e in &mut sb.members {
            if returning.iter().any(|(m, _)| *m == e.member) {
                e.state = MemberState::Active;
            }
        }
        let view = ArrayView::new(&sb);
        let rebuild = |seg: &Range<u64>| -> Result<bool> {
            let here: Vec<Member> = targets
                .iter()
                .copied()
                .filter(|&m| match m {
                    Member::Data(s) => view.in_parity(s, seg.start),
                    Member::Parity(_) => true,
                })
                .collect();
            if here.is_empty() {
                return Ok(true);
            }
            for chunk in chunks(seg.clone()) {
                let Some(plan) = view.reconstruction_of_all(&here, chunk.start) else {
                    return Ok(false);
                };
                let mut io = ChunkIo::new(&state.disks, &state.faults);
                io.prefetch(plan.sources().to_vec(), &chunk)?;
                match reconstruct_range(&mut io, &view, &here, chunk) {
                    Ok(()) => {}
                    Err(StepError::Unrecoverable(_)) => return Ok(false),
                    Err(e) => return Err(step_error(e)),
                }
                io.flush_writes()?;
            }
            Ok(true)
        };
        let mut rebuilt = true;
        for seg in view.segments(range.clone()) {
            if !rebuild(&seg)? {
                rebuilt = false;
                break;
            }
        }
        if !rebuilt {
            // Take the data disks as they are, and make parity match them.
            for chunk in chunks(range.clone()) {
                let mut io = ChunkIo::new(&state.disks, &state.faults);
                io.prefetch(Self::check_sources(&view, chunk.start), &chunk)?;
                let report = check_step(&mut io, &view, chunk, CheckPolicy::RewriteParity)
                    .map_err(step_error)?;
                io.flush_writes()?;
                if !report.skipped.is_empty() {
                    return Ok(None);
                }
            }
        }
        state.flush_all()?;
        let mut record = state.record.lock().unwrap();
        for m in &targets {
            if let Some((_, uuid)) = returning.iter().find(|(r, _)| r == m) {
                record.clear(*uuid, u);
            }
        }
        state.write_record(&mut record)?;
        Ok(Some(rebuilt))
    }

    /// Present members with an operation in progress, and their next region.
    fn pending(state: &State) -> Vec<(Member, Range<u64>)> {
        state
            .sb
            .members
            .iter()
            // A missing disk being taken out needs only the others.
            .filter(|e| {
                state.disks.contains_key(&e.member) || e.state == MemberState::MissingFoldingOut
            })
            .map(|e| e.member)
            .filter_map(|m| Some((m, next_step(&state.view, m, state.sb.region_size)?)))
            .collect()
    }

    /// [`pending`](Self::pending), without the operations set aside.
    fn pending_here(&self, state: &State) -> Vec<(Member, Range<u64>)> {
        let aside = self.set_aside_in(state);
        Self::pending(state)
            .into_iter()
            .filter(|(m, _)| !aside.contains_key(m))
            .collect()
    }

    /// The operations set aside, if the members' states have not changed
    /// since.
    fn set_aside_in(&self, state: &State) -> BTreeMap<Member, String> {
        let aside = self.set_aside.lock().unwrap();
        if aside.states == member_states(&state.sb) {
            aside.members.clone()
        } else {
            BTreeMap::new()
        }
    }

    /// Operations that could not go on, by member, with why. Other
    /// operations go on meanwhile; these are tried again when a member's
    /// state changes, or at the next start.
    pub fn set_aside(&self) -> Vec<(Member, String)> {
        self.set_aside_in(&self.state()).into_iter().collect()
    }

    /// Sets aside the operation of `members`, which cannot go on.
    fn put_aside(&self, members: &[Member], why: &str) {
        let state = self.state();
        let states = member_states(&state.sb);
        let mut aside = self.set_aside.lock().unwrap();
        if aside.states != states {
            *aside = SetAside {
                states,
                members: BTreeMap::new(),
            };
        }
        for &m in members {
            aside.members.insert(m, why.to_string());
        }
    }

    /// Marks parity in doubt over `ranges` (see the module documentation),
    /// durably.
    fn doubt_parity(&self, ranges: &[Range<u64>]) -> Result<()> {
        if ranges.is_empty() {
            return Ok(());
        }
        self.tolerant(|state| {
            let mut record = state.record.lock().unwrap();
            let mut changed = false;
            for uuid in parity_uuids(&state.sb) {
                if record.track(uuid) {
                    for r in ranges {
                        changed |= record.mark(uuid, r.start, r.end - r.start);
                    }
                }
            }
            if changed {
                state.write_record(&mut record)?;
            }
            Ok(())
        })
    }

    /// Whether any operation (rebuild, fold-in, fold-out) can make progress.
    pub fn has_operations(&self) -> bool {
        !self.pending_here(&self.state()).is_empty()
    }

    /// The next step to run: its members, operation, range and data region size.
    fn plan_step(&self, state: &State) -> Option<(Vec<Member>, MemberState, Range<u64>, u64)> {
        let pending = self.pending_here(state);
        // The operation furthest behind goes first, so members rebuilding at
        // different checkpoints catch up and are then rebuilt together.
        let (first, first_range) = pending.iter().min_by_key(|(_, r)| r.start).cloned()?;
        let entry = *state.view.entry(first).unwrap();
        let total = entry.data_region_bytes;
        let members: Vec<Member> = if entry.state == MemberState::Rebuilding {
            pending
                .iter()
                .filter(|(m, r)| {
                    let e = state.view.entry(*m).unwrap();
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
        let mut end = (first_range.start + self.step_bytes()).min(total).min(meet);
        if entry.state.is_folding() && !state.sb.has_parity() {
            // No parity to take it out of: done at once.
            end = total;
        }
        Some((members, entry.state, first_range.start..end, total))
    }

    /// Runs the next step of the pending operations and persists the new
    /// checkpoint. Members rebuilding from the same checkpoint with the
    /// same size (such as the parity disks of a new array) are rebuilt
    /// together, reading the other members once. Returns `None` if no
    /// operation can make progress.
    pub fn step(&self) -> Result<Option<StepReport>> {
        let Some((members, state_kind, range, total)) = self.plan_step(&self.state()) else {
            return Ok(None);
        };
        let locked = self.whole_regions(&range);
        let _lock = self.locks.lock(locked.clone());
        let no_progress = StepReport {
            members: members.clone(),
            state: state_kind,
            from: range.start,
            reached: range.start,
            total,
            done: false,
            set_aside: None,
        };
        self.mark(&range)?;
        if state_kind.is_folding() {
            // Folding changes parity: a missing parity disk falls behind.
            self.tolerant(|state| state.mark_outdated(None, &range))?;
        }
        {
            let state = self.state();
            // Members may have failed while waiting for the lock.
            if self.plan_step(&state).map(|p| (p.0, p.2)) != Some((members.clone(), range.clone()))
            {
                return Ok(Some(no_progress));
            }
            if let Err(e) = Self::step_io(&state, &members, state_kind, &range) {
                // A member failed: correct or fail it, and plan again next
                // time. If neither can be done, the operation cannot go on
                // here: set it aside, so that the others can.
                let member = state.member_of(&e);
                drop(state);
                let stuck = match member {
                    Some(m) => self.recover(m, e, &locked, 0).err(),
                    None => Some(e),
                };
                // A rebuild that meets bytes no member can give back loses
                // them, and goes on (see `lose_unreadable`).
                let stuck = match (stuck, member) {
                    (Some(why), Some(m)) if state_kind == MemberState::Rebuilding => {
                        match self.lose_unreadable(m, &locked) {
                            Ok(true) => None,
                            Ok(false) => Some(why),
                            Err(e) => Some(Error::State(format!(
                                "{why}; and the unreadable bytes could not be set aside: {e}"
                            ))),
                        }
                    }
                    (stuck, _) => stuck,
                };
                if state_kind.is_folding() {
                    // Part of the step may have been applied, and folding a
                    // range twice undoes it. Make parity match the old
                    // checkpoint again first, as after a crash; where that
                    // cannot be done, parity is in doubt.
                    match self.check_region(locked.clone(), CheckPolicy::RewriteParity) {
                        Ok(fixed) => self.doubt_parity(&fixed.skipped)?,
                        Err(e) if stuck.is_none() => return Err(e),
                        Err(_) => self.doubt_parity(std::slice::from_ref(&locked))?,
                    }
                }
                let Some(why) = stuck else {
                    return Ok(Some(no_progress));
                };
                let why = format!(
                    "{} {} stopped at {}: {why}",
                    crate::names::list(
                        &members
                            .iter()
                            .map(|&m| crate::names::member_name(m))
                            .collect::<Vec<_>>()
                    ),
                    crate::names::state_name(state_kind),
                    range.start
                );
                self.put_aside(&members, &why);
                return Ok(Some(StepReport {
                    set_aside: Some(why),
                    ..no_progress
                }));
            }
        }
        let mut done = false;
        {
            let mut state = self.state.write().unwrap();
            for &m in &members {
                done = advance(&mut state.sb, m, range.end)
                    .map_err(|e| Error::State(e.to_string()))?
                    == Progress::Done;
            }
            state.commit_dropping_failed()?;
            for &m in &members {
                if !state.sb.members.iter().any(|e| e.member == m) {
                    // Folded out: no longer a member, which every other
                    // disk says by now.
                    if let Some(disk) = state.disks.remove(&m) {
                        if let Err(e) = disk.release() {
                            eprintln!("paritasd: {}: {e}", disk.path().display());
                        }
                    }
                }
            }
            state.view = ArrayView::new(&state.sb);
        }
        self.clear_covered(&locked);
        Ok(Some(StepReport {
            members,
            state: state_kind,
            from: range.start,
            reached: range.end,
            total,
            done,
            set_aside: None,
        }))
    }

    /// The reads and writes of one step, flushed.
    fn step_io(
        state: &State,
        members: &[Member],
        state_kind: MemberState,
        range: &Range<u64>,
    ) -> Result<()> {
        if state_kind.is_folding() && !state.sb.has_parity() {
            return state.flush_all();
        }
        {
            let view = &state.view;
            for chunk in chunks(range.clone()) {
                let mut io = ChunkIo::new(&state.disks, &state.faults);
                match (state_kind, members[0]) {
                    (MemberState::Rebuilding, _) => {
                        let mut sources = Vec::new();
                        for seg in view.segments(chunk.clone()) {
                            if let Some(plan) = view.reconstruction_of_all(members, seg.start) {
                                sources.extend_from_slice(plan.sources());
                            }
                        }
                        sources.sort_unstable();
                        sources.dedup();
                        io.prefetch(sources, &chunk)?;
                        rebuild_step(&mut io, view, members, chunk)
                    }
                    (MemberState::FoldingIn | MemberState::FoldingOut, Member::Data(slot)) => {
                        let parity = view
                            .parity_rows()
                            .map(Member::Parity)
                            .filter(|&m| view.readable(m, chunk.start));
                        io.prefetch(std::iter::once(members[0]).chain(parity), &chunk)?;
                        fold_step(&mut io, view, slot, chunk)
                    }
                    (MemberState::MissingFoldingOut, Member::Data(slot)) => {
                        let others = view
                            .data_slots()
                            .map(Member::Data)
                            .filter(|&m| view.readable(m, chunk.start));
                        io.prefetch(others, &chunk)?;
                        leave_step(&mut io, view, slot, chunk)
                    }
                    _ => Err(StepError::WrongState(members[0])),
                }
                .map_err(step_error)?;
                io.flush_writes()?;
            }
            state.flush_all()
        }
    }

    /// Stops the array cleanly: flushes every member, clears the bitmap, and
    /// writes a clean superblock. No I/O may be in progress.
    pub fn stop(self) -> Result<Superblock> {
        // Regions a resync has not reached yet keep their bits, and the
        // stop counts as unclean, so the next start resyncs them.
        let unsynced = self
            .catch_up
            .into_inner()
            .unwrap()
            .resync
            .map(|r| r.regions)
            .unwrap_or_default();
        let mut state = self.state.into_inner().unwrap();
        let mut t = self.tracker.into_inner().unwrap();
        t.bitmap.clear_all();
        let rs = self.region_size;
        for &region in &unsynced {
            t.bitmap.mark(region * rs, 1);
        }
        // As far as a disk being filled is, the next start goes on.
        if let Some(twin) = state.disks.values().find_map(MemberDisk::twin) {
            twin.checkpoint(state.sb.generation);
        }
        growing::record(&state, &mut self.growing.into_inner().unwrap());
        loop {
            let r = state.flush_all().and_then(|()| {
                let (slot, bytes) = t.bitmap.encode_next();
                state.write_bitmap(slot, &bytes)
            });
            let Err(e) = r else { break };
            let Some(m) = state.member_of(&e) else {
                return Err(e);
            };
            state.mark_failed(m, &e);
        }
        state.sb.clean = unsynced.is_empty();
        state.commit_dropping_failed()?;
        Ok(state.sb)
    }
}

#[cfg(test)]
// Lists of bad-block ranges often have one element.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::*;
    use crate::array::{CreateSpec, create};
    use crate::device::tests::TempDisk;
    use crate::scan::probe_all;

    pub(super) const MIB: u64 = 1 << 20;

    /// GF(2⁸) multiply, bit by bit (independent of `paritas_core::gf`).
    pub(in crate::runtime) fn gf_mul(mut a: u8, mut b: u8) -> u8 {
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
    pub(super) struct Rig {
        pub(super) disks: Vec<TempDisk>,
    }

    impl Rig {
        pub(in crate::runtime) fn new() -> Rig {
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

        pub(in crate::runtime) fn paths(&self, skip: &[usize]) -> Vec<PathBuf> {
            (0..self.disks.len())
                .filter(|i| !skip.contains(i))
                .map(|i| self.disks[i].path.clone())
                .collect()
        }

        pub(in crate::runtime) fn start(&self, skip: &[usize]) -> (Array, StartReport) {
            Array::start(probe_all(&self.paths(skip)), &StartOptions::default()).unwrap()
        }

        pub(in crate::runtime) fn read(&self, i: usize) -> Vec<u8> {
            let m = MemberDisk::open(&self.disks[i].path, false).unwrap();
            let mut buf = vec![0u8; m.layout().data_bytes as usize];
            m.read_data(&mut buf, 0).unwrap();
            buf
        }

        /// Makes it an array of before its block size was recorded.
        fn forget_block_size(&self) {
            for d in &self.disks {
                let m = MemberDisk::open(&d.path, true).unwrap();
                let (mut sb, _) = m.read_superblock().unwrap();
                sb.block_size = 0;
                for copy in [crate::member::Copy::A, crate::member::Copy::B] {
                    m.write_superblock(&sb, copy).unwrap();
                }
            }
        }

        /// Checks P = ⊕ Dᵢ and Q = ⊕ 2ⁱ·Dᵢ everywhere, independently of the engine.
        pub(in crate::runtime) fn assert_parity(&self) {
            let p = self.read(0);
            let q = self.read(1);
            let mut want_p = vec![0u8; p.len()];
            let mut want_q = vec![0u8; q.len()];
            for slot in 0..self.disks.len() - 2 {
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
        pub(in crate::runtime) fn corrupt_parity(&self, i: usize, offset: u64) {
            let m = MemberDisk::open(&self.disks[i].path, true).unwrap();
            let mut buf = vec![0u8; 4096];
            m.read_data(&mut buf, offset).unwrap();
            buf.iter_mut().for_each(|b| *b = !*b);
            m.write_data(&buf, offset).unwrap();
            m.flush().unwrap();
        }
    }

    fn run_to_completion(array: &Array) {
        while array.step().unwrap().is_some() {}
        assert!(!array.has_operations());
    }

    #[test]
    fn build_parity_then_clean_restart() {
        let rig = Rig::new();
        let (array, report) = rig.start(&[]);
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
        run_to_completion(&array);
        assert_eq!(array.health().spare_redundancy, Some(2));
        let generation = array.stop().unwrap().generation;
        rig.assert_parity();

        let (array, report) = rig.start(&[]);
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
        let (array, _) = rig.start(&[]);
        array.set_step_bytes(3 * MIB);
        // Parity P alone gets ahead (as after a crash with an older version).
        {
            let mut state = array.state.write().unwrap();
            let view = state.view.clone();
            let mut io = ChunkIo::new(&state.disks, &state.faults);
            rebuild_step(&mut io, &view, &[Member::Parity(0)], 0..2 * MIB).unwrap();
            io.flush_writes().unwrap();
            advance(&mut state.sb, Member::Parity(0), 2 * MIB).unwrap();
            state.view = ArrayView::new(&state.sb);
        }
        let s = array.step().unwrap().unwrap();
        assert_eq!(
            (s.members.clone(), s.from, s.reached),
            (vec![Member::Parity(1)], 0, 2 * MIB)
        );
        let s = array.step().unwrap().unwrap();
        assert_eq!(s.members, vec![Member::Parity(0), Member::Parity(1)]);
        assert_eq!((s.from, s.reached), (2 * MIB, 5 * MIB));
        run_to_completion(&array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn unclean_stop_resyncs_dirty_regions() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        // A write was in flight in region 5 at power loss: marked dirty,
        // parity half-updated.
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        rig.corrupt_parity(1, 5 * MIB);

        let (array, report) = rig.start(&[]);
        assert!(!report.was_clean && !report.bitmap_lost);
        assert_eq!(report.dirty_regions, 1);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 8192);
        assert_eq!(array.dirty_regions(), 0);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// A crash while a data disk is missing: parity where a write was under
    /// way cannot be recomputed then. It stays in doubt, across a clean
    /// stop, until the disk is back, and is recomputed then.
    #[test]
    fn crash_while_a_data_disk_is_missing() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        rig.corrupt_parity(1, 5 * MIB);

        let (array, report) = rig.start(&[3]);
        assert!(!report.was_clean);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 0);
        assert!(!fixed.skipped.is_empty());
        assert_eq!(array.dirty_regions(), 0);
        let doubt = array.parity_in_doubt();
        assert!(doubt >= MIB, "{doubt}");
        // The same places, as byte ranges: around the write under way.
        let ranges = array.doubted_ranges();
        assert_eq!(ranges.iter().map(|[a, b]| b - a).sum::<u64>(), doubt);
        assert!(
            ranges.iter().any(|[a, b]| (*a..*b).contains(&(5 * MIB))),
            "{ranges:?}"
        );
        array.stop().unwrap();

        // Still in doubt after a clean stop, with the disk still missing.
        let (array, report) = rig.start(&[3]);
        assert!(report.was_clean);
        assert_eq!(array.parity_in_doubt(), doubt);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 0);
        assert_eq!(array.parity_in_doubt(), doubt);
        array.stop().unwrap();

        // Back: recomputed from the data, the disk taken as it is.
        let (array, report) = rig.start(&[]);
        assert_eq!(report.returning.len(), 1);
        array.bring_back(|_, _| {}).unwrap();
        assert_eq!(array.parity_in_doubt(), doubt);
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 8192);
        assert_eq!(array.parity_in_doubt(), 0);
        array.stop().unwrap();
        rig.assert_parity();
        let (array, _) = rig.start(&[]);
        assert_eq!(array.parity_in_doubt(), 0);
        array.stop().unwrap();
    }

    #[test]
    fn lost_bitmap_resyncs_everything() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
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
        let (array, report) = rig.start(&[]);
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
        let (array, _) = rig.start(&[]);
        array.set_step_bytes(MIB);
        for _ in 0..7 {
            array.step().unwrap();
        }
        // Crash while rebuilding region 7: marked dirty, half written.
        array.mark(&(7 * MIB..8 * MIB)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 7 * MIB);

        let (array, report) = rig.start(&[]);
        assert!(!report.was_clean);
        let sb = array.superblock();
        for row in [0, 1] {
            let p = sb
                .members
                .iter()
                .find(|e| e.member == Member::Parity(row))
                .unwrap();
            assert_eq!((p.state, p.checkpoint), (MemberState::Rebuilding, 7 * MIB));
        }
        array.resync(|_, _| {}).unwrap();
        run_to_completion(&array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn missing_disk_is_marked_then_stale() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();

        // Data disk 3 (slot 1) absent at start.
        let (array, report) = rig.start(&[3]);
        assert_eq!(report.newly_missing, vec![Member::Data(1)]);
        assert_eq!(report.health.unavailable_data, vec![1]);
        assert_eq!(report.health.spare_redundancy, Some(1));
        array.stop().unwrap();

        // It comes back; nothing was written while it was gone.
        let (array, report) = rig.start(&[]);
        assert!(report.newly_missing.is_empty());
        assert!(report.stale.is_empty());
        assert_eq!(
            report.returning,
            vec![(Member::Data(1), rig.disks[3].path.clone(), 0)]
        );
        let back = array.bring_back(|_, _| {}).unwrap();
        assert_eq!(back.members, vec![Member::Data(1)]);
        assert_eq!((back.rebuilt, back.accepted), (0, 0));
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

    /// Starts one thread per data slot that writes and reads back random
    /// ranges, keeping a model of the slot's contents, which it returns.
    /// `models` holds each slot's contents at the start.
    fn spawn_writers(
        array: &std::sync::Arc<Array>,
        models: Vec<Vec<u8>>,
    ) -> Vec<std::thread::JoinHandle<Vec<u8>>> {
        models
            .into_iter()
            .enumerate()
            .map(|(slot, mut model)| {
                let array = array.clone();
                std::thread::spawn(move || {
                    let mut x = 0x9E37_79B9u32 ^ slot as u32;
                    let mut next = move || {
                        x ^= x << 13;
                        x ^= x >> 17;
                        x ^= x << 5;
                        x as u64
                    };
                    let size = model.len() as u64;
                    for i in 0..150u64 {
                        let len = 512 * (1 + next() % 300);
                        let offset = (next() % (size - len)) / 512 * 512;
                        let data: Vec<u8> = (0..len)
                            .map(|k| (k as u8) ^ (i as u8) ^ (slot as u8 * 77))
                            .collect();
                        array.write(slot, offset, &data, i % 7 == 0).unwrap();
                        model[offset as usize..(offset + len) as usize].copy_from_slice(&data);
                        let mut back = vec![0u8; len as usize];
                        array.read(slot, offset, &mut back).unwrap();
                        assert_eq!(back, data);
                    }
                    model
                })
            })
            .collect()
    }

    /// Writes and reads data slots from several threads while parity is
    /// being built and the cleaner runs. Each thread owns one slot and keeps
    /// a model of its contents.
    #[test]
    fn concurrent_io_during_parity_build() {
        use std::sync::Arc;
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        array.set_step_bytes(MIB);
        let array = Arc::new(array);
        let writers = spawn_writers(&array, (0..3).map(|slot| rig.read(2 + slot)).collect());
        while array.step().unwrap().is_some() {
            array.clean_idle().unwrap();
        }
        let models: Vec<Vec<u8>> = writers.into_iter().map(|w| w.join().unwrap()).collect();
        array.clean_idle().unwrap();
        array.clean_idle().unwrap();
        assert_eq!(array.dirty_regions(), 0);
        let array = Arc::into_inner(array).unwrap();
        array.stop().unwrap();
        rig.assert_parity();
        for (slot, model) in models.iter().enumerate() {
            assert!(rig.read(2 + slot) == *model, "slot {slot} contents");
        }
    }

    #[test]
    fn range_try_lock_on_a_busy_range() {
        let table = LockTable::default();
        let held = table.lock(0..10);
        assert!(table.try_lock(5..15).is_none());
        assert!(table.try_lock(10..20).is_some());
        drop(held);
        assert!(table.try_lock(0..10).is_some());
    }

    #[test]
    fn degraded_reads_and_writes() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let original = rig.read(3); // slot 1

        let (array, _) = rig.start(&[3]);
        let mut back = vec![0u8; original.len()];
        array.read(1, 0, &mut back).unwrap();
        assert!(back == original, "emulated read");
        // Write to the emulated disk, and to a present one at the same offset.
        array.write(1, 5 * MIB + 512, &[0x5A; 8192], false).unwrap();
        array.write(0, 5 * MIB, &[0xC3; 4096], false).unwrap();
        let mut got = vec![0u8; 8192];
        array.read(1, 5 * MIB + 512, &mut got).unwrap();
        assert!(got.iter().all(|&b| b == 0x5A));
        array.stop().unwrap();

        // Still emulated after a restart, from parity alone.
        let (array, _) = rig.start(&[3]);
        array.read(1, 5 * MIB + 512, &mut got).unwrap();
        assert!(got.iter().all(|&b| b == 0x5A));
        let mut before = vec![0u8; 512];
        array.read(1, 5 * MIB, &mut before).unwrap();
        assert!(before == original[5 * MIB as usize..5 * MIB as usize + 512]);
        array.stop().unwrap();
    }

    #[test]
    fn failed_writes_are_retried() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        // A write that fails once (a link reset) is written again: the disk
        // stays in the array.
        array.inject_transient_write_fault(Member::Data(1), 1);
        array.write(1, 2 * MIB, &[0x33; 8192], false).unwrap();
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Active);
        assert_eq!(array.write_errors().get(&Member::Data(1)), Some(&1));
        // Parity too.
        array.inject_transient_write_fault(Member::Parity(0), 2);
        array.write(0, MIB, &[0x44; 4096], false).unwrap();
        assert_eq!(member_state(&array, Member::Parity(0)), MemberState::Active);
        assert_eq!(array.health().spare_redundancy, Some(2));
        assert_eq!(read_slot_at(&array, 1, 2 * MIB, 8192), vec![0x33; 8192]);
        array.stop().unwrap();
        rig.assert_parity();
        let (array, _) = rig.start(&[]);
        // A disk whose writes keep failing is failed within the request,
        // which still succeeds, written without it.
        array.inject_write_fault(Member::Data(2));
        array.write(2, MIB, &[0x55; 4096], false).unwrap();
        assert_eq!(member_state(&array, Member::Data(2)), MemberState::Missing);
        assert_eq!(read_slot_at(&array, 2, MIB, 4096), vec![0x55; 4096]);
        array.stop().unwrap();
    }

    #[test]
    fn write_error_budget() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        for i in 0..MAX_WRITE_ERRORS {
            array.inject_transient_write_fault(Member::Data(0), 1);
            array.write(0, i * 4096, &[1; 4096], false).unwrap();
            assert_eq!(member_state(&array, Member::Data(0)), MemberState::Active);
        }
        array.inject_transient_write_fault(Member::Data(0), 1);
        array.write(0, MIB, &[2; 4096], false).unwrap();
        assert_eq!(
            member_state(&array, Member::Data(0)),
            MemberState::Missing,
            "a disk that keeps failing writes is failed"
        );
        assert_eq!(read_slot_at(&array, 0, MIB, 4096), vec![2; 4096]);
        array.stop().unwrap();
    }

    #[test]
    fn slow_requests_are_counted() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.inject_slow_disk(
            Member::Data(1),
            SLOW_IO + std::time::Duration::from_millis(20),
        );
        read_slot_at(&array, 1, 0, 4096);
        array.write(1, 0, &[7; 4096], false).unwrap();
        let slow = array.slow_io();
        let s = slow.get(&Member::Data(1)).expect("counted");
        assert!(s.count >= 2, "{s:?}");
        assert!(s.worst_ms >= SLOW_IO.as_millis() as u64);
        assert!(!slow.contains_key(&Member::Data(0)));
        assert_eq!(
            member_state(&array, Member::Data(1)),
            MemberState::Active,
            "only counted"
        );
        array.stop().unwrap();
    }

    #[test]
    fn a_disk_that_hangs_is_failed_after_the_deadline() {
        use std::time::{Duration, Instant};
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.write(1, MIB, &[5; 4096], false).unwrap();
        array.write(2, MIB, &[6; 4096], false).unwrap();

        // A data disk stops answering: a read of it gives up after the
        // deadline and is served from parity, without the disk. It hangs for
        // far longer than marking it missing takes on a slow, busy disk.
        let stall = Duration::from_secs(60);
        let deadline = Duration::from_millis(200);
        array.inject_hung_disk(Member::Data(1), stall, deadline);
        let started = Instant::now();
        assert_eq!(read_slot_at(&array, 1, MIB, 4096), vec![5; 4096]);
        assert!(started.elapsed() < stall, "{:?}", started.elapsed());
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Missing);
        assert!(array.write_errors().is_empty(), "not retried");
        let why = &array.failures()[&Member::Data(1)];
        assert!(why.contains("stopped answering"), "{why}");

        // A parity disk that hangs under a write: the write ends without it.
        array.inject_hung_disk(Member::Parity(0), stall, deadline);
        let started = Instant::now();
        array.write(2, MIB, &[7; 4096], false).unwrap();
        assert!(started.elapsed() < stall, "{:?}", started.elapsed());
        assert_eq!(
            member_state(&array, Member::Parity(0)),
            MemberState::Missing
        );
        assert_eq!(read_slot_at(&array, 2, MIB, 4096), vec![7; 4096]);
        assert_eq!(read_slot_at(&array, 1, MIB, 4096), vec![5; 4096]);
        array.stop().unwrap();
    }

    fn read_slot_at(array: &Array, slot: usize, offset: u64, len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; len];
        array.read(slot, offset, &mut buf).unwrap();
        buf
    }

    #[test]
    fn member_failing_mid_write_is_marked_missing() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        // Data disk for slot 0 fails: the write proceeds emulated.
        array.inject_fault(Member::Data(0));
        array.write(0, 3 * MIB, &[0x11; 4096], false).unwrap();
        let state = |m| {
            array
                .superblock()
                .members
                .iter()
                .find(|e| e.member == m)
                .unwrap()
                .state
        };
        assert_eq!(state(Member::Data(0)), MemberState::Missing);
        let mut got = vec![0u8; 4096];
        array.read(0, 3 * MIB, &mut got).unwrap();
        assert!(got.iter().all(|&b| b == 0x11));
        // Then parity Q fails during a write to another slot.
        array.inject_fault(Member::Parity(1));
        array.write(2, MIB, &[0x22; 4096], false).unwrap();
        assert_eq!(state(Member::Parity(1)), MemberState::Missing);
        assert_eq!(array.health().spare_redundancy, Some(0));
        array.read(0, 3 * MIB, &mut got).unwrap();
        assert!(got.iter().all(|&b| b == 0x11));
        array.stop().unwrap();

        // The failures were persisted; at the next start both disks are
        // found again, and brought up to date where they fell behind.
        let (array, report) = rig.start(&[]);
        assert!(report.stale.is_empty());
        assert_eq!(report.returning.len(), 2);
        let back = array.bring_back(|_, _| {}).unwrap();
        assert_eq!(back.members, vec![Member::Data(0), Member::Parity(1)]);
        assert_eq!(back.accepted, 0);
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.read(0, 3 * MIB, &mut got).unwrap();
        assert!(got.iter().all(|&b| b == 0x11));
        array.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn failures_during_reads_and_partial_writes() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let original0 = rig.read(2);
        let (array, _) = rig.start(&[]);

        // A read is the first to hit a failed disk: it fails the member and
        // is served from parity.
        array.inject_fault(Member::Data(0));
        let mut got = vec![0u8; 8192];
        array.read(0, 4 * MIB, &mut got).unwrap();
        assert!(got == original0[4 * MIB as usize..4 * MIB as usize + 8192]);
        // The failure is on disk already, not just in memory.
        let (on_disk, _) = MemberDisk::open(&rig.disks[0].path, false)
            .unwrap()
            .read_superblock()
            .unwrap();
        let e = on_disk
            .members
            .iter()
            .find(|e| e.member == Member::Data(0))
            .unwrap();
        assert_eq!(e.state, MemberState::Missing);

        // A write that fails part-way, after other members were written.
        array.inject_write_fault(Member::Data(1));
        let data: Vec<u8> = (0..65536u32).map(|i| (i * 7) as u8).collect();
        array.write(1, 6 * MIB, &data, false).unwrap();
        let mut back = vec![0u8; data.len()];
        array.read(1, 6 * MIB, &mut back).unwrap();
        assert!(back == data, "write survives its disk failing part-way");
        array.read(0, 6 * MIB, &mut back).unwrap();
        assert!(back == original0[6 * MIB as usize..6 * MIB as usize + 65536]);
        array.stop().unwrap();

        // From parity alone after a restart, until the disks are brought
        // back, and from them afterwards.
        let (array, report) = rig.start(&[]);
        assert_eq!(report.returning.len(), 2);
        array.read(1, 6 * MIB, &mut back).unwrap();
        assert!(back == data);
        let back_in = array.bring_back(|_, _| {}).unwrap();
        assert_eq!(back_in.members.len(), 2);
        array.read(1, 6 * MIB, &mut back).unwrap();
        assert!(back == data);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// Parity Q fails after P was updated (parity is written before data):
    /// retrying as a read-modify-write would apply the change to P twice,
    /// cancelling it.
    #[test]
    fn parity_failing_after_other_parity_was_written() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.inject_write_fault(Member::Parity(1));
        let data: Vec<u8> = (0..32768u32).map(|i| (i * 13 + 5) as u8).collect();
        array.write(1, 2 * MIB, &data, false).unwrap();
        // Now only P protects slot 1: lose its disk and read it back from P.
        array.inject_fault(Member::Data(1));
        let mut back = vec![0u8; data.len()];
        array.read(1, 2 * MIB, &mut back).unwrap();
        assert!(back == data, "P is right after the retried write");
        array.stop().unwrap();
    }

    /// Members failing during metadata writes and flushes (not data I/O)
    /// are failed too, and the request still succeeds.
    #[test]
    fn failures_during_bitmap_writes_flushes_and_stop() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.clean_idle().unwrap();
        array.clean_idle().unwrap();
        assert_eq!(array.dirty_regions(), 0);
        let state = |array: &Array, m| {
            array
                .superblock()
                .members
                .iter()
                .find(|e| e.member == m)
                .unwrap()
                .state
        };

        // Q fails: the first write marks its region dirty, and persisting the
        // bitmap is the first thing to touch Q.
        array.inject_write_fault(Member::Parity(1));
        array.write(0, 9 * MIB, &[0x77; 4096], false).unwrap();
        assert_eq!(state(&array, Member::Parity(1)), MemberState::Missing);

        // A data disk fails on a flush.
        array.inject_fault(Member::Data(2));
        array.flush(2).unwrap();
        assert_eq!(state(&array, Member::Data(2)), MemberState::Missing);
        array.write(0, 9 * MIB + 4096, &[0x78; 4096], true).unwrap();

        // P fails while stopping: the stop still completes.
        array.inject_write_fault(Member::Parity(0));
        let sb = array.stop().unwrap();
        assert!(sb.clean);
        let missing: Vec<Member> = sb
            .members
            .iter()
            .filter(|e| e.state.is_missing())
            .map(|e| e.member)
            .collect();
        assert_eq!(
            missing,
            [Member::Data(2), Member::Parity(0), Member::Parity(1)]
        );
    }

    fn member_state(array: &Array, m: Member) -> MemberState {
        array
            .superblock()
            .members
            .iter()
            .find(|e| e.member == m)
            .unwrap()
            .state
    }

    fn read_slot(array: &Array, slot: usize, len: usize) -> Vec<u8> {
        let mut buf = vec![0u8; len];
        array.read(slot, 0, &mut buf).unwrap();
        buf
    }

    /// A data disk is lost, written to while emulated, then replaced by a
    /// larger disk and rebuilt. Reads are right throughout.
    #[test]
    fn replace_missing_data_disk_and_rebuild() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let mut model = rig.read(3); // slot 1

        let (array, _) = rig.start(&[3]);
        array.write(1, 2 * MIB + 512, &[0x3C; 8192], false).unwrap();
        model[(2 * MIB + 512) as usize..][..8192].fill(0x3C);
        let new = TempDisk::new(35 * MIB);
        array.replace(Member::Data(1), new.open(true)).unwrap();
        assert_eq!(
            member_state(&array, Member::Data(1)),
            MemberState::Rebuilding
        );
        assert_eq!(array.health().rebuilding, vec![Member::Data(1)]);
        assert!(read_slot(&array, 1, model.len()) == model);

        array.set_step_bytes(MIB);
        for _ in 0..3 {
            let s = array.step().unwrap().unwrap();
            assert_eq!(s.members, vec![Member::Data(1)]);
            assert!(read_slot(&array, 1, model.len()) == model, "mid-rebuild");
        }
        // A write that straddles the checkpoint.
        array
            .write(1, 3 * MIB - 4096, &[0x5D; 8192], false)
            .unwrap();
        model[(3 * MIB - 4096) as usize..][..8192].fill(0x5D);
        run_to_completion(&array);
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Active);
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();

        rig.disks[3] = new;
        assert!(rig.read(3) == model, "rebuilt disk contents");
        rig.assert_parity();
        // A full member at the next start, its partition the old size.
        let (array, report) = rig.start(&[]);
        assert!(report.was_clean && report.stale.is_empty());
        assert_eq!(report.health.spare_redundancy, Some(2));
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        array.stop().unwrap();
    }

    /// Parity Q fails while the array runs; a new disk replaces it, with
    /// writes going on during the rebuild.
    #[test]
    fn replace_failed_parity_disk() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.inject_fault(Member::Parity(1));
        array.write(0, MIB, &[0x44; 4096], false).unwrap();
        assert_eq!(
            member_state(&array, Member::Parity(1)),
            MemberState::Missing
        );

        let new = TempDisk::new(40 * MIB);
        array.replace(Member::Parity(1), new.open(true)).unwrap();
        array.set_step_bytes(MIB);
        let mut n = 0u8;
        while array.step().unwrap().is_some() {
            n += 1;
            array.write(2, MIB / 2, &[n; 4096], false).unwrap();
            array.write(0, 10 * MIB, &[n ^ 0xFF; 4096], false).unwrap();
        }
        array.stop().unwrap();
        rig.disks[1] = new;
        rig.assert_parity();

        let (array, report) = rig.start(&[]);
        assert!(report.stale.is_empty() && report.newly_missing.is_empty());
        assert_eq!(report.health.spare_redundancy, Some(2));
        array.stop().unwrap();
    }

    /// A disk that dropped out comes back stale; re-adding it rebuilds it.
    #[test]
    fn readd_stale_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array.write(1, 0, &[0x99; 65536], false).unwrap();
        let model = read_slot(&array, 1, rig.read(3).len());
        array.stop().unwrap();
        // Without the out-of-date record (as if written by software that
        // does not keep it), the disk is out of date everywhere.
        wipe_records(&rig);

        let (array, report) = rig.start(&[]);
        assert_eq!(
            report.stale,
            vec![(Member::Data(1), rig.disks[3].path.clone())]
        );
        assert!(report.returning.is_empty());
        array
            .replace(Member::Data(1), rig.disks[3].open(true))
            .unwrap();
        run_to_completion(&array);
        array.stop().unwrap();
        assert!(rig.read(3) == model);
        rig.assert_parity();
        let (array, report) = rig.start(&[]);
        assert!(report.stale.is_empty());
        array.stop().unwrap();
    }

    /// Zeroes the out-of-date record on the parity disks.
    fn wipe_records(rig: &Rig) {
        for i in [0, 1] {
            let m = MemberDisk::open(&rig.disks[i].path, true).unwrap();
            for slot in paritas_core::format::outdated::SLOT_OFFSETS {
                m.device()
                    .zero(
                        m.layout().metadata_offset + slot,
                        paritas_core::format::outdated::SLOT_BYTES,
                    )
                    .unwrap();
            }
        }
    }

    /// A data disk absent for a while comes back: only what was written to
    /// it meanwhile is rebuilt.
    #[test]
    fn returning_disk_rebuilds_only_what_changed() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array
            .write(1, 5 * MIB + 4096, &[0x99; 8192], false)
            .unwrap();
        array.write(0, 9 * MIB, &[0x42; 4096], false).unwrap();
        let model = read_slot(&array, 1, rig.read(3).len());
        array.stop().unwrap();

        let (array, report) = rig.start(&[]);
        assert_eq!(
            report.health.spare_redundancy,
            Some(1),
            "emulated until back"
        );
        assert_eq!(
            report.returning,
            vec![(Member::Data(1), rig.disks[3].path.clone(), 1)]
        );
        // Emulated until brought back.
        assert!(!array.data_slots()[1].present);
        let back = array.bring_back(|_, _| {}).unwrap();
        assert_eq!(back.members, vec![Member::Data(1)]);
        assert_eq!((back.rebuilt, back.accepted), (1, 0));
        assert!(back.left.is_empty());
        assert!(array.data_slots()[1].present);
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();
        assert!(rig.read(3) == model);
        rig.assert_parity();
        let (array, report) = rig.start(&[]);
        assert!(report.returning.is_empty() && report.stale.is_empty());
        array.stop().unwrap();
    }

    /// A missing disk found again while the array runs is taken back and
    /// brought up to date in the background, with writes going on
    /// meanwhile, including to the places already brought up to date.
    #[test]
    fn disk_taken_back_while_running() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array.write(1, 5 * MIB, &[0x99; 8192], false).unwrap();
        array.write(1, 9 * MIB, &[0x77; 4096], false).unwrap();
        // A disk that is no member of it is not taken.
        assert_eq!(array.take_back(&rig.disks[0].path).ok().flatten(), None);
        assert_eq!(
            array.take_back(&rig.disks[3].path).unwrap(),
            Some(Member::Data(1))
        );
        assert_eq!(
            array.catching_up().map(|(what, _, _)| what),
            Some(CatchingUp::BringingBack)
        );
        assert_eq!(array.returning_members(), vec![Member::Data(1)]);
        assert!(!array.data_slots()[1].present, "emulated until back");
        let state = || {
            crate::control::ArrayStatus::of(&array, &[]).members[1]
                .state
                .clone()
        };
        assert_eq!(state(), crate::control::COMING_BACK);
        assert_eq!(array.catch_up().unwrap(), Some(CatchUpEvent::Step));
        // Written again where it was just brought up to date, and elsewhere.
        array.write(1, 5 * MIB, &[0x55; 4096], false).unwrap();
        array.write(1, MIB, &[0x33; 4096], false).unwrap();
        let back = loop {
            match array.catch_up().unwrap() {
                Some(CatchUpEvent::BroughtBack(back)) => break back,
                Some(CatchUpEvent::Step) => {}
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(back.members, vec![Member::Data(1)]);
        assert_eq!(back.accepted, 0);
        assert!(back.left.is_empty());
        assert!(array.data_slots()[1].present);
        assert_eq!(array.catch_up().unwrap(), None);
        assert_eq!(state(), "active");
        assert_eq!(array.take_back(&rig.disks[3].path).ok().flatten(), None);
        let model = read_slot(&array, 1, rig.read(3).len());
        array.stop().unwrap();
        assert!(rig.read(3) == model);
        rig.assert_parity();
    }

    /// An array that begins with data disks alone: used, crashed, short of a
    /// disk, changed, and then given its first parity disk.
    #[test]
    fn an_array_without_parity() {
        let disks: Vec<TempDisk> = [60, 50, 40, 80, 110]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        create(&CreateSpec {
            parity: Vec::new(),
            data: disks[..3].iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let version = |i: usize| {
            let m = MemberDisk::open(&disks[i].path, false).unwrap();
            m.read_superblock().unwrap().0.encode().unwrap()[8]
        };
        assert_eq!(version(0), 2, "refused by what knows of parity only");
        let start = |which: &[usize], allow_lost: bool| {
            let paths: Vec<PathBuf> = which.iter().map(|&i| disks[i].path.clone()).collect();
            let options = StartOptions {
                allow_lost,
                ..StartOptions::default()
            };
            Array::start(probe_all(&paths), &options)
        };
        let is = |array: &Array, slot: usize, at: u64, byte: u8| {
            let mut buf = vec![0u8; 4096];
            array.read(slot, at, &mut buf).unwrap();
            assert!(buf.iter().all(|b| *b == byte), "slot {slot} at {at}");
        };

        let (array, report) = start(&[0, 1, 2], false).unwrap();
        assert_eq!(report.health.spare_redundancy, Some(0));
        assert!(!array.has_operations());
        array.write(0, 0, &[1; 4096], false).unwrap();
        array.write(1, 25 * MIB, &[2; 4096], true).unwrap();
        array.write(2, 5 * MIB, &[3; 4096], false).unwrap();
        array.clean_idle().unwrap();

        // A crash: there is nothing to make agree again.
        drop(array);
        let (array, report) = start(&[0, 1, 2], false).unwrap();
        assert!(!report.was_clean && !report.bitmap_lost && report.dirty_regions == 0);
        array.plan_resync(true, false);
        assert!(array.catching_up().is_some(), "to tell of the crash");
        let status = crate::control::ArrayStatus::of(&array, &[]);
        assert_eq!(status.catching_up, None, "there is no parity to recompute");
        assert_eq!(
            array.catch_up().unwrap().map(|e| e != CatchUpEvent::Step),
            Some(true)
        );
        array.stop().unwrap();

        // A disk is not there: not started unasked, and the others go on.
        let refused = start(&[0, 2], false).unwrap_err().to_string();
        assert!(refused.contains("disk 2 is unavailable"), "{refused}");
        let (array, _) = start(&[0, 2], true).unwrap();
        assert_eq!(array.health().spare_redundancy, None);
        array.write(0, MIB, &[4; 4096], false).unwrap();
        assert!(array.write(1, MIB, &[4; 4096], false).is_err());
        assert!(array.read(1, 25 * MIB, &mut [0; 4096]).is_err());
        // Found again while it runs: as it was, at once.
        array.take_back(&disks[1].path).unwrap();
        while array.catch_up().unwrap().is_some() {}
        is(&array, 1, 25 * MIB, 2);
        array.stop().unwrap();
        // Or at a later start.
        let (array, _) = start(&[0, 2], true).unwrap();
        array.stop().unwrap();
        let paths: Vec<PathBuf> = disks[..3].iter().map(|d| d.path.clone()).collect();
        let (inspection, _) = crate::array::inspect(probe_all(&paths), None);
        let assembly = inspection.unwrap().assembly;
        let returning = returning_members(&assembly);
        assert_eq!(returning, [Member::Data(1)], "nothing is to be decided");
        let health = health_with_returning(&assembly, &returning);
        assert_eq!(health.spare_redundancy, Some(0));
        let (array, report) = start(&[0, 1, 2], false).unwrap();
        assert_eq!(report.returning.len(), 1);
        while array.catch_up().unwrap().is_some() {}
        assert_eq!(array.health().spare_redundancy, Some(0));
        is(&array, 1, 25 * MIB, 2);
        is(&array, 0, MIB, 4);

        // One more disk, in use at once, and one less.
        let added = array
            .add_data_disk(BlockDevice::open(&disks[3].path, true).unwrap())
            .unwrap();
        assert_eq!((added.member, added.unused), (Member::Data(3), 0));
        assert!(!array.has_operations());
        array.stop().unwrap();
        let (array, _) = start(&[0, 1, 2, 3], false).unwrap();
        array.write(3, 50 * MIB, &[5; 4096], false).unwrap();
        array.take_out(Member::Data(2)).unwrap();
        run_to_completion(&array);
        assert!(array.data_slots().iter().all(|s| s.slot != 2));
        array.stop().unwrap();

        // The first parity disk: computed, and then it protects.
        let (array, _) = start(&[0, 1, 3], false).unwrap();
        let added = array
            .add_parity_disk(BlockDevice::open(&disks[4].path, true).unwrap())
            .unwrap();
        assert_eq!((added.member, added.unused), (Member::Parity(0), 0));
        assert_eq!(version(0), 1);
        array.stop().unwrap();
        let (array, _) = start(&[0, 1, 3, 4], false).unwrap();
        assert_eq!(array.health().spare_redundancy, Some(0));
        array.write(1, 3 * MIB, &[6; 4096], false).unwrap();
        run_to_completion(&array);
        assert_eq!(array.health().spare_redundancy, Some(1));
        array.write(3, 2 * MIB, &[7; 4096], false).unwrap();
        array.stop().unwrap();
        let raw = |i: usize| {
            let m = MemberDisk::open(&disks[i].path, false).unwrap();
            let mut buf = vec![0u8; m.layout().data_bytes as usize];
            m.read_data(&mut buf, 0).unwrap();
            buf
        };
        let mut left = raw(4);
        for i in [0, 1, 3] {
            left.iter_mut().zip(raw(i)).for_each(|(a, b)| *a ^= b);
        }
        assert!(left.iter().all(|b| *b == 0), "parity is right");
        // Each data disk can be missing now.
        for (without, slot, at, byte) in [(0, 0, MIB, 4), (1, 1, 25 * MIB, 2), (3, 3, 50 * MIB, 5)]
        {
            let there: Vec<usize> = [0, 1, 3, 4].into_iter().filter(|i| *i != without).collect();
            let (array, _) = start(&there, false).unwrap();
            is(&array, slot, at, byte);
            array.stop().unwrap();
            let (array, _) = start(&[0, 1, 3, 4], false).unwrap();
            array.bring_back(|_, _| {}).unwrap();
            array.stop().unwrap();
        }
    }

    /// Bytes that changed on a data disk by themselves are given back by
    /// parity, which stays as it is.
    #[test]
    fn silent_damage_is_put_right_from_parity() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let at = 5 * MIB + 8192;
        let good = read_slot_at(&array, 1, at, 4096);
        array.stop().unwrap();
        let bad = vec![0x5A; 4096];
        MemberDisk::open(&rig.disks[3].path, true)
            .unwrap()
            .write_data(&bad, at)
            .unwrap();
        let (array, _) = rig.start(&[]);
        assert_eq!(read_slot_at(&array, 1, at, 4096), bad);
        let mut made = vec![0; 4096];
        array.made_from_parity(1, at, &mut made).unwrap();
        assert!(made == good);
        // Something else is there by now: left alone.
        assert!(!array.put_right(1, at, &[1; 4096], &made).unwrap());
        assert_eq!(read_slot_at(&array, 1, at, 4096), bad);
        assert!(array.put_right(1, at, &bad, &made).unwrap());
        assert!(read_slot_at(&array, 1, at, 4096) == good);
        array.stop().unwrap();
        rig.assert_parity();
        // Another disk short, one parity disk still gives it; two, not.
        for (skip, gives) in [(&[2][..], true), (&[0, 2][..], false)] {
            let (array, _) =
                Array::start(probe_all(&rig.paths(skip)), &StartOptions::default()).unwrap();
            let done = array.made_from_parity(1, at, &mut made);
            assert_eq!(done.is_ok() && made == good, gives, "{done:?}");
            made.fill(0);
            array.stop().unwrap();
            let (array, _) = rig.start(&[]);
            array.bring_back(|_, _| {}).unwrap();
            array.stop().unwrap();
        }
    }

    /// Without parity, the disk put in the place of one that is gone for good
    /// is empty, and in use at once.
    #[test]
    fn a_disk_is_replaced_without_parity() {
        let disks: Vec<TempDisk> = [60, 50, 50]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        let path = |i: usize| disks[i].path.clone();
        create(&CreateSpec {
            parity: Vec::new(),
            data: vec![path(0), path(1)],
            region_size: MIB,
        })
        .unwrap();
        let options = StartOptions::default();
        let (array, _) = Array::start(probe_all(&[path(0), path(1)]), &options).unwrap();
        array.write(1, 5 * MIB, &[5; 4096], true).unwrap();
        array.inject_fault(Member::Data(1));
        assert!(array.write(1, 0, &[5; 4096], true).is_err());
        array.replace(Member::Data(1), disks[2].open(true)).unwrap();
        assert!(!array.has_operations() && array.lost().is_empty());
        assert_eq!(array.health().spare_redundancy, Some(0));
        assert_eq!(read_slot_at(&array, 1, 5 * MIB, 4096), [0; 4096]);
        array.reconnect(1);
        array.write(1, 5 * MIB, &[6; 4096], true).unwrap();
        array.stop().unwrap();
        // The old one, there again, is not taken for it.
        let (array, _) = Array::start(probe_all(&[path(0), path(1), path(2)]), &options).unwrap();
        assert_eq!(read_slot_at(&array, 1, 5 * MIB, 4096), [6; 4096]);
        array.stop().unwrap();
    }

    /// A larger disk, and then parity, while the array is used: what is behind
    /// the end of the first disk is locked, marked and computed too.
    #[test]
    fn disks_are_added_without_parity_while_it_is_used() {
        let disks: Vec<TempDisk> = [40, 90, 120]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        let path = |i: usize| disks[i].path.clone();
        create(&CreateSpec {
            parity: Vec::new(),
            data: vec![path(0)],
            region_size: MIB,
        })
        .unwrap();
        let (array, _) = Array::start(probe_all(&[path(0)]), &StartOptions::default()).unwrap();
        array.write(0, 0, &[1; 4096], false).unwrap();
        array.add_data_disk(disks[1].open(true)).unwrap();
        array.write(1, 60 * MIB, &[2; 4096], false).unwrap();
        array.add_parity_disk(disks[2].open(true)).unwrap();
        array.write(1, 61 * MIB, &[3; 4096], false).unwrap();
        run_to_completion(&array);
        array.write(1, 62 * MIB, &[4; 4096], false).unwrap();
        assert_eq!(array.health().spare_redundancy, Some(1));
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        // All of it is made from parity once the disk is gone.
        array.inject_fault(Member::Data(1));
        for (at, what) in [(60, 2), (61, 3), (62, 4)] {
            assert_eq!(read_slot_at(&array, 1, at * MIB, 4096), [what; 4096]);
        }
        array.stop().unwrap();
    }

    /// Disks that vanish, all at once, have nothing at any place, rather than
    /// a place that cannot be read: what is asked for is made from the others at
    /// the first try, for as many as parity covers.
    #[test]
    fn as_many_vanish_at_once_as_parity_covers() {
        for gone in [[2, 3], [2, 0], [4, 1]] {
            let rig = Rig::new();
            let (array, _) = rig.start(&[]);
            run_to_completion(&array);
            let was: Vec<Vec<u8>> = (0..3)
                .map(|slot| read_slot_at(&array, slot, MIB, 8192))
                .collect();
            for disk in gone {
                let f = std::fs::File::options()
                    .write(true)
                    .open(&rig.disks[disk].path);
                f.unwrap().set_len(0).unwrap();
            }
            for (slot, was) in was.iter().enumerate() {
                let mut buf = vec![0; 8192];
                array.read(slot, MIB, &mut buf).unwrap();
                assert!(buf == *was, "disk {} with {gone:?} gone", slot + 1);
            }
            // A parity disk that vanished is noticed as something is written.
            array.write(0, MIB, &[9; 4096], true).unwrap();
            assert_eq!(array.health().spare_redundancy, Some(0), "{gone:?}");
            assert_eq!(read_slot_at(&array, 0, MIB, 4096), [9; 4096]);
        }
    }

    /// A place that cannot be read stays an error without parity, and costs the
    /// disk nothing else. The first parity disk is computed all the same: that
    /// place is lost, which is known, and everything else is protected.
    #[test]
    fn a_bad_sector_without_parity() {
        let disks: Vec<TempDisk> = [60, 50, 110]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        create(&CreateSpec {
            parity: Vec::new(),
            data: disks[..2].iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let paths: Vec<PathBuf> = disks.iter().map(|d| d.path.clone()).collect();
        let (array, _) = Array::start(probe_all(&paths[..2]), &StartOptions::default()).unwrap();
        array.write(1, 5 * MIB, &[5; 16384], true).unwrap();
        let bad = 5 * MIB + 4096..5 * MIB + 8192;
        array.inject_bad_blocks(Member::Data(1), vec![bad.clone()], false);
        let mut buf = vec![0; 4096];
        for _ in 0..2 * MAX_READ_ERRORS {
            assert!(array.read(1, bad.start, &mut buf).is_err());
        }
        array.read(1, bad.end, &mut buf).unwrap();
        assert_eq!(buf, [5; 4096]);
        assert!(array.cut_off().is_empty() && array.lost().is_empty());

        array
            .add_parity_disk(BlockDevice::open(&disks[2].path, true).unwrap())
            .unwrap();
        run_to_completion(&array);
        assert_eq!(array.health().spare_redundancy, Some(1));
        assert_eq!(array.lost()[&1], std::slice::from_ref(&bad));
        assert!(array.read(1, bad.start, &mut buf).is_err(), "not zeros");
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        array.stop().unwrap();
        // Known after a restart too, until it is written again.
        let (array, _) = Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        assert!(array.read(1, bad.start, &mut buf).is_err());
        array.write(1, bad.start, &[6; 4096], true).unwrap();
        array.read(1, bad.start, &mut buf).unwrap();
        assert_eq!(buf, [6; 4096]);
        assert!(array.lost().is_empty());
        array.stop().unwrap();
    }

    /// What was written to a disk that is lost with nothing to stand in for
    /// it is not said to be safe: the filesystem has to know.
    #[test]
    fn a_flush_does_not_hide_a_lost_disk() {
        let disks: Vec<TempDisk> = [60, 50].iter().map(|&s| TempDisk::new(s * MIB)).collect();
        create(&CreateSpec {
            parity: Vec::new(),
            data: disks.iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let paths: Vec<PathBuf> = disks.iter().map(|d| d.path.clone()).collect();
        let (array, _) = Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        array.write(1, 0, &[1; 4096], false).unwrap();
        array.write(0, 0, &[2; 4096], false).unwrap();
        array.flush(1).unwrap();
        // It takes nothing any more, which the other disk's flush finds.
        array.write(1, 4096, &[1; 4096], false).unwrap();
        array.inject_fault(Member::Data(1));
        array.flush(0).unwrap();
        assert!(array.flush(1).is_err());
        assert!(array.write(1, 8192, &[1; 4096], true).is_err());
        array.write(0, 4096, &[2; 4096], true).unwrap();
        array.flush(0).unwrap();
        assert_eq!(array.cut_off(), [(1, false)]);
        // Nor once the disk is back, until its filesystem is mounted anew.
        array.take_back(&paths[1]).unwrap();
        while array.catch_up().unwrap().is_some() {}
        assert_eq!(array.cut_off(), [(1, true)]);
        assert!(array.flush(1).is_err());
        array.reconnect(1);
        array.write(1, 4096, &[1; 4096], true).unwrap();
        assert!(array.cut_off().is_empty());
        drop(array);

        // With parity, nothing is lost with one disk.
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.write(1, 0, &[1; 4096], false).unwrap();
        array.inject_fault(Member::Data(1));
        array.flush(1).unwrap();
        array.write(1, 0, &[3; 4096], true).unwrap();
        assert!(array.cut_off().is_empty());
        // With more missing than it covers, all of them are cut off, also the
        // one that parity stood in for until then; and whole once all are back.
        array.write(0, 0, &[4; 4096], true).unwrap();
        array.inject_fault(Member::Parity(0));
        array.write(0, 0, &[5; 4096], true).unwrap();
        assert!(array.cut_off().is_empty());
        array.inject_fault(Member::Data(2));
        assert!(array.write(2, 0, &[6; 4096], true).is_err());
        assert_eq!(array.cut_off(), [(1, false), (2, false)]);
        array.flush(0).unwrap();
        array.take_back(&rig.disks[4].path).unwrap();
        array.take_back(&rig.disks[3].path).unwrap();
        while array.catch_up().unwrap().is_some() {}
        assert_eq!(array.cut_off(), [(1, true), (2, true)]);
    }

    /// While the first parity is computed, it stands in for a disk in part.
    #[test]
    fn a_disk_that_half_built_parity_covers_is_cut_off() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        array.set_step_bytes(5 * MIB);
        array.step().unwrap().unwrap();
        array.inject_fault(Member::Data(0));
        assert_eq!(read_slot_at(&array, 0, 0, 4096), rig.read(2)[..4096]);
        assert!(array.read(0, 20 * MIB, &mut [0; 4096]).is_err());
        assert_eq!(array.cut_off(), [(0, false)], "read in part only");
        assert!(array.flush(0).is_err());
        array.flush(1).unwrap();
    }

    /// The first parity disk works before the next start as well.
    #[test]
    fn the_first_parity_disk_without_a_restart() {
        let disks: Vec<TempDisk> = [60, 50, 110]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        create(&CreateSpec {
            parity: Vec::new(),
            data: disks[..2].iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let paths: Vec<PathBuf> = disks.iter().map(|d| d.path.clone()).collect();
        let (array, _) = Array::start(probe_all(&paths[..2]), &StartOptions::default()).unwrap();
        array.write(0, 7 * MIB, &[9; 8192], false).unwrap();
        array
            .add_parity_disk(BlockDevice::open(&disks[2].path, true).unwrap())
            .unwrap();
        array.write(1, 7 * MIB, &[5; 8192], false).unwrap();
        run_to_completion(&array);
        array.write(1, 20 * MIB, &[8; 4096], false).unwrap();
        // A crash now: what was being written is known, by the new disk.
        drop(array);
        let (array, report) = Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        assert!(!report.was_clean && !report.bitmap_lost);
        array.resync(|_, _| {}).unwrap();
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        array.stop().unwrap();
        let (array, _) = Array::start(probe_all(&paths[1..]), &StartOptions::default()).unwrap();
        let mut buf = vec![0u8; 8192];
        array.read(0, 7 * MIB, &mut buf).unwrap();
        assert!(buf.iter().all(|b| *b == 9));
        array.stop().unwrap();
    }

    /// Parity a crash left in doubt while a disk was missing is made anew as
    /// soon as that disk is back, without a restart.
    #[test]
    fn parity_in_doubt_is_made_anew_while_running() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        let (array, _) = rig.start(&[3]);
        array.resync(|_, _| {}).unwrap();
        assert!(array.parity_in_doubt() > 0);
        assert!(!array.plan_doubted(), "a data disk is missing");
        array.take_back(&rig.disks[3].path).unwrap();
        assert!(!array.plan_doubted(), "it is being brought back");
        while array.catch_up().unwrap().is_some() {}
        assert!(array.parity_in_doubt() > 0);
        assert!(array.plan_doubted());
        let done = loop {
            match array.catch_up().unwrap() {
                Some(CatchUpEvent::Resynced(done)) => break done,
                Some(CatchUpEvent::Step) => {}
                other => panic!("{other:?}"),
            }
        };
        assert!(done.doubted_before > 0 && done.doubted_after == 0 && !done.unclean);
        assert_eq!(array.parity_in_doubt(), 0);
        assert!(!array.plan_doubted(), "nothing is left");
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// After an unclean stop the resync runs in the background: regions
    /// left to resync keep their bits (a crash meanwhile resyncs them
    /// again), even through idle cleaning.
    #[test]
    fn resync_in_the_background() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        array.mark(&(9 * MIB..9 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        rig.corrupt_parity(0, 9 * MIB);

        let (array, report) = rig.start(&[]);
        assert_eq!(report.dirty_regions, 2);
        array.plan_resync(true, false);
        assert_eq!(array.catching_up(), Some((CatchingUp::Resyncing, 0, 2)));
        for _ in 0..3 {
            array.clean_idle().unwrap();
        }
        assert_eq!(array.dirty_regions(), 2, "kept until resynced");
        let mut buf = vec![0; 4096];
        array.read(0, 5 * MIB, &mut buf).unwrap();
        let done = loop {
            match array.catch_up().unwrap() {
                Some(CatchUpEvent::Resynced(done)) => break done,
                Some(CatchUpEvent::Step) => {}
                other => panic!("{other:?}"),
            }
        };
        assert!(done.unclean && !done.bitmap_lost);
        assert_eq!(done.dirty_regions, 2);
        assert_eq!(done.found.mismatched, 8192);
        assert_eq!(array.dirty_regions(), 0);
        assert_eq!(array.catching_up(), None);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// A stop before the resync is done keeps what is left of it for the
    /// next start.
    #[test]
    fn stop_during_the_resync() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        array.mark(&(9 * MIB..9 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 9 * MIB);
        let (array, _) = rig.start(&[]);
        array.plan_resync(true, false);
        assert_eq!(array.catch_up().unwrap(), Some(CatchUpEvent::Step));
        let sb = array.stop().unwrap();
        assert!(!sb.clean);
        let (array, report) = rig.start(&[]);
        assert!(!report.was_clean);
        assert_eq!(report.dirty_regions, 1, "the region not reached");
        let fixed = array.resync(|_, _| {}).unwrap();
        assert_eq!(fixed.mismatched, 4096);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// More data disks than parity covers are not found: the array starts
    /// only when asked to, serving nothing it cannot read, and the disks
    /// come back cheaply.
    #[test]
    fn forced_start_with_lost_disks() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let probes = || probe_all(&rig.paths(&[2, 3, 4]));
        let e = Array::start(probes(), &StartOptions::default()).unwrap_err();
        assert!(e.to_string().contains("paritas start --force"), "{e}");
        let forced = StartOptions {
            allow_lost: true,
            ..StartOptions::default()
        };
        let (array, report) = Array::start(probes(), &forced).unwrap();
        assert_eq!(report.health.spare_redundancy, None);
        assert!(array.data_slots().iter().all(|s| !s.readable && !s.present));
        assert!(array.write(0, 0, &[1; 4096], false).is_err());
        array.stop().unwrap();

        let (array, report) = rig.start(&[]);
        assert_eq!(report.returning.len(), 3);
        let back = array.bring_back(|_, _| {}).unwrap();
        assert_eq!((back.members.len(), back.rebuilt, back.accepted), (3, 0, 0));
        assert!(array.data_slots().iter().all(|s| s.readable && s.present));
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// A parity disk drops out while the array runs, and comes back.
    #[test]
    fn returning_parity_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array
            .fail_member(Member::Parity(0), &Error::State("test".into()))
            .unwrap();
        array.write(0, 7 * MIB, &[0x77; 4096], false).unwrap();
        array.stop().unwrap();
        let (array, report) = rig.start(&[]);
        assert_eq!(
            report.returning,
            vec![(Member::Parity(0), rig.disks[0].path.clone(), 1)]
        );
        let back = array.bring_back(|_, _| {}).unwrap();
        assert_eq!(back.members, vec![Member::Parity(0)]);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// More data disks drop out than parity covers while the array runs, and
    /// are plugged in again one after another: all of them come back.
    #[test]
    fn more_than_parity_covers_come_back_one_by_one() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        // Being written to in one place when they go.
        for slot in 0..3 {
            array.write(slot, 64 << 10, &[0x5a; 4096], false).unwrap();
        }
        for m in [Member::Data(1), Member::Data(0), Member::Data(2)] {
            array.fail_member(m, &Error::State("gone".into())).unwrap();
        }
        assert_eq!(array.health().spare_redundancy, None);
        for disk in [3, 2, 4] {
            array.take_back(&rig.disks[disk].path).unwrap();
            while array.catch_up().unwrap().is_some() {}
        }
        assert_eq!(array.health().unavailable_data, Vec::<usize>::new());
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// More data disks drop out than parity covers, as when a controller
    /// fails: one first, which is then written to, and two more. They all
    /// come back; the first is rebuilt where the others were not busy.
    #[test]
    fn controller_failure_and_return() {
        for idle in [true, false] {
            let rig = Rig::new();
            let (array, _) = rig.start(&[]);
            run_to_completion(&array);
            array.clean_idle().unwrap();
            array.clean_idle().unwrap();
            array
                .fail_member(Member::Data(1), &Error::State("gone".into()))
                .unwrap();
            // Where all three data disks overlap, so that if all are out of
            // date there, two parity disks cannot rebuild them.
            array.write(1, 64 << 10, &[0x5a; 4096], false).unwrap();
            let model = read_slot(&array, 1, rig.read(3).len());
            if idle {
                // The write is long done when the others go.
                array.clean_idle().unwrap();
                array.clean_idle().unwrap();
            }
            for m in [Member::Data(0), Member::Data(2)] {
                array.fail_member(m, &Error::State("gone".into())).unwrap();
            }
            assert_eq!(array.health().spare_redundancy, None);
            assert!(array.write(0, 0, &[1; 4096], false).is_err());
            drop(array);

            let (array, report) = rig.start(&[]);
            assert_eq!(report.returning.len(), 3);
            assert!(report.stale.is_empty());
            let back = array.bring_back(|_, _| {}).unwrap();
            assert_eq!(back.members.len(), 3);
            if idle {
                assert_eq!((back.rebuilt, back.accepted), (1, 0));
            } else {
                // Every disk may have been mid-write there: taken as it is.
                assert_eq!((back.rebuilt, back.accepted), (0, 1));
            }
            assert_eq!(array.health().spare_redundancy, Some(2));
            array.stop().unwrap();
            if idle {
                assert!(
                    rig.read(3) == model,
                    "the write made while missing survives"
                );
            }
            rig.assert_parity();
        }
    }

    #[test]
    fn the_block_size_is_the_arrays() {
        let rig = Rig::new();
        // A new array takes disks with blocks of either size, whichever it
        // was made from.
        let (a, _) = rig.start(&[]);
        assert_eq!(a.logical_block_size(), 4096);
        while a.step().unwrap().is_some() {}
        let sb = a.stop().unwrap();
        assert_eq!(sb.block_size, 4096);
        // One made before that was recorded is served as it was, and that
        // is recorded.
        rig.forget_block_size();
        let (a, _) = rig.start(&[]);
        assert_eq!(a.logical_block_size(), 512);
        assert_eq!(a.stop().unwrap().block_size, 512);
    }

    #[test]
    fn replace_refusals() {
        let rig = Rig::new();
        // Disks of 512-byte blocks, which was not recorded.
        rig.forget_block_size();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        let generation = array.superblock().generation;
        let spare = TempDisk::new(35 * MIB);
        let refused = |m, dev: BlockDevice, why: &str| {
            let e = array.replace(m, dev).unwrap_err().to_string();
            assert!(e.contains(why), "expected '{why}', got '{e}'");
        };
        refused(Member::Data(0), spare.open(true), "only a missing member");
        refused(Member::Data(7), spare.open(true), "not in the array");
        refused(Member::Data(1), rig.disks[2].open(true), "of this array");
        refused(
            Member::Data(1),
            TempDisk::new(20 * MIB).open(true),
            "too small",
        );
        refused(
            Member::Data(1),
            spare.open(true).with_file_block_size(4096),
            "logical blocks",
        );
        // Nothing changed.
        assert_eq!(array.superblock().generation, generation);
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Missing);
        array.stop().unwrap();
    }

    /// A data disk that dropped out comes back stale; accepting it as it is
    /// keeps its contents (losing what was written while it was missing)
    /// and recomputes every parity row from the data.
    #[test]
    fn trust_a_stale_data_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let kept = rig.read(3);
        // Disk 2 drops out; a write to it reaches parity only.
        let (array, _) = rig.start(&[3]);
        array.write(1, 0, &[0x55; 8192], false).unwrap();
        array.stop().unwrap();

        let all = || probe_all(&rig.paths(&[]));
        let refused = |r: Result<Superblock>, why: &str| {
            let e = r.unwrap_err().to_string();
            assert!(e.contains(why), "expected '{why}', got '{e}'");
        };
        refused(crate::array::trust(all(), None, &[]), "name the data disks");
        refused(
            crate::array::trust(all(), None, &[Member::Parity(0)]),
            "is parity",
        );
        refused(
            crate::array::trust(all(), None, &[Member::Data(0)]),
            "not out of date",
        );
        refused(
            crate::array::trust(probe_all(&rig.paths(&[3])), None, &[Member::Data(1)]),
            "put its disk back",
        );

        let sb = crate::array::trust(all(), None, &[Member::Data(1)]).unwrap();
        let state = |m| sb.members.iter().find(|e| e.member == m).unwrap().state;
        assert_eq!(state(Member::Data(1)), MemberState::Active);
        assert_eq!(state(Member::Parity(0)), MemberState::Rebuilding);
        assert_eq!(state(Member::Parity(1)), MemberState::Rebuilding);

        let (array, report) = rig.start(&[]);
        assert!(report.stale.is_empty());
        assert_eq!(report.health.spare_redundancy, Some(0), "parity rebuilding");
        run_to_completion(&array);
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();
        assert!(rig.read(3) == kept, "the disk is accepted as it was");
        rig.assert_parity();
    }

    /// Two data disks stale: accepting only one leaves parity uncomputable.
    #[test]
    fn trust_needs_every_data_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[2, 3]);
        array.stop().unwrap();
        let e = crate::array::trust(probe_all(&rig.paths(&[])), None, &[Member::Data(1)])
            .unwrap_err()
            .to_string();
        assert!(e.contains("disk 1 would still be missing"), "{e}");
        crate::array::trust(
            probe_all(&rig.paths(&[])),
            None,
            &[Member::Data(0), Member::Data(1)],
        )
        .unwrap();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// After an unclean stop a disk is added to the array, which is opened and
    /// stopped for that: what is to be resynced is not forgotten by it.
    #[test]
    fn a_disk_added_after_an_unclean_stop() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        array.mark(&(9 * MIB..9 * MIB + 1)).unwrap();
        drop(array);
        rig.corrupt_parity(0, 5 * MIB + 8192);
        rig.corrupt_parity(0, 9 * MIB);

        let (array, report) = rig.start(&[]);
        array.plan_resync(!report.was_clean, report.bitmap_lost);
        let new = TempDisk::new(25 * MIB);
        array.add_data_disk(new.open(true)).unwrap();
        array.stop().unwrap();
        rig.disks.push(new);

        let (array, report) = rig.start(&[]);
        assert!(!report.was_clean);
        array.plan_resync(!report.was_clean, report.bitmap_lost);
        while array.catch_up().unwrap().is_some() {}
        run_to_completion(&array);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// A data disk is added and folded into parity while it is written to,
    /// on both sides of the fold's checkpoint; parity is right at the end,
    /// and the disk is a full member at the next start.
    #[test]
    fn add_data_disk_and_fold_in() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let new = TempDisk::new(25 * MIB);
        let added = array.add_data_disk(new.open(true)).unwrap();
        let member = added.member;
        assert_eq!(member, Member::Data(3));
        assert_eq!(added.unused, 0);
        assert_eq!(member_state(&array, member), MemberState::FoldingIn);
        // Usable at once: written before the fold reaches it.
        let len = array.data_slots()[3].bytes as usize;
        let mut model = vec![0u8; len];
        array.write(3, 4 * MIB, &[0xA7; 8192], false).unwrap();
        model[(4 * MIB) as usize..][..8192].fill(0xA7);
        array.set_step_bytes(MIB);
        for _ in 0..6 {
            let s = array.step().unwrap().unwrap();
            assert_eq!(s.members, vec![member]);
        }
        // Behind the checkpoint, and across it.
        array.write(3, MIB, &[0x19; 4096], false).unwrap();
        model[MIB as usize..][..4096].fill(0x19);
        array
            .write(3, 6 * MIB - 4096, &[0x6E; 8192], false)
            .unwrap();
        model[(6 * MIB - 4096) as usize..][..8192].fill(0x6E);
        assert!(read_slot(&array, 3, len) == model, "mid-fold");
        run_to_completion(&array);
        assert_eq!(member_state(&array, member), MemberState::Active);
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();

        rig.disks.push(new);
        assert!(rig.read(5) == model, "the new disk's contents");
        rig.assert_parity();
        let (array, report) = rig.start(&[]);
        assert!(report.was_clean && report.stale.is_empty());
        assert_eq!(array.data_slots().len(), 4);
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        array.stop().unwrap();
    }

    /// A data disk larger than the smallest parity disk is added, used
    /// as far as parity goes, and folded in.
    #[test]
    fn add_a_larger_data_disk() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let parity = array
            .superblock()
            .members
            .iter()
            .filter(|e| matches!(e.member, Member::Parity(_)))
            .map(|e| e.data_region_bytes)
            .min()
            .unwrap();
        let new = TempDisk::new(60 * MIB);
        let added = array.add_data_disk(new.open(true)).unwrap();
        assert_eq!((added.member, added.data_bytes), (Member::Data(3), parity));
        assert!(added.unused >= 19 * MIB, "{}", added.unused);
        assert_eq!(array.data_slots()[3].bytes, parity);
        array.write(3, parity - 4096, &[0x5A; 4096], false).unwrap();
        run_to_completion(&array);
        array.stop().unwrap();
        // Its partition ends there; the rest of the disk is not used.
        let m = MemberDisk::open(&new.path, false).unwrap();
        assert_eq!(m.layout().data_bytes, parity);
        rig.disks.push(new);
        rig.assert_parity();
        let (array, report) = rig.start(&[]);
        assert!(report.was_clean);
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        array.stop().unwrap();
    }

    /// A parity disk is added to an array with one, computed from the data
    /// disks while they are written to; then it alone keeps the data when
    /// a data disk and the first parity disk are both lost.
    #[test]
    fn add_parity_disk() {
        let disks: Vec<TempDisk> = [40, 39, 30]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        create(&CreateSpec {
            parity: vec![disks[0].path.clone()],
            data: disks[1..].iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let paths = |d: &[TempDisk]| d.iter().map(|d| d.path.clone()).collect::<Vec<_>>();
        let (array, _) = Array::start(probe_all(&paths(&disks)), &StartOptions::default()).unwrap();
        array.write(0, 0, &[0x11; 8192], false).unwrap();
        run_to_completion(&array);
        assert_eq!(array.health().spare_redundancy, Some(1));
        let refused = |dev: BlockDevice, why: &str| {
            let e = array.add_parity_disk(dev).unwrap_err().to_string();
            assert!(e.contains(why), "expected '{why}', got '{e}'");
        };
        refused(TempDisk::new(30 * MIB).open(true), "too small to be parity");
        refused(disks[1].open(true), "of this array");
        // Larger than P: used as far as P goes.
        let q = TempDisk::new(70 * MIB);
        let added = array.add_parity_disk(q.open(true)).unwrap();
        let p_bytes = array
            .superblock()
            .members
            .iter()
            .find(|e| e.member == Member::Parity(0))
            .unwrap()
            .data_region_bytes;
        assert_eq!(
            (added.member, added.data_bytes),
            (Member::Parity(1), p_bytes)
        );
        assert!(added.unused > 0);
        assert_eq!(member_state(&array, added.member), MemberState::Rebuilding);
        // Covering nothing yet: no more failures survived than before.
        assert_eq!(array.health().spare_redundancy, Some(1));
        refused(TempDisk::new(40 * MIB).open(true), "every member is active");
        array.set_step_bytes(MIB);
        for _ in 0..5 {
            array.step().unwrap();
        }
        // Written behind its checkpoint and ahead of it.
        array.write(0, MIB, &[0x22; 4096], false).unwrap();
        array.write(1, 10 * MIB, &[0x33; 4096], false).unwrap();
        run_to_completion(&array);
        assert_eq!(member_state(&array, added.member), MemberState::Active);
        assert_eq!(array.health().spare_redundancy, Some(2));
        let check = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        let before0 = read_slot(&array, 0, array.data_slots()[0].bytes as usize);
        array.stop().unwrap();
        // P and disk 1 lost: Q alone rebuilds disk 1's contents.
        let mut kept = paths(&disks[2..]);
        kept.push(q.path.clone());
        let (array, report) = Array::start(probe_all(&kept), &StartOptions::default()).unwrap();
        assert_eq!(report.health.spare_redundancy, Some(0));
        let after0 = read_slot(&array, 0, before0.len());
        assert!(after0 == before0, "disk 1 from Q");
        array.stop().unwrap();
    }

    #[test]
    fn add_data_disk_refusals() {
        let rig = Rig::new();
        // Disks of 512-byte blocks, which was not recorded.
        rig.forget_block_size();
        let (array, _) = rig.start(&[]);
        let refused = |array: &Array, dev: BlockDevice, why: &str| {
            let e = array.add_data_disk(dev).unwrap_err().to_string();
            assert!(e.contains(why), "expected '{why}', got '{e}'");
        };
        // Parity is still being computed.
        refused(
            &array,
            TempDisk::new(20 * MIB).open(true),
            "every member is active",
        );
        run_to_completion(&array);
        let generation = array.superblock().generation;
        refused(&array, rig.disks[2].open(true), "of this array");
        refused(
            &array,
            TempDisk::new(20 * MIB)
                .open(true)
                .with_file_block_size(4096),
            "logical blocks",
        );
        assert_eq!(array.superblock().generation, generation);
        array.stop().unwrap();
        // A missing member is replaced first.
        let (array, _) = rig.start(&[3]);
        refused(
            &array,
            TempDisk::new(20 * MIB).open(true),
            "every member is active",
        );
        array.stop().unwrap();
    }

    /// Writes to every slot from several threads while a replaced data disk
    /// is rebuilt and the cleaner runs.
    #[test]
    fn concurrent_io_during_rebuild() {
        use std::sync::Arc;
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let models: Vec<Vec<u8>> = (0..3).map(|slot| rig.read(2 + slot)).collect();

        let (array, _) = rig.start(&[3]);
        let new = TempDisk::new(30 * MIB);
        array.replace(Member::Data(1), new.open(true)).unwrap();
        array.set_step_bytes(MIB);
        let array = Arc::new(array);
        let writers = spawn_writers(&array, models);
        while array.step().unwrap().is_some() {
            array.clean_idle().unwrap();
        }
        let models: Vec<Vec<u8>> = writers.into_iter().map(|w| w.join().unwrap()).collect();
        let array = Arc::into_inner(array).unwrap();
        assert_eq!(array.health().spare_redundancy, Some(2));
        array.stop().unwrap();
        rig.disks[3] = new;
        rig.assert_parity();
        for (slot, model) in models.iter().enumerate() {
            assert!(rig.read(2 + slot) == *model, "slot {slot} contents");
        }
    }

    fn slice(v: &[u8], at: u64, len: usize) -> &[u8] {
        &v[at as usize..at as usize + len]
    }

    /// Bad sectors on a data disk: the read returns the right data, the
    /// sectors are rewritten, and the disk stays in the array.
    #[test]
    fn read_error_on_data_disk_is_corrected() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let original = rig.read(2); // slot 0
        let at = 5 * MIB;
        // Parity is wrong next to the bad sectors: only the unreadable
        // blocks may be rebuilt from it, or good data would be overwritten.
        rig.corrupt_parity(0, at + 32768);
        rig.corrupt_parity(1, at + 32768);
        array.inject_bad_blocks(
            Member::Data(0),
            vec![at + 4096..at + 8192, at + 20480..at + 20992],
            false,
        );
        let mut got = vec![0u8; 65536];
        array.read(0, at, &mut got).unwrap();
        assert!(got == slice(&original, at, 65536));
        assert_eq!(member_state(&array, Member::Data(0)), MemberState::Active);
        assert_eq!(array.read_errors()[&Member::Data(0)], 1);
        // Rewritten, so readable again.
        array.read(0, at, &mut got).unwrap();
        assert_eq!(array.read_errors()[&Member::Data(0)], 1);
        array.stop().unwrap();
        assert!(rig.read(2) == original);
        rig.corrupt_parity(0, at + 32768);
        rig.corrupt_parity(1, at + 32768);
        rig.assert_parity();
    }

    /// A bad sector where a write was under way at a crash: parity may be
    /// wrong there, so what is made from it is told of. Elsewhere it is not.
    #[test]
    fn corrections_from_parity_in_doubt_are_told() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
        drop(array);
        let d0 = Member::Data(0);
        let bad = |at: u64| at..at + 4096;
        for resync_first in [false, true] {
            let (array, report) = rig.start(&[]);
            assert!(!report.was_clean);
            array.plan_resync(true, false);
            array.inject_bad_blocks(d0, vec![bad(5 * MIB + 8192), bad(8 * MIB)], false);
            let mut got = [0; 4096];
            if resync_first {
                // The resync reads it, and has nothing better either.
                while array.catch_up().unwrap().is_some() {}
            } else {
                array.read(0, 5 * MIB + 8192, &mut got).unwrap();
            }
            array.read(0, 8 * MIB, &mut got).unwrap();
            let told = array.take_doubtful();
            assert_eq!(
                told.into_iter().collect::<Vec<_>>(),
                [(d0, vec![bad(5 * MIB + 8192)])]
            );
            assert!(array.take_doubtful().is_empty());
            // Parity made anew, it is not in doubt any more.
            while array.catch_up().unwrap().is_some() {}
            array.inject_bad_blocks(d0, vec![bad(5 * MIB + 8192)], false);
            array.read(0, 5 * MIB + 8192, &mut got).unwrap();
            assert!(array.take_doubtful().is_empty());
            array.stop().unwrap();
            rig.assert_parity();
            let (array, _) = rig.start(&[]);
            array.mark(&(5 * MIB..5 * MIB + 1)).unwrap();
            drop(array);
        }
    }

    #[test]
    fn slow_requests_close_together_are_one_time() {
        let mut s = SlowIo::default();
        let t0 = std::time::Instant::now();
        let secs = std::time::Duration::from_secs;
        for at in [0, 3, 300, 599] {
            s.add(secs(12), t0 + secs(at));
        }
        assert_eq!((s.count, s.times, s.worst_ms), (4, 1, 12_000));
        s.add(secs(11), t0 + secs(601));
        assert_eq!((s.count, s.times), (5, 2));
    }

    /// A bad sector on parity Q, met by a read-modify-write.
    #[test]
    fn read_error_on_parity_during_write_is_corrected() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.inject_bad_blocks(
            Member::Parity(1),
            vec![7 * MIB + 512..7 * MIB + 1024],
            false,
        );
        array.write(0, 7 * MIB, &[0xAB; 4096], false).unwrap();
        assert_eq!(member_state(&array, Member::Parity(1)), MemberState::Active);
        assert_eq!(array.read_errors()[&Member::Parity(1)], 1);
        array.stop().unwrap();
        rig.assert_parity();
    }

    /// Bad sectors met by a parity check, and by a rebuild reading a source.
    #[test]
    fn read_errors_during_check_and_rebuild_are_corrected() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.inject_bad_blocks(Member::Data(1), vec![3 * MIB..3 * MIB + 4096], false);
        let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(report.mismatched, 0);
        assert_eq!(array.read_errors()[&Member::Data(1)], 1);

        array.inject_fault(Member::Parity(1));
        array.flush(0).unwrap();
        let new = TempDisk::new(40 * MIB);
        array.replace(Member::Parity(1), new.open(true)).unwrap();
        array.inject_bad_blocks(Member::Data(0), vec![9 * MIB..9 * MIB + 512], false);
        run_to_completion(&array);
        assert_eq!(array.read_errors()[&Member::Data(0)], 1);
        assert_eq!(member_state(&array, Member::Data(0)), MemberState::Active);
        array.stop().unwrap();
        rig.disks[1] = new;
        rig.assert_parity();
    }

    /// With no redundancy left, an unreadable sector fails only the
    /// request: failing its disk would lose the rest of it too.
    #[test]
    fn unrecoverable_read_error_fails_only_the_request() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let original = rig.read(3); // slot 1
        let (array, report) = rig.start(&[1, 2]); // Q and slot 0 gone
        assert_eq!(report.health.spare_redundancy, Some(0));
        array.inject_bad_blocks(Member::Data(1), vec![4 * MIB..4 * MIB + 512], false);
        let mut got = vec![0u8; 8192];
        let e = array.read(1, 4 * MIB, &mut got).unwrap_err();
        assert!(e.to_string().contains("cannot be reconstructed"), "{e}");
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Active);
        array.read(1, 5 * MIB, &mut got).unwrap();
        assert!(got == slice(&original, 5 * MIB, 8192));
        assert!(array.read_errors().is_empty());
        array.stop().unwrap();
    }

    /// A sector that stays unreadable after being rewritten fails its disk.
    #[test]
    fn uncorrectable_sector_fails_the_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let original = rig.read(4); // slot 2
        array.inject_bad_blocks(Member::Data(2), vec![MIB..MIB + 512], true);
        let mut got = vec![0u8; 4096];
        array.read(2, MIB, &mut got).unwrap();
        assert!(got == slice(&original, MIB, 4096));
        assert_eq!(member_state(&array, Member::Data(2)), MemberState::Missing);
        array.stop().unwrap();
    }

    /// A disk unreadable everywhere is failed after a bounded number of
    /// failed reads, not one per block.
    #[test]
    fn disk_unreadable_everywhere_is_failed() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let original = rig.read(2);
        array.inject_bad_blocks(Member::Data(0), vec![0..21 * MIB], false);
        let mut got = vec![0u8; 512 * 1024];
        array.read(0, MIB, &mut got).unwrap();
        assert!(got == slice(&original, MIB, got.len()));
        assert_eq!(member_state(&array, Member::Data(0)), MemberState::Missing);
        array.stop().unwrap();
    }

    /// A disk that keeps producing bad sectors is failed after
    /// MAX_READ_ERRORS corrections.
    #[test]
    fn read_error_budget() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let original = rig.read(2);
        let n = MAX_READ_ERRORS + 1;
        let at = |k: u64| k * 128 * 1024;
        array.inject_bad_blocks(
            Member::Data(0),
            (0..n).map(|k| at(k)..at(k) + 512).collect(),
            false,
        );
        let mut got = vec![0u8; 4096];
        for k in 0..n {
            array.read(0, at(k), &mut got).unwrap();
            assert!(got == slice(&original, at(k), 4096));
            let want = if k < MAX_READ_ERRORS {
                MemberState::Active
            } else {
                MemberState::Missing
            };
            assert_eq!(
                member_state(&array, Member::Data(0)),
                want,
                "after {}",
                k + 1
            );
        }
        array.stop().unwrap();
    }

    /// An operation that cannot go on (here a rebuild meeting a sector
    /// nothing can reconstruct) is set aside, and the others go on.
    #[test]
    fn stuck_operation_does_not_block_the_others() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        // Q and disk 1 (slot 1) gone; disk 1 replaced, and slot 2 folding
        // out at the same time.
        let (array, _) = rig.start(&[1, 3]);
        let new = TempDisk::new(35 * MIB);
        array.replace(Member::Data(1), new.open(true)).unwrap();
        {
            let mut state = array.state.write().unwrap();
            start_fold_out(&mut state.sb, 2).unwrap();
            state.commit().unwrap();
        }
        array.set_step_bytes(MIB);
        // Rebuilding slot 1 reads slot 0, unreadable at 1 MiB; with Q gone
        // and slot 1 not yet rebuilt there, nothing can reconstruct it.
        array.step().unwrap().unwrap();
        // Unreadable even once written (it cannot be given up on and
        // overwritten, as `rebuild_gives_up_unreadable_bytes` does).
        array.inject_bad_blocks(Member::Data(0), vec![MIB..MIB + 512], true);
        let mut aside = None;
        let mut folded = false;
        while let Some(s) = array.step().unwrap() {
            if let Some(why) = s.set_aside {
                assert_eq!(s.members, vec![Member::Data(1)]);
                aside = Some(why);
            } else if s.members == vec![Member::Data(2)] {
                folded = s.done;
            }
        }
        let why = aside.expect("set aside");
        assert!(why.contains("disk 2 rebuilding stopped at"), "{why}");
        assert!(why.contains("disk 1: bytes"), "{why}");
        assert!(folded, "the fold went on");
        assert!(
            array
                .superblock()
                .members
                .iter()
                .all(|e| e.member != Member::Data(2)),
            "folded out"
        );
        // Tried again once the states changed (the fold ended), and set
        // aside again: the sector is still unreadable.
        assert_eq!(array.set_aside().len(), 1);
        assert!(!array.has_operations());
        assert_eq!(
            member_state(&array, Member::Data(1)),
            MemberState::Rebuilding
        );
        array.stop().unwrap();
    }

    /// A rebuild that meets bytes nothing can rebuild records them lost on
    /// every disk concerned, and goes on.
    #[test]
    fn rebuild_gives_up_unreadable_bytes() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let before1 = read_slot_at(&array, 1, 2 * MIB, 4096);
        let before0 = read_slot_at(&array, 0, 3 * MIB, 4096);
        array.stop().unwrap();
        // Q and disk 2 (slot 1) gone, disk 2 replaced; disk 1 (slot 0) has
        // an unreadable sector at 1 MiB, which nothing can rebuild there.
        let (array, _) = rig.start(&[1, 3]);
        let new = TempDisk::new(35 * MIB);
        array.replace(Member::Data(1), new.open(true)).unwrap();
        array.set_step_bytes(MIB);
        array.inject_bad_blocks(Member::Data(0), vec![MIB..MIB + 512], false);
        while let Some(s) = array.step().unwrap() {
            assert!(s.set_aside.is_none(), "{:?}", s.set_aside);
        }
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Active);
        let lost = array.lost();
        assert_eq!(lost.get(&0).map(Vec::as_slice), Some(&[MIB..MIB + 512][..]));
        assert_eq!(lost.get(&1).map(Vec::as_slice), Some(&[MIB..MIB + 512][..]));
        // Lost bytes read as errors; the rest reads as it was.
        let mut buf = vec![0u8; 4096];
        let e = array.read(0, MIB, &mut buf).unwrap_err().to_string();
        assert!(e.contains("lost"), "{e}");
        assert!(array.read(1, MIB + 256, &mut buf[..512]).is_err());
        assert_eq!(read_slot_at(&array, 1, 2 * MIB, 4096), before1);
        assert_eq!(read_slot_at(&array, 0, 3 * MIB, 4096), before0);
        // Written, they are data again.
        array.write(0, MIB, &[9; 4096], false).unwrap();
        assert_eq!(read_slot_at(&array, 0, MIB, 4096), vec![9; 4096]);
        assert!(!array.lost().contains_key(&0));
        array.stop().unwrap();
        // Kept across a restart.
        let mut paths = rig.paths(&[1, 3]);
        paths.push(new.path.clone());
        let (array, _) = Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        assert_eq!(
            array.lost().get(&1).map(Vec::as_slice),
            Some(&[MIB..MIB + 512][..])
        );
        assert!(!array.lost().contains_key(&0));
        assert!(array.read(1, MIB, &mut buf[..512]).is_err());
        assert_eq!(read_slot_at(&array, 0, MIB, 4096), vec![9; 4096]);
        assert_eq!(read_slot_at(&array, 1, 2 * MIB, 4096), before1);
        array.stop().unwrap();
    }

    /// A data disk is taken out: parity no longer holds it, its files stay
    /// on it, and it is no member of anything.
    #[test]
    fn take_out_a_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let was = rig.read(3);
        assert!(array.take_out(Member::Parity(0)).is_err());
        array.take_out(Member::Data(1)).unwrap();
        // One at a time.
        assert!(array.take_out(Member::Data(2)).is_err());
        array.set_step_bytes(5 * MIB);
        array.step().unwrap().unwrap();
        // Writes to the others go on meanwhile, on both sides of it.
        array.write(0, 0, &[1; 8192], false).unwrap();
        array.write(0, 20 * MIB, &[2; 8192], false).unwrap();
        // It goes on after a restart.
        array.stop().unwrap();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        let members: Vec<Member> = array
            .superblock()
            .members
            .iter()
            .map(|e| e.member)
            .collect();
        assert!(!members.contains(&Member::Data(1)) && members.len() == 4);
        let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!((report.mismatched, report.skipped.len()), (0, 0));
        array.stop().unwrap();
        // The disk is an ordinary one, its data region as it was.
        assert!(matches!(
            crate::scan::probe(&rig.disks[3].path),
            Probe::NotMember
        ));
        let dev = rig.disks[3].open(false);
        let table = crate::gpt::read(&dev).unwrap().unwrap();
        assert_eq!(table.partitions.len(), 1);
        let mut now = vec![0u8; was.len()];
        dev.read_at(&mut now, table.partitions[0].offset(512))
            .unwrap();
        assert!(now == was);
        drop(dev);
        // With it there or not, the array starts whole.
        for skip in [&[][..], &[3]] {
            let (array, report) = rig.start(skip);
            assert!(report.stale.is_empty() && report.newly_missing.is_empty());
            assert_eq!(report.health.spare_redundancy, Some(2));
            array.stop().unwrap();
        }
        // Its slot is free for another.
        let (array, _) = rig.start(&[3]);
        let new = TempDisk::new(25 * MIB);
        assert_eq!(
            array.add_data_disk(new.open(true)).unwrap().member,
            Member::Data(1)
        );
        run_to_completion(&array);
        let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(report.mismatched, 0);
        // The last data disk stays.
        for slot in [1, 2] {
            array.take_out(Member::Data(slot)).unwrap();
            run_to_completion(&array);
        }
        let e = array.take_out(Member::Data(0)).unwrap_err().to_string();
        assert!(e.contains("only data disk"), "{e}");
        array.stop().unwrap();
    }

    /// A disk that is gone is taken out as well, and so is one that fails
    /// while it is folded out: the array is whole again without it.
    #[test]
    fn take_out_a_missing_disk() {
        for fails_part_way in [false, true] {
            let rig = Rig::new();
            let (array, _) = rig.start(&[]);
            run_to_completion(&array);
            array.set_step_bytes(5 * MIB);
            let array = if fails_part_way {
                array.take_out(Member::Data(1)).unwrap();
                array.step().unwrap().unwrap();
                array.stop().unwrap();
                rig.start(&[3]).0
            } else {
                array.stop().unwrap();
                let (array, _) = rig.start(&[3]);
                assert_eq!(member_state(&array, Member::Data(1)), MemberState::Missing);
                array.take_out(Member::Data(1)).unwrap();
                array
            };
            assert_eq!(
                member_state(&array, Member::Data(1)),
                MemberState::MissingFoldingOut
            );
            array.set_step_bytes(5 * MIB);
            array.step().unwrap().unwrap();
            array.write(0, 0, &[1; 8192], false).unwrap();
            array.write(0, 20 * MIB, &[2; 8192], false).unwrap();
            run_to_completion(&array);
            assert_eq!(array.superblock().members.len(), 4);
            let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
            assert_eq!((report.mismatched, report.skipped.len()), (0, 0));
            array.stop().unwrap();
            // Its old disk, put back, is not taken for a member.
            let (array, report) = rig.start(&[]);
            assert!(report.stale.is_empty() && report.newly_missing.is_empty());
            assert_eq!(array.superblock().members.len(), 4);
            assert_eq!(report.health.spare_redundancy, Some(2));
            array.stop().unwrap();
        }
    }

    /// The power goes while a missing disk is taken out: once the array is
    /// started again it goes on, and parity is right everywhere.
    #[test]
    fn crash_while_taking_out_a_missing_disk() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        array.take_out(Member::Data(1)).unwrap();
        array.set_step_bytes(4 * MIB);
        array.step().unwrap().unwrap();
        array.write(0, 6 * MIB, &[7; 65536], false).unwrap();
        array.write(2, MIB, &[8; 65536], false).unwrap();
        // Not stopped: as after a crash.
        drop(array);
        let (array, report) = rig.start(&[3]);
        assert!(!report.was_clean);
        run_to_completion(&array);
        array.stop().unwrap();
        let (array, _) = rig.start(&[3]);
        let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!((report.mismatched, report.skipped.len()), (0, 0));
        assert_eq!(array.parity_in_doubt(), 0);
        array.stop().unwrap();
    }

    /// A fold step that fails part-way must not be applied twice: folding a
    /// range again would undo it.
    #[test]
    fn failed_fold_step_is_not_applied_twice() {
        let rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        {
            let mut state = array.state.write().unwrap();
            start_fold_out(&mut state.sb, 1).unwrap();
            state.commit().unwrap();
        }
        // Slot 1 is 12 MiB: one step of three 4 MiB chunks. Q fails to read
        // in the last, after the first two were folded.
        array.set_step_bytes(12 * MIB);
        array.inject_bad_blocks(Member::Parity(1), vec![9 * MIB..9 * MIB + 512], false);
        let s = array.step().unwrap().unwrap();
        assert_eq!(s.reached, s.from, "no progress");
        assert_eq!(array.read_errors()[&Member::Parity(1)], 1);
        run_to_completion(&array);
        assert!(
            array
                .superblock()
                .members
                .iter()
                .all(|e| e.member != Member::Data(1))
        );
        let report = array.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(report.mismatched, 0);
        array.stop().unwrap();
    }

    /// The replacement fails part-way through its rebuild: it is marked
    /// missing again, and a second replacement completes.
    #[test]
    fn replacement_failing_during_rebuild() {
        let mut rig = Rig::new();
        let (array, _) = rig.start(&[]);
        run_to_completion(&array);
        array.stop().unwrap();
        let model = rig.read(3);

        let (array, _) = rig.start(&[3]);
        let first = TempDisk::new(30 * MIB);
        array.replace(Member::Data(1), first.open(true)).unwrap();
        array.set_step_bytes(MIB);
        for _ in 0..3 {
            array.step().unwrap();
        }
        array.inject_fault(Member::Data(1));
        let s = array.step().unwrap().unwrap();
        assert_eq!(s.from, s.reached, "no progress when the disk fails");
        assert_eq!(member_state(&array, Member::Data(1)), MemberState::Missing);
        assert!(read_slot(&array, 1, model.len()) == model, "emulated again");

        let second = TempDisk::new(30 * MIB);
        array.replace(Member::Data(1), second.open(true)).unwrap();
        run_to_completion(&array);
        array.stop().unwrap();
        rig.disks[3] = second;
        assert!(rig.read(3) == model);
        rig.assert_parity();
    }
}
