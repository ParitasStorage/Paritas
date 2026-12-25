//! Changing a member's disk while the array goes on, protected all the time
//! (design doc §7.5).
//!
//! The new disk becomes the *twin* of the member's: every write to the
//! member below the place the copy has reached goes to both, and the copy
//! moves that place on, a range at a time, with the range locked. The old
//! disk stays the member until the end, and nothing depends on the new one: a
//! crash, a stop or a new disk that fails leave the array as it was.
//!
//! The copy goes on after a restart. A record on the new disk
//! ([`paritas_core::format::filling`]) says how far it is, written now and
//! then and with every superblock generation, which it names: an array that
//! ran without the new disk meanwhile has another. After a crash, the
//! regions that were being written to are copied again, which the
//! dirty-region bitmap knows: a bit is cleared only once the new disk, too,
//! has what was written there.
//!
//! At the end the new disk is given the member's place in one commit. It has
//! everything before that: its own copy of the superblock is written first,
//! so that a crash between two disks' superblocks finds the new disk whole,
//! and the old one no longer named.
//!
//! The new disk may be larger. A larger parity disk is zero beyond the old
//! one's end, as no data disk reaches there. A larger data disk is zero there
//! too, which adds nothing to parity; its device and filesystem grow at the
//! next start.

use super::*;
use crate::device::BlockDevice;
use crate::member::{Layout, Role};

/// How much is copied under one lock: writes to the shares wait for no more
/// than that.
const RANGE: u64 = if cfg!(test) { 2 << 20 } else { 32 << 20 };

/// How often it is recorded how far the copy is: at most this much of it is
/// done again after a power cut.
const RECORD_EVERY: std::time::Duration =
    std::time::Duration::from_secs(if cfg!(test) { 0 } else { 30 });

/// Whether the copy that `f` tells of can go on: made of the disk that is
/// the member still, and up to date with the array as it was `found`.
pub(super) fn goes_on(f: &Filling, found: &Superblock, next: &Superblock) -> bool {
    f.array_uuid == found.array_uuid
        && f.generation == found.generation
        && next.members.iter().any(|e| {
            e.member == f.member
                && e.uuid == f.member_uuid
                && e.state == MemberState::Active
                && f.total >= e.data_region_bytes
        })
}

/// Has the disk at `path` filled on, to take the place of `member`; `dirty`
/// are the places that a crash left in doubt.
pub(super) fn go_on(
    member: &mut MemberDisk,
    path: &std::path::Path,
    f: &Filling,
    dirty: impl Iterator<Item = Range<u64>>,
) -> Result<()> {
    let disk = MemberDisk::open(path, true)?;
    if disk.read_filling()?.as_ref() != Some(f) || disk.layout().data_bytes != f.total {
        return Err(Error::State("changed since it was scanned".into()));
    }
    if disk.device().logical_block_size() > member.device().logical_block_size().max(4096) {
        return Err(Error::State("its block size is too large".into()));
    }
    // Beyond the member's end, and beyond the place reached, nothing was
    // written to either.
    let end = f.reached.min(member.layout().data_bytes);
    let stale = dirty
        .map(|r| r.start..r.end.min(end))
        .filter(|r| !r.is_empty())
        .collect();
    member.attach_twin(disk, *f, stale);
    Ok(())
}

/// How far the change of a disk is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Swap {
    /// The member.
    pub member: Member,
    /// The new disk.
    pub disk: PathBuf,
    /// Bytes copied.
    pub done: u64,
    /// Bytes to copy: the new disk's data region.
    pub total: u64,
    /// The old disk's data region.
    pub was: u64,
}

/// What a step came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SwapStep {
    /// Some was copied.
    Copied,
    /// The new disk is the member now; the old one is given.
    Done {
        /// What it was.
        swap: Swap,
        /// The old disk.
        old: PathBuf,
    },
    /// It ended without a change, for this reason.
    Ended {
        /// What it was.
        swap: Swap,
        /// Why.
        why: String,
    },
}

impl Array {
    /// The change of a disk under way.
    pub fn swapping(&self) -> Option<Swap> {
        Self::swap_of(&self.state())
    }

    fn swap_of(state: &State) -> Option<Swap> {
        state.disks.iter().find_map(|(m, d)| {
            let t = d.twin()?;
            Some(Swap {
                member: *m,
                disk: t.path().to_path_buf(),
                done: t.reached(),
                total: t.bytes(),
                was: d.layout().data_bytes,
            })
        })
    }

