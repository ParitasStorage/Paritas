//! Emptying a data disk: moving its files to the array's other data disks,
//! to retire it or use it for something else.
//!
//! First a plan is made ([`Planner`]): where each share's files go, whether
//! they fit, and what stands in the way. Once it is accepted, the disk gets
//! no new files, and its files are moved one at a time as the cache's mover
//! moves them (see [`crate::cache::move_one`]), each copy being read back
//! from its disk and compared before the file it was made from is removed.
//! Parity covers both disks throughout. Files in use are tried again later.
//!
//! In the same way the files of one share are brought into the array that it
//! belongs to, from the disks of another ([`EmptyStatus::for_share`]).
//!
//! What is under way is kept ([`Emptying`]), so that it goes on after a
//! restart. An emptied disk gets no new files until that is ended.

use crate::cache::{Candidate, MAX_LISTED, choose_disk};
use crate::shares::{Allocation, ShareConfig};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

/// Space left free on each disk files are moved to, in hundredths of its
/// size: a filesystem filled to the brim is slow, and the plan is made
/// before the files are moved.
const KEEP_FREE: u64 = 1;

/// How far the emptying of a disk is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Phase {
    /// Its files are being counted.
    Planning,
    /// The plan waits to be accepted.
    Planned,
    /// Files are being moved.
    Moving,
    /// Nothing more can be moved: some files are left.
    Left,
    /// No file is left on it.
    Empty,
}

/// Where a share's files go.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedShare {
    /// The share.
    pub share: String,
    /// Its files on the disk.
    pub files: u64,
    /// Their size, in bytes.
    pub bytes: u64,
    /// The bytes going to each disk, by name (`disk 1`).
    pub to: BTreeMap<String, u64>,
}

/// What moving the files would do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    /// Files to move.
    pub files: u64,
    /// Their size, in bytes.
    pub bytes: u64,
    /// Each share with files on the disk.
    pub shares: Vec<PlannedShare>,
    /// What has to be put right before it can start.
    pub problems: Vec<String>,
    /// What is on the disk outside the shares, and stays there.
    pub stays: Vec<String>,
}

/// The slot in the place of a disk's where a share is moved: no disk has it, so
/// that a version that knows only of disks waits, and moves nothing.
const NO_SLOT: usize = 100_000;

/// The number in the place of a disk's for a pool, where a share is moved into
/// one.
pub const POOL_SLOT: usize = 200_000;

/// The emptying of a disk, or the move of a share into its array.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmptyStatus {
    /// The array it is of, by UUID.
    pub array: String,
    /// The disk's slot (0 for disk 1).
    pub slot: usize,
    /// Its name, `disk 1`; `share films` where a share is moved.
    pub disk: String,
    /// The share whose files are brought into its array, if it is that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share: Option<String>,
    /// The slots files may go to; every other data disk if empty.
    #[serde(default)]
    pub to: Vec<usize>,
    /// How a disk is chosen for each file; as its share does if `None`.
    #[serde(default)]
    pub order: Option<Allocation>,
    /// How far it is.
    pub phase: Phase,
    /// The plan, once made.
    #[serde(default)]
    pub plan: Plan,
    /// Files moved.
    #[serde(default)]
    pub files: u64,
    /// Bytes moved.
    #[serde(default)]
    pub bytes: u64,
    /// Files left where they are in the last pass, and why (the first
    /// [`MAX_LISTED`]).
    #[serde(default)]
    pub left: Vec<String>,
    /// How many were left, in all.
    #[serde(default)]
    pub left_count: u64,
    /// The file being moved.
    #[serde(default, skip_deserializing)]
    pub current: Option<String>,
    /// What it waits for, if it does.
    #[serde(default, skip_deserializing)]
    pub waiting: Option<String>,
    /// When it was accepted (Unix time).
    #[serde(default)]
    pub started: Option<u64>,
    /// When it ended.
    #[serde(default)]
    pub finished: Option<u64>,
}

impl EmptyStatus {
    /// A new one, to be planned.
    pub fn new(
        array: String,
        slot: usize,
        to: Vec<usize>,
        order: Option<Allocation>,
    ) -> EmptyStatus {
        EmptyStatus {
            array,
            slot,
            disk: format!("disk {}", slot + 1),
            share: None,
            to,
            order,
            phase: Phase::Planning,
            plan: Plan::default(),
            files: 0,
            bytes: 0,
            left: Vec::new(),
            left_count: 0,
            current: None,
            waiting: None,
            started: None,
            finished: None,
        }
    }

