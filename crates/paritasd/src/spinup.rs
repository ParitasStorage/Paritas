//! Spinning disks up in turn: a disk takes about three times its usual power
//! while its platters come up to speed, for ten seconds or so. Many at once,
//! as for a parity check after a quiet night, can be more than a power supply
//! gives.
//!
//! A sleeping disk spins up at its first read or write, and all of those to
//! the array's disks go through [`crate::device::BlockDevice`]. So the first
//! one after a pause asks the disk whether it sleeps, and if it does, waits in
//! a queue here until its turn comes: when fewer than so many disks are coming
//! up, and what the server takes with one more stays under the limit.
//!
//! **A limit never keeps a file from being read:** while no other disk is
//! coming up, the next one goes ahead, whatever the limit says. It makes them
//! wait for each other, no more; what is over it is told of.
//!
//! What the server takes is reckoned: so much for the server, for each disk
//! that spins and for each that comes up. If a UPS feeds nothing but this
//! server, what it measures counts where it is more.
//!
//! When the server is switched on, its disks come up before any of this runs:
//! only the controller, or a jumper or setting of the disks themselves (power-up
//! in standby), can have those wait for each other.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// A disk used within this time is not asked whether it sleeps.
pub const AWAKE_FOR: Duration = Duration::from_secs(30);
/// Nobody waits longer than this, whatever happens to those before.
const LONGEST: Duration = Duration::from_secs(600);

fn base() -> u32 {
    40
}
fn spinning() -> u32 {
    8
}
fn starting() -> u32 {
    25
}

/// What the user chooses.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpinUpSettings {
    /// How many disks may come up at a time; 0 for as many as are asked for.
    #[serde(default)]
    pub at_once: u32,
    /// The most the server is to take, in watts, as far as waiting helps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// From how many watts on it is told of.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<u32>,
    /// What the server takes without its disks, in watts.
    #[serde(default = "base")]
    pub base: u32,
    /// What a disk takes that spins.
    #[serde(default = "spinning")]
    pub spinning: u32,
    /// What a disk takes that comes up.
    #[serde(default = "starting")]
    pub starting: u32,
    /// The UPS feeds this server alone: what it measures counts.
    #[serde(default)]
    pub ups: bool,
}

impl Default for SpinUpSettings {
    fn default() -> SpinUpSettings {
        SpinUpSettings {
            at_once: 0,
            limit: None,
            warn: None,
            base: base(),
            spinning: spinning(),
            starting: starting(),
            ups: false,
        }
    }
}

impl SpinUpSettings {
    /// Checks what was given.
    pub fn check(&self) -> Result<(), String> {
        let watts = [Some(self.base), self.limit, self.warn];
        if watts.iter().flatten().any(|w| *w > 5000) {
            return Err("give at most 5000 watts".into());
        }
        if self.limit == Some(0) || self.warn == Some(0) {
            return Err("give 1 watt or more, or nothing for no limit".into());
        }
        if self.at_once > 64 {
            return Err("at most 64 disks at a time: 0 is for all that are asked for".into());
        }
        if !(1..=100).contains(&self.spinning) || !(1..=100).contains(&self.starting) {
            return Err("a disk takes 1 to 100 watts".into());
        }
        if self.starting < self.spinning {
            return Err("a disk takes more while it comes up than while it spins".into());
        }
        Ok(())
    }

    /// Whether any disk ever waits.
    fn waits(&self) -> bool {
        self.at_once > 0 || self.limit.is_some()
    }
}

/// How it is.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpinUpInfo {
    /// What is chosen.
    pub settings: SpinUpSettings,
    /// How many disks spin.
    #[serde(default)]
    pub spinning: u32,
    /// How many come up now.
    #[serde(default)]
    pub starting: u32,
    /// How many wait for their turn.
    #[serde(default)]
    pub waiting: u32,
    /// What the server takes now, as reckoned, in watts.
    #[serde(default)]
    pub watts: u32,
    /// What it takes with all of its disks spinning, and one of them coming
    /// up: a limit below that is passed at times.
    #[serde(default)]
    pub most: u32,
    /// What the UPS measures, if it counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured: Option<u32>,
}

/// What a disk does, as far as is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disk {
    Sleeps,
    Spins,
    Starts,
}

