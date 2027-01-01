//! Which disks the server uses, and for what: the array's and the cache's
//! are in use, and every other one can be shown, erased or added. One place
//! answers it, for the one array that is served now and for several later
//! (ADR 0008).

use super::*;
use crate::control::DiskInfo;

/// What one array has for itself. What goes by a disk's number is not here:
/// that is the disk's alone on the whole machine.
pub(super) struct One {
    /// What it is called, if it is not the first one: its parity disks are
    /// named with it, as every array may have a parity P.
    pub(super) beside: Option<std::sync::RwLock<String>>,
    /// Its parity checks.
    pub(super) checks: Arc<crate::check::Checks>,
    pub(super) array: Arc<Array>,
    /// What serves its devices.
    pub(super) serving: adding::Serving,
    /// Held while a disk is added.
    pub(super) adding: Mutex<()>,
    /// It was stopped by itself: its threads end.
    pub(super) ended: AtomicBool,
    /// While the shares are busy, the parity check's next step waits until
    /// then (see [`check_step`]).
    pub(super) check_after: Mutex<Option<Instant>>,
    /// When the change of a member's disk began, or went on, if one is under
    /// way, and how much was copied by then.
    pub(super) change_began: Mutex<Option<(Instant, u64)>>,
    /// How fast each member's operation goes: which it is, and its pace.
    pub(super) paces: Mutex<
        BTreeMap<
            String,
            (
                paritas_core::format::superblock::MemberState,
                crate::pace::Pace,
            ),
        >,
    >,
}

impl One {
    pub(super) fn new(
        array: Arc<Array>,
        serving: adding::Serving,
        beside: Option<String>,
        checks: &Arc<crate::check::Checks>,
    ) -> One {
        let checks = match beside {
            None => Arc::clone(checks),
            Some(_) => Arc::new(checks.beside(&array.uuid())),
        };
        One {
            beside: beside.map(std::sync::RwLock::new),
            checks,
            array,
            serving,
            adding: Mutex::new(()),
            ended: AtomicBool::new(false),
            check_after: Mutex::new(None),
            change_began: Mutex::default(),
            paces: Mutex::default(),
        }
    }

    /// Counts a step of an operation into its members' pace.
    pub(super) fn measure(&self, step: &crate::runtime::StepReport) {
        let mut paces = self.paces.lock().unwrap();
        for m in &step.members {
            let name = member_name(*m);
            if step.done || step.set_aside.is_some() {
                paces.remove(&name);
                continue;
            }
            match paces.get_mut(&name) {
                Some((state, pace)) if *state == step.state => {
                    pace.moved(step.reached.saturating_sub(step.from));
                }
                _ => {
                    paces.insert(name, (step.state, crate::pace::Pace::new()));
                }
            }
        }
    }
}

impl One {
    /// What it is called now, if it is not the first one.
    pub(super) fn name(&self) -> Option<String> {
        Some(self.beside.as_ref()?.read().unwrap().clone())
    }

    /// What a member is called on this machine.
    pub(super) fn name_of(&self, member: Member) -> String {
        match (self.name(), member) {
            (Some(array), Member::Parity(_)) => format!("{} of {array}", member_name(member)),
            _ => member_name(member),
        }
    }
}

