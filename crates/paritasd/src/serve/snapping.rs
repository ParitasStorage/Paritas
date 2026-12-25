//! Snapshots of the shares while the array is served (see
//! [`crate::snapshots`]): taken when they are due, and removed when their time
//! is past. All of a share's are seen together, read-only, at
//! `/mnt/snapshots/<share>/<time>`.

use super::*;
use crate::notify::Level;
use crate::snapshots::{self, SnapshotInfo, UNFINISHED, name_of, time_of};
use std::collections::BTreeSet;

/// Where they are seen, in the mount root.
pub(super) const VIEW: &str = "snapshots";

/// How often it is looked at whether one is due.
const LOOK_EVERY: Duration = Duration::from_secs(20);

/// A disk with less room than this part of it, or than this, has its oldest
/// ones removed before another is taken.
const LEAST_PART: u64 = 20;
const LEAST: u64 = 2 << 30;

/// Takes and removes them until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let mut looked: Option<Instant> = None;
    let mut told: BTreeMap<String, String> = BTreeMap::new();
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        if !shared.ready.load(Ordering::SeqCst) || shared.stopping() {
            continue;
        }
        let asked = shared.options.snapshots.asked();
        if asked.is_none() && looked.is_some_and(|l| l.elapsed() < LOOK_EVERY) {
            continue;
        }
        if looked.is_none() {
            shared.show_snapshots();
        }
        looked = Some(Instant::now());
        shared.snapping.store(true, Ordering::SeqCst);
        if let Some((share, label)) = asked {
            let done = shared.snapshot(&share, label);
            shared.options.snapshots.answered(&share, done);
        }
        shared.snapshots_due(&mut told);
        shared.snapping.store(false, Ordering::SeqCst);
    }
}

/// The folder with the snapshots of `share` on the disk mounted at `place`.
fn folder(place: &Path, share: &str) -> PathBuf {
    crate::shares::host_path(&place.join(snapshots::DIR).join(share))
}

/// The snapshots in a folder, by their times.
fn times_in(folder: &Path) -> BTreeSet<u64> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|e| time_of(&e.file_name().to_string_lossy()))
        .collect()
}