#[derive(Debug, Default)]
struct State {
    settings: SpinUpSettings,
    disks: BTreeMap<PathBuf, Disk>,
    /// Those waiting, the first one first, each with its disk.
    queue: VecDeque<(u64, PathBuf)>,
    next: u64,
    measured: Option<u32>,
}

impl State {
    fn count(&self, what: Disk) -> u32 {
        self.disks.values().filter(|d| **d == what).count() as u32
    }

    /// What the server takes with `more` disks coming up besides those that do.
    fn watts(&self, more: u32) -> u32 {
        let s = &self.settings;
        let coming = (self.count(Disk::Starts) + more) * s.starting;
        let reckoned = s.base + self.count(Disk::Spins) * s.spinning + coming;
        // Those coming up may not be in what was measured yet.
        let measured = self.measured.filter(|_| s.ups);
        reckoned.max(measured.map_or(0, |m| m + coming))
    }

    /// Whether another disk may come up now.
    fn may_start(&self) -> bool {
        let s = &self.settings;
        let starts = self.count(Disk::Starts);
        starts == 0
            || ((s.at_once == 0 || starts < s.at_once)
                && s.limit.is_none_or(|l| self.watts(1) <= l))
    }
}

/// The queue: one for all of the server's disks.
#[derive(Debug, Default)]
pub struct Gate {
    /// Whether anything is limited, to be asked at each read and write.
    limits: AtomicBool,
    state: Mutex<State>,
    changed: Condvar,
}

/// Held while a disk comes up.
#[derive(Debug)]
pub struct Starting<'a> {
    gate: &'a Gate,
    disk: PathBuf,
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().unwrap();
        state.disks.insert(self.disk.clone(), Disk::Spins);
        self.gate.changed.notify_all();
    }
}

impl Gate {
    /// Whether a disk ever has to wait.
    pub fn limits(&self) -> bool {
        self.limits.load(Ordering::Relaxed)
    }

    /// Uses `settings` from now on.
    pub fn set(&self, settings: SpinUpSettings) {
        let mut state = self.state.lock().unwrap();
        self.limits.store(settings.waits(), Ordering::Relaxed);
        state.settings = settings;
        self.changed.notify_all();
    }

    /// Notes the array's disks, which of them sleep, as far as is known, and
    /// what the UPS measures. Those coming up are left to who waits for them.
    pub fn know(&self, disks: &[(PathBuf, bool)], measured: Option<u32>) {
        let mut state = self.state.lock().unwrap();
        state.measured = measured;
        let starts = |s: &State, d: &Path| s.disks.get(d) == Some(&Disk::Starts);
        let gone: Vec<PathBuf> = state.disks.keys().cloned().collect();
        for disk in gone {
            if !starts(&state, &disk) && !disks.iter().any(|(d, _)| *d == disk) {
                state.disks.remove(&disk);
            }
        }
        for (disk, sleeps) in disks {
            if !starts(&state, disk) {
                let now = if *sleeps { Disk::Sleeps } else { Disk::Spins };
                state.disks.insert(disk.clone(), now);
            }
        }
        self.changed.notify_all();
    }

    /// Whether `disk` slept when that was last looked at.
    pub fn slept(&self, disk: &Path) -> bool {
        self.state.lock().unwrap().disks.get(disk) == Some(&Disk::Sleeps)
    }