    /// The files of `share`, wherever they are, brought into the array or the
    /// pool with the UUID `array`, which it belongs to; to be planned.
    pub fn for_share(array: String, share: &str) -> EmptyStatus {
        EmptyStatus {
            disk: format!("share {share}"),
            share: Some(share.to_owned()),
            ..EmptyStatus::new(array, NO_SLOT, Vec::new(), None)
        }
    }

    /// Whether it was accepted: it is kept over a restart.
    pub fn accepted(&self) -> bool {
        matches!(self.phase, Phase::Moving | Phase::Left | Phase::Empty)
    }

    /// Whether the disk gets no new files. A share's go to its array anyway.
    pub fn closed(&self) -> bool {
        self.share.is_none() && self.accepted()
    }

    /// Notes a file left where it is.
    pub fn leave(&mut self, what: String) {
        self.left_count += 1;
        if self.left.len() < MAX_LISTED {
            self.left.push(what);
        }
    }

    /// The disks files may go to, by slot, among those `mounted`.
    pub fn targets(&self, mounted: &[usize]) -> Vec<usize> {
        mounted
            .iter()
            .copied()
            .filter(|s| *s != self.slot && (self.to.is_empty() || self.to.contains(s)))
            .collect()
    }
}

/// What is under way, kept over restarts: at most one disk at a time.
#[derive(Debug, Default)]
pub struct Emptying {
    file: Option<PathBuf>,
    state: Mutex<Option<EmptyStatus>>,
    cancel: AtomicBool,
}

impl Emptying {
    /// What is kept in `file`. A plan never accepted is not taken up again.
    pub fn new(file: Option<PathBuf>) -> Emptying {
        let state = file
            .as_deref()
            .and_then(crate::record::load::<Option<EmptyStatus>>)
            .flatten()
            .filter(EmptyStatus::accepted);
        Emptying {
            file,
            state: Mutex::new(state),
            cancel: AtomicBool::new(false),
        }
    }

    /// How it stands, for the array `uuid`.
    pub fn status(&self, uuid: &str) -> Option<EmptyStatus> {
        self.state
            .lock()
            .unwrap()
            .clone()
            .filter(|s| s.array == uuid)
    }

    /// The slot of the disk getting no new files, if there is one.
    pub fn closed(&self, uuid: &str) -> Option<usize> {
        self.status(uuid)
            .filter(EmptyStatus::closed)
            .map(|s| s.slot)
    }

    /// Replaces it, and keeps it.
    pub fn set(&self, new: Option<EmptyStatus>) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        self.cancel.store(new.is_none(), Ordering::SeqCst);
        *state = new;
        self.save(&state)
    }

    /// Changes it, if there is one; `keep` writes it down too.
    pub fn update(&self, keep: bool, f: impl FnOnce(&mut EmptyStatus)) {
        let mut state = self.state.lock().unwrap();
        if let Some(s) = state.as_mut() {
            f(s);
            if keep {
                if let Err(e) = self.save(&state) {
                    eprintln!("paritasd: {e}");
                }
            }
        }
    }

    /// Whether it was ended since it was last set.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn save(&self, state: &Option<EmptyStatus>) -> Result<(), String> {
        let Some(file) = &self.file else {
            return Ok(());
        };
        let text = serde_json::to_vec_pretty(state).expect("serialises");
        crate::record::save(file, &text).map_err(|e| format!("{}: {e}", file.display()))
    }
}

/// Bytes to keep free on a disk of `bytes` for files of `share`.
pub fn keep_free(share: &ShareConfig, bytes: u64) -> u64 {
    share.min_free.max(bytes / 100 * KEEP_FREE)
}

/// A disk files may go to, with what is left of it as the plan fills it.
#[derive(Clone, Debug)]
struct Room {
    slot: usize,
    bytes: u64,
    free: u64,
}

/// Plans where files go, one at a time, as they would be moved.
#[derive(Debug)]
pub struct Planner {
    rooms: Vec<Room>,
    order: Option<Allocation>,
    /// Folders the plan makes: the slot, and the path from the share down.
    made: HashSet<(usize, PathBuf)>,
    plan: Plan,
    /// Bytes no disk has room for, by share, with what kept them out.
    out: BTreeMap<String, u64>,
}