impl Shared<'_> {
    /// Every array that is served, the first one first.
    pub(super) fn arrays(&self) -> Vec<Arc<One>> {
        let mut all = vec![Arc::clone(&self.main)];
        all.extend(self.beside.read().unwrap().iter().cloned());
        all
    }

    /// The array that has the data disk `slot`: no two have the same number.
    /// The first one if none has it.
    pub(super) fn whose(&self, slot: usize) -> Arc<One> {
        let has = |one: &Arc<One>| {
            let sb = one.array.superblock();
            sb.members.iter().any(|e| e.member == Member::Data(slot))
        };
        let beside = self.beside.read().unwrap();
        let one = beside.iter().find(|one| has(one));
        Arc::clone(one.unwrap_or(&self.main))
    }

    /// The array that `share` belongs to, if that is served now.
    /// None for one in a pool.
    pub(super) fn array_of(&self, share: &ShareConfig) -> Option<Arc<One>> {
        if share.pool.is_some() {
            return None;
        }
        match &share.array {
            None => Some(Arc::clone(&self.main)),
            Some(uuid) => self
                .arrays()
                .into_iter()
                .find(|one| one.array.uuid() == *uuid),
        }
    }

    /// Whether new files of `share` may go to the data disk `slot`: one of its
    /// array's, and of those it is set to use.
    pub(super) fn may_use(&self, share: &ShareConfig, slot: usize) -> bool {
        let chosen = |d: &Vec<usize>| d.contains(&(slot + 1));
        share.disks.as_ref().is_none_or(chosen)
            && self
                .array_of(share)
                .is_some_and(|one| crate::arrays::slots(&one.array.superblock()).contains(&slot))
    }

    /// The array called `name`, or with that UUID.
    pub(super) fn called(&self, name: &str) -> std::result::Result<Arc<One>, String> {
        let file = crate::arrays::file_beside(&self.shares_file);
        let known = crate::arrays::ArraysFile::load(&file)?;
        let is = |one: &Arc<One>| {
            let sb = one.array.superblock();
            let called = known.name(sb.array_uuid).unwrap_or("Main");
            sb.array_uuid.to_string() == name || called.eq_ignore_ascii_case(name)
        };
        let found = self.arrays().into_iter().find(is);
        found.ok_or_else(|| format!("no array called {name} is in use"))
    }

    /// The array that `member` belongs to. A parity disk's name does not say:
    /// that of the first one is meant.
    pub(super) fn of(&self, member: Member) -> Arc<One> {
        match member {
            Member::Data(slot) => self.whose(slot),
            Member::Parity(_) => Arc::clone(&self.main),
        }
    }

    /// The array called `name`; the first one, if none is named.
    pub(super) fn array_called(&self, name: Option<&str>) -> std::result::Result<Arc<One>, String> {
        name.map_or_else(|| Ok(Arc::clone(&self.main)), |n| self.called(n))
    }

    /// The member called `name`, and its array: `disk 7`, `parity P of Fast`.
    pub(super) fn member(&self, name: &str) -> std::result::Result<(Arc<One>, Member), String> {
        let (member, array) = crate::names::parse_with_array(name)?;
        let one = match array {
            None => self.of(member),
            Some(array) => self.called(array)?,
        };
        Ok((one, member))
    }

    /// The data disks of all of them.
    pub(super) fn data_slots(&self) -> Vec<SlotInfo> {
        let all = self.arrays();
        all.iter().flat_map(|one| one.array.data_slots()).collect()
    }

    /// The data disks that went missing with nothing to stand in for them, and
    /// whether each is back (see [`Array::cut_off`]).
    pub(super) fn cut_off(&self) -> Vec<(usize, bool)> {
        let all = self.arrays();
        all.iter().flat_map(|one| one.array.cut_off()).collect()
    }

    /// Whether a rebuild, a fold or the like is running in any of them.
    pub(super) fn has_operations(&self) -> bool {
        self.arrays().iter().any(|one| one.array.has_operations())
    }

    /// The disks of what is served, with what they are.
    pub(super) fn members(&self) -> Vec<(Member, PathBuf)> {
        let all = self.arrays();
        all.iter().flat_map(|one| one.array.devices()).collect()
    }

    /// The same, by their names.
    pub(super) fn named(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        for one in self.arrays() {
            let disks = one.array.devices().into_iter();
            out.extend(disks.map(|(m, p)| (one.name_of(m), p)));
        }
        out
    }

    /// Notes which devices there are, for a server after a crash.
    pub(super) fn note_served(&self) {
        let devices = self.devices();
        let all = self.arrays();
        let slots: Vec<Vec<SlotInfo>> = all
            .iter()
            .map(|one| {
                let mut slots = one.array.data_slots();
                slots.retain(|i| devices.iter().any(|(s, _)| *s == i.slot));
                slots
            })
            .collect();
        let all: Vec<takeover::Slots<'_>> = all
            .iter()
            .zip(&slots)
            .map(|(one, slots)| (&*one.array, &slots[..]))
            .collect();
        takeover::note(&all);
    }

    /// The disks of what is served.
    pub(super) fn array_disks(&self) -> Vec<PathBuf> {
        self.members().into_iter().map(|(_, p)| p).collect()
    }

    /// Those, and the cache's and the pools' as they are mounted.
    pub(super) fn disks_in_use(&self) -> Vec<PathBuf> {
        let mut disks = self.array_disks();
        disks.extend(self.cache_disks());
        disks.extend(self.pool_disks().into_iter().map(|(_, d)| d));
        disks
    }

    /// Those, and a cache that is set up and could not be mounted: before a
    /// disk is written to.
    pub(super) fn disks_to_spare(&self) -> Vec<PathBuf> {
        let mut disks = self.disks_in_use();
        disks.extend(configured_cache_disks(&self.shares_file));
        disks
    }

    /// The disks of the cache and of the pools, also of those that could not be
    /// mounted.
    pub(super) fn disks_beside(&self) -> Vec<PathBuf> {
        let mut disks = self.cache_disks();
        disks.extend(self.pool_disks().into_iter().map(|(_, d)| d));
        disks.extend(configured_cache_disks(&self.shares_file));
        disks
    }

    /// The disks that are connected other than `in_use`, with what is on them.
    pub(super) fn others(&self, in_use: &[PathBuf]) -> std::result::Result<Vec<DiskInfo>, String> {
        let sb = self.main.array.superblock();
        crate::scan::inventory(Some(&sb), in_use).map_err(|e| e.to_string())
    }
}