    /// Before the first read or write of `disk` after a pause: waits for its
    /// turn if it `sleeps`. What is returned is held until that read or write
    /// is done; nothing if the disk spins, or somebody has it come up already.
    pub fn wait(&self, disk: &Path, sleeps: bool) -> Option<Starting<'_>> {
        let mut state = self.state.lock().unwrap();
        let coming = |s: &State| s.disks.get(disk) == Some(&Disk::Starts);
        if coming(&state) {
            return None;
        }
        if !sleeps {
            state.disks.insert(disk.to_path_buf(), Disk::Spins);
            return None;
        }
        state.disks.insert(disk.to_path_buf(), Disk::Sleeps);
        let mine = state.next;
        state.next += 1;
        state.queue.push_back((mine, disk.to_path_buf()));
        let since = Instant::now();
        loop {
            // Another one waited for the same disk, and has it come up.
            let done = coming(&state) || state.disks.get(disk) == Some(&Disk::Spins);
            let first = state.queue.front().is_some_and(|(n, _)| *n == mine);
            let turn = first && state.may_start();
            if done || turn || since.elapsed() >= LONGEST {
                state.queue.retain(|(n, _)| *n != mine);
                self.changed.notify_all();
                if done {
                    return None;
                }
                state.disks.insert(disk.to_path_buf(), Disk::Starts);
                return Some(Starting {
                    gate: self,
                    disk: disk.to_path_buf(),
                });
            }
            state = self
                .changed
                .wait_timeout(state, Duration::from_secs(5))
                .unwrap()
                .0;
        }
    }

    /// How it is.
    pub fn info(&self) -> SpinUpInfo {
        let state = self.state.lock().unwrap();
        let waiting: std::collections::BTreeSet<&PathBuf> =
            state.queue.iter().map(|(_, d)| d).collect();
        let s = &state.settings;
        let all = state.disks.len() as u32;
        SpinUpInfo {
            spinning: state.count(Disk::Spins),
            starting: state.count(Disk::Starts),
            waiting: waiting.len() as u32,
            watts: state.watts(0),
            most: s.base + all.saturating_sub(1) * s.spinning + all.min(1) * s.starting,
            measured: state.measured.filter(|_| s.ups),
            settings: s.clone(),
        }
    }
}

/// The one for the disks of this server.
pub fn gate() -> &'static Gate {
    static GATE: OnceLock<Gate> = OnceLock::new();
    GATE.get_or_init(Gate::default)
}

/// Keeps what is chosen, and tells when the server takes much.
#[derive(Debug, Default)]
pub struct SpinUp {
    path: Option<PathBuf>,
    /// Whether it was told that the server takes much.
    told: AtomicBool,
}

impl SpinUp {
    /// With the settings kept at `path` (kept nowhere if `None`), in use from
    /// now on.
    pub fn new(path: Option<PathBuf>) -> SpinUp {
        if let Some(settings) = path.as_deref().and_then(crate::record::load) {
            gate().set(settings);
        }
        SpinUp {
            path,
            told: AtomicBool::new(false),
        }
    }