impl Planner {
    /// A plan for the disks `rooms` (slot, size, free bytes).
    pub fn new(rooms: &[(usize, u64, u64)], order: Option<Allocation>) -> Planner {
        Planner {
            rooms: rooms
                .iter()
                .map(|&(slot, bytes, free)| Room { slot, bytes, free })
                .collect(),
            order,
            made: HashSet::new(),
            plan: Plan::default(),
            out: BTreeMap::new(),
        }
    }

    /// The disks `share` may use, among the plan's.
    fn allowed(&self, share: &ShareConfig) -> Vec<usize> {
        self.rooms
            .iter()
            .map(|r| r.slot)
            .filter(|s| share.disks.as_ref().is_none_or(|d| d.contains(&(s + 1))))
            .collect()
    }

    /// Starts on `share`: the files given next are its own. `false` if it
    /// may use none of the disks.
    pub fn share(&mut self, share: &ShareConfig) -> bool {
        self.plan.shares.push(PlannedShare {
            share: share.name.clone(),
            ..PlannedShare::default()
        });
        !self.allowed(share).is_empty()
    }

    /// Plans a file of `size` bytes in the folder `folder` of `share`.
    /// `depth` says how many of the folder's parts a disk has already.
    pub fn file(
        &mut self,
        share: &ShareConfig,
        folder: &Path,
        size: u64,
        depth: &dyn Fn(usize) -> usize,
    ) {
        let allowed = self.allowed(share);
        let candidates: Vec<Candidate> = self
            .rooms
            .iter()
            .filter(|r| allowed.contains(&r.slot))
            .map(|r| Candidate {
                slot: r.slot,
                bytes: r.bytes,
                free: r.free.saturating_sub(keep_free(share, r.bytes)),
                depth: if share.keep_together {
                    self.planned_depth(r.slot, &share.name, folder)
                        .max(depth(r.slot))
                } else {
                    0
                },
            })
            .collect();
        let order = self.order.unwrap_or(share.allocation);
        let to = choose_disk(&candidates, order, share.keep_together, 0, size);
        let here = self.plan.shares.last_mut().expect("share() first");
        here.files += 1;
        here.bytes += size;
        self.plan.files += 1;
        self.plan.bytes += size;
        let Some(slot) = to else {
            *self.out.entry(share.name.clone()).or_default() += size;
            return;
        };
        let name = match slot {
            POOL_SLOT => "the pool".to_string(),
            _ => format!("disk {}", slot + 1),
        };
        *here.to.entry(name).or_default() += size;
        if let Some(r) = self.rooms.iter_mut().find(|r| r.slot == slot) {
            r.free = r.free.saturating_sub(size);
        }
        if share.keep_together {
            let mut path = PathBuf::from(&share.name);
            for part in folder.components() {
                path.push(part);
                self.made.insert((slot, path.clone()));
            }
        }
    }

    fn planned_depth(&self, slot: usize, share: &str, folder: &Path) -> usize {
        let mut path = PathBuf::from(share);
        folder
            .components()
            .take_while(|part| {
                path.push(part);
                self.made.contains(&(slot, path.clone()))
            })
            .count()
    }

    /// Notes something in the way.
    pub fn problem(&mut self, what: String) {
        self.plan.problems.push(what);
    }

