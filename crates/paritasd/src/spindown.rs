//! Spinning idle disks down, as Unraid does: the server watches each array
//! disk's I/O counts (`/sys/block/<disk>/stat`), and once a disk has had
//! none for its delay it tells it to go to standby (STANDBY IMMEDIATE). The
//! disk spins up by itself at its next read or write; nothing else is
//! needed. The delay is set for all disks, and may be set per disk.
//!
//! The command goes through `SG_IO`: an ATA one (ATA PASS-THROUGH) for
//! SATA disks, behind a SAS controller or a USB bridge that passes ATA
//! commands; else, on a disk not on USB, the SCSI standby power condition
//! (START STOP UNIT), which SAS disks take. A disk that takes neither (a
//! USB flash stick, a virtual disk) is not tried again until the server
//! restarts, and the status says why; it is told of once, as long as it goes
//! on refusing. Commands sent through `SG_IO` are not
//! counted in the disk's I/O counts, so the command, and the health reading
//! (which leaves a spun-down disk alone), do not count as use.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// The delays, as kept in the state folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// Minutes of idleness before a disk spins down; 0 for never.
    #[serde(default)]
    pub minutes: u32,
    /// Disks with their own delay, by member name ("disk 2", "parity 1").
    #[serde(default)]
    pub disks: BTreeMap<String, u32>,
    /// Why disks (by serial number) could not be spun down when it was last
    /// tried: told of once, not at every start.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub refused: BTreeMap<String, String>,
}

impl Settings {
    /// `name`'s delay in minutes (0 for never).
    pub fn minutes_for(&self, name: &str) -> u32 {
        self.disks.get(name).copied().unwrap_or(self.minutes)
    }
}

/// One disk's spin-down state, for the status.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DiskSpin {
    /// Its delay in minutes; 0 for never.
    pub minutes: u32,
    /// Whether the delay is the disk's own (else the one for all disks).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub own: bool,
    /// When it was spun down (Unix seconds), if it has not been used since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub down_since: Option<u64>,
    /// Seconds since it was last used, as far as the server has seen.
    pub idle_seconds: u64,
    /// Why it cannot be spun down, if it cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// What a disk was doing at the last look.
#[derive(Debug)]
struct Watch {
    /// Its I/O count then.
    count: u64,
    /// When the count last moved.
    since: Instant,
    down: Option<SystemTime>,
    refused: Option<String>,
}

/// What happened at a look, to tell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// The disk was spun down.
    SpunDown(String),
    /// The disk could not be: why. Only the first time, as far as is known.
    Refused(String, String),
}

/// Watches the array's disks and spins them down.
#[derive(Debug)]
pub struct SpinDown {
    path: Option<PathBuf>,
    settings: Mutex<Settings>,
    disks: Mutex<BTreeMap<String, Watch>>,
}

impl Default for SpinDown {
    fn default() -> SpinDown {
        SpinDown::new(None)
    }
}

impl SpinDown {
    /// With the settings kept at `path` (kept nowhere if `None`).
    pub fn new(path: Option<PathBuf>) -> SpinDown {
        let settings = path
            .as_deref()
            .and_then(crate::record::load)
            .unwrap_or_default();
        SpinDown {
            path,
            settings: Mutex::new(settings),
            disks: Mutex::default(),
        }
    }