/// Starts the other arrays that this server knows (see [`crate::arrays`]),
/// to be served beside `main`, each with what it is called. One that is not
/// known is left alone: its disks may have come from another server. One that
/// cannot be started, or lacks a disk that it had at its last stop, does not
/// hold up the others; that is told.
pub(super) fn start_others(
    main: &Array,
    devices: &[PathBuf],
    options: &ServeOptions,
) -> Vec<(Array, String)> {
    let file = crate::arrays::file_beside(&options.shares_file);
    let known = match crate::arrays::ArraysFile::load(&file) {
        Ok(known) if !known.arrays.is_empty() => known,
        Ok(_) => return Vec::new(),
        Err(e) => {
            eprintln!("paritasd: which other arrays there are is not known: {e}");
            return Vec::new();
        }
    };
    let ours = main.superblock();
    let devices = match devices {
        [] => crate::scan::candidates().unwrap_or_default(),
        some => some.to_vec(),
    };
    let in_use: Vec<PathBuf> = main.devices().into_iter().map(|(_, p)| p).collect();
    let devices: Vec<PathBuf> = devices
        .into_iter()
        .filter(|d| !in_use.contains(d))
        .collect();
    let mut taken = crate::arrays::slots(&ours);
    let mut started = Vec::new();
    let there = crate::arrays::found(&crate::scan::probe_all(&devices));
    let away = known.away(&there, ours.array_uuid);
    // After a crash it goes on as it was: with one more, or one less, the
    // devices that wait could not be taken over, those of the first array
    // neither, and whoever has files open there would get errors.
    let before = takeover::served_before();
    let stays = |uuid: &str| before.as_ref().is_some_and(|b| !b.contains(uuid));
    let away = away.into_iter().filter(|name| {
        let known = known.arrays.iter().find(|k| k.name == *name);
        !known.is_some_and(|k| stays(&k.uuid))
    });
    for found in there {
        let uuid = found.superblock.array_uuid;
        let Some(name) = known.name(uuid).filter(|_| uuid != ours.array_uuid) else {
            continue;
        };
        if stays(&uuid.to_string()) {
            eprintln!("paritasd: {name} stays stopped, as it was before the server ended");
            continue;
        }
        let slots = crate::arrays::slots(&found.superblock);
        let result = if slots.is_disjoint(&taken) {
            start_one(name, uuid, &found.disks)
        } else {
            Err("it has a disk of the same number as another array".into())
        };
        match result {
            Ok(array) => {
                eprintln!("paritasd: {name} started, beside the first array");
                taken.extend(slots);
                started.push((array, name.to_owned()));
            }
            Err(why) => {
                eprintln!("paritasd: {name} was not started: {why}");
                options.notifier.notify(
                    crate::notify::Level::Alert,
                    format!("{name} was not started"),
                    format!("This array is not in use: {why}. The others are."),
                );
            }
        }
    }
    // An enclosure that is off takes all of an array with it.
    for name in away {
        eprintln!("paritasd: {name} was not started: none of its disks is there");
        options.notifier.notify(
            crate::notify::Level::Alert,
            format!("{name} was not started"),
            format!(
                "None of the disks of this array is connected. The others are in use. Connect them, \
                 then stop and start the array; or forget {name} if it is gone for good (paritas \
                 array forget \"{name}\")."
            ),
        );
    }
    started
}

