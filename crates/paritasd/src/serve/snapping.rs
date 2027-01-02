//! Snapshots of the shares while the array is served (see
//! [`crate::snapshots`]): taken when they are due, and removed when their time
//! is past. All of a share's are seen together, read-only, at
//! `/mnt/snapshots/<share>/<time>`.
//!
//! One thread takes them, and deletes the files of those removed. Whoever
//! needs a disk for itself, or changes what shares or snapshots there are, has
//! it let go of the disks first ([`Shared::snapshots_wait`]).
//!
//! None is taken of a share that nothing was changed in since the last. Which
//! disks were written to is known without asking them, so disks that sleep
//! are not woken for it.

use super::*;
use crate::cache::local_offset;
use crate::notify::Level;
use crate::shares::host_path;
use crate::snapshots::{self, SnapshotInfo, name_of, time_of};
use std::collections::BTreeSet;
use std::sync::MutexGuard;

/// Where they are seen, in the mount root.
pub(super) const VIEW: &str = "snapshots";

/// How often it is looked at whether one is due.
const LOOK_EVERY: Duration = Duration::from_secs(20);

/// How long the thread is waited for to let go of the disks. It looks at every
/// file whether it is to; what it wrote is put on the disk before.
const LETS_GO: Duration = Duration::from_secs(60);

/// The clock was set if it moved by so many seconds more, or less, than went
/// by. The files' change times then tell nothing.
const CLOCK_SET: u64 = 5;

/// What the thread knows from its earlier looks.
#[derive(Default)]
struct Looks {
    /// When it last looked, by both clocks.
    last: Option<(Instant, u64)>,
    /// Why a share has no new one, as told.
    told: BTreeMap<String, String>,
    /// When a share was last found unchanged, instead of taking one.
    passed: BTreeMap<String, u64>,
    /// Shares of which one was taken since the start, or since the clock was
    /// set: the change times of their files tell what is newer.
    trusted: BTreeSet<String>,
    /// By share and disk: the time of the snapshot that the share's folder
    /// there is like, and the disk's count of changes when it was found so.
    same: BTreeMap<(String, String), (u64, String)>,
    /// What went wrong when files were deleted, as logged.
    sweeping: Option<String>,
}

impl Looks {
    fn begin(&mut self, now: u64) {
        if let Some((at, then)) = self.last {
            let went_by = at.elapsed().as_secs();
            if now.abs_diff(then + went_by) > CLOCK_SET {
                self.trusted.clear();
                self.passed.clear();
            }
        }
        self.last = Some((Instant::now(), now));
    }
}

/// Why one was not taken.
struct NotTaken {
    why: String,
    /// It is only put off, for something that has the disks now.
    later: bool,
}

impl NotTaken {
    fn later(why: &str) -> NotTaken {
        NotTaken {
            why: why.into(),
            later: true,
        }
    }
}

impl From<String> for NotTaken {
    fn from(why: String) -> NotTaken {
        NotTaken { why, later: false }
    }
}

/// A disk with files of the shares.
struct Place {
    name: String,
    /// Where it is mounted, as this process sees it.
    top: PathBuf,
    /// The same, in the system.
    point: PathBuf,
    /// What the kernel calls it.
    device: Option<String>,
    /// Whether it is a pool, whose shares Btrfs keeps as they were by itself.
    pool: bool,
}

impl Place {
    /// Whether files of `share` are here: every disk that it may use has its
    /// folder. An error if that cannot be told: a filesystem that stopped, as
    /// its disk went missing, has files all the same.
    fn has(&self, share: &str) -> std::result::Result<bool, String> {
        let first = match std::fs::read_dir(self.top.join(share)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            opened => opened.and_then(|mut d| d.next().transpose()),
        };
        first
            .map(|f| f.is_some())
            .map_err(|e| format!("{} cannot be read: {e}", self.name))
    }

    /// Whether `share` is a volume of its own here.
    fn its_own(&self, share: &str) -> bool {
        self.pool && crate::pools::is_volume(&self.top.join(share))
    }

