//! Changing a member's disk while the array goes on, protected all the time
//! (design doc §7.5).
//!
//! The new disk becomes the *twin* of the member's: every write to the
//! member below the place the copy has reached goes to both, and the copy
//! moves that place on, a range at a time, with the range locked. The old
//! disk stays the member until the end. Nothing on any disk says that a twin
//! exists, so a crash, a stop or a new disk that fails leave the array as it
//! was, and the copy has to begin again.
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
        let (was, smallest_parity) = {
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
            Self::not_a_member(&state, &dev)?;
            let smallest_parity = state
                .sb
                .members
                .iter()
                .filter(|e| matches!(e.member, Member::Parity(_)))
                .map(|e| e.data_region_bytes)
                .min()
                .unwrap_or(0);
            (entry.data_region_bytes, smallest_parity)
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
            Member::Data(_) => layout.data_bytes.min(smallest_parity),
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
        let Some(disk) = state.disks.get_mut(&member) else {
            return Err(Error::State("the disk failed meanwhile".into()));
        };
        disk.attach_twin(new);
        Ok(Self::swap_of(&state).expect("just attached"))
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
        match copied {
            Ok(_) => Ok(Some(match self.swapping() {
                Some(_) => SwapStep::Copied,
                // Its old disk failed, and the twin went with it.
                None => SwapStep::Ended {
                    why: format!(
                        "{} itself failed before the copy was done",
                        crate::names::member_name(swap.member)
                    ),
                    swap,
                },
            })),
            Err(e) => {
                self.cancel_swap();
                Ok(Some(SwapStep::Ended {
                    swap,
                    why: e.to_string(),
                }))
            }
        }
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
            write_superblocks(&[(new, uuid)], &state.sb)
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
