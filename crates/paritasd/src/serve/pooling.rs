//! Pools while the array is served (see [`crate::pools`]): mounting them with
//! the disks that have everything, telling when a disk is gone or has errors,
//! and what is done to them: disks added, changed and taken out, checks.

use super::*;
use crate::mirror;
use crate::notify::Level;
use crate::pools::{
    self, Checked, DiskStatus, Job, Pool, PoolAct, PoolDisk, PoolStatus, PoolsFile,
};

type Done<T = ()> = std::result::Result<T, String>;

/// How long disks are waited for at a start: USB disks come one by one.
const WAIT: Duration = Duration::from_secs(30);
/// How often the disks are looked at, and how often their errors are.
const LOOK: Duration = Duration::from_secs(5);
const LOOK_ERRORS: Duration = Duration::from_secs(60);
/// What is left unused at the end of each disk of a new pool, so that another
/// of nearly the same size can take its place.
const SPARE_ROOM: u64 = 64 << 20;

/// What is known of a pool now.
#[derive(Debug, Default)]
pub(super) struct Live {
    /// Its partitions as mounted, with their numbers.
    parts: Vec<(PathBuf, u32)>,
    /// Why it is not mounted.
    error: Option<String>,
    /// Set while it is unmounted on purpose: the shares do without it.
    hidden: bool,
    working: Option<String>,
    problem: Option<String>,
    /// Errors counted on each partition, as last read.
    errors: Vec<(PathBuf, u64)>,
    /// Whether it was told that too many disks are gone.
    told_broken: bool,
    /// Whether a thread is at work on it, and is to end that.
    busy: bool,
    end: bool,
    check_wanted: bool,
}

/// Looks after the pools until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    thread::scope(|s| {
        let mut next = Instant::now() + LOOK;
        let mut next_errors = Instant::now() + LOOK;
        while !shared.finished.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(300));
            if shared.stopping() || !shared.ready.load(Ordering::SeqCst) {
                continue;
            }
            if Instant::now() >= next {
                next = Instant::now() + LOOK;
                shared.close_what_is_over();
                let errors = Instant::now() >= next_errors;
                if errors {
                    next_errors = Instant::now() + LOOK_ERRORS;
                }
                for pool in shared.pools_kept().pools {
                    shared.mind_pool(&pool, errors);
                }
            }
            for pool in shared.pools_kept().pools {
                if let Some(work) = shared.pool_work(&pool) {
                    s.spawn(move || shared.work_on_pool(&pool.uuid, work));
                }
            }
        }
    });
}

/// What a thread does for a pool.
enum Work {
    Job(Job),
    Even,
    Check,
}

use crate::cache::present;

fn disk_of(part: &Path) -> PathBuf {
    crate::cache::whole_disk(part).unwrap_or(part.into())
}