    /// Changes what is chosen.
    pub fn set(&self, settings: SpinUpSettings) -> Result<String, String> {
        settings.check()?;
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec_pretty(&settings).expect("serialises");
            crate::record::save(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let words = match (settings.at_once, settings.limit) {
            (0, None) => "disks spin up as soon as they are used".to_string(),
            (0, Some(l)) => format!("disks wait for each other above {l} W"),
            (1, None) => "disks spin up one after another".to_string(),
            (n, None) => format!("at most {n} disks spin up at a time"),
            (n, Some(l)) => format!(
                "at most {n} {} at a time, and they wait for each other above {l} W",
                if n == 1 {
                    "disk spins up"
                } else {
                    "disks spin up"
                }
            ),
        };
        gate().set(settings);
        self.told.store(false, Ordering::Relaxed);
        Ok(words)
    }

    /// Whether to tell that the server takes much, and what: once, until it
    /// has taken clearly less.
    pub fn tell(&self, info: &SpinUpInfo) -> Option<(String, String)> {
        let warn = info.settings.warn?;
        if info.watts < warn - warn / 10 {
            self.told.store(false, Ordering::Relaxed);
        }
        if info.watts < warn || self.told.swap(true, Ordering::Relaxed) {
            return None;
        }
        let how = if info.measured.is_some_and(|m| m >= info.watts) {
            "as its UPS measures"
        } else {
            "as reckoned"
        };
        let disks = info.spinning + info.starting;
        Some((
            format!("The server takes {} W", info.watts),
            format!(
                "That is {how}, with {disks} {} spinning; you asked to be told from {warn} W on. \
                 What disks do about it is chosen on Storage › Settings, under Spin Up.",
                if disks == 1 { "disk" } else { "disks" }
            ),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn disk(n: usize) -> PathBuf {
        format!("/dev/sd{n}").into()
    }

    /// Has `n` sleeping disks read at once, each taking `takes` to come up.
    /// Returns the most that came up at a time.
    fn wake(gate: &Gate, n: usize, takes: Duration) -> u32 {
        let (now, most) = (AtomicU32::new(0), AtomicU32::new(0));
        std::thread::scope(|s| {
            for i in 0..n {
                let (now, most) = (&now, &most);
                s.spawn(move || {
                    let held = gate.wait(&disk(i), true);
                    assert!(held.is_some());
                    most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::sleep(takes);
                    now.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        most.load(Ordering::SeqCst)
    }

    #[test]
    fn a_few_at_a_time() {
        let takes = Duration::from_millis(40);
        for (at_once, limit, most) in [
            (1, None, 1),
            (2, None, 2),
            (0, Some(40 + 3 * 25), 3),
            (2, Some(5000), 2),
            // A limit nothing fits under: one after another, and all of them.
            (0, Some(1), 1),
            (4, Some(41), 1),
        ] {
            let gate = Gate::default();
            gate.set(SpinUpSettings {
                at_once,
                limit,
                ..SpinUpSettings::default()
            });
            assert!(gate.limits());
            let saw = wake(&gate, 6, takes);
            assert!(saw <= most, "{at_once} {limit:?}: {saw}");
            let info = gate.info();
            assert_eq!((info.spinning, info.starting, info.waiting), (6, 0, 0));
            assert_eq!(info.watts, 40 + 6 * 8);
            assert_eq!(info.most, 40 + 5 * 8 + 25);
        }
        assert!(!Gate::default().limits());
    }

    #[test]
    fn one_disk_waits_once() {
        let gate = Gate::default();
        gate.set(SpinUpSettings {
            at_once: 1,
            ..SpinUpSettings::default()
        });
        assert!(gate.wait(&disk(1), false).is_none(), "it spins");
        let first = gate.wait(&disk(2), true).unwrap();
        // More reads of a disk that comes up go to it, and wait there.
        assert!(gate.wait(&disk(2), true).is_none());
        // Two wait for the same other disk: one of them has it come up.
        std::thread::scope(|s| {
            let both = [0, 1].map(|_| s.spawn(|| gate.wait(&disk(3), true).is_some()));
            while gate.state.lock().unwrap().queue.len() < 2 {
                std::thread::yield_now();
            }
            assert_eq!(gate.info().starting, 1);
            drop(first);
            let had = both.map(|t| t.join().unwrap());
            assert_eq!(had.iter().filter(|h| **h).count(), 1);
        });
        // What the server knows does not end what comes up.
        let held = gate.wait(&disk(4), true).unwrap();
        gate.know(&[(disk(4), true), (disk(5), true)], None);
        let info = gate.info();
        assert_eq!((info.starting, info.spinning), (1, 0));
        drop(held);
        assert_eq!(gate.info().spinning, 1);
    }

    #[test]
    fn what_is_measured_counts() {
        let gate = Gate::default();
        let mut s = SpinUpSettings {
            limit: Some(200),
            ups: true,
            ..SpinUpSettings::default()
        };
        gate.set(s.clone());
        gate.know(&[(disk(1), false)], Some(180));
        assert_eq!(gate.info().watts, 180);
        let state = gate.state.lock().unwrap();
        assert_eq!(state.watts(1), 205);
        drop(state);
        s.ups = false;
        gate.set(s);
        assert_eq!((gate.info().watts, gate.info().measured), (48, None));
    }

    #[test]
    fn settings_are_checked_and_told_of_once() {
        let good = SpinUpSettings::default();
        good.check().unwrap();
        let bad = |change: fn(&mut SpinUpSettings)| {
            let mut s = SpinUpSettings::default();
            change(&mut s);
            assert!(s.check().is_err(), "{s:?}");
        };
        bad(|s| s.limit = Some(0));
        bad(|s| s.at_once = 65);
        bad(|s| s.starting = 5);
        bad(|s| s.base = 9000);
        assert_eq!(serde_json::from_str::<SpinUpSettings>("{}").unwrap(), good);
        let up = SpinUp::default();
        let at = |watts| SpinUpInfo {
            settings: SpinUpSettings {
                warn: Some(300),
                ..SpinUpSettings::default()
            },
            watts,
            spinning: 1,
            ..SpinUpInfo::default()
        };
        assert_eq!(up.tell(&at(299)), None);
        assert!(up.tell(&at(300)).unwrap().1.contains("1 disk spinning"));
        assert_eq!(up.tell(&at(310)), None, "once");
        assert_eq!(up.tell(&at(280)), None);
        assert_eq!(up.tell(&at(305)), None, "it went back and forth");
        assert_eq!(up.tell(&at(200)), None);
        assert!(up.tell(&at(305)).is_some());
    }
}