    /// The delays.
    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    /// Sets the delay for all disks (if `disks` is empty), or for each of
    /// `disks` (`None`: back to the one for all disks). Minutes, 0 for
    /// never.
    pub fn set(&self, disks: &[String], minutes: Option<u32>) -> Result<String, String> {
        if minutes.is_some_and(|m| m > 24 * 60) {
            return Err("at most 1440 minutes (a day)".into());
        }
        let mut s = self.settings.lock().unwrap();
        let mut next = s.clone();
        let words = |m: u32| match m {
            0 => "never spun down".to_string(),
            1 => "spun down after 1 minute idle".to_string(),
            m => format!("spun down after {m} minutes idle"),
        };
        let message = if disks.is_empty() {
            let m = minutes.ok_or("give the minutes (0 for never)")?;
            next.minutes = m;
            format!("disks are {}", words(m))
        } else {
            for d in disks {
                match minutes {
                    Some(m) => next.disks.insert(d.clone(), m),
                    None => next.disks.remove(d),
                };
            }
            let list = crate::names::list(disks);
            match minutes {
                Some(m) => format!("{list}: {}", words(m)),
                None => format!("{list}: as all disks ({})", words(next.minutes)),
            }
        };
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec_pretty(&next).expect("serialises");
            crate::record::save(path, &bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        *s = next;
        Ok(message)
    }

    /// Looks at `disks` (member name, disk) and spins down those idle for
    /// their delay. Returns what to tell.
    pub fn look(&self, disks: &[(String, PathBuf)]) -> Vec<Event> {
        let settings = self.settings();
        let now = Instant::now();
        let counts: Vec<(String, PathBuf, Option<u64>)> = disks
            .iter()
            .map(|(name, path)| (name.clone(), path.clone(), sys::io_count(path)))
            .collect();
        let mut due = Vec::new();
        {
            let mut watched = self.disks.lock().unwrap();
            watched.retain(|name, _| disks.iter().any(|(n, _)| n == name));
            for (name, path, count) in &counts {
                let Some(count) = *count else { continue };
                let minutes = settings.minutes_for(name);
                if idle_tick(&mut watched, name, count, now, minutes) {
                    due.push((name.clone(), path.clone()));
                }
            }
        }
        let mut events = Vec::new();
        for (name, path) in due {
            let result = sys::standby(&path);
            let first = self.remember(&identity(&name, &path), result.as_ref().err());
            let mut watched = self.disks.lock().unwrap();
            let Some(w) = watched.get_mut(&name) else {
                continue;
            };
            match result {
                Ok(()) => {
                    w.down = Some(SystemTime::now());
                    // The command may have been counted after all: take the
                    // count as it is now.
                    if let Some(c) = sys::io_count(&path) {
                        w.count = c;
                    }
                    events.push(Event::SpunDown(name));
                }
                Err(e) => {
                    w.refused = Some(e.clone());
                    if first {
                        events.push(Event::Refused(name, e));
                    } else {
                        eprintln!("paritasd: {name} cannot be spun down: {e}");
                    }
                }
            }
        }
        events
    }

    /// Keeps that disk `id` refused to spin down, or no longer does, and says
    /// whether that is new.
    fn remember(&self, id: &str, refused: Option<&String>) -> bool {
        let mut s = self.settings.lock().unwrap();
        if refused.is_some() == s.refused.contains_key(id) {
            return false;
        }
        match refused {
            Some(why) => s.refused.insert(id.into(), why.clone()),
            None => s.refused.remove(id),
        };
        if let Some(path) = &self.path {
            let bytes = serde_json::to_vec_pretty(&*s).expect("serialises");
            if let Err(e) = crate::record::save(path, &bytes) {
                eprintln!("paritasd: {}: {e}", path.display());
            }
        }
        true
    }

    /// Spins `path` (member `name`) down now.
    pub fn now(&self, name: &str, path: &Path) -> Result<(), String> {
        sys::standby(path)?;
        self.remember(&identity(name, path), None);
        let mut watched = self.disks.lock().unwrap();
        let w = watched.entry(name.to_string()).or_insert_with(|| Watch {
            count: 0,
            since: Instant::now(),
            down: None,
            refused: None,
        });
        w.down = Some(SystemTime::now());
        w.refused = None;
        if let Some(c) = sys::io_count(path) {
            w.count = c;
        }
        Ok(())
    }

    /// The state of member `name`, as last seen.
    pub fn state(&self, name: &str) -> DiskSpin {
        let settings = self.settings();
        let watched = self.disks.lock().unwrap();
        let w = watched.get(name);
        DiskSpin {
            minutes: settings.minutes_for(name),
            own: settings.disks.contains_key(name),
            down_since: w.and_then(|w| w.down).map(|t| {
                t.duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs()
            }),
            idle_seconds: w.map_or(0, |w| w.since.elapsed().as_secs()),
            refused: w.and_then(|w| w.refused.clone()),
        }
    }
}

/// What tells the disk at `path` from others: its serial number, or else what
/// is known of it.
fn identity(name: &str, path: &Path) -> String {
    let (model, serial, ..) = crate::scan::describe(path);
    serial.or(model).unwrap_or_else(|| name.to_string())
}

/// Notes `name`'s I/O count at `now`, and says whether it is due to spin
/// down: idle for `minutes` (not 0), not spun down yet, and not refused.
fn idle_tick(
    watched: &mut BTreeMap<String, Watch>,
    name: &str,
    count: u64,
    now: Instant,
    minutes: u32,
) -> bool {
    let w = watched.entry(name.to_string()).or_insert(Watch {
        count,
        since: now,
        down: None,
        refused: None,
    });
    if count != w.count {
        w.count = count;
        w.since = now;
        w.down = None;
    }
    minutes > 0
        && w.down.is_none()
        && w.refused.is_none()
        && now.duration_since(w.since) >= Duration::from_secs(u64::from(minutes) * 60)
}

#[cfg(target_os = "linux")]
mod sys {
    use std::path::Path;

    /// The reads, writes, discards and flushes `disk` has completed.
    pub fn io_count(disk: &Path) -> Option<u64> {
        let real = std::fs::canonicalize(disk).ok()?;
        let name = real.file_name()?.to_str()?;
        let text = std::fs::read_to_string(format!("/sys/class/block/{name}/stat")).ok()?;
        let f: Vec<u64> = text
            .split_whitespace()
            .filter_map(|v| v.parse().ok())
            .collect();
        // Reads (0), writes (4), discards (11) and flushes (15), as far as
        // the kernel has them.
        Some([0, 4, 11, 15].iter().filter_map(|&i| f.get(i)).sum())
    }