/// Starts the array called `name` from its `disks`, all of which have to be
/// there. What a crash left in doubt is made anew while it is served.
pub(super) fn start_one(
    name: &str,
    uuid: paritas_core::format::Uuid,
    disks: &[PathBuf],
) -> std::result::Result<Array, String> {
    let probes = crate::scan::probe_all(disks);
    let (inspection, _) = crate::array::inspect(probes, Some(uuid));
    let gone = inspection.map_err(|e| e.to_string())?.newly_missing();
    if !gone.is_empty() {
        let gone: Vec<String> = gone.into_iter().map(member_name).collect();
        return Err(format!("{} not found", crate::names::list(&gone)));
    }
    let options = crate::runtime::StartOptions {
        array: Some(uuid),
        ..Default::default()
    };
    let (array, report) =
        Array::start(crate::scan::probe_all(disks), &options).map_err(|e| e.to_string())?;
    array.plan_resync(!report.was_clean, report.bitmap_lost);
    if !report.was_clean {
        let what = match report.bitmap_lost {
            true => "all parity".to_owned(),
            false => format!("{} region(s)", report.dirty_regions),
        };
        eprintln!("paritasd: {name} was not stopped cleanly: resyncing {what} in the background");
    }
    Ok(array)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::TempDisk;

    /// Parity where a crash cut a write is made anew in every array, not in
    /// the first only.
    #[test]
    fn what_a_crash_left_is_caught_up_on() {
        const MIB: u64 = 1 << 20;
        let d = [40, 40, 39].map(|s| TempDisk::new(s * MIB));
        let spec = crate::array::CreateSpec {
            parity: vec![d[0].path.clone()],
            data: vec![d[1].path.clone(), d[2].path.clone()],
            region_size: MIB,
        };
        let uuid = crate::array::create(&spec).unwrap().array_uuid;
        let disks: Vec<PathBuf> = d.iter().map(|d| d.path.clone()).collect();
        let start = || start_one("Fast", uuid, &disks).unwrap();
        let array = start();
        assert!(array.catching_up().is_none());
        while array.step().unwrap().is_some() {} // Build parity.
        drop(array); // A crash.
        let array = start();
        assert!(array.catching_up().is_some());
        // Stopped before it is done, it is still to do.
        array.stop().unwrap();
        drop(start());
        let array = start();
        while array.catch_up().unwrap().is_some() {}
        assert!(array.catching_up().is_none());
        array.stop().unwrap();
        assert!(start().catching_up().is_none());
    }
}
