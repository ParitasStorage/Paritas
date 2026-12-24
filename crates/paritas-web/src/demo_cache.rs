//! The demo's cache: a 500 GB SSD holding what the media share wrote
//! today, and a mover that empties it in a few seconds, without disks.

use paritasd::cache::{CacheConfig, CacheStatus, MoverRun, MoverStatus};
use paritasd::health::{DiskHealth, HealthState};
use paritasd::mirror::{Half, MirrorStatus};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The demo's cache disk, and its partition.
pub const DISK: &str = "/dev/nvme1n1";
const BYTES: u64 = 500_000_000_000;
/// What waits for the mover at first: 37 GiB in 214 files.
const WAITING: u64 = 37 << 30;
const FILES: u64 = 214;
/// What shares kept on the cache hold.
const KEPT: u64 = 6 << 30;
/// How long the mover takes.
const RUN: Duration = Duration::from_secs(8);

struct State {
    /// The disk it is on, if there is a cache, and its model.
    disk: Option<PathBuf>,
    model: String,
    bytes: u64,
    config: CacheConfig,
    waiting: u64,
    /// The run going on: when it started (real and Unix time), and what
    /// it is to move.
    running: Option<(Instant, MoverRun, u64)>,
    last: Option<MoverRun>,
    stopping: bool,
    /// The second disk, if it is mirrored, and since when.
    mirror: Option<(PathBuf, Instant)>,
}

/// The demo's cache.
pub struct DemoCache(Mutex<State>);

impl std::fmt::Debug for DemoCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DemoCache")
    }
}

impl Default for DemoCache {
    fn default() -> DemoCache {
        let now = paritasd::check::now();
        DemoCache(Mutex::new(State {
            disk: Some(DISK.into()),
            model: "Demo SSD 500GB".into(),
            bytes: BYTES,
            config: CacheConfig::new("demo".into(), "xfs".into(), BYTES),
            waiting: WAITING,
            running: None,
            last: Some(MoverRun {
                started: now - 20 * 3600,
                finished: Some(now - 20 * 3600 + 1260),
                why: "schedule".into(),
                files: 96,
                bytes: 18 << 30,
                skipped: vec!["media/tv/recording.ts: in use".into()],
                skipped_count: 1,
                ..MoverRun::default()
            }),
            stopping: false,
            mirror: None,
        }))
    }
}

impl DemoCache {
    /// Ends a run whose time is up (or that was stopped).
    fn advance(state: &mut State) {
        let Some((at, run, total)) = &mut state.running else {
            return;
        };
        let done = (at.elapsed().as_secs_f64() / RUN.as_secs_f64()).min(1.0);
        let moved = (*total as f64 * done) as u64;
        run.bytes = moved;
        run.files = (FILES as f64 * done) as u64;
        run.current = Some(format!("media/films/film-{:03}.mkv", run.files + 1));
        if done >= 1.0 || state.stopping {
            let mut run = run.clone();
            run.current = None;
            run.finished = Some(paritasd::check::now());
            run.cancelled = state.stopping;
            state.waiting -= moved.min(state.waiting);
            state.running = None;
            state.stopping = false;
            state.last = Some(run);
        }
    }

    /// The disk the cache is on, if any.
    pub fn disk(&self) -> Option<PathBuf> {
        self.0.lock().unwrap().disk.clone()
    }