    /// Whether `disk` hangs off a USB bus.
    fn on_usb(disk: &Path) -> bool {
        std::fs::canonicalize(disk)
            .ok()
            .and_then(|real| {
                let name = real.file_name()?.to_owned();
                std::fs::canonicalize(Path::new("/sys/class/block").join(name)).ok()
            })
            .is_some_and(|sys| sys.to_string_lossy().contains("/usb"))
    }

    /// Tells `disk` to go to standby.
    pub fn standby(disk: &Path) -> Result<(), String> {
        let file = std::fs::File::open(disk).map_err(|e| format!("{}: {e}", disk.display()))?;
        // ATA PASS-THROUGH (16), non-data, STANDBY IMMEDIATE (E0h).
        let mut ata = [0u8; 16];
        ata[0] = 0x85;
        ata[1] = 3 << 1;
        ata[14] = 0xe0;
        let Err(ata_error) = crate::hotplug::scsi_command(&file, &ata) else {
            return Ok(());
        };
        if on_usb(disk) {
            // A USB bridge that does not pass ATA commands may take a stop
            // as an eject: not worth the risk.
            return Err(format!(
                "it does not take the ATA standby command ({ata_error}), and is on USB"
            ));
        }
        // START STOP UNIT with the STANDBY power condition: the disk goes
        // back to active at its next read or write.
        crate::hotplug::scsi_command(&file, &[0x1b, 0, 0, 0, 0x30, 0]).map_err(|e| {
            format!("it takes neither the ATA standby command ({ata_error}) nor the SCSI one ({e})")
        })
    }
}

#[cfg(not(target_os = "linux"))]
mod sys {
    use std::path::Path;

    pub fn io_count(_disk: &Path) -> Option<u64> {
        None
    }

    pub fn standby(_disk: &Path) -> Result<(), String> {
        Err("only on Linux".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_disk_spins_down_after_its_delay() {
        let mut w = BTreeMap::new();
        let t0 = Instant::now();
        let at = |m: u64| t0 + Duration::from_secs(m * 60);
        assert!(!idle_tick(&mut w, "disk 1", 5, at(0), 30));
        assert!(!idle_tick(&mut w, "disk 1", 5, at(29), 30));
        // Used: idle from then.
        assert!(!idle_tick(&mut w, "disk 1", 9, at(29), 30));
        assert!(!idle_tick(&mut w, "disk 1", 9, at(58), 30));
        assert!(idle_tick(&mut w, "disk 1", 9, at(59), 30));
        // Never, with 0.
        assert!(!idle_tick(&mut w, "disk 2", 1, at(0), 0));
        assert!(!idle_tick(&mut w, "disk 2", 1, at(600), 0));
        // Once down, not again until used and idle again.
        w.get_mut("disk 1").unwrap().down = Some(SystemTime::now());
        assert!(!idle_tick(&mut w, "disk 1", 9, at(90), 30));
        assert!(!idle_tick(&mut w, "disk 1", 10, at(91), 30));
        assert!(w["disk 1"].down.is_none(), "woken by the read");
        assert!(idle_tick(&mut w, "disk 1", 10, at(121), 30));
        // A disk that refused is not tried again.
        w.get_mut("disk 1").unwrap().refused = Some("no".into());
        assert!(!idle_tick(&mut w, "disk 1", 11, at(200), 30));
        assert!(!idle_tick(&mut w, "disk 1", 11, at(300), 30));
    }

    #[test]
    fn delays_are_kept() {
        let dir = std::env::temp_dir().join(format!("paritas-spin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("spin-down.json");
        let s = SpinDown::new(Some(path.clone()));
        assert_eq!(s.settings().minutes_for("disk 1"), 0);
        assert_eq!(
            s.set(&[], Some(30)).unwrap(),
            "disks are spun down after 30 minutes idle"
        );
        assert_eq!(
            s.set(&["parity 1".into()], Some(0)).unwrap(),
            "parity 1: never spun down"
        );
        assert!(s.set(&[], None).is_err());
        assert!(s.set(&[], Some(2000)).is_err());
        let again = SpinDown::new(Some(path));
        assert_eq!(again.settings().minutes_for("disk 1"), 30);
        assert_eq!(again.settings().minutes_for("parity 1"), 0);
        assert!(again.state("parity 1").own);
        assert_eq!(
            again.set(&["parity 1".into()], None).unwrap(),
            "parity 1: as all disks (spun down after 30 minutes idle)"
        );
        assert_eq!(again.settings().minutes_for("parity 1"), 30);
        // A refusal is new once, over restarts too, until the disk takes it.
        let why = "no".to_string();
        assert!(again.remember("S1", Some(&why)));
        assert!(!again.remember("S1", Some(&why)));
        let later = SpinDown::new(Some(dir.join("spin-down.json")));
        assert!(!later.remember("S1", Some(&why)));
        assert!(later.remember("S2", Some(&why)));
        assert!(later.remember("S1", None));
        assert!(later.remember("S1", Some(&why)));
        assert_eq!(
            later.settings().minutes_for("disk 1"),
            30,
            "the delays stay"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
