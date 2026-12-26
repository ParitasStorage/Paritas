//! Which disks the server uses, and for what: the array's and the cache's
//! are in use, and every other one can be shown, erased or added. One place
//! answers it, for the one array that is served now and for several later
//! (ADR 0008).

use super::*;
use crate::control::DiskInfo;

/// What one array has for itself. What goes by a disk's number is not here:
/// that is the disk's alone on the whole machine.
pub(super) struct One {
    pub(super) array: Arc<Array>,
    /// What serves its devices.
    pub(super) serving: adding::Serving,
    /// Held while a disk is added.
    pub(super) adding: Mutex<()>,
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
    pub(super) fn new(array: Arc<Array>, serving: adding::Serving) -> One {
        One {
            array,
            serving,
            adding: Mutex::new(()),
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

    /// The array that `member` belongs to. A parity disk's name does not say:
    /// that of the first one is meant.
    pub(super) fn of(&self, member: Member) -> Arc<One> {
        match member {
            Member::Data(slot) => self.whose(slot),
            Member::Parity(_) => Arc::clone(&self.main),
        }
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

    /// The disks of what is served.
    pub(super) fn array_disks(&self) -> Vec<PathBuf> {
        self.members().into_iter().map(|(_, p)| p).collect()
    }

    /// Those, and the cache's as it is mounted.
    pub(super) fn disks_in_use(&self) -> Vec<PathBuf> {
        let mut disks = self.array_disks();
        disks.extend(self.cache_disks());
        disks
    }

    /// Those, and a cache that is set up and could not be mounted: before a
    /// disk is written to.
    pub(super) fn disks_to_spare(&self) -> Vec<PathBuf> {
        let mut disks = self.disks_in_use();
        disks.extend(configured_cache_disks(&self.shares_file));
        disks
    }

    /// The disks that are connected other than `in_use`, with what is on them.
    pub(super) fn others(&self, in_use: &[PathBuf]) -> std::result::Result<Vec<DiskInfo>, String> {
        let sb = self.main.array.superblock();
        crate::scan::inventory(Some(&sb), in_use).map_err(|e| e.to_string())
    }
}