/// Unmounts a pool that its shares are off already. What showed them may take a
/// moment to end: that is waited for, and nothing else.
fn unmount_soon(point: &Path) -> Done {
    let since = Instant::now();
    loop {
        let done = unmount_busy(point);
        let users = crate::fs::users_of(point);
        let ending = users.iter().all(|u| u.starts_with("mergerfs"));
        if done.is_ok() || !ending || since.elapsed() > Duration::from_secs(10) {
            return done;
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// How a pool is called in messages.
fn called(pool: &Pool) -> String {
    format!("the pool {}", pool.name)
}

impl Shared<'_> {
    fn pools_path(&self) -> PathBuf {
        pools::file_beside(&self.shares_file)
    }

    /// The pools that are set up.
    pub(super) fn pools_kept(&self) -> PoolsFile {
        PoolsFile::load(&self.pools_path()).unwrap_or_else(|e| {
            eprintln!("paritasd: {e}");
            PoolsFile::default()
        })
    }

    /// Changes what is kept of a pool.
    fn change_pool(&self, uuid: &str, change: impl FnOnce(&mut Pool)) -> Done<Pool> {
        let _one = self.pools_file.lock().unwrap();
        let mut file = PoolsFile::load(&self.pools_path())?;
        let pool = file.pools.iter_mut().find(|p| p.uuid == uuid);
        let pool = pool.ok_or("the pool is not there any more")?;
        let before = pool.clone();
        change(pool);
        let after = pool.clone();
        if after != before {
            file.save(&self.pools_path())?;
        }
        Ok(after)
    }

    fn live<T>(&self, uuid: &str, f: impl FnOnce(&mut Live) -> T) -> T {
        let mut all = self.pools.lock().unwrap();
        f(all.entry(uuid.to_owned()).or_default())
    }

    /// Where a pool is mounted, if it is, and may be used.
    pub(super) fn pool_point(&self, pool: &Pool) -> Option<PathBuf> {
        let point = pools::mount_point(self.mount_root.as_ref()?, &pool.name);
        let hidden = self.live(&pool.uuid, |l| l.hidden);
        (!hidden && crate::shares::is_mount_point(&point)).then_some(point)
    }

    /// The pools that are mounted, with where.
    pub(super) fn mounted_pools(&self) -> Vec<(Pool, PathBuf)> {
        let all = self.pools_kept().pools.into_iter();
        all.filter_map(|p| self.pool_point(&p).map(|at| (p, at)))
            .collect()
    }

    /// The pool that `share` belongs to, and where it is, if it is mounted.
    pub(super) fn pool_of(&self, share: &ShareConfig) -> Option<(Pool, PathBuf)> {
        let uuid = share.pool.as_ref()?;
        self.mounted_pools()
            .into_iter()
            .find(|(p, _)| p.uuid == *uuid)
    }

    /// The disks of the mounted pools, each with what it is called.
    pub(super) fn pool_disks(&self) -> Vec<(String, PathBuf)> {
        let mut out = Vec::new();
        for pool in self.pools_kept().pools {
            let parts = self.live(&pool.uuid, |l| l.parts.clone());
            for (part, number) in parts.into_iter().filter(|(p, _)| present(p)) {
                out.push((format!("{} {number}", pool.name), disk_of(&part)));
            }
        }
        out
    }

    /// Mounts the pools that are not yet.
    pub(super) fn mount_pools(&self, events: &mut impl FnMut(Event)) {
        let Some(root) = &self.mount_root else {
            return;
        };
        for pool in self.pools_kept().pools {
            let point = pools::mount_point(root, &pool.name);
            // Left by a server whose settings were others: its files are not
            // this pool's.
            if crate::shares::is_mount_point(&point)
                && pools::is_another(&point, &pool.uuid)
                && crate::fs::unmount_lazy(&point).is_ok()
            {
                eprintln!("paritasd: another pool was on {}", point.display());
            }
            if crate::shares::is_mount_point(&point) {
                // Of a server that died.
                if self.live(&pool.uuid, |l| l.parts.is_empty()) {
                    if let Err(e) = self.settle_pool(&pool.uuid, &point) {
                        eprintln!("paritasd: {}: {e}", called(&pool));
                    }
                }
                self.live(&pool.uuid, |l| l.error = None);
                continue;
            }
            match self.mount_pool(&pool, &point) {
                Ok(()) => {
                    eprintln!("paritasd: {} mounted on {}", called(&pool), point.display());
                    self.live(&pool.uuid, |l| l.error = None);
                }
                Err(e) => {
                    events(Event::Error(format!("{}: not mounted: {e}", called(&pool))));
                    let known = self.live(&pool.uuid, |l| l.error.replace(e.clone()));
                    if known.as_ref() != Some(&e) {
                        self.options.notifier.notify(
                            Level::Alert,
                            format!("The pool {} is not in use", pool.name),
                            format!("Its shares have no files now: {e}."),
                        );
                    }
                }
            }
        }
    }

    fn mount_pool(&self, pool: &Pool, point: &Path) -> Done {
        let since = Instant::now();
        let parts = loop {
            self.open_parts(&pool.encrypted_parts());
            let parts = mirror::parts(&pool.uuid);
            let mut wanted = pool
                .disks
                .iter()
                .filter(|d| !pool.stale.contains(&d.number));
            if wanted.all(|d| parts.iter().any(|p| p.id == d.id))
                || since.elapsed() > WAIT
                || self.stopping()
            {
                break parts;
            }
            thread::sleep(Duration::from_secs(1));
        };
        // For those who look why it is not mounted.
        let seen = parts.iter();
        let seen = seen.filter_map(|p| Some((p.path.clone(), pool.number_of(&p.id)?)));
        self.live(&pool.uuid, |l| l.parts = seen.collect());
        let (mut how, mut new) = pool.how(&parts)?;
        for (part, number) in &how.refill {
            // Kept before it is erased, or nobody would know that it is to be
            // filled.
            let id = pools::part_uuid(part).ok_or(format!("{} has no ID", part.display()))?;
            let filled = |j: &Job| matches!(j, Job::Fill { number: n, .. } if n == number);
            new.jobs.retain(|j| !filled(j));
            new.jobs.push(Job::Fill {
                part: id,
                number: *number,
            });
        }
        // Before anything is written without the others.
        self.change_pool(&pool.uuid, |p| *p = new.clone())?;
        for (part, _) in &how.refill {
            mirror::erase(part)?;
        }
        for part in &how.left_out {
            eprintln!(
                "paritasd: {} was a disk of {} before, and is not used",
                part.display(),
                called(pool)
            );
        }
        // One that was being filled may be away, which needs the same word.
        how.degraded |= new.jobs.iter().any(|j| matches!(j, Job::Fill { .. }));
        pools::mount(&how, point)?;
        self.settle_pool(&pool.uuid, point)?;
        if new.stale.len() > pool.stale.len() {
            self.tell_pool_disk_gone(&new);
        }
        Ok(())
    }

    /// Notes which disks a mounted pool has.
    fn settle_pool(&self, uuid: &str, point: &Path) -> Done<Pool> {
        let (there, gone) = pools::devices(point)?;
        let disks: Vec<PoolDisk> = there.iter().map(|(_, d)| d.clone()).collect();
        self.live(uuid, |l| {
            l.parts = there.into_iter().map(|(p, d)| (p, d.number)).collect();
        });
        self.change_pool(uuid, |p| p.settle(&disks, &gone))
    }

    fn tell_pool_disk_gone(&self, pool: &Pool) {
        let left = pool.spare().saturating_sub(pool.stale.len());
        let now = match left {
            0 => "if another fails now, its files are lost",
            _ => "another may fail without loss",
        };
        self.options.notifier.notify(
            Level::Alert,
            format!("A disk of the pool {} is gone", pool.name),
            format!(
                "The pool goes on without, but {now}. Put the disk back, or another in its place \
                 (Storage \u{203a} Pools)."
            ),
        );
    }

    /// Whether the pools are to be let go of.
    fn pool_gives_up(&self, uuid: &str) -> bool {
        self.stopping() || self.finished.load(Ordering::SeqCst) || self.live(uuid, |l| l.end)
    }

    fn pool_working(&self, uuid: &str, what: impl Into<Option<String>>) {
        let what = what.into();
        self.live(uuid, |l| l.working = what);
    }

    /// Whether something works on a pool, which holds it mounted.
    pub(super) fn pools_busy(&self) -> bool {
        self.pools.lock().unwrap().values().any(|l| l.busy)
    }

    /// Unmounts the pools, before stopping.
    pub(super) fn unmount_pools(&self) -> Done {
        let since = Instant::now();
        while self.pools_busy() && since.elapsed() < Duration::from_secs(30) {
            thread::sleep(Duration::from_millis(200));
        }
        for (_, point) in self.mounted_pools() {
            unmount_soon(&point)?;
        }
        // Those that changed meanwhile are looked at anew.
        for live in self.pools.lock().unwrap().values_mut() {
            live.parts.clear();
        }
        Ok(())
    }

    /// Mounts one that could not be when the array was started, once its disks
    /// are there.
    fn mount_pool_again(&self, pool: &Pool) {
        let waits = self.live(&pool.uuid, |l| l.error.is_some() && !l.hidden);
        if waits {
            self.open_parts(&pool.encrypted_parts());
        }
        let parts = match waits {
            true => mirror::parts(&pool.uuid),
            false => return,
        };
        let seen = self.live(&pool.uuid, |l| l.parts.len());
        if parts.len() <= seen || pool.how(&parts).is_err() {
            return;
        }
        // Not while it is renamed or deleted.
        let Ok(_one) = self.pool_act.try_lock() else {
            return;
        };
        self.mount_pools(&mut |_| {});
        if self.pool_point(pool).is_some() {
            self.sync_shares_quietly();
            self.start_guests_on(&pool.uuid);
            self.options.notifier.notify(
                Level::Info,
                format!("The pool {} is in use again", pool.name),
                "Its disks are back, and its shares have their files.",
            );
        }
    }

    /// Starts Docker and the machines that wait for this pool.
    fn start_guests_on(&self, uuid: &str) {
        let Some(root) = self.mount_root.clone() else {
            return;
        };
        let (docker, vms) = (self.options.docker.clone(), self.options.vms.clone());
        let its = |pool: Option<String>| pool.as_deref() == Some(uuid);
        let (for_docker, for_vms) = (its(docker.pool()), its(vms.pool()));
        let turn = Arc::clone(&self.options.guests);
        let _ = thread::Builder::new()
            .name("paritas-guests".into())
            .spawn(move || {
                let _turn = turn.lock().unwrap();
                if for_docker {
                    docker.array_started(&root);
                }
                if for_vms {
                    vms.array_started(&root);
                }
            });
    }

    /// Looks whether disks of a pool are gone, or back, and have errors.
    fn mind_pool(&self, pool: &Pool, look_errors: bool) {
        let Some(point) = self.pool_point(pool) else {
            self.mount_pool_again(pool);
            return;
        };
        let parts = self.live(&pool.uuid, |l| l.parts.clone());
        let gone: Vec<u32> = parts
            .iter()
            .filter(|(p, n)| !present(p) && !pool.stale.contains(n))
            .map(|(_, n)| *n)
            .collect();
        if !gone.is_empty() {
            if pool.stale.len() + gone.len() > pool.spare() {
                // All it has is not there any more: which one is behind does
                // not matter then.
                let told = self.live(&pool.uuid, |l| std::mem::replace(&mut l.told_broken, true));
                if !told {
                    self.options.notifier.notify(
                        Level::Alert,
                        format!("The pool {} cannot be used", pool.name),
                        "Too many of its disks are gone. Put them back, then stop the array and \
                         start it again.",
                    );
                }
                return;
            }
            let kept = self.change_pool(&pool.uuid, |p| {
                p.stale.extend(&gone);
                p.stale.sort_unstable();
            });
            match kept {
                Ok(pool) => self.tell_pool_disk_gone(&pool),
                Err(e) => eprintln!("paritasd: {}: {e}", called(pool)),
            }
            return;
        }
        if let Err(e) = self.take_back_pool_disks(pool, &parts) {
            eprintln!("paritasd: {}: {e}", called(pool));
            self.live(&pool.uuid, |l| l.problem = Some(e));
        }
        if look_errors {
            self.look_at_pool_errors(pool, &point, gone.is_empty() && pool.stale.is_empty());
        }
    }

    /// One that was away and is back is not used as it is, but filled anew.
    fn take_back_pool_disks(&self, pool: &Pool, mounted: &[(PathBuf, u32)]) -> Done {
        let waits = |n: &u32| {
            let has = |j: &Job| match j {
                Job::Fill { number, .. } | Job::TakeOut { number } => number == n,
                Job::Spread => false,
            };
            !pool.jobs.iter().any(has)
        };
        let wanted: Vec<u32> = pool.stale.iter().copied().filter(waits).collect();
        if wanted.is_empty() {
            return Ok(());
        }
        self.open_parts(&pool.encrypted_parts());
        for part in mirror::parts(&pool.uuid) {
            let number = pool.number_of(&part.id).filter(|n| wanted.contains(n));
            let used = mounted
                .iter()
                .any(|(p, n)| *p == part.path && present(p) && !pool.stale.contains(n));
            let Some(number) = number.filter(|_| !used) else {
                continue;
            };
            let id = pools::part_uuid(&part.path);
            let id = id.ok_or(format!("{} has no ID", part.path.display()))?;
            eprintln!(
                "paritasd: {} is back in {}, and filled again",
                part.path.display(),
                called(pool)
            );
            self.change_pool(&pool.uuid, |p| {
                p.jobs.push(Job::Fill { part: id, number });
            })?;
            mirror::erase(&part.path)?;
        }
        Ok(())
    }

    fn look_at_pool_errors(&self, pool: &Pool, point: &Path, tell: bool) {
        let Ok(text) = mirror::btrfs(&["device", "stats", &point.to_string_lossy()]) else {
            return;
        };
        let now = mirror::errors(&text);
        let before = self.live(&pool.uuid, |l| {
            std::mem::replace(&mut l.errors, now.clone())
        });
        // A disk that is gone has errors at every write: told of as gone.
        if before.is_empty() || !tell {
            return;
        }
        for (part, n) in now {
            let was = before.iter().find(|(p, _)| *p == part).map_or(n, |e| e.1);
            if n > was && present(&part) {
                self.options.notifier.notify(
                    Level::Warning,
                    format!("A disk of the pool {} has errors", pool.name),
                    format!(
                        "{}: {} more since it was last looked at. The others have the files. Check \
                         its cable and its health; if it goes on, put another in its place \
                         (Storage \u{203a} Pools).",
                        disk_of(&part).display(),
                        n - was
                    ),
                );
            }
        }
    }

    /// What is to be done for a pool now, if nothing is being done: it counts
    /// as busy from then on.
    fn pool_work(&self, pool: &Pool) -> Option<Work> {
        self.pool_point(pool)?;
        let checking = self
            .arrays()
            .iter()
            .any(|one| one.checks.book().running.is_some());
        self.live(&pool.uuid, |l| {
            if l.busy {
                return None;
            }
            // One that failed is not tried again by itself.
            let well = l.problem.is_none();
            let work = match pool.jobs.first() {
                Some(job) if well => Work::Job(job.clone()),
                None if well && pool.uneven && pool.stale.is_empty() => Work::Even,
                _ if l.check_wanted => Work::Check,
                None if pool.stale.is_empty() && !checking && pool.check_due(now_secs()) => {
                    Work::Check
                }
                _ => return None,
            };
            (l.busy, l.end) = (true, false);
            Some(work)
        })
    }

    fn work_on_pool(&self, uuid: &str, work: Work) {
        let result = match &work {
            Work::Job(job) => self.do_pool_job(uuid, job),
            Work::Even => self.even_pool(uuid),
            Work::Check => self.check_pool(uuid),
        };
        self.live(uuid, |l| {
            (l.busy, l.working) = (false, None);
            if let Err(e) = &result {
                l.problem = Some(e.clone());
            }
        });
        if let Err(e) = result {
            let name = self.pools_kept().get(uuid).map(|p| p.name.clone());
            let name = name.unwrap_or_default();
            eprintln!("paritasd: the pool {name}: {e}");
            self.options.notifier.notify(
                Level::Warning,
                format!("Work on the pool {name} did not end well"),
                format!("{e}. The pool goes on as it is (Storage \u{203a} Pools)."),
            );
        }
    }

    /// Runs `btrfs` with `args` to its end, looking at how far it is twice a
    /// second; if it is to end before, `cancel` ends it. `false` then.
    fn btrfs_for_pool(
        &self,
        uuid: &str,
        args: &[&str],
        cancel: &[&str],
        look: impl Fn(),
    ) -> Done<bool> {
        let mut cancelled = false;
        let done = thread::scope(|s| {
            let work = s.spawn(|| mirror::btrfs(args));
            while !work.is_finished() {
                look();
                if self.pool_gives_up(uuid) {
                    cancelled = true;
                    let _ = mirror::btrfs(cancel);
                }
                thread::sleep(Duration::from_millis(500));
            }
            work.join().unwrap_or_else(|_| Err("it ended early".into()))
        });
        match done {
            // It may have ended well all the same.
            Ok(_) => Ok(true),
            Err(_) if cancelled => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn kept_pool(&self, uuid: &str) -> Done<(Pool, PathBuf)> {
        let pool = self.pools_kept().get(uuid).cloned();
        let pool = pool.ok_or("the pool is not there any more")?;
        let point = self.pool_point(&pool).ok_or("it is not mounted")?;
        Ok((pool, point))
    }

    fn job_done(&self, uuid: &str, job: &Job) -> Done<Pool> {
        self.change_pool(uuid, |p| p.jobs.retain(|j| j != job))
    }

    /// Waits for what a server that died had begun. `false` if it is to end.
    fn pool_is_free(&self, uuid: &str, at: &str) -> bool {
        let mut ended = false;
        while pools::is_at_work(uuid) {
            if self.pool_gives_up(uuid) && !ended {
                ended = true;
                let cancels: [&[&str]; 3] = [
                    &["balance", "cancel", at],
                    &["replace", "cancel", at],
                    &["device", "remove", "cancel", at],
                ];
                for cancel in cancels {
                    let _ = mirror::btrfs(cancel);
                }
            }
            self.pool_working(uuid, "going on with what was begun before".to_string());
            thread::sleep(Duration::from_millis(500));
        }
        !self.pool_gives_up(uuid)
    }

    fn do_pool_job(&self, uuid: &str, job: &Job) -> Done {
        let (_, point) = self.kept_pool(uuid)?;
        let at = point.to_string_lossy().into_owned();
        if !self.pool_is_free(uuid, &at) {
            return Ok(());
        }
        let pool = self.settle_pool(uuid, &point)?;
        // Spreading that a power cut stopped is kept, and nothing else can be
        // done until it is given up: its own job begins it anew then.
        if *job != Job::Spread {
            let _ = mirror::btrfs(&["balance", "cancel", &at]);
        }
        match job {
            Job::Fill { part, number } => self.fill_pool_disk((&pool, &point), part, *number, job),
            Job::Spread => {
                self.pool_working(uuid, "spreading the files over its disks".to_string());
                let look = || {
                    let said = mirror::btrfs(&["balance", "status", &at]).unwrap_or_default();
                    if let Some(far) = pools::balanced(&said) {
                        let what = format!("spreading the files over its disks: {far:.0}%");
                        self.pool_working(uuid, what);
                    }
                };
                let cancel = ["balance", "cancel", &at];
                // One that was cut short goes on where it was.
                let resumed = self.btrfs_for_pool(uuid, &["balance", "resume", &at], &cancel, look);
                let whole = match resumed {
                    Ok(whole) => whole,
                    Err(_) => {
                        let start = ["balance", "start", "--full-balance", &at];
                        self.btrfs_for_pool(uuid, &start, &cancel, look)?
                    }
                };
                if whole {
                    self.job_done(uuid, job)?;
                    self.options.notifier.notify(
                        Level::Info,
                        format!("The pool {} uses all its disks", pool.name),
                        "Its files are spread over all of them.",
                    );
                }
                Ok(())
            }
            Job::TakeOut { number } => {
                let Some(disk) = pool.disks.iter().find(|d| d.number == *number) else {
                    return self.job_done(uuid, job).map(drop);
                };
                let what = match pool.stale.contains(number) {
                    true => "putting what was on the disk that is gone on the others".to_string(),
                    false => format!("putting what is on disk {number} on the others"),
                };
                self.pool_working(uuid, what.clone());
                let used = || {
                    let said = mirror::btrfs(&["filesystem", "show", "--raw", &at]).ok()?;
                    mirror::used_of(&said, *number)
                };
                let before = used().unwrap_or(0);
                let look = || {
                    if let Some(now) = used().filter(|n| *n < before) {
                        let far = (before - now) as f64 / before as f64 * 100.0;
                        self.pool_working(uuid, format!("{what}: {far:.0}%"));
                    }
                };
                let n = number.to_string();
                let remove = ["device", "remove", &n, &at];
                let cancel = ["device", "remove", "cancel", &at];
                let part = self.live(uuid, |l| {
                    let its = l.parts.iter().find(|(_, n)| n == number);
                    its.map(|(p, _)| p.clone())
                });
                if !self.btrfs_for_pool(uuid, &remove, &cancel, look)? {
                    return Ok(());
                }
                self.settle_pool(uuid, &point)?;
                self.job_done(uuid, job)?;
                let which = match part.filter(|p| present(p)) {
                    Some(part) => disk_of(&part).display().to_string(),
                    None => format!("The disk of {} GB", disk.bytes / 1_000_000_000),
                };
                self.options.notifier.notify(
                    Level::Info,
                    format!("A disk was taken out of the pool {}", pool.name),
                    format!("{which} is not needed by it any more: the others have everything."),
                );
                Ok(())
            }
        }
    }

    /// Fills the partition `part` in the place of the disk `number`.
    fn fill_pool_disk(
        &self,
        (pool, point): (&Pool, &Path),
        part: &str,
        number: u32,
        job: &Job,
    ) -> Done {
        let uuid = &pool.uuid;
        let at = point.to_string_lossy();
        let path = pools::part_called(part).ok_or(
            "the disk that was to be filled is gone: put it back in and start the array anew, or \
             choose another",
        )?;
        let (there, _) = pools::devices(point)?;
        let filled = |there: &[(PathBuf, PoolDisk)]| {
            let is = |(p, d): &(PathBuf, PoolDisk)| *p == path && d.number == number;
            there.iter().any(is)
        };
        let disk = disk_of(&path);
        // The server ended just after it was done, with nothing noted.
        if !filled(&there) {
            eprintln!("paritasd: {} is copied to {}", called(pool), disk.display());
            self.pool_working(uuid, format!("copying to {}", disk.display()));
            // One cut short goes on by itself when it is mounted, perhaps with
            // a disk that is not filled any more.
            let cancel = ["replace", "cancel", &at];
            let _ = mirror::btrfs(&cancel);
            let (n, to) = (number.to_string(), path.to_string_lossy());
            let start = ["replace", "start", "-B", "-f", "-r", &n, &to, &at];
            let whole = self.btrfs_for_pool(uuid, &start, &cancel, || {
                let said = mirror::btrfs(&["replace", "status", "-1", &at]).unwrap_or_default();
                if let Some(far) = mirror::replaced(&said) {
                    self.pool_working(uuid, format!("copying to {}: {far:.0}%", disk.display()));
                }
            })?;
            let (there, _) = pools::devices(point)?;
            if !filled(&there) {
                return match whole {
                    // Begun again at the next start.
                    false => Ok(()),
                    true => Err(format!("copying to {} did not end well", disk.display())),
                };
            }
        }
        // All of a larger disk.
        let all = format!("{number}:max");
        if let Err(e) = mirror::btrfs(&["filesystem", "resize", &all, &at]) {
            eprintln!("paritasd: {}: {e}", called(pool));
        }
        // What was written while there were too few disks is on one only:
        // noted together with the disk, which is not behind any more.
        let (there, gone) = pools::devices(point)?;
        let uneven = pools::is_uneven(point, pool.copies).unwrap_or(true);
        let disks: Vec<PoolDisk> = there.iter().map(|(_, d)| d.clone()).collect();
        self.live(uuid, |l| {
            l.parts = there.into_iter().map(|(p, d)| (p, d.number)).collect();
            l.errors.clear();
        });
        self.change_pool(uuid, |p| {
            p.stale.retain(|n| *n != number);
            p.settle(&disks, &gone);
            p.uneven |= uneven;
            p.jobs.retain(|j| j != job);
        })?;
        self.options.notifier.notify(
            Level::Info,
            format!("The pool {} has a disk more that is whole", pool.name),
            format!("{} has everything that it should.", disk.display()),
        );
        Ok(())
    }

    /// Has everything on as many disks as it should be.
    fn even_pool(&self, uuid: &str) -> Done {
        let (pool, point) = self.kept_pool(uuid)?;
        let at = point.to_string_lossy();
        let what = format!("putting everything on {} disks", pool.copies);
        self.pool_working(uuid, what.clone());
        let profile = pools::profile(pool.copies);
        let data = format!("-dconvert={profile},soft");
        let about = format!("-mconvert={profile},soft");
        if !self.pool_is_free(uuid, &at) {
            return Ok(());
        }
        let _ = mirror::btrfs(&["balance", "cancel", &at]);
        let start = ["balance", "start", &data, &about, &at];
        let whole = self.btrfs_for_pool(uuid, &start, &["balance", "cancel", &at], || {
            let said = mirror::btrfs(&["balance", "status", &at]).unwrap_or_default();
            if let Some(far) = pools::balanced(&said) {
                self.pool_working(uuid, format!("{what}: {far:.0}%"));
            }
        })?;
        if !whole {
            return Ok(());
        }
        if pools::is_uneven(&point, pool.copies)? {
            return Err(format!(
                "some of it is still on fewer than {} disks: is there room?",
                pool.copies
            ));
        }
        self.change_pool(uuid, |p| p.uneven = false)?;
        self.options.notifier.notify(
            Level::Info,
            format!("The pool {} is protected again", pool.name),
            format!("Everything in it is on {} disks.", pool.copies),
        );
        Ok(())
    }

    /// Reads everything, and has Btrfs put right what it can.
    fn check_pool(&self, uuid: &str) -> Done {
        self.live(uuid, |l| l.check_wanted = false);
        let (pool, point) = self.kept_pool(uuid)?;
        let at = point.to_string_lossy();
        self.pool_working(uuid, "checking everything in it".to_string());
        let status = || mirror::btrfs(&["scrub", "status", "--raw", &at]).unwrap_or_default();
        // One that a server that died had begun begins anew, to be followed.
        let _ = mirror::btrfs(&["scrub", "cancel", &at]);
        let start = ["scrub", "start", "-B", &at];
        let done = self.btrfs_for_pool(uuid, &start, &["scrub", "cancel", &at], || {
            if let (Some(far), ..) = pools::scrubbed(&status()) {
                self.pool_working(uuid, format!("checking everything in it: {far:.0}%"));
            }
        });
        if done == Ok(false) {
            return Ok(());
        }
        let said = status();
        // It also fails where something cannot be put right.
        if !said.contains("finished") {
            done?;
            return Err("the check did not end well".into());
        }
        let (_, corrected, lost) = pools::scrubbed(&said);
        let checked = Checked {
            at: now_secs(),
            corrected,
            lost,
        };
        self.change_pool(uuid, |p| p.checked = Some(checked))?;
        let (level, subject, text) = match (corrected, lost) {
            (0, 0) => (
                Level::Info,
                format!("The pool {} is in order", pool.name),
                "Everything in it was read, and is as it was written.".to_string(),
            ),
            (_, 0) => (
                Level::Warning,
                format!("The pool {} was put right", pool.name),
                format!(
                    "{corrected} blocks were not as they were written, and were put right from \
                     another disk. Look at the health of its disks (Storage \u{203a} Pools)."
                ),
            ),
            _ => (
                Level::Alert,
                format!("Files in the pool {} are damaged", pool.name),
                format!(
                    "{lost} blocks are wrong on every disk that has them, and {corrected} were \
                     put right. The system's log names the files: bring them back from a backup."
                ),
            ),
        };
        self.options.notifier.notify(level, subject, text);
        Ok(())
    }

    /// The pools, as shown, and those on connected disks that are not known.
    pub(super) fn list_pools(&self) -> Vec<PoolStatus> {
        let file = self.pools_kept();
        let shares = self.share_configs().unwrap_or_default();
        let health = self.options.health.lock().unwrap().clone();
        let mut out: Vec<PoolStatus> = file
            .pools
            .iter()
            .map(|pool| {
                let point = self.pool_point(pool);
                let belongs = |c: &ShareConfig| c.pool.as_ref() == Some(&pool.uuid);
                let its = shares.iter().filter(|(c, _)| belongs(c));
                self.live(&pool.uuid, |l| {
                    let disks: Vec<DiskStatus> = pool
                        .disks
                        .iter()
                        .map(|d| {
                            let part = l.parts.iter().find(|(_, n)| *n == d.number);
                            let part = part.map(|(p, _)| p).filter(|p| present(p));
                            let count = |p: &PathBuf| {
                                let found = l.errors.iter().find(|(at, _)| at == p);
                                found.map_or(0, |(_, n)| *n)
                            };
                            DiskStatus {
                                number: d.number,
                                disk: part.and_then(|p| crate::cache::whole_disk(p)),
                                bytes: d.bytes,
                                whole: part.is_some() && !pool.stale.contains(&d.number),
                                errors: part.map_or(0, count),
                                health: health.get(&format!("{} {}", pool.name, d.number)).cloned(),
                            }
                        })
                        .collect();
                    let without = disks.iter().filter(|d| !d.whole).count();
                    PoolStatus {
                        may_fail: match &point {
                            Some(_) => pool.spare().saturating_sub(without),
                            None => 0,
                        },
                        disks,
                        space: point.as_deref().and_then(crate::fs::space),
                        error: match (&point, &l.error) {
                            (Some(_), _) => None,
                            (None, Some(e)) => Some(e.clone()),
                            (None, None) => Some("not mounted yet".into()),
                        },
                        mount_point: point,
                        working: l.working.clone(),
                        problem: l.problem.clone(),
                        shares: its.map(|(c, _)| c.name.clone()).collect(),
                        pool: pool.clone(),
                        stranger: false,
                    }
                })
            })
            .collect();
        out.extend(pools::strangers(&file).into_iter().map(|(pool, parts)| {
            let disk = |p: &mirror::Part| DiskStatus {
                disk: crate::cache::whole_disk(&p.path),
                ..DiskStatus::default()
            };
            PoolStatus {
                pool,
                stranger: true,
                disks: parts.iter().map(disk).collect(),
                ..PoolStatus::default()
            }
        }));
        out
    }

    /// Whether a name is free for a pool: no pool has it, and no array.
    fn free_pool_name(&self, name: &str, but: Option<&str>) -> Done {
        pools::check_name(name)?;
        let file = PoolsFile::load(&self.pools_path())?;
        if file.get(name).is_some_and(|p| Some(p.uuid.as_str()) != but) {
            return Err(format!("there is a pool called {name} already"));
        }
        let arrays = crate::arrays::file_beside(&self.shares_file);
        let arrays = crate::arrays::ArraysFile::load(&arrays)?.arrays;
        if arrays.iter().any(|a| a.name.eq_ignore_ascii_case(name)) {
            return Err(format!("there is an array called {name} already"));
        }
        Ok(())
    }

    /// Does what is asked to the pool called `name`.
    pub(super) fn act_on_pool(&self, name: &str, act: &PoolAct) -> Done<String> {
        if self.mount_root.is_none() {
            return Err("pools need the disks mounted (paritas serve without --no-mount)".into());
        }
        if self.stopping() || self.finished.load(Ordering::SeqCst) {
            return Err("the array is stopping".into());
        }
        if !self.ready.load(Ordering::SeqCst) {
            return Err("the array is starting: try again in a moment".into());
        }
        // One at a time: two could take the same disk.
        let _one = self.pool_act.lock().unwrap();
        let _keys = self.keys_stay();
        match act {
            PoolAct::Create {
                disks,
                copies,
                erase,
                encrypt,
            } => return self.create_pool(name, disks, (*copies, *erase, *encrypt)),
            PoolAct::Adopt => return self.adopt_pool(name),
            _ => {}
        }
        let file = PoolsFile::load(&self.pools_path())?;
        let pool = file.get(name).cloned();
        let pool = pool.ok_or_else(|| format!("there is no pool {name}"))?;
        let uuid = pool.uuid.as_str();
        // What changes nothing on its disks.
        match act {
            PoolAct::CheckEvery { days } => {
                self.change_pool(uuid, |p| p.check_every = *days)?;
                return Ok(match days {
                    0 => format!("{} is checked only when asked", called(&pool)),
                    n => format!("{} is checked every {n} days", called(&pool)),
                });
            }
            PoolAct::Stop => {
                let was = self.live(uuid, |l| {
                    l.end = l.busy;
                    l.check_wanted = false;
                    l.busy
                });
                if !was && pool.jobs.is_empty() {
                    return Err(format!("nothing is being done to {}", called(&pool)));
                }
                // A disk that is behind has to be filled at some time: that is
                // put off, not forgotten.
                let drop = |j: &Job| match j {
                    Job::Spread => true,
                    Job::TakeOut { .. } => true,
                    Job::Fill { number, .. } => !pool.stale.contains(number),
                };
                self.change_pool(uuid, |p| p.jobs.retain(|j| !drop(j)))?;
                return Ok(format!("what is being done to {} ends", called(&pool)));
            }
            _ => {}
        }
        let point = self
            .pool_point(&pool)
            .ok_or_else(|| format!("{} is not mounted", called(&pool)))?;
        if self.live(uuid, |l| l.busy) {
            return Err(format!(
                "{} is being worked on: wait until that is done, or stop it",
                called(&pool)
            ));
        }
        // Asked for anew: what failed before is tried again too.
        self.live(uuid, |l| l.problem = None);
        match act {
            PoolAct::Check => {
                self.live(uuid, |l| l.check_wanted = true);
                Ok(format!(
                    "{} is being checked, and can be used meanwhile",
                    called(&pool)
                ))
            }
            PoolAct::Add { disk, erase } => self.add_to_pool(&pool, &point, disk, *erase),
            PoolAct::Replace {
                number,
                disk,
                erase,
            } => self.replace_in_pool(&pool, *number, disk, *erase),
            PoolAct::TakeOut { number } => self.take_out_of_pool(&pool, &point, *number),
            PoolAct::Rename { to } => self.rename_pool(&pool, &point, to),
            PoolAct::Delete { confirm } => self.delete_pool(&pool, &point, confirm),
            _ => Err("that is not done to a pool".into()),
        }
    }

    fn create_pool(
        &self,
        name: &str,
        disks: &[PathBuf],
        (copies, erase, encrypt): (u8, bool, bool),
    ) -> Done<String> {
        self.free_pool_name(name, None)?;
        if !(2..=3).contains(&copies) {
            return Err("a pool keeps everything on 2 or 3 disks".into());
        }
        if disks.len() < usize::from(copies) {
            return Err(format!(
                "everything on {copies} disks needs at least {copies} disks"
            ));
        }
        if encrypt {
            self.can_encrypt()?;
        }
        // All of them are looked at before the first is written to.
        let spare = self.disks_beside();
        let mut chosen: Vec<PathBuf> = Vec::new();
        for disk in disks {
            let disk = usable_disk(disk, erase, &self.array_disks(), &spare)?;
            if chosen.contains(&disk) {
                return Err(format!("{} was given twice", disk.display()));
            }
            chosen.push(disk);
        }
        let words: Vec<String> = chosen.iter().map(|d| d.display().to_string()).collect();
        let words = crate::names::list(&words);
        eprintln!("paritasd: making the pool {name} on {words}");
        let mut parts = Vec::new();
        for disk in &chosen {
            let room = BlockDevice::open(disk, false).map_or(0, |d| crate::cache::room(&d));
            let bytes = room.saturating_sub(SPARE_ROOM).max(1 << 30);
            let name = pools::PARTITION_NAME;
            let part = crate::cache::prepare_named(disk, Some(bytes), name)?;
            parts.push(self.encrypted_if(encrypt, part)?);
        }
        pools::make(name, copies, &parts)?;
        self.disks.forget();
        let pool = Pool {
            uuid: crate::cache::uuid_of(&parts[0])?,
            name: name.into(),
            copies,
            encrypted: encrypt,
            check_every: pools::CHECK_EVERY,
            since: now_secs(),
            ..Pool::default()
        };
        self.take_in_pool(pool, &parts)?;
        Ok(format!(
            "the pool {name} was made on {words}: shares can be put there (paritas share set NAME \
             --pool \"{name}\")"
        ))
    }

    /// Mounts a pool that is not kept yet on `parts`, and keeps it.
    fn take_in_pool(&self, mut pool: Pool, parts: &[PathBuf]) -> Done {
        let root = self.mount_root.as_ref().ok_or("nothing is mounted here")?;
        let point = pools::mount_point(root, &pool.name);
        let how = pools::How {
            with: parts.to_vec(),
            ..Default::default()
        };
        pools::mount(&how, &point)?;
        let kept = (|| {
            if pool.copies == 0 {
                pool.copies = pools::copies_on(&point)?;
            }
            let (there, gone) = pools::devices(&point)?;
            if !gone.is_empty() {
                return Err("not all its disks are there".to_string());
            }
            pool.disks = there.iter().map(|(_, d)| d.clone()).collect();
            pool.uneven = pools::is_uneven(&point, pool.copies)?;
            let _one = self.pools_file.lock().unwrap();
            let mut file = PoolsFile::load(&self.pools_path())?;
            file.pools.push(pool.clone());
            file.pools.sort_by(|a, b| a.name.cmp(&b.name));
            file.save(&self.pools_path())?;
            Ok(there)
        })();
        let there = kept.inspect_err(|_| drop(crate::fs::unmount(&point)))?;
        self.live(&pool.uuid, |l| {
            *l = Live {
                parts: there.into_iter().map(|(p, d)| (p, d.number)).collect(),
                ..Live::default()
            };
        });
        self.sync_shares_quietly();
        Ok(())
    }

    /// Takes in a pool that is on connected disks and not known here.
    fn adopt_pool(&self, name: &str) -> Done<String> {
        let all = pools::strangers(&PoolsFile::load(&self.pools_path())?);
        let is = |p: &Pool| p.uuid == name || p.name.eq_ignore_ascii_case(name);
        let mut its = all.into_iter().filter(|(p, _)| is(p));
        let (mut pool, parts) = its
            .next()
            .ok_or_else(|| format!("no pool {name} that is not known here is on the disks"))?;
        if its.next().is_some() {
            return Err(format!(
                "there are several pools called {name}: give the one's UUID"
            ));
        }
        self.free_pool_name(&pool.name, None)?;
        let newest = parts.iter().map(|p| p.generation).max().unwrap_or(0);
        if let Some(old) = parts.iter().find(|p| p.generation + 1 < newest) {
            return Err(format!(
                "{} has older files than the others: take it out first, and add it as a new disk \
                 later",
                old.path.display()
            ));
        }
        let paths: Vec<PathBuf> = parts.into_iter().map(|p| p.path).collect();
        pool.since = now_secs();
        let called = pool.name.clone();
        self.take_in_pool(pool, &paths)
            .map_err(|e| format!("the pool {called} was not taken in: {e}"))?;
        Ok(format!("the pool {called} is in use, with its shares"))
    }

    fn add_to_pool(&self, pool: &Pool, point: &Path, disk: &Path, erase: bool) -> Done<String> {
        if !pool.stale.is_empty() {
            return Err(format!(
                "a disk of {} is gone: put the new one in its place instead",
                called(pool)
            ));
        }
        let disk = usable_disk(disk, erase, &self.array_disks(), &self.disks_beside())?;
        let room = BlockDevice::open(&disk, false).map_or(0, |d| crate::cache::room(&d));
        let bytes = room.saturating_sub(SPARE_ROOM).max(1 << 30);
        if pool.encrypted {
            self.can_encrypt()?;
        }
        let part = crate::cache::prepare_named(&disk, Some(bytes), pools::PARTITION_NAME)?;
        let part = self.encrypted_if(pool.encrypted, part)?;
        self.disks.forget();
        let at = point.to_string_lossy();
        mirror::btrfs(&["device", "add", "-f", &part.to_string_lossy(), &at])?;
        self.settle_pool(&pool.uuid, point)?;
        self.change_pool(&pool.uuid, |p| {
            if !p.jobs.contains(&Job::Spread) {
                p.jobs.push(Job::Spread);
            }
        })?;
        Ok(format!(
            "{} is a disk of {}: its files are being spread over all disks, and can be used \
             meanwhile",
            disk.display(),
            called(pool)
        ))
    }

    fn replace_in_pool(&self, pool: &Pool, number: u32, disk: &Path, erase: bool) -> Done<String> {
        let old = pool.disks.iter().find(|d| d.number == number);
        let old = old.ok_or_else(|| format!("{} has no disk {number}", called(pool)))?;
        if pool.uneven && pool.stale.is_empty() {
            return Err(
                "some of its files are on one disk only yet: wait until it is in order".into(),
            );
        }
        let disk = usable_disk(disk, erase, &self.array_disks(), &self.disks_beside())?;
        let room = BlockDevice::open(&disk, false).map_or(0, |d| crate::cache::room(&d));
        let need = old.bytes + locking::header_of(pool.encrypted);
        if room < need {
            return Err(format!(
                "{} is too small: it is {} MiB short of the one it is to take the place of",
                disk.display(),
                (need - room).div_ceil(1 << 20)
            ));
        }
        let bytes = room.saturating_sub(SPARE_ROOM).max(need);
        if pool.encrypted {
            self.can_encrypt()?;
        }
        let part = crate::cache::prepare_named(&disk, Some(bytes), pools::PARTITION_NAME)?;
        let part = self.encrypted_if(pool.encrypted, part)?;
        self.disks.forget();
        let id = pools::part_uuid(&part).ok_or("the new disk cannot be read")?;
        let about = |j: &Job| match j {
            Job::Fill { number: n, .. } | Job::TakeOut { number: n } => *n == number,
            Job::Spread => false,
        };
        self.change_pool(&pool.uuid, |p| {
            p.jobs.retain(|j| !about(j));
            p.jobs.insert(0, Job::Fill { part: id, number });
        })?;
        Ok(format!(
            "{} is being filled, in the place of disk {number} of {}, which can be used meanwhile",
            disk.display(),
            called(pool)
        ))
    }

    fn take_out_of_pool(&self, pool: &Pool, point: &Path, number: u32) -> Done<String> {
        if !pool.disks.iter().any(|d| d.number == number) {
            return Err(format!("{} has no disk {number}", called(pool)));
        }
        let rest = pool.disks.iter().filter(|d| d.number != number);
        if rest.clone().any(|d| pool.stale.contains(&d.number)) {
            return Err("another of its disks is gone: see to that one first".into());
        }
        let sizes: Vec<u64> = rest.map(|d| d.bytes).collect();
        if sizes.len() < usize::from(pool.copies) {
            return Err(format!(
                "{} keeps everything on {} disks, and would have fewer: put another in its place \
                 instead",
                called(pool),
                pool.copies
            ));
        }
        let used = crate::fs::space(point).map_or(0, |s| s.bytes.saturating_sub(s.free));
        // Btrfs needs some room to move things.
        let need = used + used / 50 + (1 << 30);
        if pools::usable(&sizes, pool.copies) < need {
            return Err(format!(
                "its files do not fit on the others: {} GB are in use",
                used / 1_000_000_000
            ));
        }
        self.change_pool(&pool.uuid, |p| {
            p.jobs
                .retain(|j| !matches!(j, Job::Fill { number: n, .. } if *n == number));
            p.jobs.push(Job::TakeOut { number });
        })?;
        Ok(format!(
            "what is on disk {number} of {} is being put on the others: it can be used meanwhile",
            called(pool)
        ))
    }

    /// Unmounts a pool, out of its shares first. It is back in them if it is in
    /// use.
    fn release_pool(&self, pool: &Pool, point: &Path) -> Done {
        let _waiting = self.snapshots_wait();
        self.live(&pool.uuid, |l| l.hidden = true);
        self.sync_shares_quietly();
        unmount_soon(point).inspect_err(|_| {
            self.live(&pool.uuid, |l| l.hidden = false);
            self.sync_shares_quietly();
        })
    }

    fn rename_pool(&self, pool: &Pool, point: &Path, to: &str) -> Done<String> {
        if to == pool.name {
            return Err(format!("it is called {to} already"));
        }
        self.free_pool_name(to, Some(&pool.uuid))?;
        let at = point.to_string_lossy();
        self.release_pool(pool, point)?;
        let done = self.change_pool(&pool.uuid, |p| p.name = to.into());
        let _ = std::fs::remove_dir(crate::shares::host_path(point));
        let mut problems = Vec::new();
        self.live(&pool.uuid, |l| {
            l.hidden = false;
            l.parts.clear();
        });
        self.mount_pools(&mut |e| {
            if let Event::Error(e) = e {
                problems.push(e);
            }
        });
        self.sync_shares_quietly();
        done?;
        if !problems.is_empty() {
            return Err(problems.join("; "));
        }
        // For a server that does not know it.
        let now = pools::mount_point(self.mount_root.as_ref().ok_or("not mounted")?, to);
        if let Err(e) = mirror::btrfs(&["filesystem", "label", &now.to_string_lossy(), to]) {
            eprintln!("paritasd: {at}: {e}");
        }
        Ok(format!("the pool {} is called {to} now", pool.name))
    }

    fn delete_pool(&self, pool: &Pool, point: &Path, confirm: &str) -> Done<String> {
        if confirm != pool.name {
            return Err(format!(
                "to delete it with everything on it, give its name: {}",
                pool.name
            ));
        }
        let shares = self.share_configs()?;
        let its: Vec<String> = shares
            .iter()
            .filter(|(c, _)| c.pool.as_ref() == Some(&pool.uuid))
            .map(|(c, _)| c.name.clone())
            .collect();
        if !its.is_empty() {
            return Err(format!(
                "shares are in it: {}. Move them to an array, or delete them, first",
                its.join(", ")
            ));
        }
        let called = format!("the pool {}", pool.name);
        if let Some(why) = self
            .guests_on(&called, &crate::shares::host_path(point))
            .first()
        {
            return Err(why.clone());
        }
        let parts = self.live(&pool.uuid, |l| l.parts.clone());
        self.release_pool(pool, point)?;
        // Forgotten first: one that is half erased is no pool.
        {
            let _one = self.pools_file.lock().unwrap();
            let mut file = PoolsFile::load(&self.pools_path())?;
            file.pools.retain(|p| p.uuid != pool.uuid);
            file.save(&self.pools_path())?;
        }
        self.pools.lock().unwrap().remove(&pool.uuid);
        let _ = std::fs::remove_dir(crate::shares::host_path(point));
        let mut problems = Vec::new();
        for (part, _) in parts.iter().filter(|(p, _)| present(p)) {
            let erased = mirror::erase(part).and_then(|()| {
                let disk = disk_of(part);
                let under = self.close_part(part)?;
                if let Some(under) = under {
                    // Its keys, without which nobody reads the rest.
                    let dev = BlockDevice::open(&under, true).map_err(|e| e.to_string())?;
                    dev.zero(0, crate::crypt::DATA_OFFSET)
                        .map_err(|e| e.to_string())?;
                }
                let dev = BlockDevice::open(&disk, true).map_err(|e| e.to_string())?;
                crate::erase::wipe(&dev, &crate::erase::partitions(&disk))
                    .map_err(|e| e.to_string())?;
                dev.reread_partitions().map_err(|e| e.to_string())
            });
            if let Err(e) = erased {
                problems.push(format!("{} was not erased: {e}", disk_of(part).display()));
            }
        }
        self.disks.forget();
        self.sync_shares_quietly();
        match problems.is_empty() {
            true => Ok(format!(
                "the pool {} is deleted, and its disks are blank",
                pool.name
            )),
            false => Err(format!(
                "the pool {} is deleted, but {}",
                pool.name,
                problems.join("; ")
            )),
        }
    }
}
