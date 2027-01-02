//! Emptying a data disk while the array is served (see [`crate::empty`]):
//! one thread plans it and moves the files, taking turns with the mover.

use super::*;
use crate::empty::{EmptyStatus, Phase, Planner, keep_free};
use crate::shares::{Allocation, host_path};

/// How long after a pass that left files in use the next one starts; after
/// the last, what is left is told.
const AGAIN: [Duration; 3] = [
    Duration::from_secs(20),
    Duration::from_secs(120),
    Duration::from_secs(900),
];
/// How often the progress is written down.
const KEEP_EVERY: Duration = Duration::from_secs(60);

/// How a pass over the disk's files ended.
enum Pass {
    /// Asked to stop.
    Stopped,
    /// Every file was looked at: whether some were in use, or changing.
    Done { in_use: bool },
}

/// Plans and moves as asked, until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let mut passes = 0;
    let mut next: Option<Instant> = None;
    let mut closed = false;
    while !shared.finished.load(Ordering::SeqCst) {
        shared.emptying_busy.store(true, Ordering::SeqCst);
        match shared.emptying().map(|s| s.phase) {
            Some(Phase::Planning) => {
                (passes, next, closed) = (0, None, false);
                if shared.ready.load(Ordering::SeqCst) {
                    shared.plan_emptying();
                }
            }
            Some(Phase::Moving) if next.is_some_and(|at| at > Instant::now()) => {}
            Some(Phase::Moving) => {
                if let Some(why) = shared.emptying_waits() {
                    shared.emptying_waiting(Some(why));
                } else {
                    if !closed {
                        shared.close_emptied();
                        closed = true;
                    }
                    if let Pass::Done { in_use } = shared.empty_pass() {
                        if in_use && passes < AGAIN.len() {
                            next = Some(Instant::now() + AGAIN[passes]);
                            passes += 1;
                            shared.emptying_waiting(Some(
                                "files in use are tried again in a while".into(),
                            ));
                        } else {
                            shared.end_emptying();
                        }
                    }
                }
            }
            _ => (passes, next, closed) = (0, None, false),
        }
        shared.emptying_busy.store(false, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(500));
    }
}