    /// Starts changing the disk of `member`, which is in use, for `dev`,
    /// destroying what is on that. [`swap_step`](Self::swap_step) does it.
    pub fn start_swap(&self, member: Member, dev: BlockDevice) -> Result<Swap> {
        let path = dev.path().to_path_buf();
        let (was, limit) = {
            let state = self.state();
            let name = crate::names::member_name(member);
            let Some(entry) = state.sb.members.iter().find(|e| e.member == member) else {
                return Err(Error::State(format!("{name} is not in the array")));
            };
            if entry.state != MemberState::Active || !state.in_use(member) {
                return Err(Error::State(format!(
                    "{name} is {}, so there is nothing to copy from it: a missing disk is \
                     replaced",
                    crate::names::state_name(entry.state)
                )));
            }
            if Self::swap_of(&state).is_some() {
                return Err(Error::State("a disk is being changed already".into()));
            }
            self.not_growing(member)?;
            Self::not_a_member(&state, &dev)?;
            (entry.data_region_bytes, data_limit(&state.sb))
        };
        if self.has_operations() || self.catching_up().is_some() {
            return Err(Error::State(
                "a rebuild or fold is running: wait until it is done".into(),
            ));
        }
        self.check_block_size(&dev)?;
        let role = Role::of(member);
        let layout = Layout::plan(dev.size(), dev.logical_block_size(), role)
            .ok_or_else(|| Error::Invalid(format!("{}: disk too small", path.display())))?;
        let bytes = match member {
            Member::Parity(_) => layout.data_bytes,
            // No data disk may be larger than a parity disk.
            Member::Data(_) => layout.data_bytes.min(limit),
        };
        if layout.data_bytes < was {
            return Err(Error::Invalid(format!(
                "{} is too small: it holds {}, and {} are needed",
                path.display(),
                crate::notify::human_bytes(layout.data_bytes),
                crate::notify::human_bytes(was)
            )));
        }
        // A size the dirty-region bitmap can cover.
        DirtyBitmap::new(uuid_v4(), self.region_size, bytes)
            .map_err(|e| Error::Invalid(e.to_string()))?;
        let new = MemberDisk::initialise_sized(dev, role, Some(bytes))?;
        let mut state = self.state.write().unwrap();
        let State { sb, disks, .. } = &mut *state;
        let entry = sb.members.iter().find(|e| e.member == member);
        let (Some(disk), Some(entry)) = (disks.get_mut(&member), entry) else {
            return Err(Error::State("the disk failed meanwhile".into()));
        };
        self.not_growing(member)?;
        let record = Filling {
            array_uuid: sb.array_uuid,
            member,
            member_uuid: entry.uuid,
            uuid: uuid_v4(),
            sequence: 0,
            generation: sb.generation,
            reached: 0,
            total: bytes,
        };
        disk.attach_twin(new, record, Vec::new());
        let twin = disk.twin().expect("just attached");
        twin.write_record(sb.generation);
        *self.swap_recorded.lock().unwrap() = std::time::Instant::now();
        Ok(Self::swap_of(&state).expect("just attached"))
    }

    /// Which filling the change under way is (see
    /// [`paritas_core::format::filling`]).
    pub fn swap_uuid(&self) -> Option<Uuid> {
        let state = self.state();
        state.disks.values().find_map(|d| Some(d.twin()?.uuid()))
    }

    /// Records how far the change of a disk is, for a restart to go on from.
    pub fn record_swap(&self) {
        let state = self.state();
        if let Some(t) = state.disks.values().find_map(MemberDisk::twin) {
            t.checkpoint(state.sb.generation);
        }
        *self.swap_recorded.lock().unwrap() = std::time::Instant::now();
    }

    /// Whether the new disk of a change failed: it may lack what was written
    /// since.
    pub(super) fn twin_broken(&self) -> bool {
        let state = self.state();
        let mut twins = state.disks.values().filter_map(MemberDisk::twin);
        twins.any(|t| t.failure().is_some())
    }

    /// Whether a disk being filled has everything the member has in `range`,
    /// as far as it is filled: a dirty bit there is of no more use to it.
    pub(super) fn twin_settled(&self, range: &Range<u64>) -> bool {
        let state = self.state();
        let mut twins = state.disks.values().filter_map(MemberDisk::twin);
        !twins.any(|t| t.failure().is_some() || t.is_stale(range))
    }