    /// Takes a snapshot of such a one.
    fn take_own(&self, share: &str, name: &str) -> std::result::Result<(), String> {
        let folder = Path::new(snapshots::DIR).join(share);
        snapshots::folder_for(&self.top, share).map_err(|e| e.to_string())?;
        let to = self.point.join(folder).join(name);
        crate::pools::snapshot(&self.point.join(share), &to)
    }

    /// Deletes the volumes among what is to be deleted: at once, where it would
    /// be file by file.
    fn sweep_own(&self) {
        let gone = Path::new(snapshots::DIR).join(snapshots::GONE);
        let Some(entries) = (self.pool)
            .then(|| std::fs::read_dir(self.top.join(&gone)).ok())
            .flatten()
        else {
            return;
        };
        let volumes = entries
            .flatten()
            .filter(|e| crate::pools::is_top(&e.path()));
        for e in volumes {
            // If not, file by file.
            let at = self.point.join(&gone).join(e.file_name());
            if let Err(e) = crate::pools::delete_volume(&at) {
                eprintln!("paritasd: {}: {e}", self.name);
            }
        }
    }

    /// The times of the snapshots of `share` here.
    fn times(&self, share: &str) -> BTreeSet<u64> {
        let Ok(entries) = std::fs::read_dir(self.top.join(snapshots::DIR).join(share)) else {
            return BTreeSet::new();
        };
        entries
            .flatten()
            .filter_map(|e| time_of(&e.file_name().to_string_lossy()))
            .collect()
    }
}

/// Until it is dropped, the thread leaves the disks alone, and nobody else has
/// one.
pub(super) struct Waiting<'a>(&'a AtomicUsize, #[allow(dead_code)] MutexGuard<'a, ()>);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Until it is dropped, no file is moved from one disk to another.
struct Staying<'a>(&'a AtomicBool, #[allow(dead_code)] MutexGuard<'a, ()>);

impl Drop for Staying<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// So many files are moved before the snapshots follow them.
const AT_ONCE: usize = 10_000;

/// Files that are moved from a disk: its snapshots of them follow, every so
/// often and at the end.
pub(super) struct Followed<'a, 'b> {
    shared: &'a Shared<'b>,
    /// The disk, as this process sees it, and the share.
    from: PathBuf,
    share: String,
    /// Whether it has snapshots there, or can have by then.
    any: bool,
    moves: snapshots::Moves,
    /// When a file with several names was last changed, before its first name
    /// went: that changes it.
    named: BTreeMap<(u64, u64), u64>,
}

impl Followed<'_, '_> {
    /// `rel` went to `to`, the share's folder on another disk. `id` is of
    /// files with several names, else zeros.
    pub(super) fn add(&mut self, to: &Path, rel: &Path, id: (u64, u64), w: &crate::cache::Went) {
        let Some(top) = to.parent().filter(|_| self.any && w.inode != 0) else {
            return;
        };
        let changed = match id {
            (0, 0) => w.changed,
            id => *self.named.entry(id).or_insert(w.changed),
        };
        self.moves.add(top, rel, changed, w.inode, w.now);
        if self.moves.len() >= AT_ONCE {
            self.go_along();
        }
    }

    /// Has the snapshots follow what was moved. While the folders it was in
    /// are still there.
    pub(super) fn go_along(&mut self) {
        if self.moves.is_empty() {
            return;
        }
        let s = self.shared;
        {
            let _waiting = s.snapshots_wait();
            let mut go = || !s.stopping() && !s.finished.load(Ordering::SeqCst);
            let (moves, clone) = (&mut self.moves, snapshots::REFLINK);
            if let Err(e) = snapshots::follow(&self.from, &self.share, moves, clone, &mut go) {
                eprintln!(
                    "paritasd: snapshots of share {} stay in {}, which its files were moved \
                     from: {e}",
                    self.share,
                    self.from.display()
                );
            }
        }
        self.moves = snapshots::Moves::default();
        s.show_snapshots();
    }
}

impl Drop for Followed<'_, '_> {
    fn drop(&mut self) {
        self.go_along();
    }
}

