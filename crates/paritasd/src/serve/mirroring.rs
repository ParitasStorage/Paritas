//! Keeping a mirrored cache whole while the array is served (see
//! [`crate::mirror`]): mounting it with the half that has everything, telling
//! when a disk is gone or has errors, and filling a disk that comes back, or
//! a new one, from the other.

use super::*;
use crate::cache::CacheConfig;
use crate::mirror::{self, Half, How, Mirror, MirrorStatus};
use crate::notify::Level;

/// How long the second disk is waited for at a start: USB disks come one by
/// one.
const WAIT: Duration = Duration::from_secs(30);
/// How often the disks are looked at, and how often their errors are.
const LOOK: Duration = Duration::from_secs(5);
const LOOK_ERRORS: Duration = Duration::from_secs(60);

/// What is known of the mirror now.
#[derive(Debug, Default)]
pub(super) struct Live {
    /// Its partitions as mounted, or last seen, with their IDs.
    parts: Vec<(PathBuf, String)>,
    /// A partition to fill, erased and ready.
    fill: Option<PathBuf>,
    working: Option<String>,
    problem: Option<String>,
    /// Errors counted on each partition, as last read.
    errors: Vec<(PathBuf, u64)>,
}

/// Looks after the mirror until the array stops.
pub(super) fn run(shared: &Shared<'_>) {
    let mut next = Instant::now() + LOOK;
    let mut next_errors = Instant::now() + LOOK;
    while !shared.finished.load(Ordering::SeqCst) {
        if Instant::now() >= next && !shared.stopping() && !shared.waiting() {
            next = Instant::now() + LOOK;
            let look_errors = Instant::now() >= next_errors;
            shared.mind_mirror(look_errors);
            if look_errors {
                next_errors = Instant::now() + LOOK_ERRORS;
            }
        }
        thread::sleep(Duration::from_millis(300));
    }
}

use crate::cache::present;