    /// Ends the change of a disk without one: the new disk is left blank.
    pub fn cancel_swap(&self) -> Option<Swap> {
        let mut state = self.state.write().unwrap();
        let swap = Self::swap_of(&state)?;
        let twin = state.disks.get_mut(&swap.member)?.take_twin()?;
        drop(state);
        let new = twin.into_disk();
        if let Err(e) = new.wipe() {
            eprintln!("paritasd: {}: {e}", new.path().display());
            // What it says of itself may be there still, and is not to be
            // believed: the next generation is not the one it names.
            let mut state = self.state.write().unwrap();
            if let Err(e) = state.commit_dropping_failed() {
                eprintln!("paritasd: {e}");
            }
        }
        Some(swap)
    }

    /// Copies the next range to the new disk, or, all being copied, makes it
    /// the member. `None` if no disk is being changed.
    pub fn swap_step(&self) -> Result<Option<SwapStep>> {
        let Some(swap) = self.swapping() else {
            return Ok(None);
        };
        if let Some(why) = self.twin_failed(swap.member) {
            self.cancel_swap();
            return Ok(Some(SwapStep::Ended { swap, why }));
        }
        if let Some(step) = self.freshen(&swap) {
            return Ok(Some(step));
        }
        if swap.done >= swap.total {
            return self.finish_swap(swap).map(Some);
        }
        let end = (swap.done + RANGE).min(swap.total);
        // Beyond the old disk's end there is nothing to copy.
        let end = if swap.done < swap.was {
            end.min(swap.was)
        } else {
            end
        };
        let range = swap.done..end;
        let _lock = self.locks.lock(range.clone());
        // A read error of the old disk is corrected from the others, or
        // fails it, as for any read; the new disk's errors are its own.
        let copied = self.tolerant_in(Some(&range), |state| {
            let Some(disk) = state.disks.get(&swap.member) else {
                return Ok(false);
            };
            let Some(twin) = disk.twin().filter(|t| t.reached() == range.start) else {
                return Ok(false);
            };
            if range.start >= swap.was {
                twin.zero(&range);
            } else {
                Self::copy(state, swap.member, &range)?;
            }
            if twin.failure().is_none() {
                twin.reach(range.end);
            }
            Ok(true)
        });
        drop(_lock);
        let step = self.copied(swap, copied.map(|_| ()));
        if step == SwapStep::Copied && self.swap_recorded.lock().unwrap().elapsed() >= RECORD_EVERY
        {
            self.record_swap();
        }
        Ok(Some(step))
    }

    /// What copying a range came to.
    fn copied(&self, swap: Swap, copied: Result<()>) -> SwapStep {
        match copied {
            Ok(()) => match self.swapping() {
                Some(_) => SwapStep::Copied,
                // Its old disk failed, and the twin went with it.
                None => SwapStep::Ended {
                    why: format!(
                        "{} itself failed before the copy was done",
                        crate::names::member_name(swap.member)
                    ),
                    swap,
                },
            },
            Err(e) => {
                self.cancel_swap();
                SwapStep::Ended {
                    swap,
                    why: e.to_string(),
                }
            }
        }
    }

    /// Copies again the next range that a crash left in doubt, if any is
    /// left.
    fn freshen(&self, swap: &Swap) -> Option<SwapStep> {
        let range = self.state().disks.get(&swap.member)?.twin()?.stale()?;
        let _lock = self.locks.lock(range.clone());
        let copied = self.tolerant_in(Some(&range), |state| {
            if let Some(twin) = state.disks.get(&swap.member).and_then(MemberDisk::twin) {
                Self::copy(state, swap.member, &range)?;
                if twin.failure().is_none() {
                    twin.freshened();
                }
            }
            Ok(())
        });
        Some(self.copied(swap.clone(), copied))
    }

    fn twin_failed(&self, member: Member) -> Option<String> {
        self.state().disks.get(&member)?.twin()?.failure()
    }

    /// Copies `range`, reading the next piece while the last is written.
    fn copy(state: &State, member: Member, range: &Range<u64>) -> Result<()> {
        let twin = state.disks[&member].twin().expect("checked");
        std::thread::scope(|s| {
            let (send, take) = std::sync::mpsc::sync_channel::<(u64, Vec<u8>)>(2);
            s.spawn(move || {
                for (at, piece) in take {
                    twin.write(&piece, at);
                }
            });
            let mut io = RequestIo::new(state);
            for piece in chunks(range.clone()) {
                let mut buf = vec![0; (piece.end - piece.start) as usize];
                io.read(member, piece.start, &mut buf)?;
                if send.send((piece.start, buf)).is_err() {
                    break;
                }
            }
            Ok(())
        })
    }