/// Takes and removes them until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let mut looks = Looks::default();
    while !shared.finished.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(500));
        if !shared.ready.load(Ordering::SeqCst) {
            continue;
        }
        let asked = shared.options.snapshots.asked();
        let looked = looks.last.is_some_and(|(at, _)| at.elapsed() < LOOK_EVERY);
        if asked.is_none() && looked && !shared.snap_litter.load(Ordering::SeqCst) {
            continue;
        }
        // First this, then whether it may: whoever has it wait does it the
        // other way round.
        shared.snapping.store(true, Ordering::SeqCst);
        if shared.snapshots_go_on() {
            if looks.last.is_none() {
                shared.names_from_disks();
                shared.show_snapshots();
            }
            looks.begin(crate::notify::now());
            if let Some((share, label)) = asked {
                match shared.snapshot(&share, label) {
                    // It stays asked for.
                    Err(no) if no.later => {}
                    done => {
                        let done = done.map_err(|no| no.why);
                        shared.options.snapshots.answered(&share, done);
                    }
                }
            }
            let taken = shared.snapshots_due(&mut looks);
            shared.sweep_snapshots(&mut looks);
            // While the files of these are still in memory, and after all that
            // is written for them: what is found is known without the disks
            // the next time.
            for (share, time) in taken {
                shared.like_snapshot(&share, time, &mut looks);
            }
        }
        shared.snapping.store(false, Ordering::SeqCst);
    }
}