    /// Its state, as the server's status gives it.
    pub fn status(&self) -> Option<CacheStatus> {
        let mut state = self.0.lock().unwrap();
        Self::advance(&mut state);
        let disk = state.disk.clone()?;
        // A new cache starts empty.
        let kept = if disk == Path::new(DISK) { KEPT } else { 0 };
        let used = state.waiting + kept;
        Some(CacheStatus {
            config: Some(state.config.clone()),
            device: Some(partition(&disk)),
            disk: Some(disk),
            mount_point: Some("/mnt/cache".into()),
            space: Some(paritasd::fs::Space {
                bytes: state.bytes,
                used,
                free: state.bytes - used,
            }),
            error: None,
            health: Some(DiskHealth {
                state: HealthState::Ok,
                checked_at: 1_797_000_000,
                model: Some(state.model.clone()),
                rotational: Some(!state.model.contains("SSD")),
                smart_passed: Some(true),
                temperature: Some(41),
                power_on_hours: Some(3120),
                ..DiskHealth::default()
            }),
            unprotected_bytes: state.waiting,
            mover: MoverStatus {
                running: state.running.as_ref().map(|r| r.1.clone()),
                last: state.last.clone(),
            },
            trimmed: None,
            mirror: state.mirror.as_ref().map(|(disk, since)| {
                // Copied within some seconds, in the demo.
                let done = since.elapsed().as_secs_f64() / 6.0;
                let half = |disk: &Path, whole| Half {
                    disk: Some(disk.into()),
                    whole,
                    errors: 0,
                };
                MirrorStatus {
                    halves: vec![
                        half(state.disk.as_deref().unwrap_or(Path::new(DISK)), true),
                        half(disk, done >= 1.0),
                    ],
                    working: (done < 1.0)
                        .then(|| format!("copying to {}: {:.0}%", disk.display(), done * 100.0)),
                    problem: None,
                }
            }),
        })
    }

    /// Makes the cache on `disk`, of `bytes`, which the caller found
    /// usable; `blank` says whether it was blank.
    #[allow(clippy::too_many_arguments)]
    pub fn set(
        &self,
        disk: &Path,
        model: &str,
        bytes: u64,
        filesystem: Option<String>,
        blank: bool,
        erase: bool,
        mirror: Option<&Path>,
    ) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        if state.disk.is_some() {
            return Err("there is a cache already: remove it first (paritas cache remove)".into());
        }
        let fs = match mirror {
            Some(_) => "btrfs".into(),
            None => filesystem.unwrap_or_else(|| "xfs".into()),
        };
        if !["xfs", "btrfs", "ext4"].contains(&fs.as_str()) {
            return Err(format!(
                "cannot make a {fs} filesystem: use xfs, btrfs or ext4"
            ));
        }
        if !blank && !erase {
            return Err(format!(
                "{} is not blank: pass --erase to destroy its contents",
                disk.display()
            ));
        }
        state.disk = Some(disk.into());
        state.model = model.into();
        state.bytes = bytes;
        state.config = CacheConfig::new("demo".into(), fs.clone(), bytes);
        state.waiting = 0;
        state.last = None;
        state.mirror = mirror.map(|m| (m.into(), Instant::now()));
        Ok(format!(
            "{} is the cache ({fs}), mounted on /mnt/cache: shares set to use it (paritas \
             share set NAME --cache yes) write to it first",
            disk.display()
        ))
    }

    /// Mirrors it on `disk`, which the caller found usable.
    pub fn mirror(&self, disk: &Path, blank: bool, erase: bool) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        if state.disk.is_none() {
            return Err("there is no cache".into());
        }
        if state.config.filesystem != "btrfs" {
            return Err(format!(
                "only a cache with Btrfs can be mirrored, and this one has {}: move its files to \
                 the array, stop using it, and make it anew on two disks",
                state.config.filesystem
            ));
        }
        if !blank && !erase {
            return Err(format!(
                "{} is not blank: choose to erase it, or pick another disk",
                disk.display()
            ));
        }
        state.mirror = Some((disk.into(), Instant::now()));
        Ok(format!(
            "the cache is being mirrored on {}: `paritas cache show` follows it",
            disk.display()
        ))
    }

    /// The second disk, if it is mirrored.
    pub fn second_disk(&self) -> Option<PathBuf> {
        let state = self.0.lock().unwrap();
        state.disk.as_ref()?;
        state.mirror.as_ref().map(|(disk, _)| disk.clone())
    }

    /// Stops using it; `holding` names the shares whose files are on it,
    /// `kept` those of them whose files are kept there.
    pub fn remove(
        &self,
        force: bool,
        holding: &[String],
        kept: &[String],
    ) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        Self::advance(&mut state);
        if state.running.is_some() {
            return Err("the mover is running: stop it first (paritas cache mover stop)".into());
        }
        let Some(disk) = state.disk.clone() else {
            return Err("there is no cache".into());
        };
        if !force && !holding.is_empty() {
            return Err(paritasd::cache::holding_files(holding, kept));
        }
        state.disk = None;
        state.mirror = None;
        Ok(format!(
            "the cache is no longer used; its disk ({}) keeps its files",
            disk.display()
        ))
    }

    /// Whether shares' files are on it, beyond those kept there.
    pub fn waiting(&self) -> bool {
        let mut state = self.0.lock().unwrap();
        Self::advance(&mut state);
        state.waiting > 0
    }

    pub fn settings(
        &self,
        min_free: Option<u64>,
        mover_at: Option<String>,
    ) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        if state.disk.is_none() {
            return Err("there is no cache".into());
        }
        let mut said = Vec::new();
        if let Some(at) = mover_at {
            state.config.mover_at = if at == "off" {
                said.push("the mover runs only when asked".to_string());
                None
            } else {
                let (h, m) = paritasd::cache::parse_time(&at)?;
                said.push(format!("the mover runs every day at {h:02}:{m:02}"));
                Some(format!("{h:02}:{m:02}"))
            };
        }
        if let Some(free) = min_free {
            state.config.min_free = free;
            said.push(format!(
                "{} is kept free on the cache",
                paritasd::notify::human_bytes(free)
            ));
        }
        if said.is_empty() {
            return Ok("nothing changed".into());
        }
        Ok(said.join("; "))
    }

    pub fn mover(&self, action: &str) -> Result<String, String> {
        let mut state = self.0.lock().unwrap();
        Self::advance(&mut state);
        match action {
            "start" => {
                if state.disk.is_none() {
                    return Err("there is no cache".into());
                }
                if state.running.is_some() {
                    return Err("the mover is already running".into());
                }
                let run = MoverRun {
                    started: paritasd::check::now(),
                    why: "asked".into(),
                    ..MoverRun::default()
                };
                let total = state.waiting;
                state.running = Some((Instant::now(), run, total));
                Ok("the mover started, in the background: `paritas cache show` follows it".into())
            }
            "stop" => {
                if state.running.is_none() {
                    return Err("the mover is not running".into());
                }
                state.stopping = true;
                Ok("the mover stops after the file it is moving".into())
            }
            _ => Err(format!(
                "unknown mover action {action:?}: use start or stop"
            )),
        }
    }
}