    /// Makes the new disk, which has everything, the member.
    fn finish_swap(&self, swap: Swap) -> Result<SwapStep> {
        // Most of what is not on the disk yet, before the array waits.
        if let Some(t) = self.state().disks.get(&swap.member).and_then(|d| d.twin()) {
            t.flush();
        }
        // Lock order: tracker, then state. With the state locked, nothing is
        // being written.
        let mut t = self.tracker();
        let mut state = self.state.write().unwrap();
        let gone = |why: String| {
            Ok(SwapStep::Ended {
                swap: swap.clone(),
                why,
            })
        };
        let Some(mut old) = state.disks.remove(&swap.member) else {
            return gone("the old disk failed".into());
        };
        let Some(twin) = old.take_twin() else {
            state.disks.insert(swap.member, old);
            return gone("it was cancelled".into());
        };
        twin.flush();
        let failure = twin.failure();
        let new = twin.into_disk();
        let ready = match failure {
            Some(why) => Err(why),
            None => self
                .prepare(&mut t, &mut state, &swap, &new)
                .map_err(|e| e.to_string()),
        };
        if let Err(why) = ready {
            // The old one is the member still: no other disk says otherwise,
            // and the new one is blanked, should it say so.
            state.disks.insert(swap.member, old);
            drop(state);
            if let Err(e) = new.wipe() {
                eprintln!("paritasd: {}: {e}", new.path().display());
            }
            return gone(why);
        }
        state.faults.clear(swap.member);
        state.disks.insert(swap.member, new);
        state.commit_dropping_failed()?;
        self.read_errors.lock().unwrap().remove(&swap.member);
        self.write_errors.lock().unwrap().remove(&swap.member);
        drop(state);
        self.tolerant(|state| self.persist(&mut t, state))?;
        drop(t);
        // The old disk is no member any more, which every disk says by now.
        // A data disk keeps its files, to be read elsewhere; parity means
        // nothing by itself.
        let was = old.path().to_path_buf();
        let freed = match swap.member {
            Member::Data(_) => old.release(),
            Member::Parity(_) => old.wipe(),
        };
        if let Err(e) = freed.and_then(|()| old.reread_partitions()) {
            eprintln!("paritasd: {}: {e}", was.display());
        }
        self.reread_partitions(swap.member);
        Ok(SwapStep::Done { swap, old: was })
    }

    /// Has the superblock name the new disk, and the new disk know all that
    /// the old one did, itself first. On an error, the superblock in memory
    /// is as it was, and no other disk has heard of it.
    fn prepare(
        &self,
        t: &mut Tracker,
        state: &mut State,
        swap: &Swap,
        new: &MemberDisk,
    ) -> Result<()> {
        let before = state.sb.clone();
        let bitmap = t.bitmap.clone();
        let entry = state
            .sb
            .members
            .iter_mut()
            .find(|e| e.member == swap.member)
            .expect("a member in use is in the table");
        entry.uuid = uuid_v4();
        entry.data_region_bytes = swap.total;
        let uuid = entry.uuid;
        state.sb.generation += 1;
        let written = (|| {
            if let Member::Parity(_) = swap.member {
                // The bitmap covers the largest parity disk; written to both
                // of its slots, and to the other parity disks at the end.
                t.bitmap
                    .grow(covered_bytes(&state.sb))
                    .map_err(|e| Error::Invalid(e.to_string()))?;
                for _ in 0..2 {
                    let (slot, bytes) = t.bitmap.encode_next();
                    new.write_bitmap(slot, &bytes)?;
                }
                let mut record = state.record.lock().unwrap();
                record.set_generation(state.sb.generation);
                for _ in 0..2 {
                    let (slot, bytes) = record.encode_next();
                    new.write_outdated(slot, &bytes)?;
                }
            }
            {
                let mut lost = state.lost.lock().unwrap();
                for _ in 0..2 {
                    let (slot, bytes) = lost.encode_next(state.sb.array_uuid);
                    new.write_lost(slot, &bytes)?;
                }
            }
            new.flush()?;
            write_superblocks(&[(new, uuid)], &state.sb)?;
            // Of no more use: with a superblock it is a member.
            new.erase_filling()
        })();
        if let Err(e) = written {
            state.sb = before;
            t.bitmap = bitmap;
            return Err(e);
        }
        #[cfg(test)]
        if tests::CUT.with(|c| c.get()) {
            // As if the power went: only the new disk has heard.
            panic!("cut");
        }
        Ok(())
    }

