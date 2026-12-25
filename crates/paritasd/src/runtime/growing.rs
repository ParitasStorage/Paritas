//! Growing a data disk into the rest of its disk (design doc §7.8).
//!
//! A data disk larger than the smallest parity disk is used as far as that.
//! Once parity is larger, the rest can be used too, in two parts:
//!
//! 1. **Zeros**, while the array is used: the rest of the disk is written
//!    full of them, a range at a time. No partition is there and nothing of
//!    the array reads or writes there, so nothing can go wrong with the
//!    array. A record on the disk ([`paritas_core::format::growing`]) says
//!    how far it is, so that it goes on after a restart.
//! 2. **The size**, at the next start, before anything uses the array: a
//!    served device keeps its size anyway. The disk was zeros for parity
//!    beyond its old end, as every shorter disk is, and that is what it
//!    holds there now, so parity is right for both sizes. Nothing of parity
//!    is written.
//!
//! The size is in two places, the disk's own partition table and the member
//! table, which every disk has. The partition table is written first, with a
//! name for the partition that says so, then the superblocks, then the name
//! as it always is. Cut short before a superblock was written, the array is
//! as it was, and the next start does it again; cut short after, the newest
//! superblock says the new size, and the partition has it. At no moment is
//! the partition smaller than any superblock says.

use super::*;
use paritas_core::format::growing::Growing;

/// How much is zeroed under one look at the array's state.
const RANGE: u64 = if cfg!(test) { 2 << 20 } else { 32 << 20 };

/// How often it is recorded how far it is: at most this much of it is done
/// again after a power cut.
const RECORD_EVERY: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 0 } else { 30 });

/// A data disk that is to grow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Growth {
    /// The disk.
    pub member: Member,
    /// Bytes of its data region now.
    pub was: u64,
    /// Up to where it is zeroed.
    pub reached: u64,
    /// Bytes of its data region then.
    pub total: u64,
}

impl Growth {
    fn of(member: Member, r: &Growing) -> Growth {
        Growth {
            member,
            was: r.was,
            reached: r.reached,
            total: r.total,
        }
    }

    /// Whether only a start is missing.
    pub fn is_ready(&self) -> bool {
        self.reached >= self.total
    }
}

/// What a step came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GrowStep {
    /// Some was zeroed.
    Zeroed,
    /// All was: it is larger at the next start.
    Ready(Growth),
    /// It ended without a change, for this reason.
    Ended {
        /// What it was.
        growth: Growth,
        /// Why.
        why: String,
    },
}

/// What a start does about the disks whose ends are ready.
#[derive(Debug, Default)]
pub(super) struct Plan {
    /// Those that are larger from now on, with their bytes before and now.
    pub(super) grown: Vec<(Member, u64, u64)>,
    /// Those that stay as they are, though they were ready, with why.
    pub(super) not_grown: Vec<(Member, String)>,
}

/// Has the table `next` give the disks their new size whose ends are ready,
/// as far as parity goes now. Nothing is written yet.
pub(super) fn plan(
    disks: &BTreeMap<Member, MemberDisk>,
    next: &mut Superblock,
    filling: &[(PathBuf, Filling)],
) -> Plan {
    let limit = data_limit(next);
    let mut out = Plan::default();
    for (&member, disk) in disks {
        let Some(record) = record_of(member, disk, next) else {
            continue;
        };
        // A disk that is being changed: the new one is measured by this one.
        if record.reached < record.total || filling.iter().any(|(_, f)| f.member == member) {
            continue;
        }
        let entry = next.members.iter_mut().find(|e| e.member == member);
        let entry = entry.expect("a record is taken only if it is there");
        let was = entry.data_region_bytes;
        let align = paritas_core::format::DATA_PARTITION_ALIGN;
        let now = record.total.min(limit).min(disk.most_bytes()) / align * align;
        match may_grow(disk, limit, was..now) {
            Ok(()) => {
                entry.data_region_bytes = now;
                out.grown.push((member, was, now));
            }
            Err(why) => out.not_grown.push((member, why)),
        }
    }
    out
}

