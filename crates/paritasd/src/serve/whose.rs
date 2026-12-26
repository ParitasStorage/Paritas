//! Which disks the server uses, and for what: the array's and the cache's
//! are in use, and every other one can be shown, erased or added. One place
//! answers it, for the one array that is served now and for several later
//! (ADR 0008).

use super::*;
use crate::control::DiskInfo;

/// What one array has for itself. What goes by a disk's number is not here:
/// that is the disk's alone on the whole machine.
pub(super) struct One<'a> {
    pub(super) array: &'a Array,
    /// What serves its devices.
    pub(super) serving: &'a adding::Serving,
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

impl<'a> One<'a> {
    pub(super) fn new(array: &'a Array, serving: &'a adding::Serving) -> One<'a> {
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
    /// The disks of what is served.
    pub(super) fn array_disks(&self) -> Vec<PathBuf> {
        self.main
            .array
            .devices()
            .into_iter()
            .map(|(_, p)| p)
            .collect()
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