impl Shared<'_> {
    /// Whether the thread may go on with what it does.
    fn snapshots_go_on(&self) -> bool {
        !self.stopping()
            && !self.finished.load(Ordering::SeqCst)
            && self.snap_waits.load(Ordering::SeqCst) == 0
    }

    /// Has the thread let go of the disks, until what is returned is dropped.
    /// What it was at it begins again then. Not to be called with the lock on
    /// the shares' errors, which the thread takes too.
    pub(super) fn snapshots_wait(&self) -> Waiting<'_> {
        self.snap_waits.fetch_add(1, Ordering::SeqCst);
        let since = Instant::now();
        while self.snapping.load(Ordering::SeqCst) && since.elapsed() < LETS_GO {
            thread::sleep(Duration::from_millis(20));
        }
        Waiting(&self.snap_waits, self.snap_turn.lock().unwrap())
    }

    /// For files of `share` that will be moved from the disk mounted at
    /// `from`.
    pub(super) fn followed(&self, from: &Path, share: &ShareConfig) -> Followed<'_, '_> {
        let from = host_path(from);
        let of_it = from.join(snapshots::DIR).join(&share.name);
        Followed {
            shared: self,
            any: share.snapshots.any()
                || std::fs::read_dir(of_it).is_ok_and(|mut d| d.next().is_some()),
            from,
            share: share.name.clone(),
            moves: snapshots::Moves::default(),
            named: BTreeMap::new(),
        }
    }

    /// Has files stay on their disks, until what is returned is dropped: one
    /// that is moved to a disk gone through already would be missed.
    fn files_stay(&self) -> Option<Staying<'_>> {
        self.staying.store(true, Ordering::SeqCst);
        loop {
            if let Ok(file) = self.one_file.try_lock() {
                return Some(Staying(&self.staying, file));
            }
            if !self.snapshots_go_on() {
                self.staying.store(false, Ordering::SeqCst);
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    /// To be held while a file is moved to another disk: waits while a
    /// snapshot is taken.
    pub(super) fn one_file_moves(&self, stop: &dyn Fn() -> bool) -> MutexGuard<'_, ()> {
        while self.staying.load(Ordering::SeqCst) && !stop() {
            thread::sleep(Duration::from_millis(20));
        }
        self.one_file.lock().unwrap()
    }

    /// The cache and the data disks that are mounted.
    fn snapshot_places(&self) -> Vec<Place> {
        let place = |name: String, point: PathBuf, device: Option<&Path>| Place {
            name,
            top: host_path(&point),
            point,
            // What was opened of an encrypted one has a name of its own there.
            device: device.map(|d| {
                device_name(&std::fs::canonicalize(d).unwrap_or_else(|_| d.to_path_buf()))
            }),
            pool: false,
        };
        let mut places = Vec::new();
        // One that is being given up is still mounted, and not used any more.
        if let (Some(point), Some(_)) = (self.cache_point(), self.cache_config()) {
            let device = self.cache_found.lock().unwrap().0.clone();
            places.push(place("the cache".into(), point, device.as_deref()));
        }
        for (slot, point) in self.mounted_disks() {
            let devices = self.devices();
            let device = devices.iter().find(|(s, _)| *s == slot);
            let name = member_name(Member::Data(slot));
            places.push(Place {
                device: device.map(|(_, d)| locking::inner_name(d)),
                ..place(name, point, None)
            });
        }
        for (pool, point) in self.mounted_pools() {
            places.push(Place {
                pool: true,
                ..place(format!("the pool {}", pool.name), point, None)
            });
        }
        places
    }

    /// The times of a share's snapshots, on whichever disks.
    fn snapshot_times(&self, share: &str) -> BTreeSet<u64> {
        let places = self.snapshot_places();
        places.iter().flat_map(|p| p.times(share)).collect()
    }

    /// The times of those that were not made by hand.
    fn automatic_times(&self, share: &str) -> Vec<u64> {
        let own = self.options.snapshots.labels(share);
        let times = self.snapshot_times(share);
        times.into_iter().filter(|t| !own.contains_key(t)).collect()
    }

    /// A share's snapshots, newest first.
    fn list_snapshots(&self, share: &str) -> Vec<SnapshotInfo> {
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
    /// Returns the shares of which one was taken, with its time.
    fn snapshots_due(&self, looks: &mut Looks) -> Vec<(String, u64)> {
        let mut taken = Vec::new();
        for (config, _) in self.share_configs().unwrap_or_default() {
            let (name, keep) = (&config.name, config.snapshots);
            // One that is off keeps what it has, until it is removed by hand.
            if !keep.any() {
                continue;
            }
            if !self.snapshots_go_on() {
                break;
            }
            let now = crate::notify::now();
            // Not one of a clock that was wrong: it would be the last for long.
            let last = self
                .automatic_times(name)
                .into_iter()
                .rfind(|t| *t <= now + 3600);
            let since = last.max(looks.passed.get(name).copied());
            // An empty share has nothing to keep; what it had is kept.
            let empty = || {
                self.snapshot_places()
                    .iter()
                    .all(|p| p.has(name) == Ok(false))
            };
            if keep.due(since, now, local_offset) && !empty() {
                if last.is_some_and(|t| self.like_snapshot(name, t, looks)) {
                    looks.passed.insert(name.clone(), now);
                } else {
                    match self.snapshot(name, None) {
                        Ok(_) => {
                            looks.told.remove(name);
                            looks.trusted.insert(name.clone());
                            let last = self.automatic_times(name).last().copied();
                            taken.extend(last.map(|t| (name.clone(), t)));
                        }
                        Err(no) if no.later => break,
                        // Said once, not at every try.
                        Err(no) if looks.told.get(name) != Some(&no.why) => {
                            self.options.notifier.notify(
                                Level::Warning,
                                format!("Share {name} has no new snapshot"),
                                format!("{}.", crate::names::capitalise(&no.why)),
                            );
                            looks.told.insert(name.clone(), no.why);
                        }
                        Err(_) => {}
                    }
                }
            }
            let times = self.automatic_times(name);
            let kept = keep.kept(&times, local_offset);
            for t in times.iter().filter(|t| !kept.contains(t)) {
                if let Err(e) = self.drop_snapshot(name, *t) {
                    eprintln!("paritasd: share {name}: {}: {e}", name_of(*t));
                }
            }
        }
        taken
    }

    /// Whether the share is on every disk as it was in its snapshot of
    /// `time`. Its files are looked at only on disks that something was
    /// written to since this was last found.
    fn like_snapshot(&self, share: &str, time: u64, looks: &mut Looks) -> bool {
        let trusted = looks.trusted.contains(share);
        for place in self.snapshot_places() {
            if !trusted && !place.its_own(share) && place.has(share) != Ok(false) {
                return false;
            }
            let Ok(there) = place.has(share) else {
                return false;
            };
            if there != place.times(share).contains(&time) {
                return false;
            }
            if !there {
                continue;
            }
            if place.its_own(share) {
                let was = place.point.join(snapshots::DIR).join(share);
                if !crate::pools::unchanged(&place.point.join(share), &was.join(name_of(time))) {
                    return false;
                }
                continue;
            }
            let count = place.device.as_deref().and_then(crate::fs::changes);
            let Some(count) = count else {
                return false;
            };
            let key = (share.to_string(), place.name);
            let found = (time, count);
            if looks.same.get(&key) == Some(&found) {
                continue;
            }
            let mut go = || self.snapshots_go_on();
            match snapshots::unchanged_since(&place.top, share, time, &mut go) {
                Ok(true) => drop(looks.same.insert(key, found)),
                _ => return false,
            }
        }
        true
    }

    /// Takes one of `share` now, on every disk that has files of it. One that
    /// cannot be taken on all of them is not kept.
    fn snapshot(
        &self,
        share: &str,
        label: Option<String>,
    ) -> std::result::Result<String, NotTaken> {
        if let Some((slot, _)) = self.fs_check_running() {
            let disk = member_name(Member::Data(slot));
            let why = format!("{disk} is being checked, and its files would be missing");
            return Err(match label {
                Some(_) => why.into(),
                None => NotTaken::later(&why),
            });
        }
        let away = self.disks_away();
        if !away.is_empty() {
            let disks = crate::names::list(&away);
            let is = if away.len() == 1 { "is" } else { "are" };
            let why = format!("{disks} {is} not in use now, and files would be missing");
            return Err(why.into());
        }
        let Some(_staying) = self.files_stay() else {
            return Err(NotTaken::later("something else needs the disks"));
        };
        let mut places = Vec::new();
        for p in self.snapshot_places() {
            if p.has(share)? {
                places.push(p);
            }
        }
        if places.is_empty() {
            return Err(format!("no disk has files of share {share}").into());
        }
        // Named by the second: one that has the name already is not this one.
        let times = self.snapshot_times(share);
        let mut began = crate::notify::now();
        while times.contains(&began) {
            thread::sleep(Duration::from_millis(100));
            began = crate::notify::now();
        }
        let name = name_of(began);
        let before = times.range(..began).next_back().copied();
        let mut taken = snapshots::Taken::default();
        for p in &places {
            let last = before.filter(|t| p.times(share).contains(t));
            let was = last.map(name_of);
            let was = was.as_deref().zip(last);
            if p.its_own(share) {
                match p.take_own(share, &name) {
                    Ok(()) => continue,
                    Err(e) => {
                        let _ = self.drop_snapshot(share, began);
                        return Err(format!("{}: {e}", p.name).into());
                    }
                }
            }
            let mut go = || self.snapshots_go_on();
            let done = snapshots::take(&p.top, share, &name, was, snapshots::REFLINK, &mut go);
            match done {
                Ok(t) => {
                    taken.copied += t.copied;
                    taken.same += t.same;
                    taken.too_deep += t.too_deep;
                }
                Err(e) => {
                    self.snap_litter.store(true, Ordering::SeqCst);
                    let _ = self.drop_snapshot(share, began);
                    return Err(match e.raw_os_error() {
                        Some(libc::EOPNOTSUPP | libc::EINVAL | libc::ENOTTY) => format!(
                            "the filesystem of {} cannot have files share their data, which \
                             snapshots need: XFS and Btrfs can, ext4 cannot",
                            p.name
                        )
                        .into(),
                        _ if e.kind() == std::io::ErrorKind::Interrupted => {
                            NotTaken::later("something else needs the disks")
                        }
                        _ => format!("{}: {e}", p.name).into(),
                    });
                }
            }
        }
        if let Some(label) = label {
            for p in &places {
                if let Err(e) = snapshots::name_by_hand(&p.top, share, &name, &label) {
                    eprintln!("paritasd: a snapshot of share {share}, {}: {e}", p.name);
                }
            }
            self.options.snapshots.label(share, began, Some(label));
        }
        self.show_snapshots();
        let deep = match taken.too_deep {
            0 => String::new(),
            n => format!(
                "; {n} folder(s) in more than {} others were left out",
                snapshots::DEEPEST
            ),
        };
        let done = match places.iter().all(|p| p.its_own(share)) {
            true => format!("a snapshot of share {share} was taken"),
            false => format!(
                "a snapshot of share {share} was taken: {} files new or changed, {} as they \
                 were{deep}",
                taken.copied, taken.same
            ),
        };
        if taken.too_deep > 0 {
            eprintln!("paritasd: {done}");
        }
        Ok(done)
    }

    /// Which were made by hand is on the disks too: a server that does not
    /// know, with new settings, would let them go like the others.
    fn names_from_disks(&self) {
        let places = self.snapshot_places();
        for (config, _) in self.share_configs().unwrap_or_default() {
            let known = self.options.snapshots.labels(&config.name);
            for p in &places {
                for t in p.times(&config.name) {
                    if known.contains_key(&t) {
                        continue;
                    }
                    let label = snapshots::called_by_hand(&p.top, &config.name, &name_of(t));
                    if label.is_some() {
                        self.options.snapshots.label(&config.name, t, label);
                    }
                }
            }
        }
    }

    /// Removes the snapshot of `time` on every disk. Its files are deleted by
    /// the thread, later.
    pub(super) fn drop_snapshot(&self, share: &str, time: u64) -> std::result::Result<(), String> {
        let mut problem = None;
        for p in self.snapshot_places() {
            if let Err(e) = snapshots::discard(&p.top, share, Some(&name_of(time))) {
                problem.get_or_insert(format!("{}: {e}", p.name));
            }
        }
        self.options.snapshots.label(share, time, None);
        self.snap_litter.store(true, Ordering::SeqCst);
        problem.map_or(Ok(()), Err)
    }

    /// Deletes the files of those removed.
    fn sweep_snapshots(&self, looks: &mut Looks) {
        if !self.snap_litter.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut problem = None;
        for p in self.snapshot_places() {
            p.sweep_own();
            let done = snapshots::sweep(&p.top, &mut || self.snapshots_go_on());
            if done.is_err() && !self.snapshots_go_on() {
                // Goes on when it may.
                self.snap_litter.store(true, Ordering::SeqCst);
                return;
            }
            if let Err(e) = done {
                problem.get_or_insert(format!("{}: {e}", p.name));
            }
        }
        if problem != looks.sweeping {
            if let Some(why) = &problem {
                eprintln!("paritasd: files of removed snapshots cannot be deleted: {why}");
            }
            looks.sweeping = problem;
        }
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
                ("remove", Some(time)) => {
                    let _waiting = self.snapshots_wait();
                    if !self.snapshot_times(&share).contains(&time) {
                        return Err("there is no such snapshot".into());
                    }
                    self.drop_snapshot(&share, time)?;
                    Ok("the snapshot was removed".into())
                }
                ("remove", None) => Err("say which: by its time".into()),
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
        let _ = std::fs::remove_dir(host_path(&point));
        Ok(())
    }

    /// A share has another name: so have its snapshots. While the thread
    /// waits.
    pub(super) fn rename_snapshots(&self, name: &str, to: &str) {
        if let Err(e) = self.unmount_view(name) {
            eprintln!("paritasd: {e}");
        }
        for p in self.snapshot_places() {
            if let Err(e) = snapshots::renamed(&p.top, name, to) {
                eprintln!("paritasd: the snapshots of share {name}, {}: {e}", p.name);
            }
        }
        self.options.snapshots.renamed(name, Some(to));
        self.snap_litter.store(true, Ordering::SeqCst);
    }

    /// A share is removed, and its snapshots with it. While the thread waits.
    pub(super) fn forget_snapshots(&self, name: &str) -> std::result::Result<(), String> {
        self.unmount_view(name)?;
        for p in self.snapshot_places() {
            snapshots::discard(&p.top, name, None).map_err(|e| format!("{}: {e}", p.name))?;
        }
        self.options.snapshots.renamed(name, None);
        self.snap_litter.store(true, Ordering::SeqCst);
        Ok(())
    }

    /// Whether any share has snapshots, or is to have some.
    pub(super) fn has_snapshots(&self) -> bool {
        let shares = self.share_configs().unwrap_or_default();
        shares
            .iter()
            .any(|(c, _)| c.snapshots.any() || !self.options.snapshots.labels(&c.name).is_empty())
    }

    /// The shares whose snapshots are shown.
    pub(super) fn shown_snapshots(&self) -> BTreeSet<String> {
        let Some(root) = &self.mount_root else {
            return BTreeSet::new();
        };
        let shares = self.share_configs().unwrap_or_default().into_iter();
        shares
            .map(|(c, _)| c.name)
            .filter(|name| crate::shares::is_mount_point(&root.join(VIEW).join(name)))
            .collect()
    }

    /// Shows them, and has Samba offer them to Windows if there were none.
    fn show_snapshots(&self) {
        let before = self.shown_snapshots();
        self.mount_snapshots();
        if self.shown_snapshots() != before
            && let Err(e) = self.apply_exports(true)
        {
            eprintln!("paritasd: network sharing: {e}");
        }
    }

    /// Mounts the snapshots of every share that has some, and brings what is
    /// mounted up to date with the disks that are there.
    pub(super) fn mount_snapshots(&self) {
        let Some(root) = &self.mount_root else {
            return;
        };
        let _one = self.share_errors.lock().unwrap();
        let places = self.snapshot_places();
        for (config, _) in self.share_configs().unwrap_or_default() {
            let name = &config.name;
            let there: Vec<PathBuf> = places
                .iter()
                .filter(|p| p.top.join(snapshots::DIR).join(name).is_dir())
                .map(|p| p.point.join(snapshots::DIR).join(name))
                .collect();
            let shown = if there.is_empty() {
                self.unmount_view(name)
            } else {
                crate::shares::show_read_only(name, &there, &root.join(VIEW).join(name))
            };
            if let Err(e) = shown {
                eprintln!("paritasd: the snapshots of share {name} are not shown: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disk that cannot be read is not one without files.
    #[test]
    fn no_files_and_no_answer() {
        let top = std::env::temp_dir().join(format!("paritas-place-{}", std::process::id()));
        std::fs::create_dir_all(top.join("media")).unwrap();
        let place = |top: PathBuf| Place {
            name: "disk 1".into(),
            point: top.clone(),
            top,
            device: None,
            pool: false,
        };
        let p = place(top.clone());
        assert_eq!((p.has("media"), p.has("films")), (Ok(false), Ok(false)));
        std::fs::write(top.join("media/x"), "").unwrap();
        assert_eq!(p.has("media"), Ok(true));
        // Something else is there: it says neither yes nor no.
        let said = place(top.join("media/x")).has("media").unwrap_err();
        assert!(said.starts_with("disk 1 cannot be read"), "{said}");
        std::fs::remove_dir_all(&top).unwrap();
    }

    /// What was found by the files' change times holds only while the clock
    /// goes on as time does.
    #[test]
    fn a_clock_that_was_set() {
        const NOON: u64 = 1_798_200_000;
        let mut looks = Looks::default();
        looks.begin(NOON);
        looks.trusted.insert("media".into());
        looks.passed.insert("media".into(), NOON);
        looks.begin(NOON + 2);
        assert!(looks.trusted.contains("media") && looks.passed.len() == 1);
        looks.begin(NOON - 3600);
        assert!(looks.trusted.is_empty() && looks.passed.is_empty());
        looks.trusted.insert("media".into());
        looks.begin(NOON);
        assert!(looks.trusted.is_empty());
    }
}