/// Whether the data region can end where `new` does, rather than where that
/// begins; or why not.
fn may_grow(disk: &MemberDisk, limit: u64, new: Range<u64>) -> std::result::Result<(), String> {
    if limit <= new.start {
        return Err(format!(
            "a parity disk was added since, which holds no more than it does, {}",
            crate::notify::human_bytes(new.start)
        ));
    }
    if new.is_empty() {
        return Err("someone made a partition on the rest of its disk".into());
    }
    match looks_zeroed(disk, new) {
        Ok(true) => Ok(()),
        Ok(false) => Err("something else was written there since it was made ready".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// The record on `disk`, if it is about this disk as the member it is now.
fn record_of(member: Member, disk: &MemberDisk, sb: &Superblock) -> Option<Growing> {
    if !matches!(member, Member::Data(_)) {
        return None;
    }
    let entry = sb.members.iter().find(|e| e.member == member)?;
    disk.read_growing().ok().flatten().filter(|r| {
        r.array_uuid == sb.array_uuid
            && r.member_uuid == entry.uuid
            && entry.state == MemberState::Active
            // What is zeroed begins there.
            && r.was <= entry.data_region_bytes
            && r.total > entry.data_region_bytes
    })
}

/// Looks at `range` here and there: that it was zeroed is recorded, but a
/// copy of a disk made by partitions, for one, has the record and not the
/// zeros.
fn looks_zeroed(disk: &MemberDisk, range: Range<u64>) -> Result<bool> {
    const PIECE: u64 = 1 << 20;
    const PIECES: u64 = 16;
    let last = (range.end - range.start) / PIECE - 1;
    for i in 0..=PIECES {
        let at = range.start + last * i / PIECES * PIECE;
        if !disk.is_zero_behind(&(at..at + PIECE))? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Makes the partitions as large as planned: before any superblock says so.
/// A disk where that does not work keeps its size.
pub(super) fn enlarge(
    disks: &mut BTreeMap<Member, MemberDisk>,
    next: &mut Superblock,
    plan: &mut Plan,
) {
    let not_grown = &mut plan.not_grown;
    plan.grown.retain(|&(member, was, now)| {
        let disk = disks.get_mut(&member).expect("it was planned for its disk");
        let Err(e) = disk.resize(now, true) else {
            return true;
        };
        let entry = next.members.iter_mut().find(|m| m.member == member);
        entry.expect("it was planned").data_region_bytes = was;
        not_grown.push((
            member,
            format!("its partition could not be made larger: {e}"),
        ));
        false
    });
}

/// Once every disk has the superblock: a partition that was marked as made
/// larger is as large as that says, and no longer marked. That is also how
/// one cut short is put back. Returns what is still to be zeroed. What was
/// ready and could not be used, or not all of it, is forgotten: it would say
/// from now on that a start is all that is missing.
pub(super) fn settle(state: &mut State) -> BTreeMap<Member, Growing> {
    let mut left = BTreeMap::new();
    for (&member, disk) in &mut state.disks {
        let Some(entry) = state.sb.members.iter().find(|e| e.member == member) else {
            continue;
        };
        if disk.is_growing() {
            let settled = disk
                .resize(entry.data_region_bytes, false)
                .and_then(|()| disk.reread_partitions());
            if let Err(e) = settled {
                eprintln!("paritasd: {}: {e}", disk.path().display());
            }
        }
        if entry.state != MemberState::Active {
            // What it says may count again once the disk is back.
            continue;
        }
        match record_of(member, disk, &state.sb).filter(|r| r.reached < r.total) {
            Some(r) => {
                left.insert(member, r);
            }
            // Done, or not about this disk.
            None if matches!(disk.read_growing(), Ok(Some(_))) => {
                if let Err(e) = disk.erase_growing() {
                    eprintln!("paritasd: {}: {e}", disk.path().display());
                }
            }
            None => {}
        }
    }
    left
}

/// Records how far the disks are, as the array stops.
pub(super) fn record(state: &State, growing: &mut BTreeMap<Member, Growing>) {
    for (member, r) in growing {
        if let Some(disk) = state.disks.get(member) {
            if let Err(e) = disk.write_growing(r) {
                eprintln!("paritasd: {}: {e}", disk.path().display());
            }
        }
    }
}

impl Array {
    /// The data disks that could be larger than they are, with the bytes
    /// each could hold. Not for less than a hundredth more: disks sold as the
    /// same size differ a little.
    pub fn growable(&self) -> BTreeMap<Member, u64> {
        let state = self.state();
        let growing = self.growing.lock().unwrap();
        state
            .disks
            .keys()
            .filter(|m| !growing.contains_key(m))
            .filter_map(|m| Some((*m, Self::room(&state, *m).ok()?)))
            .filter(|(m, most)| {
                let now = state.disks[m].layout().data_bytes;
                most - now >= now / 100
            })
            .collect()
    }

    /// What data disk `member` could hold, if that is more than now.
    fn room(state: &State, member: Member) -> Result<u64> {
        let name = crate::names::member_name(member);
        let refused = |why: String| Err(Error::State(why));
        if !matches!(member, Member::Data(_)) {
            return refused(format!(
                "{name} is a parity disk, which is used as far as it can be"
            ));
        }
        let Some(entry) = state.sb.members.iter().find(|e| e.member == member) else {
            return refused(format!("the array has no {name}"));
        };
        let disk = match state.disks.get(&member) {
            Some(d) if entry.state == MemberState::Active => d,
            _ => {
                return refused(format!(
                    "{name} is {}: it can grow only while it is in use",
                    crate::names::state_name(entry.state)
                ));
            }
        };
        if disk.twin().is_some() {
            return refused(format!(
                "{name} is being changed for another disk, which is used in full"
            ));
        }
        let (now, most, limit) = (
            entry.data_region_bytes,
            disk.most_bytes(),
            data_limit(&state.sb),
        );
        let human = crate::notify::human_bytes;
        if most <= now && disk.has_partition_behind() {
            return refused(format!(
                "the rest of {name}'s disk has a partition that someone else made: it is left alone"
            ));
        }
        if most <= now {
            return refused(format!("{name} uses all of its disk: {}", human(now)));
        }
        if limit <= now {
            return refused(format!(
                "{name} is as large as the smallest parity disk, {}, and cannot be larger: with \
                 parity on larger disks, it could hold up to {}",
                human(now),
                human(most)
            ));
        }
        Ok(most.min(limit))
    }

    /// Starts zeroing the rest of data disk `member`'s disk, as far as the
    /// smallest parity disk goes. [`grow_step`](Self::grow_step) does it.
    pub fn start_grow(&self, member: Member) -> Result<Growth> {
        let _io = self.grow_io.lock().unwrap();
        let state = self.state();
        let total = Self::room(&state, member)?;
        let mut growing = self.growing.lock().unwrap();
        if let Some(r) = growing.get(&member) {
            let name = crate::names::member_name(member);
            return Err(Error::State(if r.reached < r.total {
                format!("{name} is being made ready to grow already")
            } else {
                format!("{name} is ready: it is larger once the array is stopped and started")
            }));
        }
        let entry = state.sb.members.iter().find(|e| e.member == member);
        let entry = entry.expect("there is room on it");
        let disk = &state.disks[&member];
        if !disk.partitions_unchanged()? {
            return Err(Error::State(format!(
                "the partitions on {} were changed while the array runs: stop and start it first",
                disk.path().display()
            )));
        }
        // Newer than one that may be there from before.
        let before = disk.read_growing().ok().flatten();
        let mut record = Growing {
            array_uuid: state.sb.array_uuid,
            member_uuid: entry.uuid,
            sequence: before.map_or(0, |r| r.sequence),
            was: entry.data_region_bytes,
            reached: entry.data_region_bytes,
            total,
        };
        disk.write_growing(&mut record)?;
        growing.insert(member, record);
        *self.grow_recorded.lock().unwrap() = std::time::Instant::now();
        Ok(Growth::of(member, &record))
    }

    /// The disks that are to grow.
    pub fn growths(&self) -> Vec<Growth> {
        let growing = self.growing.lock().unwrap();
        growing.iter().map(|(m, r)| Growth::of(*m, r)).collect()
    }

    /// Ends it: the disk stays as large as it is.
    pub fn cancel_grow(&self, member: Member) -> Option<Growth> {
        // Not while a step writes how far it is.
        let _io = self.grow_io.lock().unwrap();
        self.drop_growth(member)
    }

    /// Forgets it, here and on the disk. The caller holds `grow_io`.
    fn drop_growth(&self, member: Member) -> Option<Growth> {
        let state = self.state();
        let record = self.growing.lock().unwrap().remove(&member)?;
        if let Some(disk) = state.disks.get(&member) {
            if let Err(e) = disk.erase_growing() {
                // Left there, it says only what is true.
                eprintln!("paritasd: {}: {e}", disk.path().display());
            }
        }
        Some(Growth::of(member, &record))
    }

    /// Zeroes the next range of the first disk that is not ready. `None` if
    /// there is none.
    pub fn grow_step(&self) -> Result<Option<GrowStep>> {
        let _io = self.grow_io.lock().unwrap();
        let ended = |member: Member, why: String| {
            let growth = self.drop_growth(member);
            Ok(growth.map(|growth| GrowStep::Ended { growth, why }))
        };
        // A disk that failed, or is taken out, has nothing to grow.
        let gone = {
            let state = self.state();
            let growing = self.growing.lock().unwrap();
            growing.iter().find_map(|(m, r)| {
                let entry = state.sb.members.iter().find(|e| e.member == *m);
                let is = entry.filter(|e| e.uuid == r.member_uuid);
                match is.map(|e| e.state) {
                    Some(MemberState::Active) if state.disks.contains_key(m) => None,
                    Some(s) => Some((*m, format!("it is {} now", crate::names::state_name(s)))),
                    None => Some((*m, "it is on another disk now".into())),
                }
            })
        };
        if let Some((member, why)) = gone {
            return ended(member, why);
        }
        let next = {
            let growing = self.growing.lock().unwrap();
            let mut left = growing.iter().filter(|(_, r)| r.reached < r.total);
            left.next().map(|(m, r)| (*m, *r))
        };
        let Some((member, mut record)) = next else {
            return Ok(None);
        };
        let range = record.reached..(record.reached + RANGE).min(record.total);
        let zeroed = {
            let state = self.state();
            match state.disks.get(&member) {
                Some(disk) => state
                    .injected_any(std::iter::once(member))
                    .and_then(|()| disk.zero_behind(&range))
                    .and_then(|()| {
                        record.reached = range.end;
                        let mut recorded = self.grow_recorded.lock().unwrap();
                        if record.reached < record.total && recorded.elapsed() < RECORD_EVERY {
                            return Ok(());
                        }
                        *recorded = std::time::Instant::now();
                        disk.write_growing(&mut record)
                    }),
                // It failed just now, which the next step tells.
                None => return Ok(Some(GrowStep::Zeroed)),
            }
        };
        // An error ends this, and nothing else: no file is there. Whether the
        // disk is failing shows when what is on it is read or written.
        if let Err(e) = zeroed {
            return ended(member, e.to_string());
        }
        self.growing.lock().unwrap().insert(member, record);
        let growth = Growth::of(member, &record);
        Ok(Some(if growth.is_ready() {
            GrowStep::Ready(growth)
        } else {
            GrowStep::Zeroed
        }))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::tests::{MIB, Rig};
    use super::*;
    use crate::array::{CreateSpec, create};
    use crate::device::tests::TempDisk;
    use crate::member::{Copy, Layout};
    use crate::scan::probe_all;

    thread_local! {
        static CUT: std::cell::Cell<&'static str> = const { std::cell::Cell::new("") };
    }

    /// As if the power went, at the place asked for.
    pub fn cut(at: &str) {
        if CUT.with(|c| c.get()) == at {
            panic!("cut");
        }
    }

    const D0: Member = Member::Data(0);

    fn open(d: &TempDisk) -> BlockDevice {
        BlockDevice::open(&d.path, true).unwrap()
    }

    /// P and Q of 32 MiB, and data disks of 60, 30 and 25 MiB, the first of
    /// which is used only as far as parity goes. Behind that is what was on
    /// it before.
    fn small() -> Rig {
        let disks: Vec<TempDisk> = [32, 32, 60, 30, 25]
            .iter()
            .map(|&s| TempDisk::new(s * MIB))
            .collect();
        create(&CreateSpec {
            parity: vec![disks[0].path.clone(), disks[1].path.clone()],
            data: disks[2..].iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        for (k, d) in disks[2..].iter().enumerate() {
            let m = MemberDisk::open(&d.path, true).unwrap();
            let len = m.layout().data_bytes;
            let data: Vec<u8> = (0..len).map(|i| (i / 512 * 7 + k as u64) as u8).collect();
            m.write_data(&data, 0).unwrap();
            let rest = len..m.most_bytes();
            let junk = vec![0xA5; (rest.end - rest.start) as usize];
            open(d).write_at(&junk, 17 * MIB + rest.start).unwrap();
        }
        Rig { disks }
    }

    /// [`small`], with both parity disks changed for larger ones.
    fn larger_parity() -> Rig {
        let mut rig = small();
        let (a, _) = rig.start(&[]);
        while a.step().unwrap().is_some() {}
        for row in 0..2 {
            let new = TempDisk::new([50, 48][row] * MIB);
            a.start_swap(Member::Parity(row), open(&new)).unwrap();
            while !matches!(a.swap_step().unwrap(), Some(SwapStep::Done { .. })) {}
            rig.disks[row] = new;
        }
        a.stop().unwrap();
        rig
    }

    fn until_ready(a: &Array) -> Growth {
        loop {
            match a.grow_step().unwrap().unwrap() {
                GrowStep::Zeroed => {}
                GrowStep::Ready(g) => return g,
                GrowStep::Ended { why, .. } => panic!("{why}"),
            }
        }
    }

    fn size(a: &Array, slot: usize) -> u64 {
        let slots = a.data_slots();
        slots.iter().find(|s| s.slot == slot).unwrap().bytes
    }

    fn read(a: &Array, slot: usize, at: u64) -> Vec<u8> {
        let mut buf = vec![1; 4096];
        a.read(slot, at, &mut buf).unwrap();
        buf
    }

    /// Nothing on the disk speaks of it any more.
    fn assert_settled(rig: &Rig, bytes: u64) {
        let m = MemberDisk::open(&rig.disks[2].path, false).unwrap();
        assert_eq!(m.layout().data_bytes, bytes);
        assert!(!m.is_growing() && !m.gpt_needs_repair());
        assert_eq!(m.read_growing().unwrap(), None);
    }

    #[test]
    fn a_data_disk_grows_into_the_rest_of_its_disk() {
        // As large as parity: nothing to gain yet.
        let rig = small();
        let (a, _) = rig.start(&[]);
        assert!(a.growable().is_empty());
        let why = a.start_grow(D0).unwrap_err().to_string();
        assert!(why.contains("parity on larger disks"), "{why}");
        a.stop().unwrap();

        let rig = larger_parity();
        let (a, _) = rig.start(&[]);
        let was = size(&a, 0);
        // As far as the smaller parity disk.
        let total = 30 * MIB;
        assert_eq!(a.growable(), BTreeMap::from([(D0, total)]));
        for (m, says) in [
            (Member::Data(1), "uses all of its disk"),
            (Member::Parity(0), "is a parity disk"),
            (Member::Data(7), "has no disk 8"),
        ] {
            let why = a.start_grow(m).unwrap_err().to_string();
            assert!(why.contains(says), "{why}");
        }
        let g = a.start_grow(D0).unwrap();
        assert_eq!((g.was, g.reached, g.total), (was, was, total));
        assert!(a.start_grow(D0).is_err() && a.growable().is_empty());
        // Its own disk stays while that lasts; another's may be changed.
        let spare = TempDisk::new(60 * MIB);
        assert!(a.start_swap(D0, open(&spare)).is_err());
        a.start_swap(Member::Data(2), open(&spare)).unwrap();
        a.cancel_swap().unwrap();
        // The array is used all the while, and protected.
        std::thread::scope(|t| {
            let writes = t.spawn(|| {
                for n in 0..200u64 {
                    let at = n * 7919 * 4096 % (7 * MIB);
                    a.write((n % 3) as usize, at, &[n as u8; 4096], false)
                        .unwrap();
                }
            });
            assert_eq!(
                until_ready(&a),
                Growth {
                    reached: total,
                    ..g
                }
            );
            writes.join().unwrap();
        });
        assert_eq!(a.health().spare_redundancy, Some(2));
        // Nothing is larger yet.
        assert!(a.grow_step().unwrap().is_none() && a.growths()[0].is_ready());
        assert_eq!(size(&a, 0), was);
        let before = read(&a, 0, was - 4096);
        a.stop().unwrap();
        rig.assert_parity();

        let (a, report) = rig.start(&[]);
        assert!(report.was_clean && !report.bitmap_lost);
        assert_eq!(report.grown, vec![(D0, was, total)]);
        assert!(report.not_grown.is_empty());
        assert_eq!(size(&a, 0), total);
        assert!(a.growths().is_empty() && a.growable().is_empty());
        // What was there is there, what is new is zeros, and all of it is
        // protected, a part across the old end too.
        assert_eq!(read(&a, 0, was - 4096), before);
        for at in [was, was + 5 * MIB, total - 4096] {
            assert_eq!(read(&a, 0, at), [0; 4096]);
        }
        a.write(0, was - 4096, &[7; 8192], true).unwrap();
        a.write(0, total - 4096, &[8; 4096], true).unwrap();
        let check = a.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        // A crash while the new part is written to: parity is made to agree
        // there as anywhere else.
        a.write(0, total - 8192, &[9; 4096], false).unwrap();
        drop(a);
        rig.corrupt_parity(0, total - 8192);
        rig.corrupt_parity(1, total - 8192);
        let (a, report) = rig.start(&[]);
        assert!(!report.was_clean && report.grown.is_empty());
        let found = a.resync(|_, _| {}).unwrap();
        assert!(found.mismatched >= 4096);
        a.stop().unwrap();
        rig.assert_parity();
        assert_settled(&rig, total);
        let (a, report) = rig.start(&[2]);
        assert_eq!(report.newly_missing, vec![D0]);
        assert_eq!(read(&a, 0, was), [7; 4096]);
        assert_eq!(read(&a, 0, total - 4096), [8; 4096]);
        assert_eq!(read(&a, 0, was + MIB), [0; 4096]);
    }

    /// It goes on where it was after a stop, and after a crash from what was
    /// recorded last; and can be given up.
    #[test]
    fn it_goes_on_after_a_restart() {
        let rig = larger_parity();
        let (mut a, _) = rig.start(&[]);
        let g = a.start_grow(D0).unwrap();
        for crash in [false, true, true, false] {
            let before = a.growths()[0].reached;
            assert_eq!(a.grow_step().unwrap(), Some(GrowStep::Zeroed));
            a.write(0, 0, &[3; 4096], false).unwrap();
            if crash {
                drop(a);
            } else {
                a.stop().unwrap();
            }
            let (next, report) = rig.start(&[]);
            a = next;
            assert_eq!(report.was_clean, !crash);
            assert!(report.grown.is_empty());
            let now = a.growths()[0];
            assert_eq!(
                now,
                Growth {
                    reached: before + RANGE,
                    ..g
                }
            );
            assert_eq!(size(&a, 0), g.was);
        }
        // Given up: nothing is left of it, here or on the disk.
        assert_eq!(a.cancel_grow(D0).unwrap().member, D0);
        assert!(a.cancel_grow(D0).is_none() && a.grow_step().unwrap().is_none());
        a.stop().unwrap();
        assert_settled(&rig, g.was);
        // Begun again, it begins at the beginning.
        let (a, _) = rig.start(&[]);
        assert_eq!(a.start_grow(D0).unwrap(), g);
        // A disk that fails meanwhile ends it.
        a.grow_step().unwrap();
        a.fail_member(D0, &Error::State("gone".into())).unwrap();
        let end = a.grow_step().unwrap();
        assert!(
            matches!(&end, Some(GrowStep::Ended { why, .. }) if why.contains("missing")),
            "{end:?}"
        );
        assert!(a.growths().is_empty());
        // Found again, it is as large as it was.
        a.stop().unwrap();
        let (a, _) = rig.start(&[]);
        a.bring_back(|_, _| {}).unwrap();
        a.resync(|_, _| {}).unwrap();
        assert_eq!(size(&a, 0), g.was);
        // Of one that cannot be written to behind its data, only this ends.
        a.start_grow(D0).unwrap();
        a.inject_write_fault(D0);
        let end = a.grow_step().unwrap();
        assert!(matches!(end, Some(GrowStep::Ended { .. })), "{end:?}");
        assert_eq!(a.health().spare_redundancy, Some(2));
    }

    /// The disks' contents.
    type Images = Vec<Vec<u8>>;

    fn images(rig: &Rig) -> Images {
        let read = |d: &TempDisk| std::fs::read(&d.path).unwrap();
        rig.disks.iter().map(read).collect()
    }

    /// Starts the array and has the power go at `at`.
    fn cut_at(rig: &Rig, at: &'static str) -> Images {
        CUT.with(|c| c.set(at));
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rig.start(&[])));
        CUT.with(|c| c.set(""));
        assert!(cut.is_err(), "not cut at {at}");
        images(rig)
    }

    /// Cut short at every place while the disk is made larger, the array is
    /// either as it was or larger, parity is right, and the next start has
    /// it larger.
    #[test]
    fn a_crash_at_any_moment_leaves_the_array_right() {
        for crashed_before in [false, true] {
            let rig = larger_parity();
            let (a, _) = rig.start(&[]);
            let was = a.start_grow(D0).unwrap().was;
            let total = until_ready(&a).total;
            a.write(0, 0, &[3; 4096], false).unwrap();
            if crashed_before {
                // With writes under way when it went down.
                drop(a);
                rig.corrupt_parity(0, 4096 * 3);
                let m = MemberDisk::open(&rig.disks[0].path, true).unwrap();
                let (sb, _) = m.read_superblock().unwrap();
                assert!(m.read_bitmap(sb.array_uuid).unwrap().is_dirty(0));
            } else {
                a.stop().unwrap();
            }
            let base = images(&rig);
            let restore = |all: &Images| {
                for (d, bytes) in rig.disks.iter().zip(all) {
                    std::fs::write(&d.path, bytes).unwrap();
                }
            };
            let parted = cut_at(&rig, "partitions");
            restore(&base);
            let written = cut_at(&rig, "superblocks");

            // The large disk with the partition table written in part, in
            // the order it is written in.
            let sector = 512;
            let end = base[2].len();
            let mut cases: Vec<(String, Images)> = Vec::new();
            // A disk writes what it was given between two flushes in any
            // order: a header may be there before its entries.
            let primary = sector..2 * sector;
            for (name, backup, header) in [
                ("backup header alone", None, end - sector..end),
                (
                    "primary header alone",
                    Some(end - 33 * sector..end),
                    primary,
                ),
            ] {
                let mut torn = base.clone();
                for part in backup.into_iter().chain([header]) {
                    torn[2][part.clone()].copy_from_slice(&parted[2][part]);
                }
                cases.push((name.into(), torn));
            }
            let mut one = base.clone();
            for (name, part) in [
                ("backup entries", end - 33 * sector..end - sector),
                ("backup header", end - sector..end),
                ("primary entries, in part", 2 * sector..2 * sector + 100),
                ("primary entries", 2 * sector..34 * sector),
                ("primary header", sector..2 * sector),
            ] {
                one[2][part.clone()].copy_from_slice(&parted[2][part]);
                cases.push((name.into(), one.clone()));
            }
            assert!(one[2] == parted[2], "nothing else was written by then");
            // The superblocks: any one disk has the first copy, or any one
            // has not, or all have it, and then the second likewise.
            let a = MIB as usize;
            let b = 17 * a - 16384;
            let copy = |to: &mut Images, disk: usize, at: usize| {
                to[disk][at..at + 16384].copy_from_slice(&written[disk][at..at + 16384]);
            };
            let mut all_a = parted.clone();
            (0..5).for_each(|i| copy(&mut all_a, i, a));
            for i in 0..5 {
                for (name, from, at) in [("first", &parted, a), ("second", &all_a, b)] {
                    let mut only = from.clone();
                    copy(&mut only, i, at);
                    cases.push((format!("the {name} copy on disk {i} only"), only));
                    let mut but = from.clone();
                    (0..5)
                        .filter(|j| *j != i)
                        .for_each(|j| copy(&mut but, j, at));
                    cases.push((format!("the {name} copy not on disk {i}"), but));
                }
            }
            cases.push(("every first copy".into(), all_a));
            // Half of one of them.
            let mut torn = parted.clone();
            torn[2][a..a + 4096].copy_from_slice(&written[2][a..a + 4096]);
            torn[2][a + 100] ^= 1;
            cases.push(("a torn first copy on the disk itself".into(), torn));
            cases.push(("the superblocks".into(), written));

            for (i, (name, state)) in cases.into_iter().enumerate() {
                // Enough of them after a clean stop: it takes a while.
                if !crashed_before && i % 3 != 0 {
                    continue;
                }
                restore(&state);
                let (a, report) = rig.start(&[]);
                assert!(report.newly_missing.is_empty(), "{name}");
                assert!(report.unusable.is_empty(), "{name}");
                assert!(!report.bitmap_lost, "{name}");
                assert_eq!(report.health.spare_redundancy, Some(2), "{name}");
                a.resync(|_, _| {}).unwrap();
                assert_eq!(size(&a, 0), total, "{name}");
                assert_eq!(read(&a, 0, 0), [3; 4096], "{name}");
                for at in [was, total - 4096] {
                    assert_eq!(read(&a, 0, at), [0; 4096], "{name}");
                }
                a.write(0, total - 4096, &[8; 4096], false).unwrap();
                a.write(1, 0, &[9; 4096], false).unwrap();
                let check = a.check(CheckPolicy::Report, |_, _| {}).unwrap();
                assert_eq!(check.mismatched, 0, "{name}");
                a.stop().unwrap();
                // Without the engine's own maths too, now and then: it is slow.
                if i % 8 == 0 {
                    rig.assert_parity();
                }
                assert_settled(&rig, total);
            }
        }
    }

    /// A partition that was made larger is put back, or left as it is and
    /// not used, if the array went on without that.
    #[test]
    fn a_larger_partition_alone_changes_nothing() {
        let rig = larger_parity();
        let (a, _) = rig.start(&[]);
        let was = a.start_grow(D0).unwrap().was;
        until_ready(&a);
        a.stop().unwrap();
        cut_at(&rig, "partitions");
        // The record is lost, for one.
        let m = MemberDisk::open(&rig.disks[2].path, true).unwrap();
        assert!(m.is_growing());
        m.erase_growing().unwrap();
        drop(m);
        // Away at first: found again, it is brought up to date.
        let (a, _) = rig.start(&[2]);
        a.write(0, 0, &[6; 4096], false).unwrap();
        a.stop().unwrap();
        let (a, report) = rig.start(&[]);
        assert_eq!(report.returning.len(), 1);
        a.bring_back(|_, _| {}).unwrap();
        assert_eq!((size(&a, 0), read(&a, 0, 0)), (was, vec![6; 4096]));
        a.stop().unwrap();
        rig.assert_parity();
        assert_settled(&rig, was);
    }

    /// What is recorded as zeroed is looked at before it is used.
    #[test]
    fn no_zeros_no_room() {
        let rig = larger_parity();
        let (a, _) = rig.start(&[]);
        let was = a.start_grow(D0).unwrap().was;
        let total = until_ready(&a).total;
        a.stop().unwrap();
        // As a copy of the disk has it that was made by its partitions.
        let junk = vec![0xA5; (total - was) as usize];
        let dev = open(&rig.disks[2]);
        dev.write_at(&junk, 17 * MIB + was).unwrap();
        drop(dev);
        let (a, report) = rig.start(&[]);
        assert!(report.grown.is_empty() && a.growths().is_empty());
        let [(D0, why)] = &report.not_grown[..] else {
            panic!("{:?}", report.not_grown);
        };
        assert!(why.contains("something else was written"), "{why}");
        assert_eq!(size(&a, 0), was);
        // It can be begun again, and is right then.
        a.start_grow(D0).unwrap();
        until_ready(&a);
        a.stop().unwrap();
        let (a, _) = rig.start(&[]);
        assert_eq!(size(&a, 0), total);
        a.stop().unwrap();
        rig.assert_parity();
    }

    /// Parity may have become smaller since: a parity disk was added.
    #[test]
    fn no_larger_than_parity_is_by_then() {
        let mut rig = larger_parity();
        let (a, _) = rig.start(&[]);
        let was = a.start_grow(D0).unwrap().was;
        until_ready(&a);
        let third = TempDisk::new(40 * MIB);
        a.add_parity_disk(open(&third)).unwrap();
        while a.step().unwrap().is_some() {}
        a.stop().unwrap();
        rig.disks.push(third);
        let (a, report) = rig.start(&[]);
        assert_eq!(report.grown, vec![(D0, was, 22 * MIB)]);
        assert!(a.growths().is_empty());
        a.write(0, 22 * MIB - 4096, &[5; 4096], false).unwrap();
        let check = a.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!(check.mismatched, 0);
        a.stop().unwrap();
        assert_settled(&rig, 22 * MIB);
    }

    /// Not at all, if parity is as small as before, or if someone made a
    /// partition there while the array was stopped: which is left alone.
    #[test]
    fn why_it_did_not_grow_is_told() {
        let rig = larger_parity();
        let ready = |rig: &Rig| {
            let (a, _) = rig.start(&[]);
            let g = a.start_grow(D0).unwrap();
            until_ready(&a);
            (a, g)
        };
        let not_grown = |rig: &Rig, was: u64| {
            let (a, report) = rig.start(&[]);
            assert!(report.grown.is_empty() && a.growths().is_empty());
            assert_eq!(size(&a, 0), was);
            let [(m, why)] = &report.not_grown[..] else {
                panic!("{:?}", report.not_grown);
            };
            assert_eq!(*m, D0);
            // Told once.
            a.stop().unwrap();
            let (a, report) = rig.start(&[]);
            assert!(report.not_grown.is_empty());
            a.stop().unwrap();
            why.clone()
        };
        let (a, g) = ready(&rig);
        a.stop().unwrap();
        let disk = MemberDisk::open(&rig.disks[2].path, true).unwrap();
        let mut table = crate::gpt::read(disk.device()).unwrap().unwrap();
        let block = u64::from(table.block_size);
        let theirs = crate::gpt::Partition {
            number: 3,
            unique_guid: uuid_v4(),
            first_lba: (17 * MIB + g.was) / block,
            last_lba: (17 * MIB + g.was + 4 * MIB) / block - 1,
            name: "theirs".into(),
            ..table.partitions[1].clone()
        };
        table.partitions.push(theirs.clone());
        crate::gpt::write(disk.device(), table.disk_guid, &table.partitions).unwrap();
        let at = 17 * MIB + g.was;
        disk.device().write_at(&[0x77; 4096], at).unwrap();
        drop(disk);
        let why = not_grown(&rig, g.was);
        assert!(why.contains("someone made a partition"), "{why}");
        let disk = MemberDisk::open(&rig.disks[2].path, true).unwrap();
        let table = crate::gpt::read(disk.device()).unwrap().unwrap();
        assert!(table.partitions.contains(&theirs));
        let mut kept = [0; 4096];
        disk.device().read_at(&mut kept, at).unwrap();
        assert_eq!(kept, [0x77; 4096]);
        // Nor can it be asked for while that is there.
        drop(disk);
        let (a, _) = rig.start(&[]);
        let said = a.start_grow(D0).unwrap_err().to_string();
        assert!(said.contains("that someone else made"), "{said}");
        a.stop().unwrap();

        // As small as it was: a third parity disk no larger than the data
        // disks.
        let mut rig = larger_parity();
        let (a, g) = ready(&rig);
        let third = TempDisk::new(32 * MIB);
        a.add_parity_disk(open(&third)).unwrap();
        while a.step().unwrap().is_some() {}
        a.stop().unwrap();
        rig.disks.push(third);
        let why = not_grown(&rig, g.was);
        assert!(why.contains("a parity disk was added"), "{why}");
    }

    /// Without parity, as far as the disk goes, and nothing is asked of a
    /// crash.
    #[test]
    fn without_parity() {
        let disks = [TempDisk::new(60 * MIB), TempDisk::new(40 * MIB)];
        let paths: Vec<PathBuf> = disks.iter().map(|d| d.path.clone()).collect();
        create(&CreateSpec {
            parity: Vec::new(),
            data: paths.clone(),
            region_size: MIB,
        })
        .unwrap();
        // As a disk is that was copied to a larger one.
        let was = 10 * MIB;
        for path in &paths {
            let mut m = MemberDisk::open(path, true).unwrap();
            let (mut sb, _) = m.read_superblock().unwrap();
            sb.members[0].data_region_bytes = was;
            m.write_superblock(&sb, Copy::A).unwrap();
            m.write_superblock(&sb, Copy::B).unwrap();
            if path == &paths[0] {
                m.resize(was, false).unwrap();
            }
        }
        let whole = Layout::plan(60 * MIB, 512, Role::Data).unwrap().data_bytes;
        let start = || Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        let (a, _) = start();
        assert_eq!(a.start_grow(D0).unwrap().total, whole);
        until_ready(&a);
        a.write(0, 0, &[4; 4096], false).unwrap();
        drop(a);
        let (a, report) = start();
        assert_eq!(report.grown, vec![(D0, was, whole)]);
        a.write(0, whole - 4096, &[5; 4096], true).unwrap();
        a.clean_idle().unwrap();
        a.stop().unwrap();
        let (a, _) = start();
        assert_eq!(read(&a, 0, 0), [4; 4096]);
        assert_eq!(read(&a, 0, whole - 4096), [5; 4096]);
        assert_eq!(read(&a, 0, whole - 8192), [0; 4096]);
    }
}