impl Shared<'_> {
    /// The mirror's record, if the cache is one.
    fn mirror_kept(&self) -> Option<(CacheConfig, Mirror)> {
        let config = self.cache_config()?;
        let mirror = config.mirror.clone()?;
        Some((config, mirror))
    }

    fn keep_mirror(&self, mirror: &Mirror) -> std::result::Result<(), String> {
        let mut file = SharesFile::load(&self.shares_file)?;
        let cache = file.cache.as_mut().ok_or("there is no cache")?;
        cache.mirror = Some(mirror.clone());
        file.save(&self.shares_file)
    }

    /// Keeps which encrypted partitions are the cache's.
    fn keep_encrypted(&self, parts: Vec<String>) -> std::result::Result<(), String> {
        let mut file = SharesFile::load(&self.shares_file)?;
        let cache = file.cache.as_mut().ok_or("there is no cache")?;
        if cache.encrypted == parts {
            return Ok(());
        }
        cache.encrypted = parts;
        file.save(&self.shares_file)
    }

    /// Mounts the mirrored cache on `point`: one of its partitions.
    pub(super) fn mount_mirror(
        &self,
        config: &CacheConfig,
        point: &Path,
    ) -> std::result::Result<PathBuf, String> {
        let mirror = config.mirror.clone().unwrap_or_default();
        let since = Instant::now();
        let parts = loop {
            self.open_parts(&config.encrypted);
            // Not one that another took the place of, and that is back.
            let parts = crate::pools::newest(mirror::parts(&config.uuid));
            let there = |id: &String| parts.iter().any(|p| p.id == *id);
            let mut wanted = mirror
                .ids
                .iter()
                .filter(|id| mirror.stale.as_ref() != Some(id));
            if wanted.all(there) || since.elapsed() > WAIT || self.stopping() {
                break parts;
            }
            thread::sleep(Duration::from_secs(1));
        };
        let (how, new) = mirror::how(&mirror, &parts)?;
        if new != mirror {
            // Before anything is written without the other half.
            self.keep_mirror(&new)?;
        }
        let mut live = Live::default();
        let device = match how {
            How::Both => {
                for part in &parts {
                    let _ = mirror::btrfs(&["device", "scan", &part.path.to_string_lossy()]);
                }
                live.parts = parts
                    .iter()
                    .map(|p| (p.path.clone(), p.id.clone()))
                    .collect();
                let first = parts[0].path.clone();
                crate::fs::mount(&first, point, &config.filesystem)?;
                first
            }
            How::One { good, erase } => {
                for part in &erase {
                    mirror::erase(part)?;
                    live.fill = Some(part.clone());
                }
                let id = parts
                    .iter()
                    .find(|p| p.path == good)
                    .map(|p| p.id.clone())
                    .unwrap_or_default();
                live.parts = vec![(good.clone(), id)];
                crate::fs::mount_with(&good, point, &config.filesystem, "noatime,degraded")?;
                if mirror.stale.is_none() {
                    self.tell_one_half();
                }
                good
            }
        };
        *self.mirror.lock().unwrap() = live;
        Ok(device)
    }

    fn tell_one_half(&self) {
        self.options.notifier.notify(
            Level::Alert,
            "The cache is on one disk only".to_string(),
            "The other disk of its mirror is gone. The cache goes on, but if this disk fails too, \
             the files on it are lost. Put the disk back, or mirror the cache on another \
             (Storage \u{203a} Cache)."
                .to_string(),
        );
    }

    /// The disks the cache is on, or is being copied to.
    pub(super) fn mirror_disks(&self) -> Vec<PathBuf> {
        let live = self.mirror.lock().unwrap();
        live.parts
            .iter()
            .map(|(p, _)| p)
            .chain(&live.fill)
            .filter_map(|p| crate::cache::whole_disk(p))
            .collect()
    }

    /// Its partitions.
    pub(super) fn mirror_parts(&self) -> Vec<PathBuf> {
        let live = self.mirror.lock().unwrap();
        live.parts
            .iter()
            .map(|(p, _)| p)
            .chain(&live.fill)
            .cloned()
            .collect()
    }

    /// The mirror, as shown.
    pub(super) fn mirror_status(&self, config: &CacheConfig) -> Option<MirrorStatus> {
        let mirror = config.mirror.as_ref()?;
        let live = self.mirror.lock().unwrap();
        let errors = |part: &PathBuf| {
            let found = live.errors.iter().find(|(p, _)| p == part);
            found.map_or(0, |(_, n)| *n)
        };
        let mut halves: Vec<Half> = live
            .parts
            .iter()
            .map(|(part, id)| Half {
                disk: crate::cache::whole_disk(part).filter(|_| present(part)),
                whole: present(part) && mirror.stale.as_ref() != Some(id),
                // Those of a disk that is gone say nothing.
                errors: if present(part) { errors(part) } else { 0 },
            })
            .collect();
        if halves.len() < 2 {
            halves.push(Half {
                disk: live.fill.as_deref().and_then(crate::cache::whole_disk),
                ..Half::default()
            });
        }
        // Also before it is begun with.
        let working = live.working.clone().or_else(|| {
            let wanted = mirror.uneven && live.problem.is_none();
            wanted.then(|| "putting everything on both disks".to_string())
        });
        Some(MirrorStatus {
            halves,
            working,
            problem: live.problem.clone(),
        })
    }

    /// Forgets what is known, once the cache is not used any more.
    pub(super) fn forget_mirror(&self) {
        *self.mirror.lock().unwrap() = Live::default();
    }

    /// Whether something is being copied or evened out, which holds the
    /// cache mounted.
    pub(super) fn mirror_busy(&self) -> bool {
        self.mirror.lock().unwrap().working.is_some()
    }

    fn working(&self, what: Option<String>) {
        self.mirror.lock().unwrap().working = what;
    }

    fn give_up(&self) -> bool {
        self.stopping() || self.finished.load(Ordering::SeqCst)
    }

    fn mind_mirror(&self, look_errors: bool) {
        let (Some((config, mirror)), Some(point)) = (self.mirror_kept(), self.cache_point()) else {
            return;
        };
        if mirror.stale.is_none() {
            // Is one gone?
            let gone = {
                let live = self.mirror.lock().unwrap();
                let mut gone = live.parts.iter().filter(|(p, _)| !present(p));
                match (gone.next(), gone.next()) {
                    (Some((_, id)), None) if live.parts.len() == 2 => Some(id.clone()),
                    _ => None,
                }
            };
            if let Some(id) = gone {
                let new = Mirror {
                    stale: Some(id),
                    ..mirror
                };
                if let Err(e) = self.keep_mirror(&new) {
                    eprintln!("paritasd: the cache's mirror: {e}");
                }
                self.tell_one_half();
                return;
            }
        }
        let asked = {
            let live = self.mirror.lock().unwrap();
            // One that failed is not tried again by itself.
            live.fill.clone().filter(|_| live.problem.is_none())
        };
        let result = if let Some(part) = asked {
            self.fill_mirror(&mirror, &part, &point)
        } else if let Some(stale) = &mirror.stale {
            // Back while the array runs: not used as it is, but filled anew.
            self.open_parts(&config.encrypted);
            let back = mirror::parts(&config.uuid)
                .into_iter()
                .find(|p| p.id == *stale)
                .map(|p| p.path);
            let known = |part: &PathBuf| {
                let live = self.mirror.lock().unwrap();
                live.parts.iter().any(|(p, _)| p == part) && present(part)
            };
            match back.filter(|part| !known(part)) {
                Some(part) => mirror::erase(&part).map(|()| {
                    let mut live = self.mirror.lock().unwrap();
                    (live.fill, live.problem) = (Some(part), None);
                }),
                None => Ok(()),
            }
        } else if mirror.uneven && self.mirror.lock().unwrap().problem.is_none() {
            self.even_mirror(&mirror, &point)
        } else {
            Ok(())
        };
        self.working(None);
        if let Err(e) = result {
            eprintln!("paritasd: the cache's mirror: {e}");
            self.mirror.lock().unwrap().problem = Some(e.clone());
            self.options.notifier.notify(
                Level::Warning,
                "The cache could not be mirrored".to_string(),
                format!("{e}. The cache goes on without (Storage \u{203a} Cache)."),
            );
        }
        if look_errors {
            self.look_at_mirror_errors(&point);
        }
    }

    fn look_at_mirror_errors(&self, point: &Path) {
        let at = point.to_string_lossy();
        let Ok(text) = mirror::btrfs(&["device", "stats", &at]) else {
            return;
        };
        let now = mirror::errors(&text);
        let (before, gone) = {
            let mut live = self.mirror.lock().unwrap();
            let gone = live.parts.iter().any(|(p, _)| !present(p));
            (std::mem::replace(&mut live.errors, now.clone()), gone)
        };
        // A disk that is gone has errors at every write: told of as gone.
        if before.is_empty() || gone {
            return;
        }
        for (part, n) in now {
            let was = before.iter().find(|(p, _)| *p == part).map_or(0, |e| e.1);
            if n > was && present(&part) {
                let disk = crate::cache::whole_disk(&part).unwrap_or(part);
                self.options.notifier.notify(
                    Level::Warning,
                    "A disk of the cache has errors".to_string(),
                    format!(
                        "{}: {} more since it was last looked at. The other disk has the files. \
                         Check its cable and its health; if it goes on, mirror the cache on \
                         another disk in its place (Storage \u{203a} Cache).",
                        disk.display(),
                        n - was
                    ),
                );
            }
        }
    }

    /// Runs `btrfs` with `args` to its end, looking at how far it is every
    /// second; if the array is to stop, `cancel` ends it. `false` then.
    fn btrfs_long(
        &self,
        args: &[&str],
        cancel: &[&str],
        look: impl Fn(),
    ) -> std::result::Result<bool, String> {
        let mut cancelled = false;
        let done = thread::scope(|s| {
            let work = s.spawn(|| mirror::btrfs(args));
            while !work.is_finished() {
                look();
                if self.give_up() {
                    cancelled = true;
                    let _ = mirror::btrfs(cancel);
                }
                thread::sleep(Duration::from_millis(500));
            }
            work.join().unwrap_or_else(|_| Err("it ended early".into()))
        });
        if cancelled {
            return Ok(false);
        }
        done.map(|_| true)
    }

    /// Fills `part` from the half that has everything.
    fn fill_mirror(
        &self,
        mirror: &Mirror,
        part: &Path,
        point: &Path,
    ) -> std::result::Result<(), String> {
        let at = point.to_string_lossy();
        let to = part.to_string_lossy();
        let disk = crate::cache::whole_disk(part).unwrap_or(part.into());
        let good = {
            let live = self.mirror.lock().unwrap();
            let good = live
                .parts
                .iter()
                .find(|(p, id)| present(p) && mirror.stale.as_ref() != Some(id));
            good.cloned().ok_or("the disk with its files is gone")?
        };
        let show =
            || mirror::btrfs(&["filesystem", "show", "--raw", &at]).map(|t| mirror::shown(&t));
        let old = show()?
            .iter()
            .find(|d| d.path.as_ref() != Some(&good.0))
            .ok_or("there is nothing for it to replace")?
            .number
            .to_string();
        eprintln!("paritasd: the cache is being copied to {}", disk.display());
        self.working(Some(format!("copying to {}", disk.display())));
        // One cut short by a power cut would go on with a disk that is not
        // filled any more.
        let _ = mirror::btrfs(&["replace", "cancel", &at]);
        let start = ["replace", "start", "-B", "-f", "-r", &old, &to, &at];
        let whole = self.btrfs_long(&start, &["replace", "cancel", &at], || {
            // Before it has begun, this is of the one before.
            let said = mirror::btrfs(&["replace", "status", "-1", &at]).unwrap_or_default();
            if let Some(done) = mirror::replaced(&said) {
                self.working(Some(format!("copying to {}: {done:.0}%", disk.display())));
            }
        })?;
        if !whole {
            // Begun again at the next start.
            return Ok(());
        }
        let now = show()?;
        let has = |p: &Path| now.iter().any(|d| d.path.as_deref() == Some(p));
        if now.len() != 2 || !has(&good.0) || !has(part) {
            return Err(format!("copying to {} did not end well", disk.display()));
        }
        let id = mirror::id_of(part).ok_or("the new half cannot be read")?;
        let new = Mirror {
            ids: vec![good.1.clone(), id.clone()],
            stale: None,
            uneven: true,
        };
        self.keep_mirror(&new)?;
        let its = [&good.0, &part.to_path_buf()].map(|p| crate::crypt::part_of(p));
        self.keep_encrypted(its.into_iter().flatten().collect())?;
        {
            let mut live = self.mirror.lock().unwrap();
            live.parts = vec![good, (part.into(), id)];
            live.fill = None;
            live.errors.clear();
        }
        self.even_mirror(&new, point)
    }

    /// Has everything on both disks: what was written while there was one is
    /// on that one only.
    fn even_mirror(&self, mirror: &Mirror, point: &Path) -> std::result::Result<(), String> {
        let at = point.to_string_lossy();
        self.working(Some("putting everything on both disks".into()));
        let start = [
            "balance",
            "start",
            "-dconvert=raid1,soft",
            "-mconvert=raid1,soft",
            &at,
        ];
        if !self.btrfs_long(&start, &["balance", "cancel", &at], || {})? {
            return Ok(());
        }
        let kinds = mirror::btrfs(&["filesystem", "df", &at])?;
        let single = kinds
            .lines()
            .any(|l| !l.starts_with("GlobalReserve") && l.contains(", single:"));
        if single {
            return Err(
                "some of the cache is still on one disk only: is there room on both?".into(),
            );
        }
        self.keep_mirror(&Mirror {
            uneven: false,
            ..mirror.clone()
        })?;
        self.options.notifier.notify(
            Level::Info,
            "The cache is mirrored".to_string(),
            "Everything on it is on both of its disks.".to_string(),
        );
        Ok(())
    }

    /// Mirrors the cache on `disk`: a cache on one disk, or one whose other
    /// disk is gone, or in place of `instead`.
    pub(super) fn mirror_on(
        &self,
        disk: &Path,
        instead: Option<&Path>,
        erase: bool,
    ) -> std::result::Result<String, String> {
        let config = self.cache_config().ok_or("there is no cache")?;
        let point = self.cache_point().ok_or("the cache is not mounted")?;
        if config.filesystem != "btrfs" {
            return Err(format!(
                "only a cache with Btrfs can be mirrored, and this one has {}: move its files to \
                 the array, stop using it, and make it anew on two disks",
                config.filesystem
            ));
        }
        if self.mirror_busy() {
            return Err("the cache is being mirrored already".into());
        }
        let members = self.array_disks();
        let mirror = config.mirror.clone();
        let old = instead.map(|i| std::fs::canonicalize(i).unwrap_or(i.into()));
        let disk = usable_disk(disk, erase, &members, &self.disks_beside())?;
        let at = point.to_string_lossy();
        let shown = mirror::shown(&mirror::btrfs(&["filesystem", "show", "--raw", &at])?);
        let encrypted = !config.encrypted.is_empty();
        let need = shown.iter().map(|d| d.bytes).max().unwrap_or(0);
        let need = need + locking::header_of(encrypted);
        let _keys = self.keys_stay();
        if encrypted {
            self.can_encrypt()?;
        }
        let prepare = || {
            let part = crate::cache::prepare_sized(&disk, Some(need))?;
            let part = self.encrypted_if(encrypted, part)?;
            if let Some(uuid) = crate::crypt::part_of(&part) {
                let mut file = SharesFile::load(&self.shares_file)?;
                let cache = file.cache.as_mut().ok_or("there is no cache")?;
                cache.encrypted.push(uuid);
                file.save(&self.shares_file)?;
            }
            Ok::<PathBuf, String>(part)
        };
        let room = BlockDevice::open(&disk, false).map_or(0, |d| crate::cache::room(&d));
        if room < need {
            return Err(format!(
                "{} is too small: it is {} MiB short of the cache's disk",
                disk.display(),
                (need - room).div_ceil(1 << 20)
            ));
        }
        let fill = |part: PathBuf| {
            let mut live = self.mirror.lock().unwrap();
            (live.fill, live.problem) = (Some(part), None);
        };
        match (&mirror, &old) {
            (Some(m), None) if m.stale.is_none() => {
                return Err(
                    "both disks of the cache are there: say which one to take out instead".into(),
                );
            }
            (None, Some(_)) => return Err("the cache is on one disk only".into()),
            (Some(m), Some(old)) => {
                let id = {
                    let live = self.mirror.lock().unwrap();
                    let is_it = |p: &Path| crate::cache::whole_disk(p).as_ref() == Some(old);
                    let part = live.parts.iter().find(|(p, _)| is_it(p));
                    part.map(|(_, id)| id.clone())
                };
                let id = id.ok_or(format!("{} is not a disk of the cache", old.display()))?;
                if m.uneven || m.stale.as_ref().is_some_and(|s| *s != id) {
                    return Err("some of the cache's files are on that disk only".into());
                }
                let part = prepare()?;
                self.keep_mirror(&Mirror {
                    stale: Some(id),
                    ..m.clone()
                })?;
                fill(part);
            }
            (Some(_), None) => fill(prepare()?),
            (None, None) => {
                let first = self.cache_found.lock().unwrap().0.clone();
                let first = first.ok_or("the cache's disk is not known")?;
                let id = mirror::id_of(&first).ok_or("the cache's disk cannot be read")?;
                let part = prepare()?;
                let to = part.to_string_lossy();
                mirror::btrfs(&["device", "add", "-f", &to, &at])?;
                let new = mirror::id_of(&part).ok_or("the new disk cannot be read")?;
                self.keep_mirror(&Mirror {
                    ids: vec![id.clone(), new.clone()],
                    stale: None,
                    uneven: true,
                })?;
                *self.mirror.lock().unwrap() = Live {
                    parts: vec![(first, id), (part, new)],
                    ..Live::default()
                };
            }
        }
        let said = format!(
            "the cache is being mirrored on {}: `paritas cache show` follows it",
            disk.display()
        );
        eprintln!("paritasd: {said}");
        Ok(said)
    }
}