    /// Refuses a member whose own disk is being made larger. The caller holds
    /// the state.
    fn not_growing(&self, member: Member) -> Result<()> {
        if self.growing.lock().unwrap().contains_key(&member) {
            return Err(Error::State(format!(
                "{} is to use more of its own disk: end that first",
                crate::names::member_name(member)
            )));
        }
        Ok(())
    }

    /// Refuses a device that one of the array's disks is on.
    fn not_a_member(state: &State, dev: &BlockDevice) -> Result<()> {
        let canonical = dev.path().canonicalize().ok();
        for (m, d) in &state.disks {
            let same_number = d
                .device()
                .device_number()
                .is_some_and(|n| dev.device_number() == Some(n));
            let same_path = canonical.is_some() && d.path().canonicalize().ok() == canonical;
            if same_number || same_path {
                return Err(Error::State(format!(
                    "{} is {} of this array",
                    dev.path().display(),
                    crate::names::member_name(*m)
                )));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
// Lists of bad-block ranges often have one element.
#[allow(clippy::single_range_in_vec_init)]
mod tests {
    use super::super::tests::{MIB, Rig};
    use super::*;
    use crate::device::tests::TempDisk;
    use crate::scan::probe_all;

    thread_local! {
        pub static CUT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    /// Starts it, parity computed.
    fn begin(rig: &Rig) -> Array {
        let (a, _) = rig.start(&[]);
        while a.step().unwrap().is_some() {}
        a
    }

    fn open(d: &TempDisk) -> BlockDevice {
        BlockDevice::open(&d.path, true).unwrap()
    }

    fn finish(a: &Array) -> SwapStep {
        loop {
            match a.swap_step().unwrap().unwrap() {
                SwapStep::Copied => {}
                end => return end,
            }
        }
    }

    /// Writes here and there on every data disk.
    fn scribble(a: &Array, seed: u64) {
        let mut x = seed | 1;
        for _ in 0..200 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let slots = a.data_slots();
            let s = slots[(x % slots.len() as u64) as usize];
            let len = 4096 * (1 + x / 7 % 40);
            // Within the devices as they were at the start.
            let most = [20 * MIB, 11 * MIB, MIB][s.slot.min(2)];
            let at = (x / 11 % (most - len)) / 4096 * 4096;
            let data: Vec<u8> = (0..len).map(|i| (x >> (i % 56)) as u8).collect();
            a.write(s.slot, at, &data, false).unwrap();
        }
    }

    #[test]
    fn a_larger_parity_disk_with_the_array_in_use() {
        let mut rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        let a = begin(&rig);
        let s = a.start_swap(Member::Parity(0), open(&new)).unwrap();
        assert!(s.total > s.was && s.done == 0);
        assert!(a.start_swap(Member::Parity(1), open(&new)).is_err());
        // Written to all the while, and protected: nothing is missing.
        let done = std::thread::scope(|t| {
            let writes = t.spawn(|| (1..6).for_each(|n| scribble(&a, n * 7919)));
            let mut steps = 0;
            let end = loop {
                assert_eq!(a.health().spare_redundancy, Some(2));
                match a.swap_step().unwrap().unwrap() {
                    SwapStep::Copied => steps += 1,
                    end => break end,
                }
            };
            assert!(steps >= 3, "{steps}");
            writes.join().unwrap();
            end
        });
        assert!(matches!(done, SwapStep::Done { old, .. } if old == rig.disks[0].path));
        assert_eq!(a.swapping(), None);
        // The old disk is blank, the new one the member, and used at once.
        scribble(&a, 99);
        let sb = a.stop().unwrap();
        let p = sb.members.iter().find(|e| e.member == s.member).unwrap();
        assert_eq!(p.data_region_bytes, s.total);
        assert!(MemberDisk::open(&rig.disks[0].path, false).is_err());
        rig.disks[0] = new;
        rig.assert_parity();
        let (a, report) = rig.start(&[]);
        assert!(report.was_clean && report.newly_missing.is_empty());
        let check = a.check(CheckPolicy::Report, |_, _| {}).unwrap();
        assert_eq!((check.mismatched, check.checked), (0, s.total));
        // Both parity disks larger, a larger data disk can be added.
        let (second, data) = (TempDisk::new(60 * MIB), TempDisk::new(55 * MIB));
        a.start_swap(Member::Parity(1), open(&second)).unwrap();
        assert!(matches!(finish(&a), SwapStep::Done { .. }));
        a.stop().unwrap();
        rig.disks[1] = second;
        let a = begin(&rig);
        let added = a.add_data_disk(open(&data)).unwrap();
        assert!(added.unused == 0 && added.data_bytes > 30 * MIB);
        while a.step().unwrap().is_some() {}
        a.stop().unwrap();
        rig.disks.push(data);
        rig.assert_parity();
    }

    #[test]
    fn a_larger_data_disk() {
        let mut rig = Rig::new();
        let before = rig.read(4);
        // As large as parity lets it be.
        let new = TempDisk::new(80 * MIB);
        let a = begin(&rig);
        let s = a.start_swap(Member::Data(2), open(&new)).unwrap();
        assert!(s.total > s.was && s.total < 41 * MIB);
        assert!(matches!(finish(&a), SwapStep::Done { .. }));
        let mut got = vec![0; before.len()];
        a.read(2, 0, &mut got).unwrap();
        assert!(got == before);
        scribble(&a, 5);
        a.stop().unwrap();
        // The old one is an ordinary disk with its files.
        assert!(MemberDisk::open(&rig.disks[4].path, false).is_err());
        rig.disks[4] = new;
        rig.assert_parity();
        let (a, report) = rig.start(&[]);
        assert!(report.was_clean);
        let slot = a.data_slots().into_iter().find(|i| i.slot == 2).unwrap();
        assert_eq!(slot.bytes, s.total);
        // What is new reads as zeros, and is protected.
        let mut end = vec![1; 4096];
        a.read(2, s.total - 4096, &mut end).unwrap();
        assert!(end.iter().all(|b| *b == 0));
        a.write(2, s.total - 4096, &[7; 4096], true).unwrap();
        a.stop().unwrap();
        rig.assert_parity();
    }

    #[test]
    fn cut_short_nothing_changed() {
        let rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        // Cancelled, after some of it.
        let a = begin(&rig);
        a.start_swap(Member::Parity(0), open(&new)).unwrap();
        a.swap_step().unwrap();
        scribble(&a, 3);
        assert_eq!(a.cancel_swap().unwrap().member, Member::Parity(0));
        assert!(a.cancel_swap().is_none() && a.swap_step().unwrap().is_none());
        scribble(&a, 4);
        // A crash: the array starts as it was.
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        a.swap_step().unwrap();
        scribble(&a, 5);
        drop(a);
        let (a, report) = rig.start(&[]);
        assert!(!report.was_clean && report.newly_missing.is_empty());
        a.resync(|_, _| {}).unwrap();
        // The new disk fails: told, and the array as it was.
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        a.swap_step().unwrap();
        a.state().disks[&Member::Data(0)]
            .twin()
            .unwrap()
            .fail("no answer".into());
        scribble(&a, 6);
        let end = a.swap_step().unwrap().unwrap();
        assert!(matches!(end, SwapStep::Ended { why, .. } if why == "no answer"));
        assert_eq!(a.health().spare_redundancy, Some(2));
        a.stop().unwrap();
        rig.assert_parity();
    }

    /// Every path of the rig, and the new disk's.
    fn with(rig: &Rig, new: &TempDisk) -> Vec<PathBuf> {
        let mut paths = rig.paths(&[]);
        paths.push(new.path.clone());
        paths
    }

    fn start(paths: &[PathBuf]) -> (Array, StartReport) {
        Array::start(probe_all(paths), &StartOptions::default()).unwrap()
    }

    /// Both a stop and a crash: the copy goes on from where it was, and the
    /// new disk has everything at the end.
    #[test]
    fn it_goes_on_after_a_restart() {
        for (member, i) in [(Member::Parity(0), 0), (Member::Data(0), 2)] {
            for crash in [false, true] {
                let mut rig = Rig::new();
                let new = TempDisk::new(60 * MIB);
                let mut a = begin(&rig);
                let s = a.start_swap(member, open(&new)).unwrap();
                let mut seed = 1;
                let mut done = 0;
                // Cut short again and again.
                loop {
                    // After a crash, what was in doubt is copied first.
                    while a.swapping().unwrap().done < done + 6 * MIB {
                        a.swap_step().unwrap();
                        scribble(&a, seed * 7919);
                        a.clean_idle().unwrap();
                        seed += 1;
                    }
                    let now = a.swapping().unwrap();
                    assert!(now.done > done, "{now:?}");
                    done = now.done;
                    if crash {
                        // Written since the last record, and not flushed.
                        scribble(&a, seed * 104_729);
                        drop(a);
                    } else {
                        a.stop().unwrap();
                    }
                    assert!(matches!(crate::scan::probe(&new.path), Probe::Filling(_)));
                    let (next, report) = start(&with(&rig, &new));
                    a = next;
                    assert_eq!(report.was_clean, !crash);
                    let on = report.changing.unwrap();
                    assert_eq!((on.member, on.total, on.was), (member, s.total, s.was));
                    assert!(on.done == done, "{on:?} after {done}");
                    if crash {
                        a.plan_resync(true, false);
                        while a.catch_up().unwrap().is_some() {}
                    }
                    if done >= s.was.min(12 * MIB) {
                        break;
                    }
                }
                assert!(matches!(finish(&a), SwapStep::Done { .. }));
                scribble(&a, 5);
                a.stop().unwrap();
                rig.disks[i] = new;
                rig.assert_parity();
                let (a, report) = rig.start(&[]);
                assert!(report.was_clean && report.changing.is_none());
                assert_eq!(a.health().spare_redundancy, Some(2));
            }
        }
    }

    /// Whatever the array did without the new disk, the copy is not used.
    #[test]
    fn it_does_not_go_on_without_having_seen_everything() {
        let rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        let a = begin(&rig);
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        for _ in 0..3 {
            a.swap_step().unwrap();
        }
        a.stop().unwrap();
        // Served once without it.
        let (a, report) = rig.start(&[]);
        assert!(report.changing.is_none());
        a.write(0, 0, &[9; 4096], false).unwrap();
        a.stop().unwrap();
        let (a, report) = start(&with(&rig, &new));
        assert!(report.changing.is_none() && report.unusable.is_empty());
        // It can be begun again on the same disk.
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        a.swap_step().unwrap();
        // Started without the member's own disk: emulated from here on.
        a.stop().unwrap();
        let mut paths = rig.paths(&[2]);
        paths.push(new.path.clone());
        let (a, report) = start(&paths);
        assert!(report.changing.is_none());
        assert_eq!(report.newly_missing, vec![Member::Data(0)]);
        a.stop().unwrap();
        let (a, report) = start(&with(&rig, &new));
        assert!(report.changing.is_none());
        drop(a);
        // Given up, nothing on it says that it was begun.
        let rig = Rig::new();
        let a = begin(&rig);
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        a.swap_step().unwrap();
        a.cancel_swap().unwrap();
        assert!(matches!(crate::scan::probe(&new.path), Probe::NotMember));
    }

    /// What a new disk that failed did not get stays marked, until the
    /// change is given up: a crash before that does not go on with it.
    #[test]
    fn a_failed_new_disk_keeps_its_places_marked() {
        let rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        let a = begin(&rig);
        a.start_swap(Member::Data(0), open(&new)).unwrap();
        for _ in 0..4 {
            a.swap_step().unwrap();
        }
        while a.dirty_regions() > 0 {
            a.clean_idle().unwrap();
        }
        a.state().disks[&Member::Data(0)]
            .twin()
            .unwrap()
            .fail("no answer".into());
        a.write(0, MIB, &[5; 4096], true).unwrap();
        for _ in 0..4 {
            a.clean_idle().unwrap();
        }
        assert_eq!(a.dirty_regions(), 1);
        drop(a);
        let (a, report) = start(&with(&rig, &new));
        assert!(report.changing.is_some());
        assert!(matches!(finish(&a), SwapStep::Done { .. }));
        let mut got = [0; 4096];
        a.read(0, MIB, &mut got).unwrap();
        assert_eq!(got, [5; 4096]);
    }

    #[test]
    fn a_crash_at_the_change_finds_the_new_disk() {
        let mut rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        let a = begin(&rig);
        a.start_swap(Member::Parity(0), open(&new)).unwrap();
        while a.swapping().is_some_and(|s| s.done < s.total) {
            a.swap_step().unwrap();
        }
        scribble(&a, 11);
        CUT.with(|c| c.set(true));
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.swap_step()));
        CUT.with(|c| c.set(false));
        assert!(cut.is_err());
        drop(a);
        // Only the new disk says that it is parity P; the old one is there.
        let old = std::mem::replace(&mut rig.disks[0], new);
        let mut paths = rig.paths(&[]);
        paths.push(old.path.clone());
        let (a, report) = Array::start(probe_all(&paths), &StartOptions::default()).unwrap();
        assert!(report.newly_missing.is_empty() && !report.bitmap_lost);
        a.resync(|_, _| {}).unwrap();
        assert_eq!(a.health().spare_redundancy, Some(2));
        a.stop().unwrap();
        rig.assert_parity();
    }

    /// Without parity the old disk is the only one that has its files. It is
    /// the member until the new one has everything, whatever cuts it short.
    #[test]
    fn without_parity() {
        let old = [48, 40].map(|s| TempDisk::new(s * MIB));
        let new = TempDisk::new(80 * MIB);
        crate::array::create(&crate::array::CreateSpec {
            parity: Vec::new(),
            data: old.iter().map(|d| d.path.clone()).collect(),
            region_size: MIB,
        })
        .unwrap();
        let both = [old[0].path.clone(), old[1].path.clone()];
        let all = [both[0].clone(), both[1].clone(), new.path.clone()];
        let everything = |a: &Array| -> Vec<Vec<u8>> {
            let read = |i: SlotInfo| {
                let mut buf = vec![0; (20 * MIB) as usize];
                a.read(i.slot, 0, &mut buf).unwrap();
                buf
            };
            a.data_slots().into_iter().map(read).collect()
        };
        let d1 = Member::Data(0);

        let (a, _) = start(&both);
        scribble(&a, 1);
        let s = a.start_swap(d1, open(&new)).unwrap();
        assert!(s.total > 50 * MIB, "as large as the new disk is: {s:?}");
        a.swap_step().unwrap();
        scribble(&a, 2);
        // A stop: it goes on.
        a.stop().unwrap();
        let (a, report) = start(&all);
        assert!(report.changing.is_some_and(|c| c.done > 0));
        scribble(&a, 3);
        a.swap_step().unwrap();
        scribble(&a, 4);
        let was = everything(&a);
        // A crash: what was being written then is not known, so it does not.
        drop(a);
        let (a, report) = start(&all);
        assert!(!report.was_clean && report.changing.is_none());
        assert!(everything(&a) == was);

        // A place that cannot be read: nothing makes up for it, so it ends
        // there, and the old disk is in use as before.
        a.inject_bad_blocks(d1, vec![5 * MIB..5 * MIB + 4096], false);
        a.start_swap(d1, open(&new)).unwrap();
        let SwapStep::Ended { why, .. } = finish(&a) else {
            panic!("it cannot be done")
        };
        assert!(why.contains("unreadable"), "{why}");
        assert!(a.swapping().is_none() && a.health().spare_redundancy == Some(0));
        assert!(a.cut_off().is_empty());
        // Written again, the place is in order.
        a.write(0, 5 * MIB, &was[0][5 << 20..(5 << 20) + 4096], true)
            .unwrap();
        assert!(everything(&a) == was);

        // The power goes as the new disk takes its place: it has everything,
        // and the old one, still there, is not taken for it.
        a.start_swap(d1, open(&new)).unwrap();
        while a.swapping().is_some_and(|s| s.done < s.total) {
            a.swap_step().unwrap();
            scribble(&a, 5);
        }
        let was = everything(&a);
        CUT.with(|c| c.set(true));
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| a.swap_step()));
        CUT.with(|c| c.set(false));
        assert!(cut.is_err());
        drop(a);
        let (a, report) = start(&all);
        assert!(report.newly_missing.is_empty());
        assert!(everything(&a) == was);
        let slot = a.data_slots().into_iter().find(|i| i.slot == 0).unwrap();
        assert_eq!(slot.bytes, s.total);
        a.write(0, 50 * MIB, &[7; 4096], true).unwrap();
        a.stop().unwrap();
        let (a, _) = start(&all[1..]);
        assert!(everything(&a) == was);
        a.stop().unwrap();
    }

    #[test]
    fn the_old_disk_may_be_failing() {
        let rig = Rig::new();
        let new = TempDisk::new(60 * MIB);
        let a = begin(&rig);
        let d1 = Member::Data(1);
        // Places it cannot read are made from the others.
        a.inject_bad_blocks(d1, vec![5 * MIB..5 * MIB + 4096], false);
        let before = rig.read(3);
        a.start_swap(d1, open(&new)).unwrap();
        assert!(matches!(finish(&a), SwapStep::Done { .. }));
        let mut got = vec![0; before.len()];
        a.read(1, 0, &mut got).unwrap();
        assert!(got == before);
        // One that fails altogether ends it, and is emulated as ever.
        let another = TempDisk::new(60 * MIB);
        a.start_swap(Member::Data(0), open(&another)).unwrap();
        a.swap_step().unwrap();
        a.inject_fault(Member::Data(0));
        let end = loop {
            match a.swap_step().unwrap() {
                Some(SwapStep::Copied) => {}
                end => break end,
            }
        };
        assert!(matches!(end, Some(SwapStep::Ended { why, .. }) if why.contains("itself failed")));
        assert_eq!(a.health().spare_redundancy, Some(1));
        assert!(a.swapping().is_none());
    }
}