impl Shared<'_> {
    /// The emptying of a disk of this array, if there is one.
    pub(super) fn emptying(&self) -> Option<EmptyStatus> {
        let all = self.arrays();
        let found = all
            .iter()
            .find_map(|one| self.options.emptying.status(&one.array.uuid()));
        // A share may be moved into a pool.
        found.or_else(|| {
            let pools = self.pools_kept().pools;
            pools
                .iter()
                .find_map(|p| self.options.emptying.status(&p.uuid))
        })
    }

    /// The slot of the disk that gets no new files, being emptied.
    pub(super) fn closed_slot(&self) -> Option<usize> {
        let all = self.arrays();
        all.iter()
            .find_map(|one| self.options.emptying.closed(&one.array.uuid()))
    }

    fn emptying_waiting(&self, why: Option<String>) {
        self.options.emptying.update(false, |s| s.waiting = why);
    }

    /// Plans the emptying of a disk, starts what was planned, or ends it.
    pub(super) fn empty(
        &self,
        action: &str,
        disk: Option<&str>,
        to: &[String],
        order: Option<&str>,
        share: Option<&str>,
    ) -> std::result::Result<String, String> {
        match action {
            "plan" if share.is_some() => self.gather_plan(share.unwrap_or_default()),
            "plan" => self.empty_plan(disk.ok_or("name the disk to empty")?, to, order),
            "start" => self.empty_start(),
            "stop" => self.empty_stop(),
            _ => Err(format!(
                "unknown action {action:?}: use plan, start or stop"
            )),
        }
    }

    /// Plans bringing the files of `share` into the array it belongs to.
    fn gather_plan(&self, share: &str) -> std::result::Result<String, String> {
        let shares = self.share_configs()?;
        let config = shares.iter().find(|(c, _)| c.name == share);
        let (config, _) = config.ok_or_else(|| format!("there is no share {share}"))?;
        let into = match &config.pool {
            Some(_) => self.pool_of(config).map(|(p, _)| p.uuid),
            None => self.array_of(config).map(|one| one.array.uuid()),
        };
        let into = into.ok_or_else(|| {
            format!("the array or the pool that the share {share} belongs to is not in use")
        })?;
        if let Some(s) = self.emptying().filter(EmptyStatus::accepted) {
            return Err(match s.phase {
                Phase::Moving => {
                    format!("the files of {} are being moved: stop that first", s.disk)
                }
                _ => format!(
                    "{} was emptied, or not wholly: end that first (paritas empty stop)",
                    s.disk
                ),
            });
        }
        if self.emptying_busy.load(Ordering::SeqCst) && self.options.emptying.cancelled() {
            return Err("still ending the last one: try again in a moment".into());
        }
        let new = EmptyStatus::for_share(into, share);
        self.options.emptying.set(Some(new))?;
        Ok(format!(
            "looking for the files of {share} that are not where it belongs"
        ))
    }

    /// The shares whose files are moved: all of a disk, or one.
    fn emptied_shares(&self, s: &EmptyStatus) -> Vec<ShareConfig> {
        let all = self.share_configs().unwrap_or_default().into_iter();
        all.map(|(c, _)| c)
            .filter(|c| s.share.as_ref().is_none_or(|name| c.name == *name))
            .collect()
    }

    fn empty_plan(
        &self,
        disk: &str,
        to: &[String],
        order: Option<&str>,
    ) -> std::result::Result<String, String> {
        let slot_of = |name: &str| match parse_member(name)? {
            Member::Data(slot) if self.has_slot(slot) => Ok(slot),
            m => Err(format!(
                "{} is not a data disk of the array",
                member_name(m)
            )),
        };
        let slot = slot_of(disk)?;
        let to = to
            .iter()
            .map(|t| slot_of(t))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if to.contains(&slot) {
            return Err("a disk cannot be emptied onto itself".into());
        }
        if let Some(why) = self.away(slot) {
            return Err(format!(
                "{why}, so its files cannot be moved: put it back first{}",
                if self.whose(slot).array.superblock().has_parity() {
                    ""
                } else {
                    ", or take it out of the array as it is (paritas remove)"
                }
            ));
        }
        let order = order.map(Allocation::parse).transpose()?;
        if let Some(s) = self.emptying().filter(|s| s.phase == Phase::Moving) {
            return Err(format!("{} is being emptied: stop that first", s.disk));
        }
        if self.emptying_busy.load(Ordering::SeqCst) && self.options.emptying.cancelled() {
            return Err("still ending the last one: try again in a moment".into());
        }
        let was_closed = self.closed_slot().is_some();
        let new = EmptyStatus::new(self.whose(slot).array.uuid(), slot, to, order);
        let said = format!("looking at the files on {}", new.disk);
        self.options.emptying.set(Some(new))?;
        if was_closed {
            self.sync_shares_quietly();
        }
        Ok(said)
    }

    fn empty_start(&self) -> std::result::Result<String, String> {
        let Some(mut s) = self.emptying() else {
            return Err("plan it first (paritas empty plan DISK)".into());
        };
        match s.phase {
            Phase::Planned if !s.plan.problems.is_empty() => {
                return Err(format!(
                    "{} cannot be emptied: {}",
                    s.disk,
                    s.plan.problems.join("; ")
                ));
            }
            Phase::Planned | Phase::Left => {}
            Phase::Planning => return Err("the plan is not ready yet".into()),
            Phase::Moving => return Err(format!("{} is already being emptied", s.disk)),
            Phase::Empty => return Err(format!("{} is empty", s.disk)),
        }
        let said = match &s.share {
            Some(share) => format!(
                "the files of {share} are being moved to where it belongs, in the background: it can \
                 be used meanwhile"
            ),
            None => format!(
                "{} is being emptied, in the background, and gets no new files",
                s.disk
            ),
        };
        s.phase = Phase::Moving;
        s.started.get_or_insert_with(crate::notify::now);
        s.finished = None;
        self.options.emptying.set(Some(s))?;
        Ok(said)
    }

    fn empty_stop(&self) -> std::result::Result<String, String> {
        let Some(s) = self.emptying() else {
            return Err("no disk is being emptied".into());
        };
        self.options.emptying.set(None)?;
        if s.closed() {
            self.sync_shares_quietly();
        }
        Ok(match s.phase {
            Phase::Planning | Phase::Planned => "the plan was dropped".into(),
            _ if s.share.is_some() => format!(
                "the files of {} are not moved any more: those that were stay where they are now, and \
                 all are in the share as before",
                s.share.as_deref().unwrap_or_default()
            ),
            Phase::Moving => format!(
                "{} is no longer being emptied and takes new files again; the files moved stay \
                 where they are now",
                s.disk
            ),
            Phase::Left | Phase::Empty => format!("{} takes new files again", s.disk),
        })
    }

    pub(super) fn sync_shares_quietly(&self) {
        self.sync_shares(&mut |e| {
            if let Event::Error(e) = e {
                eprintln!("paritasd: {e}");
            }
        });
    }

    fn emptying_stopped(&self) -> bool {
        self.options.emptying.cancelled()
            || self.stop.load(Ordering::SeqCst)
            || self.finished.load(Ordering::SeqCst)
    }

    /// What has to be over before files are moved, if anything.
    fn emptying_waits(&self) -> Option<String> {
        if !self.ready.load(Ordering::SeqCst) {
            return Some(match self.waiting() {
                true => "the server waits for its passphrase".into(),
                false => "the disks are being mounted".into(),
            });
        }
        if self.has_operations() {
            return Some("a rebuild or fold is running".into());
        }
        (self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst))
            .then(|| "the cache's mover is running".into())
    }

    /// Where files are moved from, and the disks they may go to, by slot and
    /// mount point. The disk being emptied may be missing, its files made
    /// from parity: moving them brings them back to safety where there is no
    /// disk to replace it with. A missing one gets none.
    fn emptying_disks(&self, s: &EmptyStatus) -> (Vec<PathBuf>, Vec<(usize, PathBuf)>) {
        let mounted = self.mounted_disks();
        let share = s.share.as_ref().and_then(|_| self.emptied_shares(s).pop());
        let has = |share: &ShareConfig, at: &Path| host_path(&at.join(&share.name)).is_dir();
        if let Some(share) = share.as_ref().filter(|c| c.pool.is_some()) {
            let Some((_, into)) = self.pool_of(share) else {
                return (Vec::new(), Vec::new());
            };
            let disks = mounted.into_iter().map(|(_, p)| p);
            let pools = self.mounted_pools().into_iter().map(|(_, p)| p);
            let all = self.cache_point().into_iter().chain(disks).chain(pools);
            let from = all.filter(|p| *p != into && has(share, p)).collect();
            return (from, vec![(crate::empty::POOL_SLOT, into)]);
        }
        let into = match &share {
            Some(share) => self.array_of(share),
            None if s.share.is_none() => Some(self.whose(s.slot)),
            None => None,
        };
        let Some(into) = into else {
            return (Vec::new(), Vec::new());
        };
        let its = into.array.data_slots();
        let present = |slot: &usize| its.iter().any(|i| i.present && i.slot == *slot);
        let slots: Vec<usize> = mounted.iter().map(|(s, _)| *s).filter(present).collect();
        let targets = s.targets(&slots);
        let from = mounted
            .iter()
            .filter(|(slot, point)| match &share {
                Some(share) => {
                    !its.iter().any(|i| i.slot == *slot)
                        && host_path(&point.join(&share.name)).is_dir()
                }
                None => *slot == s.slot,
            })
            .map(|(_, p)| p.clone())
            // Out of a pool, too.
            .chain(
                self.mounted_pools()
                    .into_iter()
                    .map(|(_, p)| p)
                    .filter(|p| share.as_ref().is_some_and(|share| has(share, p))),
            )
            .collect();
        let to = mounted
            .into_iter()
            .filter(|(slot, _)| targets.contains(slot))
            .collect();
        (from, to)
    }

    /// Makes the plan asked for.
    fn plan_emptying(&self) {
        let Some(s) = self.emptying() else { return };
        let (from, targets) = self.emptying_disks(&s);
        let rooms: Vec<(usize, u64, u64)> = targets
            .iter()
            .filter_map(|(slot, p)| crate::fs::space(p).map(|sp| (*slot, sp.bytes, sp.free)))
            .collect();
        let mut planner = Planner::new(&rooms, s.order);
        if rooms.is_empty() {
            planner.problem("there is no other mounted data disk to move the files to".into());
        }
        let mut stays = Vec::new();
        for point in &from {
            let top = host_path(point);
            if s.share.is_none() {
                for problem in self.guests_on(&s.disk, &top) {
                    planner.problem(problem);
                }
                stays = outside_shares(&top);
            }
            for share in self.emptied_shares(&s) {
                if self.emptying_stopped() {
                    return;
                }
                self.plan_share(&s, &share, &top, &targets, &mut planner);
            }
        }
        if from.is_empty() && s.share.is_none() {
            planner.problem(format!("{} is not mounted", s.disk));
        }
        if self.emptying_stopped() {
            return;
        }
        let plan = planner.finish(stays);
        self.options.emptying.update(false, |s| {
            if s.phase == Phase::Planning {
                s.plan = plan;
                s.phase = Phase::Planned;
            }
        });
    }

    /// What of Docker and the virtual machines is on `disk`, mounted at
    /// `top`: they hold their files open, and have ways of their own to
    /// move them.
    pub(super) fn guests_on(&self, disk: &str, top: &Path) -> Vec<String> {
        let mut found = Vec::new();
        let docker = self.options.docker.info();
        let has_docker = top.join(crate::docker::DATA_DIR).is_dir();
        if docker.disk.as_deref() == Some(disk) && (docker.enabled || has_docker) {
            found.push(format!(
                "Docker keeps its data on {disk}: move it to another disk first (Docker › \
                 Docker Settings)"
            ));
        }
        let vms = self.options.vms.info();
        if vms.disk.as_deref() == Some(disk) && (vms.enabled || !vms.machines.is_empty()) {
            found.push(format!(
                "the virtual machines' disks are on {disk}: put them on another disk first \
                 (VMs › VM Settings)"
            ));
        }
        found
    }

    fn plan_share(
        &self,
        s: &EmptyStatus,
        share: &ShareConfig,
        top: &Path,
        targets: &[(usize, PathBuf)],
        planner: &mut Planner,
    ) {
        let dir = top.join(&share.name);
        let files = if dir.is_dir() {
            self.hands.tree(&dir).0
        } else {
            Vec::new()
        };
        // One with nowhere else to put new files, too, though it has none.
        let only_here = share.disks.as_ref().is_some_and(|d| *d == [s.slot + 1]);
        if !planner.share(share) && (only_here || !files.is_empty()) {
            planner.problem(format!(
                "the share {} may not use any of the disks its files would go to: change its \
                 disks first",
                share.name
            ));
            return;
        }
        let mut seen = std::collections::HashSet::new();
        for (rel, size, id) in files {
            // One file under several names is moved once.
            let once = id == (0, 0) || seen.insert(id);
            let folder = rel.parent().unwrap_or(Path::new(""));
            planner.file(share, folder, if once { size } else { 0 }, &|slot| {
                targets
                    .iter()
                    .find(|(t, _)| *t == slot)
                    .map_or(0, |(_, p)| {
                        crate::cache::folder_depth(&host_path(&p.join(&share.name)), folder)
                    })
            });
        }
    }

    /// Has the shares put no new files on the disk. Where a share keeps
    /// folders together, a folder that is on this disk alone is made on
    /// another first: new files only go where their folder is.
    fn close_emptied(&self) {
        let Some(s) = self.emptying() else { return };
        let (from, targets) = self.emptying_disks(&s);
        for share in self.emptied_shares(&s) {
            for from in from.iter().filter(|_| share.keep_together) {
                if self.emptying_stopped() {
                    return;
                }
                let dir = host_path(&from.join(&share.name));
                let (_, folders) = self.hands.tree(&dir);
                // From the top down.
                for folder in folders.iter().rev() {
                    if let Err(e) = self.make_elsewhere(&s, &share, &dir, &targets, folder) {
                        eprintln!("paritasd: {}/{}: {e}", share.name, folder.display());
                    }
                }
            }
        }
        self.sync_shares_quietly();
    }

    /// Makes the folder `rel` of a share on one of `targets`, if none has it.
    fn make_elsewhere(
        &self,
        s: &EmptyStatus,
        share: &ShareConfig,
        from: &Path,
        targets: &[(usize, PathBuf)],
        rel: &Path,
    ) -> std::result::Result<(), String> {
        let has = |p: &Path| host_path(&p.join(&share.name)).join(rel).is_dir();
        if targets.iter().any(|(_, p)| has(p)) {
            return Ok(());
        }
        let to = self
            .emptied_to(s, share, targets, rel, 0)
            .ok_or("no disk has room for it")?;
        self.hands.make_share_dir(&to)?;
        self.hands
            .make_folders(from, &host_path(&to), rel)
            .map_err(|e| e.to_string())
    }

    /// The share's folder on the disk that a file of `size` bytes goes to.
    fn emptied_to(
        &self,
        s: &EmptyStatus,
        share: &ShareConfig,
        targets: &[(usize, PathBuf)],
        folder: &Path,
        size: u64,
    ) -> Option<PathBuf> {
        let may = |slot: usize| share.disks.as_ref().is_none_or(|d| d.contains(&(slot + 1)));
        let candidates: Vec<crate::cache::Candidate> = targets
            .iter()
            .filter(|(slot, _)| may(*slot))
            .filter_map(|(slot, point)| {
                let space = crate::fs::space(point)?;
                Some(crate::cache::Candidate {
                    slot: *slot,
                    bytes: space.bytes,
                    free: space.free.saturating_sub(keep_free(share, space.bytes)),
                    depth: crate::cache::folder_depth(&host_path(&point.join(&share.name)), folder),
                })
            })
            .collect();
        let order = s.order.unwrap_or(share.allocation);
        let slot = crate::cache::choose_disk(&candidates, order, share.keep_together, 0, size)?;
        targets
            .iter()
            .find(|(t, _)| *t == slot)
            .map(|(_, p)| p.join(&share.name))
    }

    /// Waits while the mover runs or a disk is not in use. `false` when
    /// asked to stop.
    fn emptying_turn(&self) -> bool {
        let mut said = None;
        loop {
            if self.emptying_stopped() {
                return false;
            }
            let why = self.emptying_waits();
            if why != said {
                self.emptying_waiting(why.clone());
                said = why;
            }
            if said.is_none() {
                return true;
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    /// Removes the folders for copies on `targets`: none is under way while
    /// it is this one's turn.
    fn clear_copies(&self, targets: &[(usize, PathBuf)]) {
        let _turn = self.moving.lock().unwrap();
        for (_, point) in targets {
            if let Err(e) = self.hands.clear_temp(&host_path(point)) {
                eprintln!("paritasd: {}: {e}", point.display());
            }
        }
    }

    /// Goes once over the files on the disk, moving each that can be.
    fn empty_pass(&self) -> Pass {
        let emptying = &self.options.emptying;
        let Some(s) = self.emptying() else {
            return Pass::Stopped;
        };
        let (from, targets) = self.emptying_disks(&s);
        if (from.is_empty() && s.share.is_none()) || (s.share.is_some() && targets.is_empty()) {
            let what = match s.share {
                Some(_) => "where it belongs is not in use".into(),
                None => format!("{} is not mounted", s.disk),
            };
            self.emptying_waiting(Some(what));
            return Pass::Stopped;
        }
        emptying.update(false, |s| {
            s.waiting = None;
            s.left.clear();
            s.left_count = 0;
        });
        let stop = || self.emptying_stopped();
        self.clear_copies(&targets);
        let mut in_use = false;
        let mut kept = Instant::now();
        // The disk, and the place, the first name of a file went to.
        let mut linked: BTreeMap<(u64, u64), (usize, PathBuf)> = BTreeMap::new();
        let shares = self.emptied_shares(&s);
        for (from, share) in from.iter().flat_map(|f| shares.iter().map(move |s| (f, s))) {
            let dir = host_path(&from.join(&share.name));
            if !dir.is_dir() {
                continue;
            }
            // A number names a file on one disk only.
            linked.clear();
            let (files, folders) = self.hands.tree(&dir);
            let mut followed = self.followed(from, share);
            for (rel, size, id) in files {
                if !self.emptying_turn() {
                    return Pass::Stopped;
                }
                let path = format!("{}/{}", share.name, rel.display());
                emptying.update(false, |s| s.current = Some(path.clone()));
                let first = linked.get(&id).filter(|_| id != (0, 0)).cloned();
                let to = match &first {
                    Some((slot, _)) => targets
                        .iter()
                        .find(|(t, _)| t == slot)
                        .map(|(_, p)| p.join(&share.name)),
                    // Where it is already, if a power cut left it in both places.
                    None => {
                        let folder = rel.parent().unwrap_or(Path::new(""));
                        already_on(&targets, &share.name, &rel)
                            .or_else(|| self.emptied_to(&s, share, &targets, folder, size))
                    }
                };
                let Some(to) = to else {
                    emptying.update(false, |s| {
                        s.leave(format!("{path}: no disk has room for it"))
                    });
                    continue;
                };
                if let Err(e) = self.hands.make_share_dir(&to) {
                    emptying.update(false, |s| s.leave(format!("{path}: {e}")));
                    continue;
                }
                let moved = {
                    let _turn = self.moving.lock().unwrap();
                    let _one = self.one_file_moves(&stop);
                    let link_to = first.as_ref().map(|(_, p)| p.as_path());
                    self.hands
                        .move_one(&dir, &host_path(&to), &rel, link_to, true, &stop)
                };
                let keep = kept.elapsed() > KEEP_EVERY;
                if keep {
                    kept = Instant::now();
                }
                match moved {
                    Ok(crate::cache::Moved::Done(went)) => {
                        emptying.update(keep, |s| {
                            s.files += 1;
                            // Holes are not counted, as in the plan.
                            s.bytes += went.bytes.min(size);
                        });
                        followed.add(&host_path(&to), &rel, id, &went);
                        if id != (0, 0) && first.is_none() {
                            let at = targets.iter().find(|(_, p)| p.join(&share.name) == to);
                            if let Some((slot, _)) = at {
                                linked.insert(id, (*slot, host_path(&to).join(&rel)));
                            }
                        }
                    }
                    Ok(crate::cache::Moved::Skipped(why)) => {
                        if stop() {
                            return Pass::Stopped;
                        }
                        in_use |= why.ends_with("in use") || why.contains("changed while");
                        emptying.update(keep, |s| s.leave(format!("{}/{why}", share.name)));
                    }
                    // Removed by someone since it was listed.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        eprintln!("paritasd: emptying {}: {path}: {e}", s.disk);
                        emptying.update(keep, |s| s.leave(format!("{path}: {e}")));
                    }
                }
            }
            followed.go_along();
            // Folders left empty go too, once another disk has them, and
            // the share's own last.
            let own = PathBuf::new();
            for folder in folders.iter().chain([&own]) {
                if stop() {
                    return Pass::Stopped;
                }
                if !self.hands.is_empty(&dir, folder) {
                    continue;
                }
                match self.make_elsewhere(&s, share, &dir, &targets, folder) {
                    Ok(()) => {
                        let _ = self.hands.remove_folder(&dir, folder);
                    }
                    Err(e) => emptying.update(false, |s| {
                        s.leave(format!("{}/{}: {e}", share.name, folder.display()));
                    }),
                }
            }
        }
        self.clear_copies(&targets);
        emptying.update(true, |s| s.current = None);
        Pass::Done { in_use }
    }

    /// Notes that no more can be moved, and tells of it.
    fn end_emptying(&self) {
        let mut ended = None;
        self.options.emptying.update(true, |s| {
            s.phase = if s.left_count == 0 {
                Phase::Empty
            } else {
                Phase::Left
            };
            s.waiting = None;
            s.current = None;
            s.finished = Some(crate::notify::now());
            ended = Some(s.clone());
        });
        // Its folders are gone from the shares.
        self.sync_shares_quietly();
        let Some(s) = ended else { return };
        let disk = capitalise_first(&s.disk);
        let moved = format!(
            "{} file(s) ({}) were moved to the other disks",
            s.files,
            crate::notify::human_bytes(s.bytes)
        );
        eprintln!("paritasd: {}: {moved}, {} left", s.disk, s.left_count);
        if s.share.is_none() && self.is_converting(s.slot) {
            // Told of by who asked for it.
            return;
        }
        let notifier = &self.options.notifier;
        if let Some(share) = &s.share {
            let moved = format!(
                "{} file(s) ({}) were moved",
                s.files,
                crate::notify::human_bytes(s.bytes)
            );
            if s.phase == Phase::Empty {
                // Nothing is left to be ended by hand.
                if let Err(e) = self.options.emptying.set(None) {
                    eprintln!("paritasd: {e}");
                }
                notifier.notify(
                    crate::notify::Level::Info,
                    format!("The share {share} is where it belongs"),
                    format!("{moved}. None of its files is anywhere else any more."),
                );
            } else {
                notifier.notify(
                    crate::notify::Level::Warning,
                    format!("The share {share} was not moved wholly"),
                    format!(
                        "{moved}, and {} stay where they were: {}. They are in the share all the same. Close what uses them, and try again on the Shares page.",
                        s.left_count,
                        s.left[..s.left.len().min(5)].join("; ")
                    ),
                );
            }
            return;
        }
        if s.phase == Phase::Empty {
            notifier.notify(
                crate::notify::Level::Info,
                format!("{disk} is empty"),
                format!("{moved}. It gets no new files until you use it again."),
            );
            return;
        }
        notifier.notify(
            crate::notify::Level::Warning,
            format!("{disk} could not be emptied"),
            format!(
                "{moved}, and {} left on it: {}. It gets no new files: close what uses them and \
                 try again, or use the disk again.",
                s.left_count,
                s.left[..s.left.len().min(5)].join("; ")
            ),
        );
    }
}

impl Shared<'_> {
    /// Takes a data disk out of the array: out of the shares and unmounted
    /// first, then out of parity, in the background. If it cannot be, all
    /// is as it was.
    pub(super) fn take_out(
        &self,
        disk: &str,
        with_files: bool,
    ) -> std::result::Result<String, String> {
        let member = parse_member(disk)?;
        let name = member_name(member);
        let Member::Data(slot) = member else {
            return Err("only data disks can be taken out".into());
        };
        if !self.has_slot(slot) {
            return Err(format!("{name} is not a data disk of the array"));
        }
        if !self.ready.load(Ordering::SeqCst) {
            return Err(self.not_ready());
        }
        if self.stop.load(Ordering::SeqCst) || self.finished.load(Ordering::SeqCst) {
            return Err("the array is stopping".into());
        }
        self.whose(slot)
            .array
            .can_take_out(member)
            .map_err(|e| e.to_string())?;
        let emptying = self.emptying();
        if let Some(s) = emptying.as_ref().filter(|s| s.phase == Phase::Moving) {
            return Err(format!(
                "{} is being emptied: that has to end first",
                s.disk
            ));
        }
        if self.options.mover.is_running() || self.mover_wanted.load(Ordering::SeqCst) {
            return Err("the cache's mover is running: stop it, or wait for it, first".into());
        }
        if self.formatting.lock().unwrap().is_some() {
            return Err("a disk is being formatted: that has to end first".into());
        }
        let mounted = self.mounted_disks().into_iter().find(|(s, _)| *s == slot);
        if let Some((_, point)) = &mounted {
            if let Some(why) = self.guests_on(&name, &host_path(point)).first() {
                return Err(why.clone());
            }
            let empty = emptying
                .as_ref()
                .is_some_and(|s| s.slot == slot && s.phase == Phase::Empty);
            // Without parity the files of a missing disk are on that alone,
            // and stay there: nothing is lost with it.
            let away =
                !self.whose(slot).array.superblock().has_parity() && self.away(slot).is_some();
            if !empty && !with_files && !away {
                return Err(format!(
                    "{name} was not emptied: empty it first, or its files leave the shares with \
                     it (paritas remove --with-files)"
                ));
            }
        }
        let mut file = SharesFile::load(&self.shares_file)?;
        for share in &mut file.shares {
            let Some(disks) = &mut share.disks else {
                continue;
            };
            disks.retain(|d| *d != slot + 1);
            if disks.is_empty() {
                return Err(format!(
                    "the share {} may use {name} only: let it use another disk first",
                    share.name
                ));
            }
        }
        let _waiting = self.snapshots_wait();
        // Out of the shares, then unmounted: from here on it is put back
        // if anything fails.
        if !self.leaving.lock().unwrap().insert(slot) {
            return Err(format!("{name} is being taken out already"));
        }
        self.sync_shares_quietly();
        let devices = self.devices();
        let path = devices.iter().find(|(s, _)| *s == slot);
        let path = path.map(|(_, p)| p.clone()).unwrap_or_default();
        let gone = (|| {
            for point in crate::fs::mount_points(&device_name(&path)) {
                unmount_busy(&point)?;
            }
            self.let_go(slot, &path)?;
            self.whose(slot)
                .array
                .take_out(member)
                .map_err(|e| e.to_string())
        })();
        if let Err(e) = gone {
            self.leaving.lock().unwrap().remove(&slot);
            if mounted.is_some() {
                if let Err(e) = self.probe_and_mount(slot, &path) {
                    eprintln!("paritasd: {name} is not mounted again: {e}");
                }
            }
            self.sync_shares_quietly();
            return Err(e);
        }
        if let Some((_, point)) = &mounted {
            let _ = std::fs::remove_dir(host_path(point));
        }
        // No share asks for it by number, nor for a later disk that gets
        // the number.
        if let Err(e) = file.save(&self.shares_file) {
            eprintln!("paritasd: {e}");
        }
        if emptying.is_some_and(|s| s.slot == slot) {
            self.options.emptying.set(None)?;
        }
        eprintln!("paritasd: {name} is being taken out of the array");
        Ok(format!(
            "{name} is being taken out of the array, in the background; a notification tells \
             when it can be pulled out"
        ))
    }
}

/// What is at the top of a disk that is neither a share's nor Paritas's.
fn outside_shares(top: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(top)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let folder = e.file_type().is_ok_and(|t| t.is_dir());
            match name.as_str() {
                "lost+found" | ".paritas" | crate::cache::TEMP_DIR => None,
                crate::files::TRASH_DIR => Some("deleted files kept for Undo".into()),
                crate::snapshots::DIR => {
                    Some("earlier versions of files, which snapshots keep".into())
                }
                _ if folder && crate::shares::is_share_folder(&name) => None,
                _ => Some(name),
            }
        })
        .collect();
    found.sort();
    found.truncate(crate::cache::MAX_LISTED);
    found
}