/// A disk's first partition: nvme1n1 → nvme1n1p1, sdh → sdh1.
fn partition(disk: &Path) -> PathBuf {
    let s = disk.display().to_string();
    if s.ends_with(|c: char| c.is_ascii_digit()) {
        format!("{s}p1").into()
    } else {
        format!("{s}1").into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mover_empties_the_cache() {
        let cache = DemoCache::default();
        let s = cache.status().unwrap();
        assert_eq!(s.unprotected_bytes, WAITING);
        assert_eq!(s.device.unwrap(), Path::new("/dev/nvme1n1p1"));
        cache.mover("start").unwrap();
        assert!(cache.mover("start").unwrap_err().contains("already"));
        assert!(cache.status().unwrap().mover.running.is_some());
        cache.mover("stop").unwrap();
        let s = cache.status().unwrap();
        assert!(s.mover.running.is_none());
        assert!(s.mover.last.unwrap().cancelled);
        assert!(cache.remove(false, &[], &[]).is_ok());
        assert!(cache.status().is_none());
        assert!(
            cache
                .set(
                    Path::new("/dev/sdh"),
                    "HDD",
                    2_000_000_000_000,
                    None,
                    false,
                    false,
                    None,
                )
                .unwrap_err()
                .contains("not blank")
        );
        cache
            .set(
                Path::new("/dev/sdh"),
                "HDD",
                2_000_000_000_000,
                None,
                false,
                true,
                None,
            )
            .unwrap();
        assert_eq!(
            cache.status().unwrap().device.unwrap(),
            Path::new("/dev/sdh1")
        );
        assert!(cache.settings(None, Some("24:00".into())).is_err());
        cache.settings(Some(1 << 30), Some("off".into())).unwrap();
        assert_eq!(cache.status().unwrap().config.unwrap().mover_at, None);
    }
}