impl Shared<'_> {
    /// The cache and the data disks that are mounted, by name.
    fn snapshot_places(&self) -> Vec<(String, PathBuf)> {
        let cache = self.cache_point().map(|c| ("the cache".to_string(), c));
        let disks = self.mounted_disks().into_iter();
        cache
            .into_iter()
            .chain(disks.map(|(slot, at)| (member_name(Member::Data(slot)), at)))
            .collect()
    }

    /// The times of a share's snapshots, on whichever disks.
    fn snapshot_times(&self, share: &str) -> BTreeSet<u64> {
        let places = self.snapshot_places();
        places
            .iter()
            .flat_map(|(_, at)| times_in(&folder(at, share)))
            .collect()
    }

    /// A share's snapshots, newest first.
    pub(super) fn list_snapshots(&self, share: &str) -> Vec<SnapshotInfo> {
        let labels = self.options.snapshots.labels(share);
        let root = self.mount_root.clone().unwrap_or_default();
        self.snapshot_times(share)
            .into_iter()
            .rev()
            .map(|time| SnapshotInfo {
                time,
                label: labels.get(&time).cloned(),
                path: root.join(VIEW).join(share).join(name_of(time)),
            })
            .collect()
    }

    /// Takes those that are due, and removes what is not kept any more.
    fn snapshots_due(&self, told: &mut BTreeMap<String, String>) {
        let now = crate::notify::now();
        for (config, _) in self.share_configs().unwrap_or_default() {
            if self.stopping() {
                return;
            }
            let name = &config.name;
            let own: BTreeSet<u64> = self.options.snapshots.labels(name).into_keys().collect();
            let times: Vec<u64> = self
                .snapshot_times(name)
                .difference(&own)
                .copied()
                .collect();
            if config.snapshots.due(times.last().copied(), now) {
                match self.snapshot(name, None) {
                    Ok(_) => drop(told.remove(name)),
                    // Said once, not at every try.
                    Err(why) if told.get(name) != Some(&why) => {
                        self.options.notifier.notify(
                            Level::Warning,
                            format!("Share {name} has no new snapshot"),
                            format!("{why}."),
                        );
                        told.insert(name.clone(), why);
                    }
                    Err(_) => {}
                }
            }
            // One that is off keeps what it has, until it is removed by hand.
            if !config.snapshots.any() {
                continue;
            }
            let times: Vec<u64> = self
                .snapshot_times(name)
                .difference(&own)
                .copied()
                .collect();
            let kept = config.snapshots.kept(&times);
            for t in times.iter().filter(|t| !kept.contains(t)) {
                if let Err(e) = self.drop_snapshot(name, *t) {
                    eprintln!("paritasd: share {name}: {}: {e}", name_of(*t));
                }
            }
        }
    }

    /// Takes one of `share` now, on every disk that has files of it. One that
    /// cannot be taken on all of them is not kept.
    fn snapshot(&self, share: &str, label: Option<String>) -> std::result::Result<String, String> {
        let places: Vec<(String, PathBuf)> = self
            .snapshot_places()
            .into_iter()
            .filter(|(_, at)| crate::shares::host_path(&at.join(share)).is_dir())
            .collect();
        if places.is_empty() {
            return Err(format!("no disk has files of share {share}"));
        }
        self.make_room(share, &places)?;
        let began = crate::notify::now();
        let name = name_of(began);
        let before = self.snapshot_times(share).last().copied();
        let mut taken = snapshots::Taken::default();
        for (disk, at) in &places {
            let from = crate::shares::host_path(&at.join(share));
            let to = folder(at, share);
            let last = before.filter(|t| times_in(&to).contains(t));
            let was = last.map(name_of);
            let was = was.as_deref().zip(last);
            let mut go = || !self.stopping() && !self.finished.load(Ordering::SeqCst);
            match snapshots::take(&from, &to, &name, was, snapshots::REFLINK, &mut go) {
                Ok(t) => {
                    taken.copied += t.copied;
                    taken.same += t.same;
                }
                Err(e) => {
                    let _ = self.drop_snapshot(share, began);
                    return Err(match e.raw_os_error() {
                        Some(libc::EOPNOTSUPP | libc::EINVAL | libc::ENOTTY) => format!(
                            "the filesystem of {disk} cannot have files share their data, which \
                             snapshots need: XFS and Btrfs can, ext4 cannot"
                        ),
                        _ if e.kind() == std::io::ErrorKind::Interrupted => {
                            "the array stops".into()
                        }
                        _ => format!("{disk}: {e}"),
                    });
                }
            }
        }
        if let Some(label) = label {
            self.options.snapshots.label(share, began, Some(label));
        }
        self.show_snapshots();
        Ok(format!(
            "a snapshot of share {share} was taken: {} files new or changed, {} as they were",
            taken.copied, taken.same
        ))
    }

    /// Removes the oldest snapshots where a disk has little room left. Those
    /// made by hand stay.
    fn make_room(
        &self,
        share: &str,
        places: &[(String, PathBuf)],
    ) -> std::result::Result<(), String> {
        let short = |at: &Path| {
            crate::fs::space(at).is_some_and(|s| s.free < LEAST.min(s.bytes / LEAST_PART))
        };
        let mut gone = 0;
        while let Some((disk, _)) = places.iter().find(|(_, at)| short(at)) {
            let own = self.options.snapshots.labels(share);
            let times = self.snapshot_times(share);
            let oldest = times.iter().find(|t| !own.contains_key(t));
            let Some(&oldest) = oldest else {
                return Err(format!("{disk} is nearly full"));
            };
            self.drop_snapshot(share, oldest)?;
            gone += 1;
        }
        if gone > 0 {
            self.options.notifier.notify(
                Level::Warning,
                format!("Old snapshots of share {share} were removed early"),
                format!(
                    "A disk is nearly full, so the oldest {gone} went before their time. The rest \
                     stay."
                ),
            );
        }
        Ok(())
    }

    /// Removes the snapshot of `time` on every disk.
    pub(super) fn drop_snapshot(&self, share: &str, time: u64) -> std::result::Result<(), String> {
        let mut problem = None;
        for (disk, at) in self.snapshot_places() {
            let at = folder(&at, share);
            let there = at.join(name_of(time)).is_dir();
            // What was not finished, here or there, goes too.
            if !there && !at.join(UNFINISHED).is_dir() {
                continue;
            }
            let called = if there {
                name_of(time)
            } else {
                UNFINISHED.into()
            };
            // Not begun again while the array stops: it goes on later.
            if let Err(e) = snapshots::remove(&at, &called, &mut || !self.stopping()) {
                problem.get_or_insert(format!("{disk}: {e}"));
            }
        }
        self.options.snapshots.label(share, time, None);
        problem.map_or(Ok(()), Err)
    }

    /// Answers a request about snapshots, or gives it back.
    pub(super) fn answer_snapshots(
        &self,
        req: Request,
    ) -> std::result::Result<Response, Box<Request>> {
        let known = |share: &str| {
            let shares = self.share_configs()?;
            match shares.iter().any(|(c, _)| c.name == share) {
                true => Ok(()),
                false => Err(format!("there is no share {share}")),
            }
        };
        let done = match req {
            Request::Snapshots { share } => {
                return Ok(match known(&share) {
                    Ok(()) => {
                        let (taking, problem) = self.options.snapshots.state(&share);
                        Response::Snapshots(snapshots::ShareSnapshots {
                            snapshots: self.list_snapshots(&share),
                            taking,
                            problem,
                        })
                    }
                    Err(e) => Response::Error(e),
                });
            }
            Request::SnapshotsAct {
                share,
                action,
                label,
                time,
            } => known(&share).and_then(|()| match (action.as_str(), time) {
                ("take", _) => self.options.snapshots.ask(&share, label.as_deref()),
                ("remove", Some(time)) if self.snapshot_times(&share).contains(&time) => {
                    self.drop_snapshot(&share, time)?;
                    Ok("the snapshot was removed".into())
                }
                ("remove", _) => Err("there is no such snapshot".into()),
                _ => Err(format!("unknown action {action:?}: use take or remove")),
            }),
            other => return Err(Box::new(other)),
        };
        Ok(match done {
            Ok(m) => Response::Done(m),
            Err(e) => Response::Error(e),
        })
    }

    fn unmount_view(&self, share: &str) -> std::result::Result<(), String> {
        let Some(root) = &self.mount_root else {
            return Ok(());
        };
        let point = root.join(VIEW).join(share);
        if crate::shares::is_mount_point(&point) {
            unmount_busy(&point)?;
        }
        let _ = std::fs::remove_dir(crate::shares::host_path(&point));
        Ok(())
    }

    /// A share has another name: so have its snapshots.
    pub(super) fn rename_snapshots(&self, name: &str, to: &str) {
        if let Err(e) = self.unmount_view(name) {
            eprintln!("paritasd: {e}");
        }
        for (_, at) in self.snapshot_places() {
            let (from, new) = (folder(&at, name), folder(&at, to));
            if from.is_dir()
                && let Err(e) = std::fs::rename(&from, &new)
            {
                eprintln!("paritasd: {}: {e}", from.display());
            }
        }
        self.options.snapshots.renamed(name, Some(to));
        self.show_snapshots();
    }

    /// A share is removed, and its snapshots with it.
    pub(super) fn forget_snapshots(&self, name: &str) -> std::result::Result<(), String> {
        self.unmount_view(name)?;
        for time in self.snapshot_times(name) {
            self.drop_snapshot(name, time)?;
        }
        for (_, at) in self.snapshot_places() {
            let _ = std::fs::remove_dir(folder(&at, name));
        }
        self.options.snapshots.renamed(name, None);
        Ok(())
    }

    /// Mounts the snapshots of every share that has some, or brings what is
    /// mounted up to date with the disks that are there.
    fn show_snapshots(&self) {
        let Some(root) = &self.mount_root else {
            return;
        };
        let places = self.snapshot_places();
        for (config, _) in self.share_configs().unwrap_or_default() {
            let name = &config.name;
            let there: Vec<PathBuf> = places
                .iter()
                .map(|(_, at)| at.join(snapshots::DIR).join(name))
                .filter(|p| crate::shares::host_path(p).is_dir())
                .collect();
            let point = root.join(VIEW).join(name);
            if there.is_empty() {
                continue;
            }
            if let Err(e) = crate::shares::show_read_only(name, &there, &point) {
                eprintln!("paritasd: the snapshots of share {name} are not shown: {e}");
            }
        }
    }
}