    /// The plan.
    pub fn finish(mut self, stays: Vec<String>) -> Plan {
        self.plan.shares.retain(|s| s.files > 0);
        if !self.out.is_empty() {
            let short: u64 = self.out.values().sum();
            let shares: Vec<String> = self.out.keys().cloned().collect();
            self.plan.problems.push(format!(
                "the files do not fit: {} more is needed on the disks that {} may use",
                crate::notify::human_bytes(short),
                crate::names::list(&shares)
            ));
        }
        self.plan.stays = stays;
        self.plan
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const G: u64 = 1 << 30;

    fn share(name: &str) -> ShareConfig {
        ShareConfig {
            name: name.into(),
            ..ShareConfig::default()
        }
    }

    #[test]
    fn plans_fill_the_disks_as_they_would_be() {
        let media = share("media");
        let mut p = Planner::new(&[(0, 100 * G, 20 * G), (2, 100 * G, 15 * G)], None);
        assert!(p.share(&media));
        for _ in 0..3 {
            p.file(&media, Path::new("a"), 6 * G, &|_| 0);
        }
        let plan = p.finish(vec![]);
        assert!(plan.problems.is_empty(), "{:?}", plan.problems);
        assert_eq!((plan.files, plan.bytes), (3, 18 * G));
        // The most free each time: 20, then 15 (over 14), then 14.
        assert_eq!(plan.shares[0].to["disk 1"], 12 * G);
        assert_eq!(plan.shares[0].to["disk 3"], 6 * G);
    }

    #[test]
    fn a_share_that_is_moved_closes_no_disk() {
        let file = std::env::temp_dir().join(format!("paritas-gather-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let e = Emptying::new(Some(file.clone()));
        let mut s = EmptyStatus::for_share("a1".into(), "films");
        assert_eq!((s.disk.as_str(), s.slot), ("share films", NO_SLOT));
        s.phase = Phase::Moving;
        e.set(Some(s)).unwrap();
        assert_eq!(e.closed("a1"), None);
        // It goes on after a restart.
        let e = Emptying::new(Some(file.clone()));
        assert_eq!(e.status("a1").unwrap().share.as_deref(), Some("films"));
        e.set(None).unwrap();
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn what_does_not_fit_is_said() {
        let media = share("media");
        // 1 GiB of the 100 is kept free.
        let mut p = Planner::new(&[(0, 100 * G, 5 * G)], None);
        p.share(&media);
        p.file(&media, Path::new(""), 5 * G, &|_| 0);
        p.file(&media, Path::new(""), 4 * G, &|_| 0);
        let plan = p.finish(vec![]);
        assert_eq!(plan.problems.len(), 1);
        assert!(plan.problems[0].contains("5.0 GiB") || plan.problems[0].contains("5.4 GB"));
        assert!(plan.problems[0].contains("media"));
    }

    #[test]
    fn shares_keep_to_their_disks_and_folders() {
        let mut only2 = share("only2");
        only2.disks = Some(vec![2]);
        let mut p = Planner::new(&[(0, 100 * G, 50 * G)], None);
        assert!(!p.share(&only2), "disk 2 is not among them");
        let mut kept = share("kept");
        kept.keep_together = true;
        let mut p = Planner::new(&[(0, 100 * G, 50 * G), (1, 100 * G, 49 * G)], None);
        p.share(&kept);
        // The first goes to the emptier disk, and the folder's others after
        // it, though the other disk then has more room.
        for _ in 0..4 {
            p.file(&kept, Path::new("album"), 3 * G, &|_| 0);
        }
        // One whose folder a disk has already goes there.
        p.file(&kept, Path::new("old"), G, &|slot| usize::from(slot == 1));
        let plan = p.finish(vec![]);
        assert_eq!(plan.shares[0].to["disk 1"], 12 * G);
        assert_eq!(plan.shares[0].to["disk 2"], G);
        // An order given goes before the share's.
        let any = share("any");
        let mut p = Planner::new(
            &[(0, 100 * G, 20 * G), (1, 100 * G, 90 * G)],
            Some(Allocation::FillUp),
        );
        p.share(&any);
        p.file(&any, Path::new(""), G, &|_| 0);
        assert_eq!(p.finish(vec![]).shares[0].to["disk 1"], G);
    }

    #[test]
    fn kept_over_a_restart_once_accepted() {
        let file = std::env::temp_dir().join(format!("paritas-empty-{}", std::process::id()));
        let _ = std::fs::remove_file(&file);
        let e = Emptying::new(Some(file.clone()));
        let mut s = EmptyStatus::new("u".into(), 2, vec![], None);
        e.set(Some(s.clone())).unwrap();
        assert_eq!(e.closed("u"), None, "only planned");
        assert_eq!(Emptying::new(Some(file.clone())).status("u"), None);
        s.phase = Phase::Moving;
        e.set(Some(s)).unwrap();
        e.update(true, |s| {
            s.files = 7;
            s.current = Some("a".into());
        });
        let again = Emptying::new(Some(file.clone()));
        assert_eq!(again.closed("u"), Some(2));
        assert_eq!(again.closed("another"), None);
        let s = again.status("u").unwrap();
        assert_eq!(s.targets(&[0, 1, 2]), [0, 1]);
        assert_eq!((s.files, s.current), (7, None));
        again.set(None).unwrap();
        assert!(again.cancelled());
        assert_eq!(Emptying::new(Some(file.clone())).status("u"), None);
        std::fs::remove_file(&file).unwrap();
        let _ = std::fs::remove_file(crate::record::tmp_of(&file));
    }
}
